use super::*;
use std::cell::RefCell;

#[test]
fn copying_data_properties_skips_excluded_getters() {
    let mut context = Context::new();
    let source = context
        .eval("({ get skip() { throw 'must not run'; }, keep: 4 })")
        .unwrap();
    let target = Object::new(None);
    assert!(
        context
            .copy_data_properties(&target, &source, &[PropertyKey::String("skip".into())])
            .is_ok()
    );
    assert!(target.get("skip").is_none());
    assert!(matches!(target.get("keep"), Some(Value::Number(4.0))));
}

#[test]
fn tracing_a_reused_script_keeps_one_source_record() {
    let mut context = Context::new();
    let script = Script::parse("let count = 3; count + 4").unwrap();
    let locations = Rc::new(RefCell::new(Vec::new()));
    let seen = locations.clone();
    context.set_statement_trace(move |id, line, column, _| {
        seen.borrow_mut().push((id, line, column))
    });
    for _ in 0..10 {
        assert!(matches!(context.run(&script), Ok(Value::Number(7.0))));
    }
    assert_eq!(context.trace_sources.len(), 1);
    assert_eq!(locations.borrow().len(), 20);
    assert!(locations.borrow().iter().all(|&(id, _, _)| id == 0));
}

#[test]
fn dropping_a_context_reclaims_cyclic_function_environments() {
    let mut context = Context::new();
    context
        .eval("function make() { function local() {} return local; } const kept = make();")
        .unwrap();
    let root = Rc::downgrade(&context.global);
    let Some(Value::Function(function)) = context.get_global("kept") else {
        panic!("missing closure")
    };
    let captured = Rc::downgrade(&function.environment);
    drop(function);
    drop(context);
    assert!(root.upgrade().is_none());
    assert!(captured.upgrade().is_none());
}

#[test]
fn debugger_steps_into_calls_and_inspects_shadowed_bindings() {
    let mut ctx = Context::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    ctx.set_debugger(move |frame| {
        let visible = |name: &str| {
            frame
                .bindings
                .iter()
                .find(|(binding, _)| &**binding == name)
                .map(|(_, value)| {
                    value
                        .as_ref()
                        .map_or_else(|| "<uninitialized>".into(), Value::to_string)
                })
        };
        captured
            .borrow_mut()
            .push((frame.line, visible("x"), visible("y")));
        if frame.line == 4 {
            DebugAction::Continue
        } else {
            DebugAction::Step
        }
    });

    let source = "let x = 1;\nfunction add(x) {\n  let y = x + 1;\n  return y;\n}\nadd(4);";
    assert!(matches!(ctx.eval(source), Ok(Value::Number(5.0))));
    assert_eq!(
        *events.borrow(),
        [
            (1, Some("<uninitialized>".into()), None),
            (6, Some("1".into()), None),
            (3, Some("4".into()), Some("<uninitialized>".into())),
            (4, Some("4".into()), Some("5".into())),
        ]
    );
    assert!(matches!(ctx.eval("x;"), Ok(Value::Number(1.0))));
    assert_eq!(events.borrow().len(), 4);
}

#[test]
fn debugger_steps_over_calls_and_out_to_the_caller() {
    let mut ctx = Context::new();
    let stops = Rc::new(RefCell::new(Vec::new()));
    let captured = stops.clone();
    ctx.set_debugger(move |frame| {
        captured.borrow_mut().push((frame.line, frame.call_depth));
        match frame.line {
            5 => DebugAction::Next,
            2 => DebugAction::Finish,
            9 => DebugAction::Continue,
            _ => DebugAction::Step,
        }
    });
    let source = "function inner(x) {\n  return x + 1;\n}\nfunction outer() {\n  const first = inner(4);\n  return inner(first);\n}\nconst result = outer();\nresult;";
    assert!(matches!(ctx.eval(source), Ok(Value::Number(6.0))));
    assert_eq!(*stops.borrow(), [(8, 0), (5, 1), (6, 1), (2, 2), (9, 0)]);
}

#[test]
fn debugger_quit_unwinds_and_keeps_the_context_reusable() {
    let mut ctx = Context::new();
    ctx.eval("let count = 0;").unwrap();
    ctx.set_debugger(|frame| {
        if frame.line == 3 {
            DebugAction::Quit
        } else {
            DebugAction::Step
        }
    });
    let result = ctx.eval("try {\n  count = 1;\n  count = 2;\n} finally { count = 3; }");
    assert!(matches!(result, Err(EvalError::Stopped)));
    assert!(matches!(ctx.get_global("count"), Some(Value::Number(1.0))));
    assert!(matches!(ctx.eval("count += 1;"), Ok(Value::Number(2.0))));
}

#[test]
fn typeof_distinguishes_missing_and_uninitialized_bindings() {
    let mut ctx = Context::new();
    assert!(matches!(ctx.eval("typeof absent"), Ok(Value::String(s)) if &*s == "undefined"));
    assert!(matches!(ctx.eval("typeof Promise"), Ok(Value::String(s)) if &*s == "function"));
    assert!(
        matches!(ctx.eval("typeof Promise.resolve()"), Ok(Value::String(s)) if &*s == "object")
    );
    let result = ctx.eval("{ typeof absent; let absent = 1; }");
    assert!(
        matches!(result, Err(EvalError::Exception(Value::Object(ref s))) if matches!(s.get("name"), Some(Value::String(name)) if &*name == "ReferenceError"))
    );
}

#[test]
fn traces_results_and_calls_from_their_original_script() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let mut ctx = Context::new();
    ctx.set_statement_trace(move |script, line, column, snippet| {
        captured
            .borrow_mut()
            .push((script, line, column, snippet.to_owned()));
    });
    let first = ctx.eval("function add(é) {\r\n\treturn é + 1;\r\n}\r\n4 + 3;");
    assert!(matches!(first, Ok(Value::Number(7.0))), "{first:?}");
    let second = ctx.eval("\u{2028}  add(2);");
    assert!(matches!(second, Ok(Value::Number(3.0))), "{second:?}");
    ctx.clear_statement_trace();
    let silent = ctx.call_global("add", vec![Value::Number(10.0)]);
    assert!(matches!(silent, Ok(Value::Number(11.0))), "{silent:?}");

    assert_eq!(
        *events.borrow(),
        vec![
            (0, 4, 1, "4 + 3;".into()),
            (1, 2, 3, "add(2);".into()),
            (0, 2, 2, "return é + 1;".into()),
        ]
    );
}

#[test]
fn evaluates_a_script_and_preserves_globals() {
    let mut ctx = Context::new();
    ctx.eval("function total(values) { let sum = 0; for (const value of values) sum += value; return sum; }")
        .unwrap();
    assert!(matches!(
        ctx.eval("total([1, 2, 3])"),
        Ok(Value::Number(6.0))
    ));
    assert!(matches!(
        ctx.eval("total([2, 3]) === 5"),
        Ok(Value::Bool(true))
    ));
}

#[test]
fn calls_preserve_closures_and_globals_across_a_thrown_value() {
    let mut ctx = Context::new();
    ctx.eval(
        "let last = undefined;
         function makeCounter(seed) {
             let count = seed;
             return function(delta) {
                 if (delta < 0) throw count;
                 count += delta;
                 last = count;
                 return count;
             };
         }
         const counter = makeCounter(10);",
    )
    .unwrap();
    assert!(ctx.get_global("absent").is_none());
    assert!(matches!(ctx.get_global("last"), Some(Value::Undefined)));
    let counter = ctx.get_global("counter").unwrap();

    assert!(matches!(
        ctx.call_global("counter", vec![Value::Number(2.0)]),
        Ok(Value::Number(12.0))
    ));
    assert!(matches!(
        ctx.call(&counter, vec![Value::Number(3.0)]),
        Ok(Value::Number(15.0))
    ));
    assert!(matches!(
        ctx.call(&counter, vec![Value::Number(-1.0)]),
        Err(EvalError::Exception(Value::Number(15.0)))
    ));

    ctx.steps = DEFAULT_STEP_LIMIT;
    assert!(matches!(
        ctx.call_global("counter", vec![Value::Number(1.0)]),
        Ok(Value::Number(16.0))
    ));
    assert!(matches!(ctx.get_global("last"), Some(Value::Number(16.0))));
}

#[test]
fn execution_budget_is_configurable_and_resets_for_each_host_entry() {
    let mut context = Context::new();
    assert_eq!(context.step_limit(), DEFAULT_STEP_LIMIT);
    context.set_step_limit(0);
    assert!(
        matches!(context.eval("1"), Err(EvalError::Unsupported(reason)) if reason == "step limit")
    );
    context.set_step_limit(32);
    assert!(
        matches!(context.eval_ecmascript("for (let i = 0; i < 100; i++) {}"), Err(EvalError::Unsupported(reason)) if reason == "step limit")
    );
    assert!(matches!(
        context.eval_ecmascript("40 + 2"),
        Ok(Value::Number(42.0))
    ));
}

#[test]
fn execution_budget_covers_global_accessor_and_function_together() {
    let mut context = Context::new();
    context.eval_ecmascript("let resolved = false; function target() { for (let i = 0; i < 10; i++) {} return 7; } Object.defineProperty(globalThis, 'invoke', { get() { resolved = true; return target; } });").unwrap();
    let target = context.get_global("target").unwrap();
    assert!(matches!(
        context.call(&target, Vec::new()),
        Ok(Value::Number(7.0))
    ));
    context.set_step_limit(context.steps);
    assert!(
        matches!(context.call_global("invoke", Vec::new()), Err(EvalError::Unsupported(reason)) if reason == "step limit")
    );
    assert!(matches!(
        context.get_global("resolved"),
        Some(Value::Bool(true))
    ));
    assert!(matches!(
        context.call(&target, Vec::new()),
        Ok(Value::Number(7.0))
    ));
}

#[test]
fn execution_budget_covers_eval_script_and_eval_inside_the_caller() {
    for evaluator in ["eval", "evalScript"] {
        let mut context = Context::new();
        context.set_global("evalScript", context.host_eval_script_function());
        let call = format!("{evaluator}('for (let i = 0; i < 10; i++) {{}}');");
        context.eval_ecmascript(&call).unwrap();
        context.set_step_limit(context.steps);
        assert!(
            matches!(context.eval_ecmascript(&format!("{call}{call}")), Err(EvalError::Unsupported(reason)) if reason == "step limit")
        );
        context.eval_ecmascript(&call).unwrap();
    }
}

#[test]
fn execution_budget_applies_to_a_job_pump_and_leaves_the_next_job_queued() {
    let mut context = Context::new();
    context
        .eval_ecmascript("queueMicrotask(() => {});")
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    let one_job = context.steps;
    context
        .eval_ecmascript("queueMicrotask(() => {}); queueMicrotask(() => {});")
        .unwrap();
    context.set_step_limit(one_job);
    assert!(
        matches!(context.run_jobs(2), Err(EvalError::Unsupported(reason)) if reason == "step limit")
    );
    assert_eq!(context.pending_jobs(), 1);
    assert_eq!(context.run_jobs(2).unwrap(), 1);
}

#[test]
fn calls_report_missing_and_unsupported_functions() {
    let mut ctx = Context::new();
    ctx.eval("function unimplemented() { return /(a+)+b/.test('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'); }")
        .unwrap();
    ctx.set_global("notCallable", Value::Number(1.0));

    let missing = ctx.call_global("missing", vec![]);
    assert!(
        matches!(missing, Err(EvalError::Exception(Value::Object(ref message)))
        if matches!(message.get("name"), Some(Value::String(name)) if &*name == "ReferenceError"))
    );
    let non_callable = ctx.call_global("notCallable", vec![]);
    assert!(
        matches!(non_callable, Err(EvalError::Exception(Value::Object(ref message)))
        if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError"))
    );
    assert!(matches!(
        ctx.call_global("unimplemented", vec![]),
        Err(EvalError::Unsupported(_))
    ));
}

#[test]
fn constant_assignments_throw_and_leave_the_binding_intact() {
    let mut ctx = Context::new();
    assert!(matches!(
        ctx.eval("const missing;"),
        Err(EvalError::Syntax(_))
    ));
    ctx.eval("const value = 2;").unwrap();
    for source in [
        "value = 3",
        "value += 1",
        "value++",
        "for (value of [1]) {}",
        "for (const [entry] of [[1]]) { entry = 2; }",
    ] {
        let result = ctx.eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref message)))
            if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError")),
            "{source}: {result:?}"
        );
    }
    assert!(matches!(
        ctx.eval("{ let value = 3; value++; } value"),
        Ok(Value::Number(2.0))
    ));
}

#[test]
fn templates_lex_strings_comments_and_nested_templates_in_interpolations() {
    let mut ctx = Context::new();
    let result = ctx.eval(r#"`outer:${ `inner:${"}"}` /* } */ }`"#);
    assert!(
        matches!(result, Ok(Value::String(ref text)) if &**text == "outer:inner:}"),
        "{result:?}"
    );
}

#[test]
fn distinguishes_bad_syntax_exceptions_and_unsupported_features() {
    let mut ctx = Context::new();
    assert!(matches!(ctx.eval("let ="), Err(EvalError::Syntax(_))));
    assert!(matches!(
        ctx.eval("throw 42"),
        Err(EvalError::Exception(Value::Number(42.0)))
    ));
    assert!(matches!(
        ctx.eval("/(a+)+b/.test('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa')"),
        Err(EvalError::Unsupported(_))
    ));
}
