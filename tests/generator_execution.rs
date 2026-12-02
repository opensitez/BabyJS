use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn switch_can_yield_in_its_discriminant_case_test_and_body() {
    assert_script(
        r#"
        function* choose() {
            let result = '';
            switch (yield 'discriminant') {
                case yield 'first test':
                    const local = yield 'first body';
                    result += local;
                default:
                    result += 'default';
                    break;
                case yield 'later test':
                    result += 'unexpected';
            }
            return result + ':' + typeof local;
        }
        const iterator = choose();
        const discriminant = iterator.next();
        const first = iterator.next(2);
        const body = iterator.next(2);
        const complete = iterator.next('matched:');
        discriminant.value === 'discriminant' && first.value === 'first test' &&
          body.value === 'first body' && complete.done && complete.value === 'matched:default:undefined';
        "#,
    );
}

#[test]
fn returning_during_a_yielded_iteration_binding_closes_both_iterators() {
    assert_script(
        r#"
        let log = '';
        const items = { [Symbol.iterator]() { return {
            next() { log += 'i'; return {done: false}; },
            return() { log += 'I'; return {}; }
        }; } };
        const outer = { [Symbol.iterator]() { return {
            next() { log += 'o'; return {done: false, value: items}; },
            return() { log += 'O'; return {}; }
        }; } };
        function* read() {
            try {
                for (const [value = yield 'default'] of outer) yield value;
            } finally {
                log += 'f';
            }
        }
        const iterator = read();
        const suspended = iterator.next();
        const before = log;
        const completed = iterator.return('stopped');
        suspended.value === 'default' && !suspended.done && before === 'oi' &&
            completed.value === 'stopped' && completed.done && log === 'oiIOf';
        "#,
    );
}

#[test]
fn returning_during_a_yielded_catch_binding_closes_the_iterator_before_finally() {
    assert_script(
        r#"
        let trace = '';
        const items = {
            [Symbol.iterator]() {
                return {
                    next() { trace += 'n'; return {done: false}; },
                    return() { trace += 'i'; return {}; }
                };
            }
        };
        function* read() {
            try {
                throw items;
            } catch ([value = yield 'default']) {
                trace += 'c';
                return value;
            } finally {
                trace += 'f';
                yield 'finally';
                trace += 'F';
            }
        }
        const resumed = read();
        const first = resumed.next();
        const cleanup = resumed.next(42);
        const result = resumed.next();
        const cancelled = read();
        const suspended = cancelled.next();
        const before = trace;
        const closing = cancelled.return('stopped');
        const completed = cancelled.next();
        first.value === 'default' && !first.done && cleanup.value === 'finally' &&
            !cleanup.done && result.value === 42 && result.done &&
            suspended.value === 'default' && !suspended.done && before === 'nicfFn' &&
            closing.value === 'finally' && !closing.done && completed.value === 'stopped' &&
            completed.done && trace === 'nicfFnifF';
        "#,
    );
}

#[test]
fn next_suspends_and_resumes_without_replaying_the_prefix() {
    assert_script(
        r#"
        let log = '';
        function* run(value) {
            log += 'a';
            const received = yield value;
            log += received;
            let empty;
            empty = yield;
            log += empty;
            return yield 'last';
        }
        const generator = run('first');
        const before = log;
        const one = generator.next('unused');
        const afterOne = log;
        const two = generator.next('b');
        const three = generator.next('c');
        const four = generator.next('return value');
        const completed = generator.next(999);
        before === '' && afterOne === 'a' && log === 'abc' &&
            one.value === 'first' && !one.done &&
            two.value === undefined && !two.done &&
            three.value === 'last' && !three.done &&
            four.value === 'return value' && four.done &&
            completed.value === undefined && completed.done;
        "#,
    );
}

#[test]
fn default_and_destructuring_parameters_run_when_the_generator_is_created() {
    assert_script(
        r#"
        let log = '';
        function defaultValue() { log += 'a'; return [42]; }
        function* run([value] = defaultValue()) {
            log += 'b';
            yield value;
            log += 'c';
        }
        const iterator = run();
        const prepared = log;
        const one = iterator.next();
        const paused = log;
        const done = iterator.next();
        const replacement = {};
        function* change(value = (change.prototype = replacement)) {}
        const changed = change();
        Object.getPrototypeOf(changed) === replacement && prepared === 'a' && paused === 'ab' && one.value === 42 && !one.done &&
            log === 'abc' && done.done;
        "#,
    );
}

#[test]
fn generator_instances_are_independent_and_satisfy_the_iterator_protocol() {
    assert_script(
        r#"
        function* range(first) {
            for (let i = 0; i < 2; i++) {
                yield first + i;
            }
        }
        const left = range(4), right = range(10);
        const first = left.next();
        const rest = [...left];
        let total = 0;
        for (const n of right) { total += n; }
        left[Symbol.iterator]() === left && Object.getPrototypeOf(left) === range.prototype &&
            first.value === 4 && rest.length === 1 && rest[0] === 5 && total === 21 &&
            left.next().done && right.next().done &&
            left.next.length === 1 && left.next.name === 'next';
        "#,
    );
}

#[test]
fn return_unwinds_finally_and_can_suspend_during_cleanup() {
    assert_script(
        r#"
        let log = '';
        function* run() {
            try {
                log += 'body';
                yield 1;
                log += 'unreachable';
            } finally {
                log += 'finally';
                yield 2;
                log += 'done';
            }
        }
        const generator = run();
        const start = generator.next();
        const cleanup = generator.return(42);
        const before = log;
        const after = generator.next();
        const returned = generator.return(99);
        const unopened = run().return(100);
        start.value === 1 && !start.done && cleanup.value === 2 && !cleanup.done &&
            before === 'bodyfinally' && log === 'bodyfinallydone' && after.done &&
            after.value === 42 && returned.done && returned.value === 99 &&
            unopened.done && unopened.value === 100;
        "#,
    );
}

#[test]
fn throw_is_delivered_to_the_suspended_body() {
    assert_script(
        r#"
        function* run() {
            try { yield 1; }
            catch (error) { yield error; }
            return 'complete';
        }
        const generator = run();
        generator.next();
        const caught = generator.throw('caught');
        const completed = generator.next();
        let escaped = '';
        try { generator.throw('finished'); } catch (error) { escaped += error; }
        try { run().throw('unopened'); } catch (error) { escaped += error; }
        caught.value === 'caught' && !caught.done && completed.value === 'complete' &&
            completed.done && escaped === 'finishedunopened';
        "#,
    );
}

#[test]
fn generator_methods_check_receiver_and_reentrancy() {
    assert_script(
        r#"
        let iterator;
        function* run() {
            let error;
            try { iterator.next(); } catch (reason) { error = reason; }
            yield error instanceof TypeError;
        }
        iterator = run();
        const result = iterator.next();
        let brand = false;
        try { iterator.next.call({}); } catch (error) {
            brand = error instanceof TypeError;
        }
        result.value === true && brand && iterator.next().done;
        "#,
    );
}

#[test]
fn yield_star_forwards_values_and_preserves_iterator_result_identity() {
    assert_script(
        r#"
        let log = '';
        const pending = {
            get done() { log += 'd'; return false; },
            get value() { throw 'premature value read'; }
        };
        const delegate = {
            [Symbol.iterator]() {
                log += 'i';
                const iterator = {
                    get next() {
                        log += 'n';
                        let first = true;
                        return function(value) {
                            log += this === iterator ? 'c' : '?';
                            if (first) {
                                first = false;
                                log += arguments.length === 1 && value === undefined ? 'u' : '?';
                                return pending;
                            }
                            log += value;
                            return { done: true, value: 99 };
                        };
                    }
                };
                return iterator;
            }
        };
        function* run() {
            const result = yield* delegate;
            return result + 1;
        }
        const iterator = run();
        const first = iterator.next('ignored');
        const before = log;
        const last = iterator.next('sent');
        first === pending && before === 'incud' && log === 'incudcsent' &&
            last.done && last.value === 100;
        "#,
    );
}

#[test]
fn yield_star_forwards_return_and_throw_and_honors_done() {
    assert_script(
        r#"
        let log = '';
        const interim = { done: false, value: 5 };
        const delegate = {
            [Symbol.iterator]() {
                const iterator = {
                    next() { return { done: false, value: 1 }; },
                    return(value) {
                        log += this === iterator ? 'r' + value : '?';
                        return value === 2 ? interim : { done: true, value: value + 1 };
                    },
                    throw(value) {
                        log += this === iterator ? 't' + value : '?';
                        return { done: true, value: value + 2 };
                    }
                };
                return iterator;
            }
        };
        function* run() {
            const answer = yield* delegate;
            return answer + 100;
        }
        const one = run(), two = run();
        one.next();
        two.next();
        const unclosed = one.return(2);
        const fromThrow = one.throw(3);
        const fromReturn = two.return(4);
        unclosed === interim && fromThrow.done && fromThrow.value === 105 &&
            fromReturn.done && fromReturn.value === 5 && log === 'r2t3r4';
        "#,
    );
}

#[test]
fn yield_star_closes_a_delegate_when_throw_is_unavailable() {
    assert_script(
        r#"
        let log = '';
        function delegate(closeThrows) {
            return {
                [Symbol.iterator]() {
                    return {
                        next() { return { done: false, value: 1 }; },
                        throw: null,
                        return() {
                            log += arguments.length === 0 ? 'r' : '?';
                            if (closeThrows) throw 'close';
                            return {};
                        }
                    };
                }
            };
        }
        function* run(value) {
            try { yield* value; }
            catch (reason) {
                yield reason instanceof TypeError ? 'missing throw' : reason;
            }
        }
        const one = run(delegate(false)), two = run(delegate(true));
        one.next();
        two.next();
        const missing = one.throw('ignored');
        const failedClose = two.throw('ignored');
        missing.value === 'missing throw' && failedClose.value === 'close' && log === 'rr' &&
            one.next().done && two.next().done;
        "#,
    );
}

#[test]
fn yield_star_handles_arrays_and_immediately_completed_delegates() {
    assert_script(
        r#"
        function* run() {
            const empty = yield* [];
            const rest = yield* [4, 5];
            if (empty !== undefined) throw 'empty';
            return rest;
        }
        const values = [...run()];
        values.length === 2 && values[0] === 4 && values[1] === 5;
        "#,
    );
}
