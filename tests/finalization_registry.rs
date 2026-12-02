use baby_js::{Context, EvalError, Value};

#[test]
fn collection_enqueues_cleanup_after_regular_jobs_and_clears_the_target_first() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let target = {};
            target.self = target;
            const weak = new WeakRef(target);
            let log = "";
            const registry = new FinalizationRegistry(held => {
                log += weak.deref() === undefined ? held : "live target";
            });
            registry.register(target, "cleanup");
            target = null;
            "#,
        )
        .unwrap();
    assert_eq!(context.pending_jobs(), 0);
    assert_eq!(context.collect_cycles().reclaimed, 1);
    context.collect_cycles_timed();
    assert_eq!(context.pending_jobs(), 1);
    context
        .eval_ecmascript("queueMicrotask(() => log += 'microtask ');")
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(
        context.eval_ecmascript("log"),
        Ok(Value::String(text)) if &*text == "microtask "
    ));
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert_eq!(context.pending_jobs(), 0);
    assert!(matches!(
        context.eval_ecmascript("log"),
        Ok(Value::String(text)) if &*text == "microtask cleanup"
    ));
}

#[test]
fn a_throwing_cleanup_consumes_one_cell_and_preserves_other_ready_cells() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let log = "";
            const token = Symbol("remove both");
            const registry = new FinalizationRegistry(held => {
                log += held;
                if (held === "a") throw "stop";
            });
            registry.register({}, "a");
            registry.register({}, "b");
            registry.register({}, "c", token);
            registry.register({}, "d", token);
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.run_jobs(10),
        Err(EvalError::Exception(Value::String(message))) if &*message == "stop"
    ));
    assert_eq!(context.pending_jobs(), 1);
    assert!(matches!(
        context.eval_ecmascript("registry.unregister(token) && !registry.unregister(token)"),
        Ok(Value::Bool(true))
    ));
    assert_eq!(context.run_jobs(10).unwrap(), 1);
    assert!(matches!(
        context.eval_ecmascript("log"),
        Ok(Value::String(text)) if &*text == "ab"
    ));
}

#[test]
fn finalization_held_values_are_strong_and_tokens_remain_weak() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const registry = new FinalizationRegistry(held => { throw "unexpected cleanup"; });
            let target = {}, token = {};
            const targetRef = new WeakRef(target), tokenRef = new WeakRef(token);
            registry.register(target, { target }, token);
            target = token = null;
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert_eq!(context.pending_jobs(), 0);
    assert!(matches!(
        context
            .eval_ecmascript("targetRef.deref() !== undefined && tokenRef.deref() === undefined"),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn unreachable_registry_does_not_enqueue_its_cleanup_callback() {
    let mut context = Context::new();
    let cleanup = context.host_function("cleanup", 1, |_, _, _| panic!("unreachable cleanup"));
    context.set_global("hostCleanup", cleanup);
    context
        .eval_ecmascript(
            r#"
            const token = {};
            let registry = new FinalizationRegistry(hostCleanup);
            registry.register({}, { registry }, token);
            registry = null;
            "#,
        )
        .unwrap();
    assert_eq!(context.collect_cycles().reclaimed, 2);
    assert_eq!(context.pending_jobs(), 0);
}
