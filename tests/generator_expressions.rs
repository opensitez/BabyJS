use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn nested_yields_preserve_array_prefixes_holes_and_template_conversions() {
    assert_script(
        r#"
        let log = '';
        function first() { log += 'a'; return 1; }
        function second() { log += 'b'; return 2; }
        function last() { log += 'd'; return 4; }
        const text = { [Symbol.toPrimitive](hint) { log += hint; return 'c'; } };
        function* run() {
            const array = [first(), , yield second(), ...[last()]];
            const suffix = `<${yield 'template'}>${yield yield 'nested'}`;
            return [array, suffix];
        }
        const iterator = run();
        const one = iterator.next();
        const oneLog = log;
        const two = iterator.next(3);
        const twoLog = log;
        const three = iterator.next(text);
        const threeLog = log;
        const four = iterator.next('middle');
        const five = iterator.next('end');
        const values = five.value[0];
        one.value === 2 && oneLog === 'ab' && two.value === 'template' &&
            twoLog === 'abd' && three.value === 'nested' && threeLog === 'abdstring' &&
            four.value === 'middle' && five.done && five.value[1] === '<c>end' &&
            values.length === 4 && values[0] === 1 && !(1 in values) &&
            values[2] === 3 && values[3] === 4;
        "#,
    );
}

#[test]
fn nested_assignment_keeps_the_receiver_and_delays_plain_key_coercion() {
    assert_script(
        r#"
        let log = '', stored;
        const original = {
            get property() { log += 'g'; return stored; },
            set property(value) { log += 's'; stored = value; }
        };
        let current = original;
        const key = { [Symbol.toPrimitive]() { log += 'k'; return 'property'; } };
        function receiver() { log += 'r'; return current; }
        function* plain() { receiver()[yield 'key'] = yield 'value'; }
        function* add() { receiver()[yield 'key'] += yield 'operand'; }
        const one = plain();
        one.next();
        one.next(key);
        const before = log;
        current = {};
        one.next(6);
        const after = log;
        current = original;
        const two = add();
        two.next();
        two.next(key);
        const read = log;
        current = {};
        two.next(7);
        before === 'r' && after === 'rks' && read === 'rksrkg' &&
            log === 'rksrkgs' && stored === 13 && !Object.hasOwn(current, key);
        "#,
    );
}

#[test]
fn calls_capture_the_method_and_receiver_before_yielding_an_argument() {
    assert_script(
        r#"
        let log = '';
        const receiver = {
            get method() {
                log += 'g';
                return function(first, second, third) {
                    log += this === receiver ? 'c' : '?';
                    return first + second + third;
                };
            }
        };
        function before() { log += 'a'; return 1; }
        function after() { log += 'z'; return 3; }
        function* run() {
            return receiver.method(before(), yield 'argument', ...[after()]);
        }
        const iterator = run();
        const first = iterator.next();
        const previous = log;
        Object.defineProperty(receiver, 'method', { value() { throw 'replacement'; } });
        const last = iterator.next(2);
        first.value === 'argument' && previous === 'ga' &&
            last.done && last.value === 6 && log === 'gazc';
        "#,
    );
}

#[test]
fn nested_yields_observe_short_circuiting_and_discard_pending_work_on_throw_and_return() {
    assert_script(
        r#"
        let log = '';
        function skipped() { log += 'bad'; return 99; }
        function* run() {
            try {
                const a = false && (yield skipped());
                const b = (yield 'condition') ? (yield 'then') : (yield 'else');
                const c = (yield 'number') + skipped();
                return [a, b, c];
            } catch (reason) {
                log += reason;
                return 'caught';
            } finally {
                log += 'f';
            }
        }
        const one = run(), two = run();
        const first = one.next();
        const branch = one.next(false);
        const number = one.next(7);
        const caught = one.throw('error');
        two.next();
        const returned = two.return('extra');
        first.value === 'condition' && branch.value === 'else' && number.value === 'number' &&
            caught.done && caught.value === 'caught' && returned.done && returned.value === 'extra' &&
            log === 'errorff';
        "#,
    );
}

#[test]
fn delegated_steps_resume_nested_expression_work() {
    assert_script(
        r#"
        function* inside() { yield 3; return 4; }
        function* run() {
            const result = (yield* []) || ((yield* inside()) + (yield 5));
            return result;
        }
        const generator = run();
        const one = generator.next();
        const two = generator.next();
        const three = generator.next(6);
        one.value === 3 && !one.done && two.value === 5 && !two.done &&
            three.done && three.value === 10;
        "#,
    );
}

#[test]
fn optional_chain_keeps_the_receiver_and_skips_unneeded_yields() {
    assert_script(
        r#"
        const object = { method(value) { return this === object ? value : -1; } };
        function* run() {
            const skipped = null?.[yield 'skipped key'](yield 'skipped call');
            const actual = object?.[yield 'key']?.(yield 'argument');
            return [skipped, actual];
        }
        const iterator = run();
        const key = iterator.next();
        const argument = iterator.next('method');
        const result = iterator.next(12);
        key.value === 'key' && argument.value === 'argument' &&
            result.done && result.value[0] === undefined && result.value[1] === 12;
        "#,
    );
}

#[test]
fn object_literals_resume_computed_keys_and_spread_in_source_order() {
    assert_script(
        r#"
        let log = '';
        const key = Symbol('key');
        const coercion = { [Symbol.toPrimitive](hint) { log += hint; return key; } };
        const source = {
            get first() { log += 'spread'; return 1; },
            overwrite: 'source'
        };
        function* run() {
            return {
                begin: (() => { log += 'begin'; return 0; })(),
                [yield 'key']: yield 'value',
                ...yield 'spread',
                overwrite: 'literal'
            };
        }
        const iterator = run();
        const first = iterator.next();
        const second = iterator.next(coercion);
        const third = iterator.next(42);
        const before = log;
        const done = iterator.next(source);
        first.value === 'key' && second.value === 'value' && third.value === 'spread' &&
            before === 'beginstring' && log === 'beginstringspread' && done.done &&
            done.value[key] === 42 && done.value.first === 1 && done.value.overwrite === 'literal';
        "#,
    );
}

#[test]
fn suspended_object_literals_keep_method_home_accessors_and_prototype() {
    assert_script(
        r#"
        const proto = { answer: 41 };
        const key = Symbol('accessor');
        function* run() {
            return {
                __proto__: yield 'prototype',
                method() { return super.answer + this.offset; },
                get [yield 'accessor']() { return super.answer; },
                ['__proto__']: 'own',
                offset: 1
            };
        }
        const iterator = run();
        iterator.next();
        const accessor = iterator.next(proto);
        const done = iterator.next(key);
        accessor.value === 'accessor' && done.done && Object.getPrototypeOf(done.value) === proto &&
            done.value['__proto__'] === 'own' && done.value.method() === 42 &&
            done.value[key] === 41 && done.value.method.name === 'method';
        "#,
    );
}
