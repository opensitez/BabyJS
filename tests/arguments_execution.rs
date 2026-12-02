use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn legacy_function_properties_read_current_frames_and_detached_arguments() {
    assert_script(
        r#"
        function inspect(first, second) {
            const snapshot = inspect.arguments;
            first += 1;
            snapshot[0] = 99;
            return [inspect.caller, snapshot, inspect.arguments, first];
        }
        function caller() { return eval("inspect(4, 5, 6)"); }
        function hidden() { "use strict"; return inspect(10); }
        function outer() { return hidden(); }
        function recurse(depth, label) {
            if (!depth) return [recurse.caller, recurse.arguments[1]];
            const inner = recurse(depth - 1, "inner");
            return [inner[0], inner[1], recurse.caller, recurse.arguments[1]];
        }
        const active = caller();
        const recursion = recurse(1, "outer");
        const arrow = () => {};
        const method = { f() {} }.f;
        const bound = inspect.bind(null);
        const throwsAccess = (functionValue, key) => {
            try { void functionValue[key]; }
            catch (error) { return error instanceof TypeError; }
            return false;
        };
        const oldCaller = Reflect.get(inspect, "caller");
        inspect.caller = caller;
        const ignored = Reflect.set(inspect, "arguments", ["override"]);
        Object.defineProperty(inspect, "caller", { value: 17, configurable: true });
        const override = inspect.caller;
        delete inspect.caller;
        active[0] === caller && active[1][0] === 99 && active[1] !== active[2] &&
            Object.prototype.toString.call(active[2]) === "[object Arguments]" &&
            active[2].callee === inspect && active[2].length === 3 &&
            active[2][0] === 5 && active[2][1] === 5 && active[2][2] === 6 && active[3] === 5 &&
            recursion[0] === recurse && recursion[1] === "inner" &&
            recursion[2] === null && recursion[3] === "outer" &&
            hidden()[0] === null && outer()[0] === null && oldCaller === null &&
            ignored && override === 17 &&
            inspect.caller === null && inspect.arguments === null &&
            throwsAccess(hidden, "caller") && throwsAccess(arrow, "arguments") &&
            throwsAccess(method, "caller") && throwsAccess(bound, "arguments");
        "#,
    );
}

#[test]
fn legacy_caller_uses_resumed_functions_instead_of_the_resuming_caller() {
    let mut context = Context::new();
    let result = context
        .eval_ecmascript(
            "
            function inspect() { return inspect.caller; }
            function* generator() { yield inspect(); }
            function resume() { return generator().next().value; }
            async function suspended() { await 0; return inspect(); }
            const synchronous = resume() === generator;
            suspended().then(caller => synchronous && caller === suspended);
            ",
        )
        .unwrap();
    let Value::Promise(result) = result else {
        panic!("expected Promise");
    };
    context.run_jobs(100).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
}

#[test]
fn strict_arguments_are_unmapped_and_use_the_shared_callee_thrower() {
    assert_script(
        r#"
        function check(a, b) {
            "use strict";
            const args = arguments;
            const length = Object.getOwnPropertyDescriptor(args, 'length');
            const item = Object.getOwnPropertyDescriptor(args, '0');
            const callee = Object.getOwnPropertyDescriptor(args, 'callee');
            a = 99;
            let throws = 0;
            try { args.callee; } catch (e) { throws++; }
            try { args.callee = 1; } catch (e) { throws++; }
            try { delete args.callee; } catch (e) { throws++; }
            args[0] = 12;
            return throws === 3 && a === 99 && b === undefined &&
                Object.getPrototypeOf(args) === Object.prototype &&
                Object.prototype.toString.call(args) === '[object Arguments]' &&
                Object.keys(args).join(',') === '0' &&
                length.value === 1 && length.writable && !length.enumerable && length.configurable &&
                item.value === 4 && item.writable && item.enumerable && item.configurable &&
                callee.get === callee.set && !callee.enumerable && !callee.configurable &&
                callee.get === Object.getOwnPropertyDescriptor(Function.prototype, 'caller').get &&
                !Object.isExtensible(callee.get) &&
                args[Symbol.iterator] === Array.prototype.values && [...args][0] === 12;
        }
        check(4);
        "#,
    );
}

#[test]
fn defaults_patterns_and_rest_use_unmapped_arguments() {
    assert_script(
        r#"
        function defaulted(a = arguments.length) {
            const args = arguments;
            let poisoned = false;
            try { args.callee; } catch (e) { poisoned = true; }
            a = 9;
            return args[0] === undefined && poisoned;
        }
        function destructured([a]) {
            a = 8;
            return arguments[0][0] === 1;
        }
        function rest(a, ...tail) {
            tail[0] = 10;
            arguments[0] = 20;
            return a === 1 && arguments[1] === 2;
        }
        function named(arguments) { return arguments; }
        function restNamed(...arguments) { return arguments[0]; }
        defaulted(undefined) && destructured([1]) && rest(1, 2) &&
            named(4) === 4 && restNamed(5) === 5;
        "#,
    );
}

#[test]
fn mapped_parameters_track_writes_and_outlive_the_original_call() {
    assert_script(
        r#"
        function build(a, b) {
            var a;
            const args = arguments;
            const arrow = () => arguments;
            const copy = Object.create(args);
            copy[0] = 100;
            args[1] = 20;
            a = 9;
            return {
                args, arrow,
                get first() { return a; },
                set first(value) { a = value; },
                good: args.callee === build && copy[0] === 100 && b === 20
            };
        }
        const value = build(1, 2);
        const old = value.args[0];
        value.args[0] = 30;
        const changed = value.first;
        value.first = 40;
        value.good && value.arrow() === value.args && old === 9 &&
            changed === 30 && value.args[0] === 40 &&
            Object.getOwnPropertyDescriptor(value.args, '0').value === 40;
        "#,
    );
}

#[test]
fn duplicates_map_only_the_last_formal_when_it_has_an_actual_argument() {
    assert_script(
        r#"
        function duplicates(a, a) {
            const args = arguments;
            a = 99;
            return [args[0], args[1], args.length];
        }
        const both = duplicates(1, 2);
        const one = duplicates(1);
        both[0] === 1 && both[1] === 99 && both[2] === 2 &&
            one[0] === 1 && one[1] === undefined && one[2] === 1;
        "#,
    );
}

#[test]
fn descriptor_updates_and_deletion_sever_parameter_aliases() {
    assert_script(
        r#"
        function sever(a, b, c, d) {
            const args = arguments;
            Object.defineProperty(args, '0', { value: 10 });
            const updated = a;
            Object.defineProperty(args, '0', { writable: false });
            a = 99;
            Object.defineProperty(args, '1', { get() { return 20; } });
            b = 88;
            Object.defineProperty(args, '2', { configurable: false });
            const kept = !delete args[2];
            c = 77;
            const deleted = delete args[3];
            args[3] = 60;
            d = 66;
            return updated === 10 && args[0] === 10 &&
                args[1] === 20 && kept && args[2] === 77 &&
                deleted && args[3] === 60;
        }
        sever(1, 2, 3, 4);
        "#,
    );
}

#[test]
fn mapped_arguments_self_cycles_are_reclaimed() {
    let mut context = Context::new();
    context
        .eval("function cycle(a) { a = arguments; } cycle(0);")
        .unwrap();
    assert_eq!(context.collect_cycles().reclaimed, 1);
}

#[test]
fn debugger_can_inspect_arguments_unreferenced_by_the_function() {
    use std::{cell::Cell, rc::Rc};

    use baby_js::DebugAction;

    let observed = Rc::new(Cell::new(false));
    let mut context = Context::new();
    let result = observed.clone();
    context.set_debugger(move |frame| {
        if let Some((_, Some(Value::Object(arguments)))) = frame
            .bindings
            .iter()
            .find(|(name, _)| &**name == "arguments")
        {
            result.set(matches!(arguments.get("0"), Some(Value::Number(42.0))));
        }
        DebugAction::Step
    });
    context
        .eval("function inspect(value) { return value; } inspect(42);")
        .unwrap();
    assert!(observed.get());
}
