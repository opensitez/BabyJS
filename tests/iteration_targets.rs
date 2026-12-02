use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn for_in_skips_deleted_properties_before_their_turn() {
    let result = Context::new().eval_ecmascript(
        r#"
        const inherited = { kept: 1, deleted: 2 };
        const target = Object.assign(Object.create(inherited), {
            first: 1, deletedOwn: 2, '\ud800': 3, madeHidden: 4,
        });
        const keys = [];
        for (const key in target) {
            keys.push(key);
            delete target.deletedOwn;
            delete target['\ud800'];
            delete inherited.deleted;
            Object.defineProperty(target, 'madeHidden', { enumerable: false });
        }
        keys.join(',') === 'first,kept';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn for_of_resolves_each_receiver_and_key_after_getting_an_item() {
    let value = Context::new()
        .eval(
            r#"
            let order = "";
            const holder = {};
            function items() { order += "i"; return [4, 5]; }
            function receiver() { order += "r"; return holder; }
            function key() { order += "k"; return order.length; }
            for (receiver()[key()] of items()) { order += "b"; }
            for (receiver()[key()] of []) { order += "unexpected"; }
            order + ":" + holder[3] + ":" + holder[6]
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if text.as_ref() == "irkbrkb:4:5"));
}

#[test]
fn for_in_writes_through_a_setter_before_the_body_even_on_continue() {
    let value = Context::new()
        .eval(
            r#"
            let order = "";
            const holder = { set field(value) { order += value; } };
            for (holder.field in { x: 1, y: 2, z: 3 }) {
                order += ".";
                if (order.length < 4) continue;
                break;
            }
            order
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if text.as_ref() == "x.y."));
}

#[test]
fn super_and_private_properties_are_iteration_targets() {
    let value = Context::new()
        .eval(
            r#"
            class Parent { set item(value) { this.result = value; } }
            class Child extends Parent {
                #item;
                run() {
                    for (super.item of [40]) {}
                    for (this.#item of [2]) {}
                    return this.result + this.#item;
                }
            }
            new Child().run()
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}

#[test]
fn iteration_accepts_only_allowed_assignment_head_expressions() {
    for source in [
        "for (obj.name of items) {}",
        "for (obj[key()] in items) {}",
        "for ((obj?.name).next of items) {}",
        "for (async.property of items) {}",
        "for ((async) of items) {}",
        "async function f() { for await (obj[key()] of items) {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }

    for source in [
        "for (obj?.name of items) {}",
        "for (obj?.[key] in items) {}",
        "for ((obj.name, other.name) of items) {}",
        "for (obj.name = value of items) {}",
        "for (async of items) {}",
        "'use strict'; for (eval of items) {}",
        "async function f() { for await (obj.name in items) {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn for_await_assigns_awaited_values_before_resuming_the_body() {
    let mut context = Context::new();
    let outcome = context
        .eval(
            r#"
        let order = "";
        const holder = { set field(value) { order += value; } };
        async function run() {
            for await (holder.field of [Promise.resolve(4), 2]) {
                const separator = await ":";
                order += separator;
            }
            return order;
        }
        run()
        "#,
        )
        .unwrap();
    let Value::Promise(promise) = outcome else {
        panic!("expected a promise");
    };
    context.run_jobs(30).unwrap();
    assert!(matches!(promise.result(), Some(Ok(Value::String(text))) if &*text == "4:2:"));
}

#[test]
fn nested_assignments_write_existing_references_and_apply_defaults() {
    let value = Context::new()
        .eval(
            r#"
            let first;
            let third;
            let last;
            const out = {};
            const items = [[1, {}, null, 4, 5]];
            for ([first, { x: out.x = 2 }, third = 30, ...[last]] of items) {}
            first + ":" + out.x + ":" + third + ":" + last
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if &*text == "1:2:null:4"));
}

#[test]
fn destructuring_iteration_targets_resolve_before_accessing_items() {
    let value = Context::new()
        .eval(
            r#"
            let order = "";
            const out = {};
            const record = { get x() { order += "g"; return undefined; } };
            function fromKey() { order += "p"; return "x"; }
            function toKey() { order += "t"; return "result"; }
            function fallback() { order += "d"; return 42; }
            for ({ [fromKey()]: out[toKey()] = fallback() } of [record]) { order += "b"; }
            order + ":" + out.result
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if &*text == "ptgdb:42"));
}

#[test]
fn array_target_mutation_precedes_the_element_read_and_awaited_item_assignment() {
    let mut context = Context::new();
    let value = context
        .eval(
            r#"
            const out = {};
            const source = [1];
            function key() { source[0] = 42; return "result"; }
            async function run() {
                for await ([out[key()]] of [Promise.resolve(source)]) {}
                return out.result;
            }
            run()
            "#,
        )
        .unwrap();
    let Value::Promise(promise) = value else {
        panic!("expected a promise");
    };
    context.run_jobs(30).unwrap();
    assert!(matches!(promise.result(), Some(Ok(Value::Number(42.0)))));
}

#[test]
fn destructuring_iteration_parses_only_compatible_literals() {
    for source in [
        "for ([a, , [b = 1], ...obj.items] of data) {}",
        "for ({ a = 1, b: obj.x, [key()]: [c] } of data) {}",
        "for ({ a: obj.x, ...obj.rest } of data) {}",
        "for ([holder][0].x of data) {}",
        "for ([[holder][0].x] of data) {}",
        "for ([a,b]; cond; next) {}",
        "for ([head] in data) {}",
        "async function f() { for await ({a = 1} of data) {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }

    for source in [
        "for ([true] of data) {}",
        "for ([(x, y)] of data) {}",
        "for ([([x])] of data) {}",
        "for ([f()] of data) {}",
        "for ([o?.x] of data) {}",
        "for ([...a, b] of data) {}",
        "for ([...a = b] of data) {}",
        "for ({ m() {} } of data) {}",
        "for ({ 1 } of data) {}",
        "for ({ ...[a] } of data) {}",
        "for ({ ...a, } of data) {}",
        "'use strict'; for ({ eval } of data) {}",
        "for ([a] = data of data) {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn object_rest_resolves_the_target_then_copies_enumerable_own_properties() {
    let value = Context::new()
        .eval(
            r#"
            let order = "";
            let first;
            const target = {};
            const input = {
                get first() { order += "f"; return 1; },
                get other() { order += "o"; return 41; },
            };
            Object.defineProperty(input, "hidden", {value: 2});
            function key() { order += "k"; return "rest"; }
            for ({ first, ...target[key()] } of [input]) { order += "b"; }
            order + ":" + first + ":" + target.rest.other + ":" +
                target.rest.first + ":" + target.rest.hidden
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if &*text == "fkob:1:41:undefined:undefined"));
}
