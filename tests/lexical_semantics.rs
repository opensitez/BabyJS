use baby_js::{Context, EvalError, Value};

#[test]
fn var_bindings_are_initialized_before_statements_run() {
    let mut context = Context::new();
    let value = context
        .eval("let before = later; if (false) { var later = 8; } before")
        .unwrap();
    assert!(matches!(value, Value::Undefined));
    let value = context
        .eval("function f(n) { var n; return n; } f(42)")
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
    let value = context
        .eval("var outside = 12; function local() { return outside; var outside; } local()")
        .unwrap();
    assert!(matches!(value, Value::Undefined));
}

#[test]
fn lexical_bindings_shadow_before_initialization() {
    let mut context = Context::new();
    for source in [
        "let x = 2; { x; let x = 1; }",
        "let z = 2; { z = 3; const z = 1; }",
        "let y = 2; for (let y = y; false;) {}",
        "let items = [1]; for (let items of items) {}",
        "let a = 1; switch (1) { case a: let a = 2; }",
    ] {
        let result = context.eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref reason)))
                if matches!(reason.get("name"), Some(Value::String(name)) if &*name == "ReferenceError")),
            "{source}: {result:?}"
        );
    }
    let value = context.eval("let fresh; fresh").unwrap();
    assert!(matches!(value, Value::Undefined));
}

#[test]
fn closures_observe_the_later_initialization_of_their_binding() {
    let mut context = Context::new();
    assert!(matches!(
        context.eval("const read = () => later; let later = 42; read()"),
        Ok(Value::Number(42.0))
    ));
}

#[test]
fn compiled_scripts_reuse_the_ast_across_independent_contexts() {
    use baby_js::Script;
    let script = Script::parse("counter += 1; counter").unwrap();
    let mut first = Context::new();
    let mut second = Context::new();
    first.set_global("counter", Value::Number(0.0));
    second.set_global("counter", Value::Number(10.0));
    assert!(matches!(first.run(&script), Ok(Value::Number(1.0))));
    assert!(matches!(first.run(&script), Ok(Value::Number(2.0))));
    assert!(matches!(second.run(&script), Ok(Value::Number(11.0))));
}

#[test]
fn escaping_loop_closures_keep_each_iterations_binding() {
    let mut context = Context::new();
    let script = r#"
        const captured = {};
        for (let i = 0; i < 3; i++) {
            captured[i] = () => i;
        }
        captured[0]() + 10 * captured[1]() + 100 * captured[2]()
    "#;
    assert!(matches!(context.eval(script), Ok(Value::Number(210.0))));
}

#[test]
fn a_closure_thrown_from_a_call_keeps_its_own_activation() {
    let mut context = Context::new();
    context
        .eval("function run(n) { throw () => n; } function trivial(n) { return n; }")
        .unwrap();
    let Err(EvalError::Exception(saved)) = context.call_global("run", vec![Value::Number(42.0)])
    else {
        panic!("expected an escaping closure");
    };
    for _ in 0..20 {
        assert!(matches!(
            context.call_global("trivial", vec![Value::Number(1.0)]),
            Ok(Value::Number(1.0))
        ));
    }
    assert!(matches!(
        context.call(&saved, vec![]),
        Ok(Value::Number(42.0))
    ));
}
