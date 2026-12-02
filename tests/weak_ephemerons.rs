use baby_js::{Context, Value};

#[test]
fn collect_releases_symbols_held_only_by_ephemeron_values_and_property_keys() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let key = Symbol("symbol property"), another = Symbol("other key");
            let value = {};
            for (let index = 0; index < 8; index++) value[Symbol()] = index;
            value[key] = "property";
            map.set(key, value);
            map.set(another, key);
            const ref = new WeakRef(key);
            key = another = value = null;
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("ref.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn promise_payloads_and_function_backing_participate_in_ephemerons() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let payload = {};
            let promise = Promise.resolve(payload);
            payload.promise = promise;
            map.set(promise, payload);
            const promiseRef = new WeakRef(promise);
            let fn = () => null, owner = { fn };
            fn.owner = owner;
            map.set(fn, owner);
            const functionRef = new WeakRef(fn);
            let pending = new Promise(() => {}), derived = pending.then(Math.floor);
            map.set(derived, pending);
            const derivedRef = new WeakRef(derived);
            payload = promise = fn = owner = pending = derived = null;
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript(
            "promiseRef.deref() === undefined && functionRef.deref() === undefined && derivedRef.deref() === undefined"
        ),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn job_kept_keys_activate_ephemerons_until_the_outer_job_ends() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let target = {};
            const ref = new WeakRef(target);
            map.set(target, Math.floor.bind(target));
            "#,
        )
        .unwrap();
    context.with_job(|context| {
        context
            .eval_ecmascript("ref.deref(); target = null;")
            .unwrap();
        context.collect_cycles();
        assert!(matches!(
            context.eval_ecmascript("map.get(ref.deref())(3.9)"),
            Ok(Value::Number(3.0))
        ));
    });
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("ref.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn a_weak_ref_or_registry_registration_can_discover_a_promise_cycle() {
    let mut context = Context::new();
    context.with_job(|context| {
        context
            .eval_ecmascript(
                r#"
                let resolve, log = "";
                let promise = new Promise(settle => resolve = settle);
                resolve(Math.floor.bind(promise));
                const registry = new FinalizationRegistry(held => log += held);
                registry.register(promise, "finalized");
                const ref = new WeakRef(promise);
                resolve = promise = null;
                "#,
            )
            .unwrap();
        context.collect_cycles();
        assert_eq!(context.pending_jobs(), 0);
        assert!(matches!(
            context.eval_ecmascript("ref.deref() instanceof Promise"),
            Ok(Value::Bool(true))
        ));
    });
    context.collect_cycles();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    assert!(matches!(
        context.eval_ecmascript("ref.deref() === undefined && log === 'finalized'"),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn captured_scope_does_not_make_its_own_weak_map_key_live() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            const ref = (() => {
                const key = { held: 42 };
                map.set(key, () => key.held);
                return new WeakRef(key);
            })();
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("ref.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn mapped_arguments_are_a_shared_owner_of_a_weak_map_key() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let alias;
            function register(key) {
                alias = arguments;
                map.set(key, { arguments, read: () => key.count });
                return new WeakRef(key);
            }
            const ref = register({ count: 5 });
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("ref.deref() === alias[0] && map.get(alias[0]).read() === 5"),
        Ok(Value::Bool(true))
    ));
    context.eval_ecmascript("alias = null;").unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("ref.deref()"),
        Ok(Value::Undefined)
    ));
}

#[test]
fn native_promise_resolvers_participate_in_ephemerons() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let resources = Promise.withResolvers();
            let retainedResolve = resources.resolve;
            const promiseRef = new WeakRef(resources.promise);
            map.set(resources.promise, resources.reject);
            resources = null;
            "#,
        )
        .unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("map.has(promiseRef.deref())"),
        Ok(Value::Bool(true))
    ));
    context.eval_ecmascript("retainedResolve = null;").unwrap();
    context.collect_cycles();
    assert!(matches!(
        context.eval_ecmascript("promiseRef.deref()"),
        Ok(Value::Undefined)
    ));
}
