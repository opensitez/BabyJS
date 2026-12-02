use baby_js::{Context, Value};

#[test]
fn catch_defaults_capture_parameter_and_outer_bindings() {
    let result = Context::new().eval_ecmascript(
        r#"
        'use strict';
        const value = 40;
        let out;
        try { throw [1]; }
        catch ([first, param = () => first + value]) {
            const beforeShadow = param();
            let value = 42;
            first = 2;
            out = [beforeShadow, param, () => value];
        }
        out[0] === 41 && out[1]() === 42 && out[2]() === 42;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn generator_catch_keeps_default_and_body_closures_across_yield() {
    let result = Context::new().eval_ecmascript(
        r#"
        function* run() {
            const value = 41;
            try { yield 0; }
            catch ([param = () => value]) {
                const value = 42;
                yield param;
                return () => value;
            }
        }
        const iterator = run();
        iterator.next();
        const param = iterator.throw([]).value;
        const body = iterator.next().value;
        param() === 41 && body() === 42;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn async_catch_keeps_default_and_body_closures_across_await() {
    let mut context = Context::new();
    let result = context
        .eval_ecmascript(
            r#"
            async function run() {
                const value = 41;
                try { await Promise.reject([]); }
                catch ([param = () => value]) {
                    const value = 42;
                    await 0;
                    return param() === 41 && (() => value)() === 42;
                }
            }
            run();
            "#,
        )
        .unwrap();
    let Value::Promise(promise) = result else {
        panic!("expected a promise");
    };
    context.run_jobs(20).unwrap();
    let result = promise.result();
    assert!(matches!(result, Some(Ok(Value::Bool(true)))), "{result:?}");
}
