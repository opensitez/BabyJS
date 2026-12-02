use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn with_resolves_properties_and_preserves_receivers() {
    check(
        r#"
        let value = 100;
        const object = {
          __proto__: { inherited: 3 },
          value: 1,
          read() { 'use strict'; return this.value; },
          eval(input) { 'use strict'; return this.value + input; }
        };
        let check, closure;
        with (object) {
          value += inherited;
          var created = read();
          check = read?.() === 4 && eval(2) === 6;
          closure = () => value + inherited;
        }
        check && closure() === 7 && value === 100 && object.value === 4 && this.created === 4;
        "#,
    );
}

#[test]
fn with_observes_unscopables_and_skips_it_for_missing_properties() {
    check(
        r#"
        let blocked = 'outer', values = 'local';
        let lookups = 0, result;
        const object = {
          blocked: 'inner',
          visible: 5,
          get [Symbol.unscopables]() { lookups++; return { blocked: true }; }
        };
        with (object) {
          result = blocked === 'outer' && visible === 5 && typeof missing === 'undefined';
        }
        let array;
        with ([1, 2]) { array = values === 'local' && length === 2 && !delete length; }
        const unscopables = Array.prototype[Symbol.unscopables];
        const descriptor = Object.getOwnPropertyDescriptor(Array.prototype, Symbol.unscopables);
        result && array && lookups === 2 && Object.getPrototypeOf(unscopables) === null &&
          unscopables.values === true && descriptor.configurable && !descriptor.writable;
        "#,
    );
}

#[test]
fn with_scopes_survive_generator_and_async_suspension() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const object = { value: 3, read(n) { return this.value + n; } };
        function* run() {
          with (yield 'object') {
            return read(yield value);
          }
        }
        const iterator = run();
        let passed = iterator.next().value === 'object' &&
            iterator.next(object).value === 3 && iterator.next(4).value === 7;
        async function later() {
          with (await Promise.resolve(object)) {
            return read(await Promise.resolve(9));
          }
        }
        later().then(result => { passed = passed && result === 12; });
        "#,
    );
    assert!(result.is_ok(), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.get_global("passed"),
        Some(Value::Bool(true))
    ));
}

#[test]
fn var_initializer_resolves_the_binding_before_evaluating_the_rhs() {
    check(
        r#"
        const object = { write: 1 };
        with (object) { var write = (delete object.write, 3); }
        object.write === 3 && this.write === undefined;
        "#,
    );
}

#[test]
fn keyed_var_binding_keeps_the_with_reference_before_reading_the_property() {
    check(
        r#"
        var target = 1;
        const object = { target: 2 };
        const order = [];
        const key = { toString() { order.push('key'); return 'value'; } };
        const source = { get value() { order.push('get'); delete object.target; } };
        const scope = new Proxy(object, {
            has(object, name) {
                if (name === 'target') order.push('has:' + Object.hasOwn(object, name));
                return Reflect.has(object, name);
            }
        });
        with (scope) { var { [key]: target = 3 } = source; }
        target === 1 && object.target === 3 && order.join(',') === 'key,has:true,get,has:false';
        "#,
    );
}

#[test]
fn keyed_var_binding_keeps_the_with_reference_across_suspension() {
    check(
        r#"
        function* run() {
            var target = 1;
            const object = { target: 2 };
            const source = { get value() { delete object.target; } };
            with (object) {
                var { [yield 'key']: target = yield 'default' } = source;
            }
            return target === 1 && object.target === 3;
        }
        const iterator = run();
        iterator.next().value === 'key' &&
            iterator.next('value').value === 'default' && iterator.next(3).value === true;
        "#,
    );
}

#[test]
fn with_rechecks_the_binding_before_writing_to_a_proxy() {
    check(
        r#"
        const calls = [];
        const target = { item: 1 };
        const scope = new Proxy(target, {
            has(target, key) {
                calls.push('has:' + key);
                return Reflect.has(target, key);
            },
            set(target, key, value) {
                calls.push('set:' + value);
                target[key] = value;
                return true;
            },
        });
        with (scope) {
            item = 3;
            item += 4;
        }
        calls.join(',') === 'has:item,has:item,set:3,has:item,has:item,has:item,set:7' &&
            target.item === 7;
        "#,
    );
}
