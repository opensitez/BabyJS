use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn strict_returns_trampoline_through_selected_expression_branches() {
    check(
        r#"
        'use strict';
        let counts = 0;
        function direct(n) {
            if (n === 0) return this.total;
            return this.direct(n - 1);
        }
        function conditional(n) {
            return n === 0 ? 42 : (counts++, null ?? (false || (true && direct.call(obj, n - 1))));
        }
        const obj = { total: 42, direct };
        function alternate(n) { return n <= 0 ? 42 : step(n - 1); }
        function step(n) { return (counts++, true && (false || (null ?? alternate(n)))); }
        const first = conditional(1000);
        first === 42 && alternate(1000) === 42 && counts === 1001;
        "#,
    );
}

#[test]
fn tail_call_captures_member_receiver_and_getter_before_arguments() {
    check(
        r#"
        'use strict';
        let log = '';
        function arg() { log += 'a'; return 2; }
        const obj = {
            value: 40,
            get dot() { log += 'd'; return function(n) { return this.value + n; }; },
            get computed() { log += 'c'; return this.dot; }
        };
        const key = { [Symbol.toPrimitive]() { log += 'k'; return 'computed'; } };
        function dot() { return obj.dot(arg()); }
        function computed() { return obj[key](arg()); }
        function invalid() { return obj.value(arg()); }
        const a = dot();
        const b = computed();
        let rejected = false;
        try { invalid(); } catch (error) { rejected = error instanceof TypeError; }
        a === 42 && b === 42 && rejected && log === 'dakcdaa';
        "#,
    );
}

#[test]
fn tail_call_resolves_super_private_bound_and_shadowed_eval_targets() {
    check(
        r#"
        let f;
        const objectEnv = { value: 42 };
        with (objectEnv) {
            f = function (n) {
                'use strict';
                return n === 0 ? this.value : (eval)(n - 1);
            };
        }
        objectEnv.eval = f;
        class Base {
            get recurse() { return this.reenter; }
        }
        class Derived extends Base {
            #step(n) { return n === 0 ? this.value : this.reenter(n - 1); }
            reenter(n) { return this.#step(n); }
            run(n) { return super.recurse(n); }
            value = 42;
        }
        function bound(n) {
            'use strict';
            return n === 0 ? this.value : next(n - 1);
        }
        const next = bound.bind(objectEnv);
        objectEnv.eval(1000) === 42 && new Derived().run(1000) === 42 && next(1000) === 42;
        "#,
    );
}

#[test]
fn direct_eval_and_protected_returns_keep_the_active_environment() {
    check(
        r#"
        'use strict';
        let log = '';
        function withEval(value) { return (eval)('value', (log += 'e')); }
        function fail() { log += 't'; throw 42; }
        function protectedCall() {
            try { return fail(); }
            catch (error) { log += 'c'; return error; }
            finally { log += 'f'; }
        }
        function withDispose() {
            using resource = { [Symbol.dispose]() { log += 'd'; } };
            return protectedCall();
        }
        withEval(42) === 42 && withDispose() === 42 && log === 'etcfd';
        "#,
    );
}

#[test]
fn optional_tail_calls_preserve_receiver_and_short_circuit_across_prefix_steps() {
    check(
        r#"
        'use strict';
        let calls = 0;
        function arg() { calls++; return 42; }
        function transitive(n) {
            return n ? this?.items[0]?.step(n - 1) : this.value;
        }
        const obj = { value: 42, step: transitive };
        obj.items = [obj];
        function prefix(base) { return base?.x.m(arg()); }
        function terminal(base) { return base.x?.(arg()); }
        function grouped(base) { return (base?.x)(arg()); }
        let typeErrors = 0;
        const passed = obj.step(1000) === 42 && prefix(null) === undefined &&
            terminal({}) === undefined && calls === 0;
        try { prefix({ x: {} }); } catch (err) { if (err instanceof TypeError) typeErrors++; }
        try { grouped(null); } catch (err) { if (err instanceof TypeError) typeErrors++; }
        passed && typeErrors === 2 && calls === 2;
        "#,
    );
}

#[test]
fn optional_tail_eval_is_indirect_and_prior_calls_are_not_tail_calls() {
    check(
        r#"
        'use strict';
        const outer = 41;
        function run() {
            const outer = 42;
            return eval?.('outer');
        }
        let args = 0;
        const obj = {
            get value() { args++; return 7; },
            next() { return this; },
            get call() { args++; return value => value + 1; }
        };
        function member() { return obj?.next().value; }
        function finalCall() { return obj?.next().call(args); }
        function strictStep(n) { return n === 0 ? 41 : strictStep?.(n - 1); }
        strictStep(1000) === 41 && run() === 41 && member() === 7 &&
            finalCall() === 3 && args === 2;
        "#,
    );
}
