use std::{cell::RefCell, rc::Rc};

use baby_js::{Context, DebugAction, DebugReason, SourceKind, Stmt, Value, compile_ecmascript};

#[test]
fn debugger_is_a_statement_in_sloppy_strict_and_module_code() {
    for kind in [SourceKind::Script, SourceKind::Module] {
        let program = compile_ecmascript("  debugger;", kind, Some(7)).unwrap();
        assert!(matches!(program.as_slice(), [Stmt::At(pos, statement)]
            if *pos == ((7 << 32) | 2) && matches!(statement.as_ref(), Stmt::Debugger)));
        assert!(compile_ecmascript("'use strict'; while (false) debugger;", kind, None).is_ok());
        assert!(compile_ecmascript("(debugger);", kind, None).is_err());
    }
}

#[test]
fn default_debugger_statement_keeps_completion_and_entry_tracing() {
    let untraced = Context::new().eval("7; debugger;");
    assert!(matches!(untraced, Ok(Value::Number(7.0))), "{untraced:?}");
    let mut context = Context::new();
    let locations = Rc::new(RefCell::new(Vec::new()));
    let trace = Rc::clone(&locations);
    context.set_statement_trace(move |script, line, column, _| {
        trace.borrow_mut().push((script, line, column));
    });
    let result = context.eval("1;\n debugger;\n3;");
    assert!(matches!(result, Ok(Value::Number(3.0))), "{result:?}");
    let locations = locations.borrow();
    assert_eq!(locations.len(), 3);
    assert_eq!(
        locations
            .iter()
            .map(|(_, line, _)| *line)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
}

#[test]
fn an_explicit_debugger_statement_pauses_after_continue() {
    let mut context = Context::new();
    let stops = Rc::new(RefCell::new(Vec::new()));
    let recorded = stops.clone();
    context.set_debugger(move |frame| {
        recorded
            .borrow_mut()
            .push((frame.line, matches!(frame.reason, DebugReason::Breakpoint)));
        if frame.line == 2 {
            assert!(frame.bindings.iter().any(|(name, value)| {
                name.as_ref() == "n" && matches!(value, Some(Value::Number(5.0)))
            }));
        }
        DebugAction::Run
    });
    assert!(matches!(
        context.eval_ecmascript("let n = 5;\ndebugger;\nn + 1;"),
        Ok(Value::Number(6.0))
    ));
    assert_eq!(&*stops.borrow(), &[(1, false), (2, true)]);
}
