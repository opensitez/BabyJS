use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn using_caches_the_method_and_disposes_at_function_exit_in_reverse_order() {
    check(
        r#"
        let log = "";
        let second = {
          get [Symbol.dispose]() {
            log += "g";
            return function() { log += this === second ? "2" : "!"; };
          }
        };
        function run() {
          using first = { [Symbol.dispose]() { log += "1"; } }, resource = second;
          Object.defineProperty(second, Symbol.dispose, {value() { log += "wrong"; }});
          using none = null, empty = undefined;
          return log;
        }
        run() === "g" && log === "g21" &&
          Object.getOwnPropertyDescriptor(Symbol, "dispose").writable === false
        "#,
    );
}

#[test]
fn using_preserves_the_original_throw_and_nests_multiple_disposal_failures() {
    check(
        r#"
        let body = {}, last = {}, first = {}, caught;
        try {
          using a = { [Symbol.dispose]() { throw first; } };
          using b = { [Symbol.dispose]() { throw last; } };
          throw body;
        } catch (error) { caught = error; }
        let sent;
        try { using a = { [Symbol.dispose]() { throw last; } }; }
        catch (error) { sent = error; }
        let property = Object.getOwnPropertyDescriptor(caught, "suppressed");
        caught instanceof SuppressedError && caught.error === first &&
          caught.suppressed instanceof SuppressedError &&
          caught.suppressed.error === last && caught.suppressed.suppressed === body &&
          !property.enumerable && property.writable && property.configurable && sent === last
        "#,
    );
}

#[test]
fn using_disposes_earlier_resources_when_validation_or_evaluation_throws() {
    check(
        r#"
        let log = "", result = "";
        for (let wrong of [1, {}, {[Symbol.dispose]: null}, {[Symbol.dispose]: 5}]) {
          try {
            using first = { [Symbol.dispose]() { log += "d"; } }, invalid = wrong;
          } catch (error) { result += error instanceof TypeError ? "t" : "!"; }
        }
        try {
          using first = { [Symbol.dispose]() { log += "d"; } }, invalid = {
            get [Symbol.dispose]() { throw "get"; }
          };
        } catch (error) { result += error; }
        log === "ddddd" && result === "ttttget"
        "#,
    );
}

#[test]
fn loop_resources_dispose_on_each_iteration_before_iterator_close() {
    check(
        r#"
        let log = "";
        function resource(id) { return { [Symbol.dispose]() { log += id; } }; }
        let values = { [Symbol.iterator]() {
          let i = 0;
          return {
            next() { return {value: resource(++i), done: false}; },
            return() { log += "c"; return {}; }
          };
        }};
        let i = 0;
        for (using item of values) {
          log += "b";
          if (++i === 1) continue;
          break;
        }
        for (using item = resource("f"); i > 0; i--) log += "l";
        try { for (using item = resource("i"), invalid = 1; false;) {} }
        catch (error) { log += error instanceof TypeError ? "t" : "!"; }
        log === "b1b2cllfit"
        "#,
    );
}

#[test]
fn using_disposes_before_finally_and_retains_empty_completion() {
    check(
        r#"
        let log = "";
        let completion = eval('7; { using resource = null; }');
        function f() {
          try {
            using value = { [Symbol.dispose]() { log += "d"; throw 6; } };
            return 5;
          } finally { log += "f"; }
        }
        let caught;
        try { f(); } catch (error) { caught = error; }
        caught === 6 && log === "df" && completion === 7
        "#,
    );
}

#[test]
fn generator_return_disposes_iteration_and_function_resources_in_order() {
    check(
        r#"
        let log = "";
        function resource(id) { return { [Symbol.dispose]() { log += id; } }; }
        function* run() {
          using root = resource("r");
          try {
            for (using item of [resource("i")]) {
              { using inner = yield 1; yield 2; }
            }
          } finally { log += "f"; }
        }
        let steps = run();
        let first = steps.next();
        let second = steps.next(resource("b"));
        let before = log;
        let last = steps.return(3);
        first.value === 1 && second.value === 2 && before === "" &&
          last.value === 3 && last.done && log === "bifr"
        "#,
    );
}

#[test]
fn generator_throw_is_suppressed_before_entering_the_catch() {
    check(
        r#"
        let log = "";
        function* run() {
          try {
            for (using finish = { [Symbol.dispose]() { throw 2; } }; ; ) {
              using inner = { [Symbol.dispose]() { log += "i"; } };
              yield 1;
            }
          } catch (error) { yield error; }
        }
        let steps = run();
        let first = steps.next();
        let caught = steps.throw(3);
        first.value === 1 && log === "i" && !caught.done &&
          caught.value instanceof SuppressedError &&
          caught.value.error === 2 && caught.value.suppressed === 3
        "#,
    );
}

#[test]
fn async_function_disposes_after_suspension_before_its_result_settles() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let log = "";
            function resource(id) { return { [Symbol.dispose]() { log += id; } }; }
            async function run() {
              using root = resource("r");
              async function* values() { yield resource("i"); }
              for await (using item of values()) {
                using next = await resource("n");
                log += "b";
                break;
              }
              return log;
            }
            run().then(result => { log += result; });
            "#,
        )
        .unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.is_empty()));
    context.run_jobs(200).unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "bnirbni"));
}

#[test]
fn await_using_awaits_async_methods_and_ignores_sync_fallback_return_values() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        let log = "";
        let sync = {
          get [Symbol.asyncDispose]() { log += "a"; return null; },
          get [Symbol.dispose]() {
            log += "s";
            return function() {
              log += this === sync ? "f" : "!";
              return { get then() { log += "!"; } };
            };
          }
        };
        let asyncResource = {
          get [Symbol.dispose]() { log += "!"; },
          [Symbol.asyncDispose]() {
            log += "d";
            return { then(resolve) { log += "t"; resolve(); } };
          }
        };
        async function run() {
          { await using first = await sync, second = asyncResource; log += "b"; }
          log += "e";
        }
        run();
        "#,
    );
    assert!(result.is_ok(), "{result:?}");
    context.run_jobs(200).unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "asbdtfe"));
}

#[test]
fn await_using_coalesces_nullish_awaits_before_sync_disposal() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let log = "";
            async function run() {
              {
                using sync = { [Symbol.dispose]() { log += "s"; } };
                await using first = null, second = undefined;
                log += "b";
              }
              log += "e";
            }
            run();
            log += "c";
            Promise.resolve().then(() => { log += "j"; });
            "#,
        )
        .unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "bc"));
    context.run_jobs(200).unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "bcsej"));
}

#[test]
fn async_disposal_suppresses_in_order_before_leaving_a_for_of_iteration() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let log = "", combined;
            let values = { [Symbol.iterator]() {
              return {
                next() { return {value: {
                  [Symbol.asyncDispose]() {
                    return Promise.resolve().then(() => { log += "d"; throw "cleanup"; });
                  }
                }, done: false}; },
                return() { log += "c"; throw "close"; }
              };
            }};
            async function run() {
              try {
                for (await using item of values) {
                  await using sync = { [Symbol.dispose]() { log += "s"; throw "sync"; } };
                  throw "body";
                }
              } catch (error) {
                combined = error instanceof SuppressedError &&
                  error.error === "cleanup" && error.suppressed instanceof SuppressedError &&
                  error.suppressed.error === "sync" && error.suppressed.suppressed === "body";
              }
            }
            run();
            "#,
        )
        .unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "s"));
    context.run_jobs(200).unwrap();
    assert!(matches!(context.get_global("log"), Some(Value::String(s)) if s.as_ref() == "sdc"));
    assert!(matches!(
        context.get_global("combined"),
        Some(Value::Bool(true))
    ));
}
