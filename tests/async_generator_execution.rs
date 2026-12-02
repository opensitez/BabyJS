use baby_js::{Context, Promise, SourceKind, Value, compile_ecmascript};
use std::rc::Rc;

fn promise(context: &Context, name: &str) -> Rc<Promise> {
    let Some(Value::Promise(promise)) = context.get_global(name) else {
        panic!("expected {name} to be a promise");
    };
    promise
}

fn check(context: &mut Context, source: &str) {
    let value = context.eval(source);
    assert!(
        matches!(value, Ok(Value::Bool(true))),
        "{source}: {value:?}"
    );
}

#[test]
fn sloppy_async_generator_functions_allow_duplicate_simple_parameters() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            async function* declared(value, value) { yield value; }
            const anonymous = async function* (value, value) { yield value; };
            const expression = async function* named(value, value) { yield value; };
            const AsyncGeneratorFunction = Object.getPrototypeOf(declared).constructor;
            const constructed = AsyncGeneratorFunction('value', 'value', 'yield value;');
            let passed = false;
            Promise.all([declared, anonymous, expression, constructed].map(fn => fn(1, 42).next()))
                .then(items => { passed = items.every(item => item.value === 42 && !item.done); });
            "#,
        )
        .unwrap();
    context.run_jobs(50).unwrap();
    check(&mut context, "passed");
}

#[test]
fn async_generator_parameters_must_be_unique_when_strict_non_simple_or_methods() {
    for source in [
        "async function* fn(a, a) { 'use strict'; }",
        "'use strict'; async function* fn(a, a) {}",
        "async function* fn(a = 0, a) {}",
        "(async function* fn(a, ...a) {})",
        "({ async *fn(a, a) {} })",
        "class C { async *fn(a, a) {} }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript("async function* fn(a, a) {}", SourceKind::Module, None).is_err());

    let result = Context::new().eval_ecmascript(
        r#"
        const build = Object.getPrototypeOf(async function* () {}).constructor;
        function rejects(first, second, body) {
            try { build(first, second, body); }
            catch (error) { return error instanceof SyntaxError; }
            return false;
        }
        rejects('a', 'a', "'use strict'; yield a;") && rejects('a = 1', 'a', 'yield a;');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn queued_next_requests_await_yields_and_run_in_order() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        async function* run() {
            log += 'start';
            const received = yield Promise.resolve(2);
            log += received;
            yield await Promise.resolve(8);
            log += 'end';
            return Promise.resolve(10);
        }
        const generator = run();
        const cold = log;
        const one = generator.next('ignored'), two = generator.next(7), three = generator.next();
        one.then(item => { log += ':' + item.value; });
        two.then(item => { log += ':' + item.value; });
        three.then(item => { log += ':' + item.value + ':' + item.done; });
    "#,
        )
        .unwrap();
    check(
        &mut context,
        "cold === '' && log === 'start' && generator[Symbol.asyncIterator]() === generator",
    );
    assert!(promise(&context, "one").result().is_none());
    assert!(promise(&context, "two").result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'start7'");
    assert!(matches!(
        promise(&context, "one").result(),
        Some(Ok(Value::Object(_)))
    ));
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'start7:2end:8:10:true'");
}

#[test]
fn rejecting_yield_reenters_the_generator_catch() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        async function* run() {
            try { yield Promise.reject('failed'); }
            catch (reason) { yield reason; }
            return 'end';
        }
        const generator = run();
        const one = generator.next();
        const two = generator.next();
        one.then(item => { log += item.value; });
        two.then(item => { log += item.value; });
    "#,
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'failedend'");
}

#[test]
fn return_awaits_its_argument_and_can_yield_in_finally() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '', release;
        const gate = new Promise(resolve => { release = resolve; });
        async function* run() {
            try { yield 1; log += 'unexpected'; }
            finally { log += 'finally'; yield Promise.resolve(2); }
        }
        const generator = run();
        const initial = generator.next();
        const returned = generator.return(gate);
        const done = generator.next();
        initial.then(item => { log += item.value; });
        returned.then(item => { log += ':' + item.value + ':' + item.done; });
        done.then(item => { log += ':' + item.value + ':' + item.done; });
    "#,
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "log === '1'");
    assert!(promise(&context, "returned").result().is_none());
    context
        .call_global("release", vec![Value::Number(99.0)])
        .unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "log === '1finally:2:false:99:true'");
}

#[test]
fn unopened_return_and_completed_requests_keep_order_without_running_the_body() {
    let mut context = Context::new();
    context.eval(r#"
        let log = '', release;
        const gate = new Promise((resolve, reject) => { release = reject; });
        async function* run() { log += 'opened'; yield 1; }
        const generator = run();
        const returned = generator.return(gate), next = generator.next(), thrown = generator.throw('t');
        returned.catch(reason => { log += reason; });
        next.then(item => { log += item.done; });
        thrown.catch(reason => { log += reason; });
    "#).unwrap();
    assert!(promise(&context, "next").result().is_none());
    context
        .call_global("release", vec![Value::String("return".into())])
        .unwrap();
    context.run_jobs(10).unwrap();
    check(&mut context, "log === 'returntruet'");
}

#[test]
fn throw_and_brand_errors_are_rejected_or_caught_through_promises() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        async function* run() {
            try { yield 1; }
            catch (error) { yield error; }
        }
        const generator = run();
        const bad = generator.next.call({});
        generator.next();
        generator.throw('caught').then(item => { log += item.value; });
        generator.next().then(item => { log += item.done; });
    "#,
        )
        .unwrap();
    check(&mut context, "typeof bad.then === 'function'");
    assert!(matches!(
        promise(&context, "bad").result(),
        Some(Err(Value::Object(_)))
    ));
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'caughttrue'");
}

#[test]
fn async_generators_consume_and_produce_the_async_iteration_protocol() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        async function* inner() {
            for await (const value of [Promise.resolve(3), 4]) yield value + 1;
        }
        async function outer() {
            for await (const value of inner()) log += value;
        }
        const done = outer();
    "#,
        )
        .unwrap();
    context.run_jobs(30).unwrap();
    check(&mut context, "log === '45'");
    assert!(matches!(
        promise(&context, "done").result(),
        Some(Ok(Value::Undefined))
    ));
}

#[test]
fn eval_identifier_keeps_the_suspended_lexical_environment() {
    let mut context = Context::new();
    let result = context.eval(
        r#"
        function* run() {
            const local = 42;
            return eval(yield 'code');
        }
        const generator = run();
        generator.next();
        generator.next('local').value === 42;
    "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn async_delegation_preserves_yield_value_and_awaits_return_argument() {
    let mut context = Context::new();
    context.eval(r#"
        let log = '';
        const yielded = Promise.resolve(2), returning = Promise.resolve(3);
        const source = {
            [Symbol.asyncIterator]() {
                const iterator = {
                    next(value) {
                        log += this === iterator && value === undefined && arguments.length === 1 ? 'n' : '?';
                        return Promise.resolve({ value: yielded });
                    },
                    return(value) {
                        log += this === iterator && value === 3 ? 'r' : '?';
                        return Promise.resolve({ value: 4, done: true });
                    }
                };
                return iterator;
            },
            [Symbol.iterator]() { throw 'fallback should not run'; }
        };
        async function* run() {
            yield* source;
            log += 'after';
        }
        const generator = run();
        generator.next('ignored').then(item => { log += item.value === yielded && !item.done ? 'y' : '?'; });
        generator.return(returning).then(item => { log += item.value === 4 && item.done ? 'r' : '?'; });
    "#).unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'nyrr'");
}

#[test]
fn synchronous_delegation_awaits_value_before_settling_generator_request() {
    let mut context = Context::new();
    context.eval(r#"
        let log = '';
        const source = {
            [Symbol.asyncIterator]: null,
            [Symbol.iterator]() {
                return {
                    next(value) {
                        log += 'n';
                        return { value: Promise.resolve(value === undefined ? 7 : value), done: value !== undefined };
                    }
                };
            }
        };
        async function* run() {
            const result = yield* source;
            return result + 1;
        }
        const generator = run();
        const one = generator.next(), two = generator.next(8);
        one.then(item => { log += ':' + item.value; });
        two.then(item => { log += ':' + item.value + ':' + item.done; });
    "#).unwrap();
    check(&mut context, "log === 'n'");
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(promise(&context, "one").result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'nn'");
    assert!(matches!(
        promise(&context, "one").result(),
        Some(Ok(Value::Object(_)))
    ));
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'nn:7:9:true'");
}

#[test]
fn async_delegation_awaits_close_when_throw_is_missing() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '', release;
        const gate = new Promise(resolve => { release = resolve; });
        const source = {
            [Symbol.asyncIterator]() {
                return {
                    next() { return { value: 1 }; },
                    return() { log += 'close'; return gate; }
                };
            }
        };
        async function* run() {
            try { yield* source; }
            catch (reason) { yield reason.name; }
        }
        const generator = run();
        generator.next();
        const caught = generator.throw('original');
        caught.then(item => { log += item.value; });
    "#,
        )
        .unwrap();
    context.run_jobs(10).unwrap();
    check(&mut context, "log === 'close'");
    assert!(promise(&context, "caught").result().is_none());
    let closed = context.eval("({})").unwrap();
    context.call_global("release", vec![closed]).unwrap();
    context.run_jobs(10).unwrap();
    check(&mut context, "log === 'closeTypeError'");
}

#[test]
fn a_rejected_value_from_sync_delegation_closes_before_reentering_catch() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        const source = {
            [Symbol.iterator]() {
                return {
                    next() { return { value: Promise.reject('rejected') }; },
                    return() { log += 'close'; throw 'failure'; }
                };
            }
        };
        async function* run() {
            try { yield* source; } catch (reason) { log += reason; }
        }
        const done = run().next();
    "#,
        )
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'close'");
    assert!(promise(&context, "done").result().is_none());
    context.run_jobs(10).unwrap();
    check(&mut context, "log === 'closerejected'");
    assert!(matches!(
        promise(&context, "done").result(),
        Some(Ok(Value::Object(_)))
    ));
}

#[test]
fn absent_async_delegate_return_awaits_again_after_lookup() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = '';
        const source = {
            [Symbol.asyncIterator]() {
                return {
                    next() { return { value: 1 }; },
                    get return() { log += 'r'; }
                };
            }
        };
        const input = { get then() { log += 't'; } };
        async function* run() { yield* source; }
        const generator = run();
        generator.next();
        generator.return(input).then(result => {
            if (result.done && result.value === input) log += 'd';
        });
        "#,
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "log === 'trtd'");
}
