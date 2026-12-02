use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn super_base_is_captured_after_key_expression_and_before_key_coercion() {
    check(
        r#"
        const first = { property: 1 };
        const second = { get property() { return this.value; } };
        const last = { property: 0 };
        const object = {
            __proto__: first,
            value: 42,
            read() { return super[expression()]; },
        };
        function expression() {
            Object.setPrototypeOf(object, second);
            return {
                toString() {
                    Object.setPrototypeOf(object, last);
                    return 'property';
                },
            };
        }
        object.read() === 42 && Object.getPrototypeOf(object) === last;
        "#,
    );
}

#[test]
fn super_put_value_coerces_the_key_after_right_side_evaluation() {
    check(
        r#"
        let log = '';
        const first = { set property(value) { log += 's'; this.result = value; } };
        const last = { set property(value) { log += 'x'; } };
        const object = {
            __proto__: first,
            write() { return super[key()] = right(); },
        };
        function key() {
            log += 'k';
            return { toString() { log += 'p'; return 'property'; } };
        }
        function right() {
            log += 'r';
            Object.setPrototypeOf(object, last);
            return 42;
        }
        object.write() === 42 && object.result === 42 && log === 'krps';
        "#,
    );
}

#[test]
fn super_update_reuses_coerced_key_and_delete_never_coerces_it() {
    check(
        r#"
        let calls = 0;
        const key = { toString() { calls++; return 'value'; } };
        const base = { get value() { return this.current; },
                       set value(value) { this.current = value; } };
        const object = {
            __proto__: base,
            current: 40,
            update() { return ++super[key]; },
            remove() { return delete super[(calls += 10, key)]; },
            read() { return super[key]; },
        };
        const update = object.update();
        let deleted = false;
        try { object.remove(); } catch (error) { deleted = error instanceof ReferenceError; }
        const read = object.read;
        Object.setPrototypeOf(object, null);
        let nullBase = false;
        try { Reflect.apply(read, object, []); } catch (error) { nullBase = error instanceof TypeError; }
        update === 41 && object.current === 41 && deleted && nullBase && calls === 11;
        "#,
    );
}

#[test]
fn failed_super_writes_are_ignored_only_in_sloppy_code() {
    check(
        r#"
        const base = {
            get readOnly() { return 40; },
            set throws(value) { throw value; },
        };
        const home = {
            __proto__: base,
            sloppy() {
                super.readOnly = 0;
                super['missing'] = 0;
                return this;
            },
            strict() {
                'use strict';
                return super.missing = 0;
            },
            invokesSetter() { super.throws = 42; },
        };
        const ordinary = Object.freeze({});
        const array = Object.freeze([]);
        let thrown = 0;
        try { home.strict.call(ordinary); } catch (e) { if (e instanceof TypeError) thrown++; }
        try { home.strict.call(array); } catch (e) { if (e instanceof TypeError) thrown++; }
        try { home.invokesSetter(); } catch (e) { if (e === 42) thrown++; }
        home.sloppy.call(ordinary) === ordinary && home.sloppy.call(array) === array &&
            !Object.hasOwn(ordinary, 'missing') && !Object.hasOwn(array, 'missing') &&
            thrown === 3;
        "#,
    );
}
