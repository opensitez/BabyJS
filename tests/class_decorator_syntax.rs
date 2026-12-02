use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile_ecmascript};

#[test]
fn class_and_element_decorators_and_auto_accessors_are_retained_in_order() {
    let program = compile_ecmascript(
        r#"
        const C = @first @ns.second(2) class {
            @method foo() {}
            ordinary = 0;
            @field accessor value = 1;
            static accessor #cache;
        };
        class Ordinary { accessor
                         field; }
        "#,
        SourceKind::Script,
        None,
    )
    .unwrap();
    let [Stmt::Var(_, decorated), Stmt::Var(_, ordinary)] = program.as_slice() else {
        panic!("unexpected program {program:?}");
    };
    let Some(Expr::ExtendedClass(class)) = decorated[0].1.as_ref() else {
        panic!("class syntax metadata was lost");
    };
    assert!(
        matches!(class.decorators.as_slice(), [Expr::Id(name), Expr::Call(_, args)]
            if name.as_ref() == "first" && args.len() == 1)
    );
    assert_eq!(class.definition.elements.len(), 4);
    assert_eq!(
        class
            .element_extensions
            .iter()
            .map(|element| (
                element.index,
                element.decorators.len(),
                element.is_auto_accessor
            ))
            .collect::<Vec<_>>(),
        [(0, 1, false), (2, 1, true), (3, 0, true)]
    );
    assert!(matches!(ordinary[0].1, Some(Expr::Class(_))));
}

#[test]
fn proposal_class_syntax_preserves_scope_export_and_placement_rules() {
    for source in [
        "@one export class C {}",
        "export @one class C {}",
        "@one export default class {}",
        "export default @one class {}",
        "class Outer { static #dec() {} static { @Outer.#dec class Inner {} } }",
        "class C { @ns.decorate()[name] = 1; }",
        "class C { accessor 'key' = 1; accessor [name] = 2; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "@one export @two class C {}",
        "export default @one @two function f() {}",
        "@ns?.one class C {}",
        "@ns['one'] class C {}",
        "@ns.one()() class C {}",
        "@one class C { @one constructor() {} }",
        "class C { @one static {} }",
        "class C { @one; }",
        "class C { static @one foo() {} }",
        "@Unknown.#dec class C {}",
        "class C { accessor #name; get #name() {} }",
        "class C { accessor member() {} }",
        "class C { accessor constructor = 1; }",
        "if (true) @one class C {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn auto_accessors_use_branded_storage_on_the_receiver() {
    let result = Context::new().eval_ecmascript(
        r#"
        const symbol = Symbol('state');
        class Base {
            accessor value = 1;
            accessor #private = 2;
            static accessor [symbol] = 3;
            static accessor #secret = 4;
            accessor name = function () {};
            getPrivate() { return this.#private; }
            setPrivate(value) { this.#private = value; }
            static secret() { return this.#secret; }
        }
        class Derived extends Base {}
        const first = new Derived();
        const second = new Base();
        const desc = Object.getOwnPropertyDescriptor(Base.prototype, 'value');
        const symbolDesc = Object.getOwnPropertyDescriptor(Base, symbol);
        first.value = 5;
        first.setPrivate(6);
        Base[symbol] = 7;
        let errors = 0;
        try { desc.get.call({}); } catch (e) { if (e instanceof TypeError) errors++; }
        try { Derived[symbol] = 9; } catch (e) { if (e instanceof TypeError) errors++; }
        try { Derived.secret(); } catch (e) { if (e instanceof TypeError) errors++; }
        first.value === 5 && second.value === 1 && !Object.hasOwn(first, 'value') &&
            first.getPrivate() === 6 && second.getPrivate() === 2 && first.name.name === 'name' &&
            Base[symbol] === 7 && Base.secret() === 4 && errors === 3 &&
            desc.get.name === 'get value' && desc.set.name === 'set value' &&
            desc.get.length === 0 && desc.set.length === 1 && desc.configurable &&
            !desc.enumerable && !symbolDesc.enumerable && symbolDesc.get.name === 'get [state]';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn auto_accessors_brand_native_constructor_return_values() {
    let result = Context::new().eval_ecmascript(
        r#"
        class Base { constructor(receiver) { return receiver; } }
        class Derived extends Base {
            accessor value = 1;
            accessor #private = 2;
            readPrivate() { return this.#private; }
        }
        const { get, set } = Object.getOwnPropertyDescriptor(Derived.prototype, 'value');
        const native = new Derived(Math.imul);
        const promise = new Derived(Promise.resolve(null));
        set.call(native, 3);
        set.call(promise, 4);
        native === Math.imul && native(2, 5) === 10 &&
            get.call(native) === 3 && get.call(promise) === 4 &&
            Derived.prototype.readPrivate.call(native) === 2 &&
            Derived.prototype.readPrivate.call(promise) === 2;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn element_decorators_apply_and_initialize_in_proposal_order() {
    let result = Context::new().eval_ecmascript(
        r#"
        const log = [];
        function decorated(tag) {
            log.push('expression ' + tag);
            return function (value, context) {
                log.push('decorate ' + tag);
                context.addInitializer(function () { log.push('extra ' + tag); });
                if (context.kind === 'field') {
                    if (value !== undefined) throw Error('field decorator input');
                    return function (current) {
                        log.push('transform ' + tag + ' ' + current);
                        return current * 2 + 1;
                    };
                }
                return function () { return value.call(this) * 2; };
            };
        }
        function key() { log.push('key'); return 'method'; }
        @((value, context) => { log.push('decorate class'); })
        class Example {
            @decorated('outer') @decorated('inner')
            field = (log.push('instance field'), 1);
            @decorated('method') [key()]() { return this.field; }
            @decorated('static field') static field = (log.push('static field'), 3);
            @decorated('static method') static method() { return this.field; }
            static { log.push('static block'); }
        }
        const instance = new Example();
        Example.method() === 14 && instance.method() === 14 &&
            log.join('|') === [
                'expression outer', 'expression inner', 'expression method', 'key',
                'expression static field', 'expression static method', 'decorate static method',
                'decorate method', 'decorate static field', 'decorate inner', 'decorate outer',
                'decorate class', 'extra static method', 'static field', 'transform static field 3',
                'extra static field', 'static block', 'extra method', 'instance field',
                'transform outer 1', 'transform inner 3', 'extra inner', 'extra outer',
            ].join('|');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn element_decorators_expose_access_and_validate_replacements() {
    let result = Context::new().eval_ecmascript(
        r#"
        const name = Symbol('public');
        let publicAccess, privateAccess, addInitializer, initialized;
        function wrap(value, context) {
            if (context.kind !== 'accessor' || context.static) throw Error('accessor context');
            if (context.private) {
                if (context.name !== '#hidden') throw Error('private name');
                privateAccess = context.access;
            } else {
                if (context.name !== name) throw Error('public name');
                publicAccess = context.access;
                addInitializer = context.addInitializer;
                addInitializer(function () { initialized = publicAccess.get(this); });
            }
            return {
                get() { return value.get.call(this) * 2; },
                set(v) { value.set.call(this, v + 1); },
                init(v) { return v + 2; },
            };
        }
        function privateMethod(value, context) {
            if (context.kind !== 'method' || !context.private || 'set' in context.access)
                throw Error('method context');
            return new Proxy(function () { return value.call(this) + 1; }, {});
        }
        function getter(value, context) {
            if (context.kind !== 'getter' || 'set' in context.access) throw Error('getter context');
            return function () { return value.call(this) + 1; };
        }
        function setter(value, context) {
            if (context.kind !== 'setter' || 'get' in context.access) throw Error('setter context');
            return function (v) { value.call(this, v + 1); };
        }
        class Example {
            @wrap accessor [name] = 1;
            @wrap accessor #hidden = 2;
            @privateMethod #method() { return this.#hidden; }
            @getter get prop() { return this.#method(); }
            @setter set prop(v) { this.#hidden = v; }
        }
        const instance = new Example();
        let errors = 0;
        try { addInitializer(() => {}); } catch (e) { if (e instanceof TypeError) errors++; }
        try { privateAccess.get({}); } catch (e) { if (e instanceof TypeError) errors++; }
        try { publicAccess.has(null); } catch (e) { if (e instanceof TypeError) errors++; }
        try { class Bad { @(() => ({ get: 0 })) accessor x; } }
        catch (e) { if (e instanceof TypeError) errors++; }
        try { class BadMethod { @(() => null) m() {} } }
        catch (e) { if (e instanceof TypeError) errors++; }
        try { class BadField { @(() => ({})) x; } }
        catch (e) { if (e instanceof TypeError) errors++; }
        publicAccess.set(instance, 4);
        privateAccess.set(instance, 5);
        const prop = instance.prop;
        instance.prop = 7;
        initialized === 6 && publicAccess.has(Example.prototype) && publicAccess.get(instance) === 10 &&
            !privateAccess.has(Example.prototype) && privateAccess.has(instance) &&
            prop === 14 && privateAccess.get(instance) === 18 && errors === 6;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn element_decorator_operands_resume_before_their_computed_keys() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        function double(value, context) {
            const init = initial => 2 * initial;
            return context.kind === 'accessor' ? { init } : init;
        }
        function* build() {
            return class { @(yield 'decorator') accessor [yield 'key'] = 21; };
        }
        const iterator = build();
        const first = iterator.next();
        const second = iterator.next(double);
        const third = iterator.next('answer');
        let asyncResult = false;
        async function run() {
            const A = class { @(await Promise.resolve(double)) ['async'] = 3; };
            asyncResult = new A().async === 6;
        }
        run();
        first.value === 'decorator' && second.value === 'key' && third.done &&
            new third.value().answer === 42;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.eval_ecmascript("asyncResult"),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn class_decorators_evaluate_in_source_order_and_apply_from_inside_out() {
    let result = Context::new().eval_ecmascript(
        r#"
        const log = [];
        const namespace = {
            get outer() { log.push('outer expression'); return this.apply; },
            apply(value, context) {
                log.push('outer ' + value.name);
                if (this !== namespace || context.kind !== 'class' || context.name !== 'Original')
                    throw Error('decorator context');
                context.addInitializer(function () {
                    log.push('outer initializer ' + this.field);
                    this.finished = true;
                });
            }
        };
        let saved;
        function factory() {
            log.push('factory');
            return function(value, context) {
                log.push('inner ' + value.name);
                saved = context.addInitializer;
                saved(function () { log.push('inner initializer ' + this.name); });
                return class Replacement extends value {};
            };
        }
        function heritage() { log.push('extends'); return Object; }
        function methodName() { log.push('key'); return 'method'; }
        @namespace.outer
        @factory()
        class Original extends heritage() {
            [methodName()]() { return Original; }
            static field = (log.push('field'), 42);
            static { log.push('block ' + (this === Original)); }
        }
        let closed = false;
        try { saved(() => {}); } catch (error) { closed = error instanceof TypeError; }
        closed && Original.name === 'Replacement' && new Original().method() === Original &&
            Original.finished && log.join(',') === 'outer expression,factory,extends,key,inner Original,outer Replacement,field,block true,inner initializer Replacement,outer initializer 42';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn decorator_errors_stop_initializers_and_inferred_names_reach_class_context() {
    let result = Context::new().eval_ecmascript(
        r#"
        let called;
        function observe(value, context) { called = value.name + '/' + context.name; }
        const object = { custom: @observe class {} };
        const names = called;
        let errors = 0;
        let ran = 0;
        function fails(value, context) {
            context.addInitializer(() => { ran++; });
            return null;
        }
        function invalidInitializer(value, context) { context.addInitializer(0); }
        try { @fails class C { static { ran++; } } }
        catch (error) { if (error instanceof TypeError) errors++; }
        try { @invalidInitializer class C {} }
        catch (error) { if (error instanceof TypeError) errors++; }
        try { @(undefined) class C {} }
        catch (error) { if (error instanceof TypeError) errors++; }
        errors === 3 && ran === 0 && names === 'custom/custom' && object.custom.name === 'custom';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn decorated_class_evaluation_survives_generator_and_async_suspension() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const log = [];
        function remember(value, context) {
            log.push(context.name);
            value.done = true;
        }
        function* build() {
            const Inferred = @(yield 'decorator') class extends (yield 'base') {
                [yield 'name']() { return 21; }
            };
            return Inferred;
        }
        const steps = build();
        const hints = [steps.next().value, steps.next(remember).value, steps.next(Object).value];
        const Constructed = steps.next('read').value;
        async function later() {
            const result = { Alias: @(await Promise.resolve(remember)) class {} };
            return result.Alias.done && result.Alias.name === 'Alias';
        }
        var asyncPassed = false;
        later().then(value => { asyncPassed = value; });
        hints.join(',') === 'decorator,base,name' && new Constructed().read() === 21 &&
            Constructed.name === 'Inferred' && Constructed.done && log[0] === 'Inferred';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.get_global("asyncPassed"),
        Some(Value::Bool(true))
    ));
}
