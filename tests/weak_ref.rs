use baby_js::{Context, Value};

#[test]
fn kept_objects_survive_nested_entries_until_the_outer_job_returns() {
    let mut context = Context::new();
    context.with_job(|context| {
        context
            .eval_ecmascript(
                "let target = { prop: 9 }; const weak = new WeakRef(target); target = null;",
            )
            .unwrap();
        context.collect_cycles();
        let value = context.eval_ecmascript("weak.deref().prop").unwrap();
        assert!(matches!(value, Value::Number(9.0)));
    });
    assert!(matches!(
        context.eval_ecmascript("weak.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn microtasks_and_host_calls_end_kept_object_lifetimes_independently() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let target = {};
            const weak = new WeakRef(target);
            let log = "";
            queueMicrotask(() => {
                if (weak.deref() === target) log += "live";
                target = null;
                if (weak.deref() !== undefined) log += "-kept";
            });
            queueMicrotask(() => {
                if (weak.deref() === undefined) log += "-dead";
            });
            const maker = () => new WeakRef(Symbol("only during the call"));
            "#,
        )
        .unwrap();
    assert_eq!(context.run_jobs(3).unwrap(), 2);
    let log = context.eval_ecmascript("log").unwrap();
    assert!(matches!(log, Value::String(text) if &*text == "live-kept-dead"));

    let weak = context.call_global("maker", Vec::new()).unwrap();
    context.set_global("fromHostCall", weak);
    assert!(matches!(
        context.eval_ecmascript("fromHostCall.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn intrinsic_and_dynamic_native_weak_refs_keep_callable_identity() {
    let mut context = Context::new();
    let dynamic = context.host_function("dynamic", 0, |_, _, _| Ok(Value::Number(37.0)));
    context.set_global("dynamic", dynamic);
    let matches = context
        .eval_ecmascript(
            r#"
            const staticRef = new WeakRef(Math.floor);
            const dynamicRef = new WeakRef(dynamic);
            const { resolve, reject } = Promise.withResolvers();
            const resolverRef = new WeakRef(resolve);
            staticRef.deref() === Math.floor && dynamicRef.deref() === dynamic
                && resolverRef.deref() === resolve && resolverRef.deref() !== reject
            "#,
        )
        .unwrap();
    assert!(matches!(matches, Value::Bool(true)));
    context.eval_ecmascript("dynamic = null;").unwrap();
    assert!(matches!(
        context.eval_ecmascript("dynamicRef.deref()"),
        Ok(Value::Undefined)
    ));
}
