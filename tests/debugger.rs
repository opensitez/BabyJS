use std::{
    cell::RefCell,
    io::Write,
    process::{Command, Stdio},
    rc::Rc,
};

use baby_js::{
    Context, DebugAction, DebugAsyncKind, DebugExpression, DebugReason, EvalError, Value,
};

#[test]
fn asynchronous_stack_points_to_registration_and_nested_microtask() {
    let mut context = Context::new();
    // A pre-attachment job must not acquire the first recorded causal link.
    context.eval("queueMicrotask(() => 0)").unwrap();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let stops = captured.clone();
    context.set_debugger(move |frame| {
        if matches!(frame.reason, DebugReason::Exception(_)) {
            stops.borrow_mut().push(
                frame
                    .async_stack
                    .iter()
                    .map(|cause| (cause.kind, cause.location.map(|location| location.line)))
                    .collect::<Vec<_>>(),
            );
        }
        frame.options.set_pause_on_exceptions(true);
        DebugAction::Run
    });
    context.eval("let release;\nconst gate = new Promise(resolve => { release = resolve; });\ngate.then(() => {\n  queueMicrotask(() => { throw 'callback'; });\n});\nrelease();").unwrap();
    assert!(
        matches!(context.run_jobs(10), Err(EvalError::Exception(Value::String(reason))) if &*reason == "callback")
    );
    assert_eq!(
        *captured.borrow(),
        vec![vec![
            (DebugAsyncKind::Microtask, Some(4)),
            (DebugAsyncKind::PromiseReaction, Some(3)),
        ]]
    );
}

#[test]
fn asynchronous_stack_keeps_await_sites_and_clears_after_the_job() {
    let mut context = Context::new();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let stops = captured.clone();
    context.set_debugger(move |frame| {
        if matches!(frame.reason, DebugReason::Exception(_)) {
            stops.borrow_mut().push(
                frame
                    .async_stack
                    .iter()
                    .map(|cause| (cause.kind, cause.location.map(|location| location.line)))
                    .collect::<Vec<_>>(),
            );
        }
        frame.options.set_pause_on_exceptions(true);
        DebugAction::Run
    });
    context.eval("async function run() {\n  await 1;\n  await 2;\n  throw 'async';\n}\nrun().catch(() => 0);").unwrap();
    context.run_jobs(10).unwrap();
    assert!(matches!(
        context.eval("throw 'sync'"),
        Err(EvalError::Exception(_))
    ));
    assert_eq!(
        *captured.borrow(),
        vec![
            vec![
                (DebugAsyncKind::Await, Some(3)),
                (DebugAsyncKind::Await, Some(2)),
            ],
            vec![]
        ]
    );
}

#[test]
fn breakpoint_preserves_caller_locations_and_all_lexical_scopes() {
    let mut cx = Context::new();
    let hit = Rc::new(RefCell::new(false));
    let captured = hit.clone();
    cx.set_debugger(move |frame| {
        if matches!(frame.reason, DebugReason::Step) {
            assert_eq!(frame.line, 1);
            assert!(frame.options.add_breakpoint(frame.script, 6));
            return DebugAction::Run;
        }

        assert!(matches!(frame.reason, DebugReason::Breakpoint));
        let stack: Vec<_> = frame
            .stack
            .iter()
            .map(|call| call.location.unwrap().line)
            .collect();
        assert_eq!(stack, [6, 10, 12]);
        let local_values: Vec<_> = frame.stack[0]
            .scopes
            .iter()
            .flat_map(|scope| scope.iter())
            .filter_map(|(name, value)| match value {
                Some(Value::Number(n)) if &**name == "x" => Some(*n),
                _ => None,
            })
            .collect();
        assert_eq!(local_values, [9.0, 7.0, 3.0]);
        assert!(
            frame.stack[1]
                .bindings
                .iter()
                .any(|(name, value)| &**name == "x" && matches!(value, Some(Value::Number(4.0))))
        );
        *captured.borrow_mut() = true;
        assert!(frame.options.remove_breakpoint(frame.script, 6));
        DebugAction::Run
    });

    cx.eval(
        "let x = 3;\nfunction inner() {\n  let x = 7;\n  {\n    let x = 9;\n    x;\n  }\n}\nfunction outer(x) {\n  inner();\n}\nouter(4);",
    )
    .unwrap();
    assert!(*hit.borrow());
}

#[test]
fn exception_breaks_at_origin_and_keeps_propagation_intact() {
    let mut cx = Context::new();
    let crashes = Rc::new(RefCell::new(Vec::new()));
    let captured = crashes.clone();
    cx.set_debugger(move |frame| {
        if let DebugReason::Exception(reason) = frame.reason {
            captured
                .borrow_mut()
                .push((frame.line, frame.call_depth, reason.to_string()));
        }
        DebugAction::Run
    });
    cx.debugger_options().unwrap().set_pause_on_exceptions(true);

    let result = cx.eval(
        "let captured;\nfunction fail() {\n  try {\n    throw 'original';\n  } finally {\n    try {\n      throw 'caught in finally';\n    } catch (ignored) {\n      let ran = true;\n    }\n  }\n}\ntry {\n  fail();\n} catch (reason) {\n  captured = reason;\n}\nmissing;",
    );
    assert!(matches!(
        result,
        Err(EvalError::Exception(Value::Object(error)))
            if matches!(error.get("message"), Some(Value::String(message)) if message.contains("missing"))
    ));
    assert!(matches!(cx.get_global("captured"), Some(Value::String(s)) if &*s == "original"));
    assert_eq!(
        *crashes.borrow(),
        [
            (4, 1, "original".into()),
            (7, 1, "caught in finally".into()),
            (18, 0, "ReferenceError: missing is not defined".into())
        ]
    );
}

#[test]
fn rejected_await_pauses_at_its_suspension_site_once() {
    let mut cx = Context::new();
    let crashes = Rc::new(RefCell::new(Vec::new()));
    let captured = crashes.clone();
    cx.set_debugger(move |frame| {
        if let DebugReason::Exception(reason) = frame.reason {
            captured
                .borrow_mut()
                .push((frame.line, frame.call_depth, reason.to_string()));
        }
        DebugAction::Run
    });
    cx.debugger_options().unwrap().set_pause_on_exceptions(true);

    let result = cx.eval(
        "async function fail() {\n  try {\n    const value = await Promise.reject('awaited');\n  } finally {\n    await 0;\n  }\n}\nfail();",
    ).unwrap();
    assert_eq!(cx.run_jobs(10).unwrap(), 2);
    let Value::Promise(result) = result else {
        panic!("expected Promise");
    };
    assert!(matches!(result.result(), Some(Err(Value::String(s))) if &*s == "awaited"));
    assert_eq!(*crashes.borrow(), [(3, 1, "awaited".into())]);
}

#[test]
fn cli_inspects_selected_frames_and_displays_watches() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "--debug",
            "-e",
            "function inner() {\n  throw 'caught';\n}\nfunction outer(x) {\n  try {\n    inner();\n  } catch (e) {\n    return x;\n  }\n}\nouter(42);",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"watch x + 1\nbreak 6\nexception on\nc\nbt\nscopes\nc\nbt\nup\nvars 0\np x\nc\n",
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"42\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("breakpoint <inline>:6:5"), "{stderr}");
    assert!(stderr.contains("exception <inline>:2:3"), "{stderr}");
    assert!(stderr.contains("#2 <inline>:11:1"), "{stderr}");
    assert!(stderr.contains("* #1 <inline>:6:5"), "{stderr}");
    assert!(stderr.contains("scope 0,"), "{stderr}");
    assert!(stderr.contains("x = 42"), "{stderr}");
    assert!(stderr.contains("x + 1 = 43"), "{stderr}");
}

#[test]
fn debugger_expressions_read_values_without_invoking_script_code() {
    let mut context = Context::new();
    let inspected = Rc::new(RefCell::new(false));
    let captured = inspected.clone();
    context.set_debugger(move |frame| {
        if frame.line == 1 {
            frame.options.add_breakpoint(frame.script, 9);
            return DebugAction::Run;
        }
        let current = &frame.stack[0];
        let evaluate = |source| current.evaluate(&DebugExpression::parse(source).unwrap());
        assert!(matches!(
            evaluate("items[index].score * 2 + 1"),
            Ok(Value::Number(15.0))
        ));
        assert!(matches!(
            evaluate("items[index]['#tag']"),
            Ok(Value::String(tag)) if &*tag == "sample"
        ));
        assert!(evaluate("model.secret").unwrap_err().contains("accessor"));
        assert!(evaluate("model.read()").unwrap_err().contains("read-only"));
        assert!(evaluate("++mutated").unwrap_err().contains("read-only"));
        assert!(matches!(evaluate("mutated"), Ok(Value::Number(0.0))));
        *captured.borrow_mut() = true;
        DebugAction::Run
    });
    assert!(matches!(
        context.eval(
            "let mutated = 0;
class Model {
  get secret() { return ++mutated; }
  read() { return ++mutated; }
}
const model = new Model();
const items = [{score: 7, '#tag': 'sample'}];
const index = 0;
mutated;",
        ),
        Ok(Value::Number(0.0))
    ));
    assert!(*inspected.borrow());
}

#[test]
fn injected_generator_exception_pauses_at_yield_with_its_block_locals() {
    let mut context = Context::new();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let pauses = captured.clone();
    context.set_debugger(move |frame| {
        if let DebugReason::Exception(reason) = frame.reason {
            let watched = frame.bindings.iter().find_map(|(name, value)| match value {
                Some(Value::Number(value)) if &**name == "watched" => Some(*value),
                _ => None,
            });
            pauses
                .borrow_mut()
                .push((frame.line, frame.call_depth, reason.to_string(), watched));
        }
        DebugAction::Run
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_exceptions(true);
    let setup = "function* produce() {
  try {
    let watched = 17;
    yield watched;
  } catch (error) {
    return error;
  }
}
let first = produce();
let second = produce();
first.next();
second.next();";
    context.eval(setup).unwrap();
    assert!(
        matches!(context.eval("second.throw('second').value;"), Ok(Value::String(s)) if &*s == "second")
    );
    assert!(
        matches!(context.eval("first.throw('first').value;"), Ok(Value::String(s)) if &*s == "first")
    );
    assert_eq!(
        *captured.borrow(),
        [
            (4, 1, "second".into(), Some(17.0)),
            (4, 1, "first".into(), Some(17.0))
        ]
    );
}

#[test]
fn async_generator_rejected_await_keeps_the_suspended_lexical_scope() {
    let mut context = Context::new();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let pauses = captured.clone();
    context.set_debugger(move |frame| {
        if let DebugReason::Exception(reason) = frame.reason {
            let watched = frame.bindings.iter().find_map(|(name, value)| match value {
                Some(Value::Number(value)) if &**name == "watched" => Some(*value),
                _ => None,
            });
            pauses
                .borrow_mut()
                .push((frame.line, reason.to_string(), watched));
        }
        DebugAction::Run
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_exceptions(true);
    let value = context
        .eval(
            "async function* produce() {
  try {
    let watched = 31;
    await Promise.reject('rejected await');
  } catch (error) {
    yield error;
  }
}
produce().next();",
        )
        .unwrap();
    context.run_jobs(20).unwrap();
    let Value::Promise(value) = value else {
        panic!("expected Promise")
    };
    assert!(
        matches!(value.result(), Some(Ok(Value::Object(result))) if matches!(result.get("value"), Some(Value::String(s)) if &*s == "rejected await"))
    );
    assert_eq!(
        *captured.borrow(),
        [(4, "rejected await".into(), Some(31.0))]
    );
}

#[test]
fn generator_finally_restores_exception_propagation_after_yielding() {
    let mut context = Context::new();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let pauses = captured.clone();
    context.set_debugger(move |frame| {
        if let DebugReason::Exception(reason) = frame.reason {
            pauses.borrow_mut().push((frame.line, reason.to_string()));
        }
        DebugAction::Run
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_exceptions(true);
    context
        .eval(
            "function* produce() {
  try {
    throw 'original';
  } finally {
    yield 'cleanup';
  }
}
let generator = produce();
generator.next();",
        )
        .unwrap();
    assert!(
        matches!(context.eval("generator.next();"), Err(EvalError::Exception(Value::String(s))) if &*s == "original")
    );
    assert_eq!(*captured.borrow(), [(3, "original".into())]);
}

#[test]
fn step_after_next_inspects_the_value_sent_to_a_generator() {
    let mut context = Context::new();
    let captured = Rc::new(RefCell::new(Vec::new()));
    let pauses = captured.clone();
    let query = DebugExpression::parse("sent").unwrap();
    context.set_debugger(move |frame| {
        if frame.script == 0 && frame.line == 3 {
            let value = frame.stack[0].evaluate(&query).unwrap();
            if let Value::Number(sent) = value {
                pauses.borrow_mut().push(sent);
            }
        }
        DebugAction::Step
    });
    context
        .eval("function* produce() {\n  let sent = yield 1;\n  return sent;\n}\nlet iterator = produce();\niterator.next();")
        .unwrap();
    assert!(matches!(
        context.eval("iterator.next(42).value;"),
        Ok(Value::Number(42.0))
    ));
    assert_eq!(*captured.borrow(), [42.0]);
}

#[test]
fn an_abandoned_generator_releases_its_inspection_scope() {
    let mut context = Context::new();
    let watched = Rc::new(RefCell::new(None));
    let captured = watched.clone();
    context.set_debugger(move |frame| {
        if frame.line == 4 {
            let object = frame.bindings.iter().find_map(|(name, value)| match value {
                Some(Value::Object(object)) if &**name == "watched" => Some(Rc::downgrade(object)),
                _ => None,
            });
            *captured.borrow_mut() = object;
        }
        DebugAction::Step
    });
    context
        .eval("function* produce() {\n  {\n    let watched = {};\n    yield 1;\n  }\n}\nlet iterator = produce();\niterator.next();\niterator = null;")
        .unwrap();
    assert!(watched.borrow().as_ref().unwrap().upgrade().is_none());
}

#[test]
fn resume_pause_precedes_delivery_to_the_generator_binding() {
    let mut context = Context::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    context.set_debugger(move |frame| {
        let sent = || {
            frame
                .bindings
                .iter()
                .find(|(name, _)| &**name == "sent")
                .and_then(|(_, value)| value.as_ref())
                .map(Value::to_string)
        };
        match frame.reason {
            DebugReason::Resume => {
                captured.borrow_mut().push((frame.line, sent()));
                DebugAction::Next
            }
            DebugReason::Step if frame.script == 0 && frame.line == 4 => {
                captured.borrow_mut().push((frame.line, sent()));
                DebugAction::Run
            }
            _ => DebugAction::Run,
        }
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_resumes(true);
    context.eval("function* foo() {\n  let local = 17;\n  let sent = yield local;\n  return local + sent;\n}\nlet iterator = foo();\niterator.next();").unwrap();
    assert!(events.borrow().is_empty());
    assert!(matches!(
        context.eval("iterator.next(7).value;"),
        Ok(Value::Number(24.0))
    ));
    assert_eq!(*events.borrow(), [(3, None), (4, Some("7".into()))]);
}

#[test]
fn await_resume_exposes_expiring_block_locals_and_the_causal_site() {
    let mut context = Context::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    let query = DebugExpression::parse("local").unwrap();
    context.set_debugger(move |frame| {
        if matches!(frame.reason, DebugReason::Resume) {
            let value = frame.stack[0].evaluate(&query).unwrap().to_string();
            let causes: Vec<_> = frame
                .async_stack
                .iter()
                .map(|cause| (cause.kind, cause.location.map(|location| location.line)))
                .collect();
            captured.borrow_mut().push((frame.line, value, causes));
            frame.options.set_pause_on_resumes(false);
        }
        DebugAction::Run
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_resumes(true);
    let result = context.eval("async function foo() {\n  {\n    let local = 33;\n    await 1;\n  }\n  await 2;\n  return 4;\n}\nfoo();").unwrap();
    assert_eq!(context.run_jobs(10).unwrap(), 2);
    let Value::Promise(result) = result else {
        panic!("expected promise")
    };
    assert!(matches!(result.result(), Some(Ok(Value::Number(4.0)))));
    assert_eq!(
        *events.borrow(),
        [(4, "33".into(), vec![(DebugAsyncKind::Await, Some(4))])]
    );
}

#[test]
fn quitting_at_resume_preserves_state_before_the_continuation() {
    let mut context = Context::new();
    context.set_debugger(|frame| {
        if matches!(frame.reason, DebugReason::Resume) {
            DebugAction::Quit
        } else {
            DebugAction::Run
        }
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_resumes(true);
    context
        .eval("let touched = 0;\nasync function foo() {\n  await 0;\n  touched = 1;\n}\nfoo();")
        .unwrap();
    assert!(matches!(context.run_jobs(1), Err(EvalError::Stopped)));
    assert!(matches!(context.eval("touched;"), Ok(Value::Number(0.0))));
    assert!(context.debugger_options().is_none());
}

#[test]
fn long_async_ancestries_keep_the_newest_causal_sites() {
    let mut context = Context::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let captured = events.clone();
    context.set_debugger(move |frame| {
        if matches!(frame.reason, DebugReason::Exception(_)) {
            let causes: Vec<_> = frame
                .async_stack
                .iter()
                .map(|cause| (cause.kind, cause.location.map(|location| location.line)))
                .collect();
            *captured.borrow_mut() = causes;
        }
        DebugAction::Run
    });
    context
        .debugger_options()
        .unwrap()
        .set_pause_on_exceptions(true);
    context.eval("let count = 0;\nfunction chain() {\n  count++;\n  if (count === 21) { throw 'end'; }\n  queueMicrotask(chain);\n}\nqueueMicrotask(chain);").unwrap();
    assert!(
        matches!(context.run_jobs(32), Err(EvalError::Exception(Value::String(s))) if &*s == "end")
    );
    assert_eq!(
        *events.borrow(),
        vec![(DebugAsyncKind::Microtask, Some(5)); 16]
    );
}

#[test]
fn cli_resume_command_inspects_a_suspended_generator() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args(["--debug", "-e", "function* foo() {\n  let secret = 17;\n  let sent = yield secret;\n  return sent;\n}\nlet gen = foo();\ngen.next();\ngen.next(7).value;"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"resume on\nc\np secret\nn\np sent\nc\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"7\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("resume <inline>:3:3"), "{stderr}");
    assert!(stderr.contains("secret = 17"), "{stderr}");
    assert!(stderr.contains("sent = 7"), "{stderr}");
}
