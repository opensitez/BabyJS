use baby_js::{Context, Value};

fn check(context: &mut Context, source: &str) {
    let result = context.eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn assignment_targets_resume_before_stepping_and_write_once() {
    check(
        &mut Context::new(),
        r#"
        let log = '';
        const target = { set a(value) { log += 'write:' + value + ';'; } };
        const inner = {
            [Symbol.iterator]() {
                log += 'open;';
                return {
                    next() { log += 'next;'; return {value: undefined}; },
                    return() { log += 'close;'; return {}; }
                };
            }
        };
        function* g() {
            for ([target[yield 'key'] = yield 'default'] of [inner]) {
                log += 'body;';
            }
        }
        const iterator = g();
        const first = iterator.next();
        const before = log;
        const second = iterator.next('a');
        const during = log;
        const third = iterator.next(7);
        first.value === 'key' && before === 'open;' &&
            second.value === 'default' && during === 'open;next;' &&
            third.done && log === 'open;next;write:7;close;body;';
        "#,
    );
}

#[test]
fn computed_properties_and_rest_preserve_the_assignment_result() {
    check(
        &mut Context::new(),
        r#"
        let log = '';
        const source = { get key() { log += 'read;'; return 5; }, tail: 9 };
        const key = { toString() { log += 'key;'; return 'key'; } };
        const target = {};
        let rest;
        function* g() {
            return ({[yield 'computed']: target[yield 'target'], ...rest} = source);
        }
        const iter = g();
        const first = iter.next();
        const second = iter.next(key);
        const between = log;
        const last = iter.next('result');
        first.value === 'computed' && second.value === 'target' && between === 'key;' &&
            last.done && last.value === source && target.result === 5 &&
            rest.tail === 9 && !('key' in rest) && log === 'key;read;';
        "#,
    );
}

#[test]
fn delegated_return_closes_pattern_before_the_outer_loop() {
    check(
        &mut Context::new(),
        r#"
        let log = '';
        function make(value, close) {
            return {
                [Symbol.iterator]() { return this; },
                next() { return {value}; },
                return() { log += close; return {}; }
            };
        }
        function* g() {
            for ([{} = yield* [1]] of make(make(undefined, 'inner'), 'outer')) {
                log += 'unexpected';
            }
        }
        const iter = g();
        const first = iter.next();
        const last = iter.return(7);
        first.value === 1 && !first.done && last.value === 7 && last.done &&
            log === 'innerouter';
        "#,
    );
}

#[test]
fn async_delegated_return_closes_pattern_before_async_loop() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let log = '', result;
            function make(value, close) {
                return {
                    [Symbol.iterator]() { return this; },
                    next() { return {value}; },
                    return() { log += close; return {}; }
                };
            }
            async function* g() {
                for await ([{} = yield* [1]] of make(make(undefined, 'inner'), 'outer')) {
                    log += 'unexpected';
                }
            }
            const iter = g();
            iter.next().then(first => {
                log += first.value;
                return iter.return(7);
            }).then(last => result = last.done && last.value === 7);
            "#,
        )
        .unwrap();
    context.run_jobs(100).unwrap();
    check(&mut context, "result && log === '1innerouter'");
}

#[test]
fn a_throw_while_preparing_await_closes_the_inner_and_outer_iterators() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
        let log = '', result;
        const broken = Promise.resolve();
        Object.defineProperty(broken, 'constructor', { get() { throw 'boom'; } });
        function make(value, close) {
            return {
                [Symbol.iterator]() { return this; },
                next() { return {value}; },
                return() { log += close; return {}; }
            };
        }
        async function* g() {
            for await ([{} = await broken] of make(make(undefined, 'inner'), 'outer')) {
                log += 'unexpected';
            }
        }
        g().next().then(() => result = 'fulfilled', error => result = error);
        "#,
        )
        .unwrap();
    context.run_jobs(100).unwrap();
    check(&mut context, "result === 'boom' && log === 'innerouter'");
}
