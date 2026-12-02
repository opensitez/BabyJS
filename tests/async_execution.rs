use std::rc::Rc;

use baby_js::{Context, EvalError, Promise, Value};

fn promise(value: Value) -> Rc<Promise> {
    let Value::Promise(promise) = value else {
        panic!("expected a promise");
    };
    promise
}

fn check(context: &mut Context, source: &str) {
    let result = context.eval(source);
    assert!(
        matches!(result, Ok(Value::Bool(true))),
        "{source}: {result:?}"
    );
}

#[test]
fn await_uses_its_realm_intrinsic_promise_constructor() {
    let mut context = Context::new();
    let foreign = context
        .create_host_realm()
        .unwrap_or_else(|_| panic!("failed to create host realm"));
    context.set_global("realm", foreign);
    let awaited = promise(
        context
            .eval_ecmascript(
                r#"
                const sameRealm = realm.evalScript(`
                    (async () => {
                        const promise = Promise.resolve(1);
                        promise.then = resolve => resolve(9);
                        globalThis.Promise = function Replacement() {};
                        return await promise;
                    })()
                `);
                const parentPromise = Promise.resolve(2);
                parentPromise.then = resolve => resolve(8);
                realm.global.parentPromise = parentPromise;
                const otherRealm = realm.evalScript('(async () => await parentPromise)()');
                Promise.all([sameRealm, otherRealm]).then(values => values.join(','));
                "#,
            )
            .unwrap(),
    );
    context.run_jobs(100).unwrap();
    assert!(matches!(awaited.result(), Some(Ok(Value::String(value))) if &*value == "1,8"));
}

#[test]
fn switch_resumes_discriminants_case_tests_and_fallthrough() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval_ecmascript(
                r#"
        async function choose(input) {
            let trace = '';
            async function note(name, value) {
                trace += name;
                await 0;
                return value;
            }
            switch (await note('D', input)) {
                case await note('A', 1):
                    const value = await note('B', 'x');
                    trace += value;
                default:
                    trace += 'd';
                case await note('C', 2):
                    trace += 'y';
                    break;
                case await note('E', 3):
                    trace += 'e';
            }
            return trace;
        }
        async function disposeOnBreak() {
            let trace = '';
            for (const input of [1, 2]) {
                switch (input) {
                    case 1: {
                        await using resource = { async [Symbol.asyncDispose]() { trace += 'd'; } };
                        await 0;
                        trace += 'c';
                        break;
                    }
                    default:
                        trace += 's';
                }
                trace += 'a';
            }
            return trace;
        }
        Promise.all([choose(1), choose(2), choose(4), disposeOnBreak()])
            .then(results => results.join(','));
    "#,
            )
            .unwrap(),
    );
    context.run_jobs(100).unwrap();
    assert!(
        matches!(result.result(), Some(Ok(Value::String(trace))) if &*trace == "DABxdy,DACy,DACEdy,cdasa")
    );
}

#[test]
fn for_of_resumes_with_live_items_and_distinct_lexical_bindings() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
        const items = [[1], [2], [3]];
        const saved = [];
        let log = '';
        async function run() {
            for (const [item] of await Promise.resolve(items)) {
                try {
                    saved.push(() => item);
                    if (item === 1) items[1] = [4];
                    if (item === 4) continue;
                    if (item === 3) break;
                } finally {
                    const value = await item;
                    log += value;
                }
            }
            return log;
        }
        run();
    "#,
            )
            .unwrap(),
    );
    assert!(result.result().is_none());
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::String(log))) if &*log == "143"));
    check(
        &mut context,
        "saved[0]() === 1 && saved[1]() === 4 && saved[2]() === 3",
    );
}

#[test]
fn iteration_bindings_can_await_and_close_nested_iterators_on_rejection() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval_ecmascript(
                r#"
        async function collect() {
            const values = [];
            for (const [value = await 7] of [[], [3]]) values.push(() => value);
            for await (const {value = await 9} of [{}, {value: 4}]) values.push(() => value);
            return values.map(read => read()).join(',');
        }
        async function closeOnReject() {
            let trace = '';
            const inner = { [Symbol.iterator]() { return {
                next() { trace += 'i'; return {done: false}; },
                return() { trace += 'I'; return {}; }
            }; } };
            const outer = { [Symbol.iterator]() { return {
                next() { trace += 'o'; return {done: false, value: inner}; },
                return() { trace += 'O'; return {}; }
            }; } };
            try {
                for (const [value = await Promise.reject('failure')] of outer) trace += value;
            } catch (error) {
                trace += error;
            }
            return trace;
        }
        Promise.all([collect(), closeOnReject()]).then(results => results.join(';'));
    "#,
            )
            .unwrap(),
    );
    context.run_jobs(100).unwrap();
    assert!(
        matches!(result.result(), Some(Ok(Value::String(log))) if &*log == "7,3,9,4;oiIOfailure")
    );
}

#[test]
fn for_in_can_suspend_and_rejecting_iterables_reach_catch() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
        async function run() {
            let log = '';
            for (const key in null) log += 'unexpected';
            for (const key in '𐀀') {
                const index = await key;
                log += index;
            }
            for (const key in { a: 1, b: 2 }) {
                const value = await key;
                log += value;
            }
            try {
                for (const value of await Promise.reject('!')) log += value;
            } catch (error) {
                log += error;
            }
            return log;
        }
        run();
    "#,
            )
            .unwrap(),
    );
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::String(log))) if &*log == "01ab!"));
}

#[test]
fn for_await_over_arrays_preserves_the_next_and_close_job_order() {
    for (collect, expected) in [
        ("false", "sync,1,body1,2,3,end,4,5,6"),
        ("true", "sync,1,body1,2,end,3,4,5,6"),
    ] {
        let mut context = Context::new();
        let source = format!(
            r#"
            let log = [];
            async function loop() {{
                for await (const value of [1]) {{
                    log.push('body' + value);
                    if ({collect}) break;
                }}
                log.push('end');
            }}
            loop(); log.push('sync');
            let i = 0;
            function tick() {{ log.push(++i); if (i < 6) queueMicrotask(tick); }}
            queueMicrotask(tick);
        "#
        );
        context.eval(&source).unwrap();
        context.run_jobs(20).unwrap();
        check(&mut context, &format!("log.join(',') === '{expected}'"));
    }
}

#[test]
fn for_await_unwraps_promises_and_preserves_abrupt_completions() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
        let log = '';
        async function run() {
            try {
                for await (const value of [Promise.resolve(1), Promise.reject('!')]) log += value;
            } catch (error) { log += error; }
            try {
                for await (const value of '𐀀x') return value;
            } finally { log += 'f'; }
        }
        run();
    "#,
            )
            .unwrap(),
    );
    context.run_jobs(30).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::String(value))) if &*value == "𐀀"));
    check(&mut context, "log === '1!f'");
}

#[test]
fn for_await_rejects_when_neither_iterator_method_exists() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval("async function run() { for await (const value of {}) {} } run()")
            .unwrap(),
    );
    assert!(
        matches!(result.result(), Some(Err(Value::Object(ref reason))) if matches!(reason.get("name"), Some(Value::String(name)) if &*name == "TypeError"))
    );
    assert_eq!(context.pending_jobs(), 0);
}

#[test]
fn synchronous_prefix_runs_once_and_primitive_await_resumes_in_fifo_order() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
        let log = "";
        async function run() {
            log += "p";
            await 0;
            log += "r";
            return 4;
        }
        const result = run();
        log += "s";
        queueMicrotask(() => { log += "m"; });
        result.then(value => { log += value; });
        result;
        "#,
            )
            .unwrap(),
    );

    assert!(result.result().is_none());
    check(&mut context, r#"log === "ps""#);
    assert_eq!(context.pending_jobs(), 2);
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(result.result(), Some(Ok(Value::Number(4.0)))));
    check(&mut context, r#"log === "psr""#);
    assert_eq!(context.run_jobs(10).unwrap(), 2);
    check(&mut context, r#"log === "psrm4""#);
}

#[test]
fn host_calls_can_supply_a_pending_await_and_resume_multiple_declarators() {
    let mut context = Context::new();
    context
        .eval(
            "
        let release;
        const barrier = new Promise(resolve => { release = resolve; });
        async function run() {
            const first = 2, middle = await barrier, last = first + middle;
            return await Promise.resolve(last + 1);
        }",
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert!(result.result().is_none());
    assert_eq!(context.pending_jobs(), 0);

    context
        .call_global("release", vec![Value::Number(39.0)])
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(result.result(), Some(Ok(Value::Number(42.0)))));
}

#[test]
fn rejections_preserve_reasons_and_skip_the_rest_of_the_activation() {
    let mut context = Context::new();
    context
        .eval(
            "
        const reason = { key: 17 };
        let intervened = false;
        let finished = false;
        async function rejectedAwait() {
            await Promise.reject(reason);
            intervened = true;
            finished = true;
        }
        async function thrownAwait() { throw await reason; }
        async function immediateThrow() { throw reason; }",
        )
        .unwrap();
    let awaited = promise(context.call_global("rejectedAwait", vec![]).unwrap());
    let thrown = promise(context.call_global("thrownAwait", vec![]).unwrap());
    let immediate = promise(context.call_global("immediateThrow", vec![]).unwrap());
    assert!(awaited.result().is_none());
    assert!(thrown.result().is_none());
    let Value::Object(reason) = context.get_global("reason").unwrap() else {
        panic!("expected reason");
    };
    assert!(
        matches!(immediate.result(), Some(Err(Value::Object(object))) if Rc::ptr_eq(&object, &reason))
    );
    assert_eq!(context.run_jobs(10).unwrap(), 2);
    assert!(
        matches!(awaited.result(), Some(Err(Value::Object(object))) if Rc::ptr_eq(&object, &reason))
    );
    assert!(
        matches!(thrown.result(), Some(Err(Value::Object(object))) if Rc::ptr_eq(&object, &reason))
    );
    check(&mut context, "!intervened && !finished");
}

#[test]
fn property_assignment_keeps_its_receiver_across_suspension() {
    let mut context = Context::new();
    context
        .eval(
            "
        let evaluateTarget = 0;
        let target = {};
        const original = target;
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        function receiver() { evaluateTarget++; return target; }
        async function assign() { receiver().answer = await gate; }",
        )
        .unwrap();

    let result = promise(context.call_global("assign", vec![]).unwrap());
    check(&mut context, "evaluateTarget === 1");
    context.eval("target = {};").unwrap();
    context
        .call_global("release", vec![Value::Number(91.0)])
        .unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::Undefined))));
    check(
        &mut context,
        "evaluateTarget === 1 && original.answer === 91 && target.answer === undefined",
    );
}

#[test]
fn await_assimilates_a_thenable_before_enqueuing_its_resume() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let log = "";
        async function run() {
            const value = await { item: "v", then(resolve) { log += "t"; resolve(this.item); } };
            log += value;
        }
        const result = run();
        log += "s";
        queueMicrotask(() => { log += "m"; });
        "#,
        )
        .unwrap();
    let result = promise(context.get_global("result").unwrap());

    check(&mut context, r#"log === "s""#);
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, r#"log === "st""#);
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(2).unwrap(), 2);
    check(&mut context, r#"log === "stmv""#);
    assert!(matches!(result.result(), Some(Ok(Value::Undefined))));
}

#[test]
fn async_functions_without_await_settle_immediately() {
    let mut context = Context::new();
    context
        .eval("async function run() { if (true) return 3; }")
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert!(matches!(result.result(), Some(Ok(Value::Number(3.0)))));
    assert_eq!(context.pending_jobs(), 0);
}

#[test]
fn nested_await_suspends_without_pumping_existing_jobs() {
    let mut context = Context::new();
    context
        .eval(
            "let ran = false; async function other() { return 1 + await 2; }
                  queueMicrotask(() => { ran = true; });",
        )
        .unwrap();
    let result = promise(context.call_global("other", vec![]).unwrap());
    check(&mut context, "!ran");
    assert_eq!(context.pending_jobs(), 2);
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "ran");
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(result.result(), Some(Ok(Value::Number(3.0)))));
}

#[test]
fn async_reaction_results_are_adopted_without_reentrant_pumping() {
    let mut context = Context::new();
    let chained = promise(
        context
            .eval(
                "
        const chained = Promise.resolve(9).then(async value => {
            const current = await value;
            return current + 1;
        });
        chained;",
            )
            .unwrap(),
    );
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(chained.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(chained.result().is_none());
    assert_eq!(context.run_jobs(10).unwrap(), 2);
    assert!(matches!(chained.result(), Some(Ok(Value::Number(10.0)))));
}

#[test]
fn explicit_return_adopts_a_pending_promise_and_stops_the_function() {
    let mut context = Context::new();
    context
        .eval(
            "let release;
         let fellThrough = false;
         const gate = new Promise(resolve => { release = resolve; });
         async function adopt() {
             return gate;
             fellThrough = true;
         }",
        )
        .unwrap();

    let adopted = promise(context.call_global("adopt", vec![]).unwrap());
    let gate = promise(context.get_global("gate").unwrap());
    assert!(!Rc::ptr_eq(&adopted, &gate));
    assert!(adopted.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert_eq!(context.pending_jobs(), 0);
    assert!(adopted.result().is_none());
    check(&mut context, "!fellThrough");

    context
        .call_global("release", vec![Value::Number(42.0)])
        .unwrap();
    assert!(adopted.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(adopted.result(), Some(Ok(Value::Number(42.0)))));
    check(&mut context, "!fellThrough");
}

#[test]
fn awaited_if_selects_a_block_and_retains_uninitialized_lexicals() {
    let mut context = Context::new();
    context
        .eval(
            "
        let read;
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        async function run() {
            if (await true) {
                read = () => local;
                const local = await gate;
                return local;
            } else {
                throw 123;
            }
        }",
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert_eq!(context.pending_jobs(), 0);
    assert!(matches!(context.call_global("read", vec![]),
        Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "ReferenceError")));
    context
        .call_global("release", vec![Value::Number(42.0)])
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(result.result(), Some(Ok(Value::Number(42.0)))));
    assert!(matches!(
        context.call_global("read", vec![]),
        Ok(Value::Number(42.0))
    ));
}

#[test]
fn while_and_do_preserve_their_test_position_across_awaits() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let visits = "";
        async function run() {
            let i = 0;
            while (await (i < 3)) {
                i++;
                if (i === 2) continue;
                visits += i;
                await 0;
            }
            do {
                visits += "d";
                i--;
                if (i > 1) continue;
                await 0;
            } while (await (i > 0));
            return i;
        }
        "#,
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    check(&mut context, r#"visits === """#);
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, r#"visits === "1""#);
    context.run_jobs(30).unwrap();
    assert_eq!(context.pending_jobs(), 0);
    assert!(matches!(result.result(), Some(Ok(Value::Number(0.0)))));
    check(&mut context, r#"visits === "13ddd""#);
}

#[test]
fn classic_for_supports_await_in_its_header_and_escaping_iteration_closures() {
    let mut context = Context::new();
    context
        .eval(
            "
        const captured = [];
        async function run() {
            for (let i = await 0; await (i < 3); await ++i) {
                await i;
                captured.push(() => i);
            }
            return captured.length;
        }",
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(30).unwrap(), 11);
    assert!(matches!(result.result(), Some(Ok(Value::Number(3.0)))));
    check(
        &mut context,
        "captured[0]() === 0 && captured[1]() === 1 && captured[2]() === 2",
    );
}

#[test]
fn awaited_catch_and_finally_retain_the_return_completion() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let trace = "";
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        async function run() {
            try {
                await Promise.reject({ value: 42 });
                trace += "unexpected";
            } catch ({ value }) {
                trace += "c";
                await 0;
                return value;
            } finally {
                trace += "f";
                await gate;
                trace += "done";
            }
        }
        "#,
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert_eq!(context.run_jobs(10).unwrap(), 2);
    assert_eq!(context.pending_jobs(), 0);
    assert!(result.result().is_none());
    check(&mut context, r#"trace === "cf""#);
    context.call_global("release", vec![]).unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::Number(42.0)))));
    check(&mut context, r#"trace === "cfdone""#);
}

#[test]
fn catch_parameter_binding_can_await_before_entering_the_body() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let trace = "";
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        const reason = {};
        const label = "outer";
        const items = {
            [Symbol.iterator]() {
                return {
                    next() { trace += "n"; return { done: false }; },
                    return() { trace += "i"; return {}; }
                };
            }
        };
        async function read(fallback) {
            try {
                throw items;
            } catch ([value = await fallback, capture = () => label]) {
                let label = "body";
                trace += "c";
                return capture() + value;
            } finally {
                trace += "f";
                await 0;
                trace += "F";
            }
        }
        function start() { return read(gate); }
        function fail() { return read(Promise.reject(reason)); }
        "#,
        )
        .unwrap();
    let recovered = promise(context.call_global("start", vec![]).unwrap());
    assert!(recovered.result().is_none());
    check(&mut context, r#"trace === "n""#);
    context
        .call_global("release", vec![Value::Number(7.0)])
        .unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(recovered.result(), Some(Ok(Value::String(result))) if &*result == "outer7"));
    check(&mut context, r#"trace === "nnicfF""#);

    let rejected = promise(context.call_global("fail", vec![]).unwrap());
    context.run_jobs(10).unwrap();
    let Value::Object(reason) = context.get_global("reason").unwrap() else {
        panic!("expected object")
    };
    assert!(
        matches!(rejected.result(), Some(Err(Value::Object(error))) if Rc::ptr_eq(&error, &reason))
    );
    check(&mut context, r#"trace === "nnicfFnifF""#);
}

#[test]
fn sloppy_block_declarations_update_only_the_selected_branch_after_await() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
        async function read(enable) {
            const before = branch;
            if (await enable) function branch() { return 41; }
            return before === undefined && (enable ? branch() === 41 : branch === undefined);
        }
        "#,
        )
        .unwrap();
    for enable in [true, false] {
        let result = promise(
            context
                .call_global("read", vec![Value::Bool(enable)])
                .unwrap(),
        );
        context.run_jobs(10).unwrap();
        assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
    }
}

#[test]
fn catch_var_initializers_write_the_catch_parameter_after_await_and_direct_eval() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
        async function read() {
            var value = "outer";
            let observed;
            try {
                throw "caught";
            } catch (value) {
                var value = await 7;
                observed = value;
                for (var value of [8]) observed += value;
                eval("var value = 9");
                observed += value;
            }
            return observed === 24 && value === "outer";
        }
        "#,
        )
        .unwrap();
    let result = promise(context.call_global("read", vec![]).unwrap());
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
}

#[test]
fn awaiting_in_finally_can_replace_a_return_or_a_throw() {
    let mut context = Context::new();
    context
        .eval(
            "
        const reason = {};
        async function rejects() {
            try { return 1; }
            finally { await Promise.reject(reason); }
        }
        async function recovers() {
            try { await Promise.reject(reason); }
            finally { return await 42; }
        }
        ",
        )
        .unwrap();
    let rejects = promise(context.call_global("rejects", vec![]).unwrap());
    let recovers = promise(context.call_global("recovers", vec![]).unwrap());
    assert_eq!(context.run_jobs(10).unwrap(), 3);
    let Value::Object(reason) = context.get_global("reason").unwrap() else {
        panic!("expected object")
    };
    assert!(
        matches!(rejects.result(), Some(Err(Value::Object(error))) if Rc::ptr_eq(&error, &reason))
    );
    assert!(matches!(recovers.result(), Some(Ok(Value::Number(42.0)))));
}

#[test]
fn awaited_finally_runs_on_break_and_continue_before_loop_dispatch() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let trace = "";
        async function run() {
            for (let i = 0; i < 5; i++) {
                try {
                    await 0;
                    if (i === 0) continue;
                    if (i === 2) break;
                    trace += "body";
                } finally {
                    trace += i;
                    await 0;
                    trace += "f";
                }
            }
            return trace;
        }
        "#,
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, r#"trace === "0""#);
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(10).unwrap(), 5);
    assert!(matches!(result.result(), Some(Ok(Value::String(trace))) if &*trace == "0fbody1f2f"));
}

#[test]
fn catch_binding_error_still_runs_an_awaited_finally() {
    let mut context = Context::new();
    context
        .eval(
            "
        let cleanup = false;
        async function run() {
            try { throw await {}; }
            catch ({ first = second, second }) { throw 77; }
            finally { await 0; cleanup = true; }
        }
        ",
        )
        .unwrap();
    let result = promise(context.call_global("run", vec![]).unwrap());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(result.result().is_none());
    check(&mut context, "!cleanup");
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(
        matches!(result.result(), Some(Err(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "ReferenceError"))
    );
    check(&mut context, "cleanup");
}

#[test]
fn debugger_halt_preserves_the_resumed_source_position_and_skips_cleanup() {
    use baby_js::DebugAction;

    let mut context = Context::new();
    context.set_debugger(|frame| {
        if frame.snippet.starts_with("return 1;") {
            assert_eq!(frame.call_depth, 1);
            DebugAction::Quit
        } else {
            DebugAction::Step
        }
    });
    context
        .eval(
            "let cleanup = false;
         async function run() {
             try {
                 await 0;
                 return 1;
             } finally { cleanup = true; }
         }
         const pending = run();",
        )
        .unwrap();
    assert!(matches!(context.run_jobs(10), Err(EvalError::Stopped)));
    check(&mut context, "!cleanup");
    assert!(
        promise(context.get_global("pending").unwrap())
            .result()
            .is_none()
    );
}

#[test]
fn for_await_prefers_the_async_method_and_awaits_each_result() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
            let log = '';
            const value = Promise.resolve(42);
            const key = Symbol.asyncIterator;
            const descriptor = Object.getOwnPropertyDescriptor(Symbol, 'asyncIterator');
            const source = {
              get [key]() {
                log += 'a';
                return function() {
                  log += this === source ? 's' : '?';
                  let count = 0;
                  const iterator = {
                    get next() {
                      log += 'n';
                      return function() {
                        log += this === iterator ? 'i' : '?';
                        return Promise.resolve(count++ === 0
                          ? { value, done: false }
                          : { done: true, get value() { throw 'done value read'; } });
                      };
                    }
                  };
                  return iterator;
                };
              },
              get [Symbol.iterator]() { throw 'sync method read'; }
            };
            async function run() {
              let preserved = false;
              for await (const next of source) {
                log += 'b';
                preserved = next === value;
              }
              log += 'e';
              return preserved;
            }
            run();
            "#,
            )
            .unwrap(),
    );
    check(&mut context, "log === 'asni'");
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'asnibi'");
    assert!(result.result().is_none());
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'asnibie'");
    assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
    check(
        &mut context,
        "key !== Symbol.iterator && key === Symbol.asyncIterator &&          Symbol.keyFor(key) === undefined && !descriptor.configurable &&          !descriptor.enumerable && !descriptor.writable",
    );
}

#[test]
fn for_await_acquisition_rejects_a_non_callable_async_method_without_fallback() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
            let fallback = false;
            const source = {
              [Symbol.asyncIterator]: 1,
              get [Symbol.iterator]() { fallback = true; }
            };
            async function run() { for await (const item of source) {} }
            run();
            "#,
            )
            .unwrap(),
    );
    check(&mut context, "!fallback");
    assert!(
        matches!(result.result(), Some(Err(Value::Object(ref reason))) if matches!(reason.get("name"), Some(Value::String(name)) if &*name == "TypeError"))
    );
    assert_eq!(context.pending_jobs(), 0);
}

#[test]
fn for_await_waits_for_async_return_and_preserves_the_original_throw() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
            let finish, log = '';
            const gate = new Promise((resolve, reject) => { finish = reject; });
            const source = {
              [Symbol.asyncIterator]() {
                const iterator = {
                  next() { return { value: 1 }; },
                  get return() {
                    log += 'g';
                    return function() {
                      log += this === iterator ? 'r' : '?';
                      return gate;
                    };
                  }
                };
                return iterator;
              }
            };
            async function run() {
              try { for await (const value of source) throw 'body'; }
              catch (error) { log += error; }
            }
            run();
            "#,
            )
            .unwrap(),
    );
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'gr'");
    assert!(result.result().is_none());
    context
        .call_global("finish", vec![Value::String("close".into())])
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === 'grbody'");
    assert!(matches!(result.result(), Some(Ok(Value::Undefined))));
}

#[test]
fn for_await_sync_fallback_waits_for_return_value_and_closes_on_yield_rejection() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
            let log = '';
            const source = {
              [Symbol.asyncIterator]: null,
              [Symbol.iterator]() {
                return {
                  next() { return { value: Promise.resolve(9), done: false }; },
                  return() {
                    log += 'r';
                    return { get done() { log += 'd'; return true; },
                             get value() { log += 'v'; return Promise.resolve(8); } };
                  }
                };
              }
            };
            const failing = {
              [Symbol.iterator]() {
                return {
                  next() { return { value: Promise.reject('yield') }; },
                  return() { log += 'x'; throw 'close'; }
                };
              }
            };
            async function run() {
              for await (const value of source) { log += value; break; }
              log += 'e';
              try { for await (const value of failing) {} }
              catch (error) { log += error; }
            }
            run();
            "#,
            )
            .unwrap(),
    );
    assert_eq!(context.run_jobs(2).unwrap(), 2);
    check(&mut context, "log === '9rdv'");
    assert_eq!(context.run_jobs(2).unwrap(), 2);
    check(&mut context, "log === '9rdve'");
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === '9rdvex'");
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    check(&mut context, "log === '9rdvexyield'");
    assert!(matches!(result.result(), Some(Ok(Value::Undefined))));
}

#[test]
fn for_await_rejects_a_primitive_async_result_or_close_result() {
    let mut context = Context::new();
    let result = promise(
        context
            .eval(
                r#"
            const invalidNext = {
              [Symbol.asyncIterator]() { return { next() { return Promise.resolve(3); } }; }
            };
            const invalidClose = {
              [Symbol.asyncIterator]() {
                return { next() { return { value: 1 }; }, return() { return 3; } };
              }
            };
            let log = '';
            async function run() {
              try { for await (const value of invalidNext) log += '?'; }
              catch (reason) { log += reason instanceof TypeError ? 'T' : '?'; }
              try { for await (const value of invalidClose) break; }
              catch (reason) { log += reason instanceof TypeError ? 'T' : '?'; }
            }
            run();
            "#,
            )
            .unwrap(),
    );
    context.run_jobs(10).unwrap();
    check(&mut context, "log === 'TT'");
    assert!(matches!(result.result(), Some(Ok(Value::Undefined))));
}
