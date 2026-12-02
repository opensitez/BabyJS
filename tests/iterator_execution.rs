use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn iterator_symbol_and_builtin_methods_have_stable_identity() {
    assert_script(
        r#"
        const key = Symbol.iterator;
        const descriptor = Object.getOwnPropertyDescriptor(Symbol, 'iterator');
        const array = ['first'];
        const iter = array[key]();
        array.push('second');
        const one = iter.next(), two = iter.next(), end = iter.next();
        array.push('unreachable');
        const text = 'A🦊'[key](), a = text.next(), fox = text.next();
        typeof key === 'symbol' && key === Symbol.iterator &&
          Symbol.keyFor(key) === undefined &&
          !descriptor.writable && !descriptor.enumerable && !descriptor.configurable &&
          Array.prototype.values === Array.prototype[key] &&
          iter[key]() === iter && text[key]() === text &&
          !one.done && one.value === 'first' && !two.done && two.value === 'second' &&
          end.done && end.value === undefined && iter.next().done &&
          a.value === 'A' && fox.value === '🦊' && text.next().done &&
          Object.getPrototypeOf(Object.getPrototypeOf(iter)) ===
            Object.getPrototypeOf(Object.getPrototypeOf(text));
        "#,
    );
}

#[test]
fn custom_iterator_drives_for_of_spread_and_destructuring() {
    assert_script(
        r#"
        const key = Symbol.iterator;
        let log = '';
        const iterable = {
          [key]() {
            log += this === iterable ? 'i' : '?';
            let pos = 0;
            const record = {
              get next() {
                log += 'n';
                return function() {
                  log += this === record ? 's' : '?';
                  pos++;
                  return { done: pos > 2, value: pos * 10 };
                };
              },
              return() { log += 'r'; return {}; }
            };
            return record;
          }
        };
        let total = 0;
        for (const i of iterable) { total += i; }
        const spread = [...iterable];
        function add(a, b) { return a + b; }
        const [first] = iterable;
        let one, two;
        [one, two] = iterable;
        const summed = add(...iterable);
        total === 30 && spread[0] === 10 && spread[1] === 20 &&
          first === 10 && one === 10 && two === 20 && summed === 30 &&
          log === 'insssinsssinsrinssrinsss';
        "#,
    );
}

#[test]
fn iterator_close_preserves_thrown_value_but_errors_can_override_break() {
    assert_script(
        r#"
        let closed = 0;
        const iterable = {
          [Symbol.iterator]() {
            return {
              next() { return { value: 1, done: false }; },
              return() { closed++; throw 'close'; }
            };
          }
        };
        let caught = '';
        try { for (const i of iterable) { break; } }
        catch (e) { caught += e; }
        try { for (const i of iterable) { throw 'body'; } }
        catch (e) { caught += e; }
        const noClose = {
          [Symbol.iterator]() {
            return {
              next() { throw 'step'; },
              return() { closed += 100; return {}; }
            };
          }
        };
        try { for (const i of noClose) {} } catch (e) { caught += e; }
        caught === 'closebodystep' && closed === 2;
        "#,
    );
}

#[test]
fn array_iterators_observe_overridden_methods() {
    assert_script(
        r#"
        const items = [1, 2, 3];
        items[Symbol.iterator] = function() {
          const n = this.length;
          let sent = false;
          return { next() { if (sent) return { done: true }; sent = true; return { value: n }; } };
        };
        const copied = [...items];
        const iterPrototype = Object.getPrototypeOf([][Symbol.iterator]());
        const original = iterPrototype.next;
        iterPrototype.next = function() {
          const step = original.call(this);
          return step.done ? step : { value: step.value * 2, done: false };
        };
        const doubled = [...[5, 6]];
        copied.length === 1 && copied[0] === 3 && doubled[0] === 10 && doubled[1] === 12;
        "#,
    );
}

#[test]
fn synchronous_iterator_closes_inside_a_suspending_async_function() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let closed = false, finished = false;
        const source = {
          [Symbol.iterator]() {
            return {
              next() { return { value: 7 }; },
              return() { closed = true; return {}; }
            };
          }
        };
        async function consume() {
          for (const value of source) {
            await 0;
            break;
          }
        }
        consume().then(() => { finished = closed; });
        "#,
        )
        .unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(context.eval("finished"), Ok(Value::Bool(true))));
}

#[test]
fn builtin_iterators_trace_their_own_array_reference() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        function createCycle() {
          const array = [];
          array.push(array.values());
        }
        createCycle();
        "#,
        )
        .unwrap();
    assert_eq!(context.collect_cycles().reclaimed, 2);
}
