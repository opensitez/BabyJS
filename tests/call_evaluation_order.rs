use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn property_calls_get_the_callee_and_its_receiver_before_arguments() {
    check(
        r#"
        let log = '';
        function argument() { log += 'a'; return 2; }
        function original(value) { log += 'f'; return this.value + value; }
        const symbol = Symbol();
        const receiver = {
            value: 40,
            get dot() { log += 'd'; return original; },
            get computed() { log += 'c'; return original; },
            get [symbol]() { log += 's'; return original; },
            replace: original,
        };
        const key = { [Symbol.toPrimitive]() { log += 'k'; return 'computed'; } };
        const normal = receiver.dot(argument());
        const computed = receiver[key](argument());
        const symbolic = receiver[symbol](argument());
        const old = receiver.replace((receiver.replace = () => 0, argument()));
        normal === 42 && computed === 42 && symbolic === 42 && old === 42 &&
            log === 'dafkcafsafaf';
        "#,
    );
}

#[test]
fn failed_get_skips_arguments_but_noncallable_values_still_evaluate_them() {
    check(
        r#"
        let log = '';
        function argument() { log += 'a'; }
        function key() {
            log += 'k';
            return { toString() { log += 'p'; throw 1; } };
        }
        const obj = { get getter() { log += 'g'; throw 2; } };
        const error = callback => {
            try { callback(); } catch (reason) { return reason; }
        };
        const failedDot = error(() => null.method(argument()));
        const failedKey = error(() => null[key()](argument()));
        const failedGetter = error(() => obj.getter(argument()));
        const noncallable = error(() => obj.missing(argument()));
        failedDot instanceof TypeError && failedKey instanceof TypeError &&
            failedGetter === 2 && noncallable instanceof TypeError && log === 'kga';
        "#,
    );
}

#[test]
fn member_and_computed_eval_calls_remain_indirect() {
    check(
        r#"
        let outer = 41;
        function run() {
            let outer = 42;
            const object = { eval };
            const dot = object.eval('outer');
            const computed = object['eval']('outer');
            const direct = (eval)('outer');
            return dot === 41 && computed === 41 && direct === 42;
        }
        run();
        "#,
    );
}
