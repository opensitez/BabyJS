use baby_js::{Context, EvalError, Value};

fn check(source: &str) {
    assert!(
        matches!(Context::new().eval(source), Ok(Value::Bool(true))),
        "{source}"
    );
}

#[test]
fn call_stack_exhaustion_is_catchable_and_recovers_after_unwinding() {
    // Debug Rust frames need more stack than the default test worker provides.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let mut context = Context::new();
            context.set_global("evalScript", context.host_eval_script_function());
            let result = context
                .eval_ecmascript(
                    r#"
                    function recurse() { recurse(); }
                    function directEval() { eval("directEval()"); }
                    function hostEval() { evalScript("hostEval()"); }
                    function* generator() { yield generator().next().value; }
                    class Constructor { constructor() { new Constructor(); } }
                    function atDepth(n) { return n === 1 ? 42 : atDepth(n - 1); }
                    function isOverflow(error) {
                        return error.constructor === RangeError &&
                            error.message === "Maximum call stack size exceeded";
                    }
                    function catches(operation) {
                        try { operation(); } catch (error) { return isOverflow(error); }
                        return false;
                    }
                    const maximumDepth = atDepth(128) === 42;
                    maximumDepth && catches(recurse) && catches(directEval) &&
                        catches(hostEval) && catches(() => generator().next()) &&
                        catches(() => new Constructor()) && atDepth(128) === 42;
                    "#,
                )
                .unwrap();
            assert!(matches!(result, Value::Bool(true)));
            let Err(EvalError::Exception(error)) = context.eval_ecmascript("recurse()") else {
                panic!("an uncaught call-stack limit must reach the host as a JS exception");
            };
            assert_eq!(
                error.to_string(),
                "RangeError: Maximum call stack size exceeded"
            );

            context.set_global(
                "pumpJob",
                context.host_function("pumpJob", 0, |context, _, _| {
                    assert_eq!(context.run_jobs(1).unwrap(), 1);
                    Ok(Value::Undefined)
                }),
            );
            let result = context
                .eval_ecmascript(
                    r#"
                    async function immediate() { return immediate(); }
                    async function resumed() { await 0; recurse(); }
                    async function resumeAtLimit() { await 0; return false; }
                    async function* asyncGenerator() { yield await asyncGenerator().next(); }
                    function runAtLimit(depth) {
                        if (depth === 1) return pumpJob();
                        return runAtLimit(depth - 1);
                    }
                    const reentrant = resumeAtLimit();
                    runAtLimit(128);
                    Promise.all([
                        immediate().catch(isOverflow),
                        resumed().catch(isOverflow),
                        asyncGenerator().next().catch(isOverflow),
                        reentrant.catch(isOverflow),
                    ]).then(values => values.every(Boolean) && atDepth(2) === 42);
                    "#,
                )
                .unwrap();
            let Value::Promise(result) = result else {
                panic!("expected a Promise");
            };
            context.run_jobs(5000).unwrap();
            assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
            assert_eq!(context.pending_jobs(), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn native_error_constructors_have_their_own_prototypes_and_message_descriptors() {
    check(
        r#"
        const error = TypeError('broken');
        const empty = new URIError(undefined);
        const message = Object.getOwnPropertyDescriptor(error, 'message');
        error instanceof TypeError && error instanceof Error &&
          !(error instanceof RangeError) &&
          Object.getPrototypeOf(TypeError) === Error &&
          Object.getPrototypeOf(TypeError.prototype) === Error.prototype &&
          Object.getPrototypeOf(error) === TypeError.prototype &&
          Object.prototype.toString.call(error) === '[object Error]' &&
          Object.prototype.toString.call(TypeError.prototype) === '[object Object]' &&
          message.writable && !message.enumerable && message.configurable &&
          !Object.hasOwn(empty, 'message') && String(error) === 'TypeError: broken' &&
          String(empty) === 'URIError'
    "#,
    );
}

#[test]
fn error_cause_and_aggregate_errors_observe_getters_and_iteration_in_order() {
    check(
        r#"
        let log = '';
        const options = Object.create({ get cause() { log += 'c'; return undefined; } });
        const iterable = { [Symbol.iterator]() {
          log += 'i';
          return [1, 2][Symbol.iterator]();
        }};
        const aggregate = new AggregateError(iterable, {
          toString() { log += 'm'; return 'combined'; }
        }, options);
        const errors = Object.getOwnPropertyDescriptor(aggregate, 'errors');
        log === 'mci' && aggregate instanceof AggregateError && aggregate instanceof Error &&
          Object.hasOwn(aggregate, 'cause') && aggregate.cause === undefined &&
          errors.writable && !errors.enumerable && errors.configurable &&
          errors.value.join(',') === '1,2' && aggregate.toString() === 'AggregateError: combined'
    "#,
    );
}

#[test]
fn error_stack_captures_active_frames_before_they_unwind() {
    check(
        r#"
        function inner() { return new Error('saved'); }
        function outer() { const error = inner(); return error; }
        function nativeFailure() { null.property; }
        const saved = outer();
        let thrown;
        try { nativeFailure(); } catch (error) { thrown = error; }
        const stack = saved.stack;
        const stackGetter = Object.getOwnPropertyDescriptor(Error.prototype, 'stack').get;
        stack.startsWith('Error: saved') &&
          stack.indexOf('at inner') < stack.indexOf('at outer') &&
          stack.includes('at inner') && stack.includes('at outer') &&
          !Object.hasOwn(saved, 'stack') && saved.stack === stack &&
          stackGetter.call(new Proxy(saved, {})) === undefined &&
          thrown.stack.startsWith('TypeError:') && thrown.stack.includes('at nativeFailure')
        "#,
    );
}

#[test]
fn subclasses_preserve_the_brand_and_error_to_string_is_generic() {
    check(
        r#"
        class Problem extends RangeError {
          name = 'Problem';
        }
        const problem = new Problem('range', {cause: 42});
        problem instanceof Problem && problem instanceof RangeError && problem instanceof Error &&
          problem.cause === 42 && Object.prototype.toString.call(problem) === '[object Error]' &&
          Error.prototype.toString.call({name: '', message: 'plain'}) === 'plain' &&
          problem.toString() === 'Problem: range'
    "#,
    );
    assert!(matches!(
        Context::new().eval("Error.prototype.toString.call('no')"),
        Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError")
    ));
}

#[test]
fn restricted_accessors_keep_their_realm_when_called_across_realms() {
    let mut context = Context::new();
    let Ok(realm) = context.create_host_realm() else {
        panic!("expected a host realm");
    };
    context.define_host_global("foreignRealm", realm);
    let result = context.eval(
        r#"
        const other = foreignRealm.global;
        const localArgs = (function () { 'use strict'; return arguments; })();
        const foreignArgs = new other.Function('"use strict"; return arguments;')();
        const local = Object.getOwnPropertyDescriptor(localArgs, 'callee').get;
        const foreign = Object.getOwnPropertyDescriptor(foreignArgs, 'callee').get;
        const callInOther = new other.Function('accessor', 'try { accessor(); } catch (error) { return error; }');
        let foreignError;
        try { foreign(); } catch (error) { foreignError = error; }
        const localError = callInOther(local);
        const weak = new WeakMap([[local, 1], [foreign, 2]]);
        local !== foreign &&
          local === Object.getOwnPropertyDescriptor(Function.prototype, 'caller').get &&
          foreign === Object.getOwnPropertyDescriptor(other.Function.prototype, 'caller').set &&
          Object.getPrototypeOf(foreign) === other.Function.prototype &&
          Object.isFrozen(foreign) && weak.get(local) === 1 && weak.get(foreign) === 2 &&
          Object.getPrototypeOf(localError) === TypeError.prototype &&
          Object.getPrototypeOf(foreignError) === other.TypeError.prototype
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn error_brand_survives_prototype_replacement_and_excludes_impostors() {
    check(
        r#"
        const issue = new TypeError('problem');
        const edited = Object.setPrototypeOf(issue, null);
        const fake = Object.create(Error.prototype);
        const suppressed = SuppressedError(issue, fake, 'second');
        Error.isError(edited) && !Error.isError(fake) && !Error.isError(Symbol()) &&
          Error.isError(suppressed) && suppressed instanceof Error &&
          suppressed.error === issue && suppressed.suppressed === fake &&
          Object.getOwnPropertyNames(suppressed).join(',') === 'message,error,suppressed' &&
          Object.keys(suppressed).length === 0 && SuppressedError.length === 3
    "#,
    );
}

#[test]
fn runtime_errors_use_intrinsic_prototypes_and_preserve_user_thrown_values() {
    check(
        r#"
        const typePrototype = TypeError.prototype;
        const Type = TypeError;
        const failure = {};
        TypeError = function replacement() { throw failure; };
        let type, reference, range, syntax, string;
        try { null.x; } catch (error) { type = error; }
        try { missing; } catch (error) { reference = error; }
        try { new Array(-1); } catch (error) { range = error; }
        try { BigInt('1.5'); } catch (error) { syntax = error; }
        try { throw 'TypeError: from the script'; } catch (error) { string = error; }
        Object.getPrototypeOf(type) === typePrototype && type.constructor === Type &&
          Error.isError(type) && type.message === 'cannot read x' &&
          reference instanceof ReferenceError && range instanceof RangeError &&
          syntax instanceof SyntaxError && string === 'TypeError: from the script'
        "#,
    );
}

#[test]
fn rejected_promises_carry_runtime_errors() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let rejected = false;
        async function run() { return missing; }
        run().catch(error => {
          rejected = error instanceof ReferenceError &&
            Object.getPrototypeOf(error) === ReferenceError.prototype;
        });
        "#,
        )
        .unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(
        context.get_global("rejected"),
        Some(Value::Bool(true))
    ));
}
