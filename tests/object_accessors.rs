use baby_js::{Context, Expr, ObjectProperty, SourceKind, Stmt, Value, compile};

#[test]
fn reflect_and_ordinary_property_reads_share_promise_own_properties() {
    let result = Context::new()
        .eval(
            r#"
            const key = Symbol("key");
            const promise = Promise.resolve(1);
            Object.defineProperties(promise, {
                slot: { value: 3, writable: true },
                [key]: { configurable: true, get() { return this.slot; } }
            });
            const inherited = Object.create(promise);
            const fromReceiver = Reflect.get(inherited, key, { slot: 4 });
            const wrote = Reflect.set(inherited, "slot", 5);
            const directRead = promise[key];
            const deleted = Reflect.deleteProperty(promise, key);
            fromReceiver === 4 && wrote && inherited.slot === 5 && promise.slot === 3 &&
                directRead === 3 && deleted && !Reflect.has(inherited, key)
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
}

#[test]
fn object_accessors_preserve_descriptors_and_property_order() {
    let program = compile(
        "({ first: 1, get [name]() {}, set value({ x }) {}, tail() {} })",
        SourceKind::Script,
        None,
    )
    .unwrap();
    let [
        Stmt::Expr(Expr::ObjWithAccessors {
            properties,
            has_prototype_setter: false,
        }),
    ] = program.as_slice()
    else {
        panic!("expected an object with accessor descriptors");
    };
    assert!(matches!(
        properties.as_slice(),
        [
            (Expr::Str(_), ObjectProperty::Data(Expr::Num(1.0))),
            (Expr::Id(_), ObjectProperty::Getter(_)),
            (Expr::Str(_), ObjectProperty::Setter(_)),
            (Expr::Str(_), ObjectProperty::Data(Expr::ObjectMethod(_))),
        ]
    ));
    for source in [
        "({ get x(value) {} })",
        "({ get x(...rest) {} })",
        "({ set x() {} })",
        "({ set x(value, extra) {} })",
        "({ set x(...rest) {} })",
        "({ get #x() {} })",
        "({ get [name]: value })",
        "({ get x() { super(); } })",
        "({ __proto__: null, get x() {}, '__proto__': null })",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    compile(
        "({ __proto__: null, get __proto__() {}, set __proto__(value) {}, ['__proto__']: 1 })",
        SourceKind::Script,
        None,
    )
    .unwrap();
}

#[test]
fn object_accessors_use_the_receiver_and_enumerate_without_calling_getters() {
    let mut context = Context::new();
    let result = context
        .eval(
            r#"
            let log = "";
            function mark(character, value) { log += character; return value; }
            const item = {
                before: mark("d", 0),
                get [mark("k", "score")]() { log += "g"; return this.raw * 2; },
                set score(value) { log += "s"; this.raw = value; },
                after: mark("e", 0),
            };
            let keys = "";
            for (const key in item) { keys += key + ","; }
            item.score = 7;
            const score = item.score;
            log + ":" + keys + ":" + score
        "#,
        )
        .unwrap();
    assert!(
        matches!(result, Value::String(text) if text.as_ref() == "dkesg:before,score,after,:14")
    );
}

#[test]
fn redefining_an_accessor_as_data_clears_the_old_getter() {
    let result = Context::new()
        .eval(
            "const item = { get a() { return 9; }, a: 2, set a(v) { this.x = v; } }; \
             item.a = 4; item.a === undefined ? item.x : -1",
        )
        .unwrap();
    assert!(matches!(result, Value::Number(4.0)));
}

#[test]
fn computed_accessor_keys_use_string_hint_for_object_coercion() {
    let result = Context::new()
        .eval("({ get [{ toString() { return 'key'; } }]() { return 42; } }).key")
        .unwrap();
    assert!(matches!(result, Value::Number(42.0)));
}

#[test]
fn accessors_apply_directives_and_reject_nested_module_declarations() {
    for source in [
        r#""use strict"; ({ set x(eval) {} })"#,
        r#"({ set x(arguments) { "use strict"; } })"#,
        r#"({ get x() { "use strict"; public = 42; } })"#,
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "({ get x() { export default null; } })",
        "({ set x(value) { import v from 'example'; } })",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "({ set x(eval) {}, get public() { return 6; } })",
        r#""use strict"; ({ set eval(value) {}, get public() { return 6; } })"#,
        "({ get x() { return import('example'); } })",
    ] {
        compile(source, SourceKind::Script, None).unwrap();
    }
    compile(
        "import value from 'example'; export default ({ get x() { return value; } });",
        SourceKind::Module,
        None,
    )
    .unwrap();
}

#[test]
fn accessor_descriptors_are_enumerable_and_reflect_both_functions() {
    let result = Context::new()
        .eval(
            r#"
            const item = {
                get value() { return 3; },
                set value(n) { this.previous = n; },
            };
            const descriptor = Object.getOwnPropertyDescriptor(item, "value");
            descriptor.enumerable && descriptor.configurable
                && descriptor.get.name === "get value" && descriptor.set.name === "set value"
                && Object.keys(item)[0] === "value"
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
}
