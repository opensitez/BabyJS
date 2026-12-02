use baby_js::{Context, EvalError, Script, Value};

#[test]
fn strict_scripts_and_functions_reject_read_only_assignments() {
    let mut context = Context::new();
    context
        .eval(
            r#"
            var item = Object.defineProperty({}, 'fixed', {value: 42});
            function sloppy() { item.fixed = 0; }
            function strict() { 'directive'; 'use strict'; item.fixed = 0; }
            "#,
        )
        .unwrap();
    context.eval("'use strict'; sloppy();").unwrap();
    for source in ["strict()", "'use strict'; item.fixed = 0"] {
        let result = context.eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError")),
            "{source}"
        );
    }
    let result = context.eval("item.fixed = 0; item.fixed").unwrap();
    assert!(matches!(result, Value::Number(42.0)));
}

#[test]
fn ordinary_literals_do_not_enable_strictness_and_sampled_scripts_keep_it() {
    let mut context = Context::new();
    let sloppy = Script::parse(r#"'use\x20strict'; another = 1"#).unwrap();
    context.run(&sloppy).unwrap();
    assert!(matches!(
        context.get_global("another"),
        Some(Value::Number(1.0))
    ));
    let strict = Script::parse("'use strict'; missingAssignment = 2").unwrap();
    context.start_sampling_profile(std::num::NonZeroUsize::MIN);
    let result = context.run(&strict);
    assert!(
        matches!(result, Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "ReferenceError"))
    );
    assert!(context.get_global("missingAssignment").is_none());
}

#[test]
fn closures_keep_inherited_strictness_after_script_and_async_suspension() {
    let mut context = Context::new();
    let outcome = context
        .eval(
            r#"
        'use strict';
        var stored = async () => {
            await 0;
            var symbol = Symbol('example');
            try { symbol.extra = 42; } catch (error) { return error; }
        };
        stored();
    "#,
        )
        .unwrap();
    let Value::Promise(promise) = outcome else {
        panic!("expected Promise")
    };
    context.eval("unrelated = 1").unwrap();
    context.run_jobs(10).unwrap();
    assert!(
        matches!(promise.result(), Some(Ok(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError"))
    );
}
