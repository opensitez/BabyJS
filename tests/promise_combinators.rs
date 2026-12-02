use baby_js::{Context, Value};

fn run(source: &str) -> Context {
    let mut context = Context::new();
    context.eval_ecmascript(source).unwrap();
    context.run_jobs(1000).unwrap();
    context
}

#[test]
fn promise_combinators_preserve_iteration_order_and_settlement_semantics() {
    let context = run(r#"
        let all, settled, any, race, empty;
        let resolveFirst;
        const first = new Promise(resolve => { resolveFirst = resolve; });
        Promise.all([first, 2]).then(values => { all = values.join(); });
        Promise.allSettled([first, Promise.reject("r")]).then(values => {
          settled = values[0].status === "fulfilled" && values[0].value === 1 &&
            values[1].status === "rejected" && values[1].reason === "r";
        });
        Promise.any([Promise.reject("a"), Promise.reject("b")]).catch(error => {
          any = error instanceof AggregateError && error.errors.join() === "a,b";
        });
        Promise.race([first, 2]).then(value => { race = value; });
        Promise.all([]).then(values => { empty = values.length; });
        Promise.resolve().then(() => resolveFirst(1));
        "#);
    assert!(matches!(context.get_global("all"), Some(Value::String(s)) if s.as_ref() == "1,2"));
    assert!(matches!(
        context.get_global("settled"),
        Some(Value::Bool(true))
    ));
    assert!(matches!(context.get_global("any"), Some(Value::Bool(true))));
    assert!(matches!(
        context.get_global("race"),
        Some(Value::Number(2.0))
    ));
    assert!(matches!(
        context.get_global("empty"),
        Some(Value::Number(0.0))
    ));
}

#[test]
fn all_reads_resolve_before_the_iterator_and_closes_on_a_then_getter_error() {
    let context = run(r#"
        let log = "", error;
        class Derived extends Promise {
          static get resolve() {
            log += "r";
            return function(value) {
              log += this === Derived ? "v" : "!";
              return value;
            };
          }
        }
        const iterable = {
          [Symbol.iterator]() {
            log += "i";
            return {
              next() { log += "n"; return {
                value: { get then() { log += "t"; throw "then"; } }
              }; },
              return() { log += "c"; throw "close"; }
            };
          }
        };
        const result = Derived.all(iterable);
        result.then(undefined, reason => { error = reason; });
        let correctClass = result instanceof Derived;
        "#);
    assert!(matches!(
        context.get_global("correctClass"),
        Some(Value::Bool(true))
    ));
    assert!(matches!(context.get_global("error"), Some(Value::String(s)) if s.as_ref() == "then"));
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "rinvtc"));
}

#[test]
fn all_settled_guards_each_pair_of_callbacks_and_waits_for_iteration_to_end() {
    let context = run(r#"
        let result, synchronous = false;
        function Fake(executor) {
          executor(value => { result = value; }, () => { throw "unexpected"; });
        }
        Fake.resolve = value => value;
        const input = [
          { then(ok, fail) {
            ok("first");
            fail("ignored");
            synchronous = result === undefined &&
              Object.getPrototypeOf(ok) === Function.prototype && ok !== fail;
            ok.mark = 1;
            synchronous = synchronous && ok.mark === 1 && fail.mark === undefined;
          } },
          { then(ok, fail) { fail("second"); ok("ignored"); } }
        ];
        const promise = Promise.allSettled.call(Fake, input);
        const correct = promise instanceof Fake && synchronous &&
          result[0].status === "fulfilled" && result[0].value === "first" &&
          result[1].status === "rejected" && result[1].reason === "second";
        "#);
    assert!(matches!(
        context.get_global("correct"),
        Some(Value::Bool(true))
    ));
}
