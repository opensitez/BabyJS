use baby_js::{Context, Value};

fn check(context: &mut Context, script: &str) {
    let result = context.eval_ecmascript(script);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn formal_parameters_initialize_in_order_before_all_function_bodies() {
    check(
        &mut Context::new(),
        r#"
        function tdz(call) {
          try { call(); } catch (error) { return error instanceof ReferenceError; }
          return false;
        }
        let later = 'outside';
        function ordinary(first = later, later = 'inside') { return first; }
        function* generator(x = x) {}
        async function* asyncGenerator(x = y, y) {}
        class Class {
          constructor(a = b, b = 1) { this.value = a; }
          method([x = y, y] = []) { return x; }
        }
        function rest(a = items.length, ...items) { return a; }
        function valid([a = 1, b = a] = [], c = b) { return c; }
        tdz(ordinary) && tdz(generator) && tdz(asyncGenerator) &&
            tdz(() => new Class()) && tdz(() => new Class(3).method()) &&
            tdz(rest) && ordinary('arg') === 'arg' && valid() === 1;
        "#,
    );
}

#[test]
fn parameter_closures_do_not_see_the_body_var_scope() {
    check(
        &mut Context::new(),
        r#"
        let name = 'outer';
        function separate(a = 1, read = () => a, global = () => name) {
            var a;
            const original = a;
            a = 2;
            function name() {}
            return original === 1 && read() === 1 && global() === 'outer';
        }
        function evalScope(a = eval('var created = 7'), saved = () => created) {
            var created = 9;
            return saved() === 7 && created === 9;
        }
        function computed({['x']: x}, read = () => x) {
            var x = 9;
            return read() === 4 && x === 9;
        }
        class Parent {}
        class Child extends Parent {
          constructor(read = () => new.target) { super(); this.target = read(); }
        }
        separate() && evalScope() && computed({x: 4}) && new Child().target === Child;
        "#,
    );
}

#[test]
fn async_formal_errors_reject_and_successful_bindings_survive_await() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            let rejected, value;
            async function failed(a = b, b = 1) {}
            async function successful(a = 3, read = () => a) {
              await 0;
              var a = 7;
              return read();
            }
            failed().then(() => rejected = false, e => rejected = e instanceof ReferenceError);
            successful().then(v => value = v);
            "#,
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    check(&mut context, "rejected === true && value === 3");
}
