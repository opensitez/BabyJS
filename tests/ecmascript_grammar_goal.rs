use baby_js::{Expr, SourceKind, Stmt, compile, compile_ecmascript};

#[test]
fn babyjs_callers_keep_their_top_level_return_extension() {
    for kind in [SourceKind::Script, SourceKind::Module] {
        for source in [
            "return 1;",
            "if (x) { return 1; }",
            "try { return 1; } finally {}",
            "switch (x) { default: return 1; }",
        ] {
            assert!(compile(source, kind, None).is_ok(), "{kind:?} {source}");
            assert!(
                compile_ecmascript(source, kind, None).is_err(),
                "{kind:?} {source}"
            );
        }
        for source in [
            "function f() { if (x) { return 1; } }",
            "function* g() { return 1; }",
            "const f = () => { return 1; };",
            "class C { static { (() => { return 1; })(); } }",
        ] {
            assert!(
                compile_ecmascript(source, kind, None).is_ok(),
                "{kind:?} {source}"
            );
        }
        for source in [
            "class C { static { return 1; } }",
            "function f() { class C { static { return 1; } } }",
        ] {
            assert!(compile(source, kind, None).is_err(), "{kind:?} {source}");
            assert!(
                compile_ecmascript(source, kind, None).is_err(),
                "{kind:?} {source}"
            );
        }
    }
}

#[test]
fn top_level_await_respects_the_module_grammar_goal() {
    let babyjs_script = compile("await 1", SourceKind::Script, None).unwrap();
    assert!(matches!(
        babyjs_script.as_slice(),
        [Stmt::Expr(Expr::Await(_))]
    ));
    assert!(compile_ecmascript("await 1", SourceKind::Script, None).is_err());
    let module = compile_ecmascript("await 1", SourceKind::Module, None).unwrap();
    assert!(matches!(module.as_slice(), [Stmt::Expr(Expr::Await(_))]));

    let script = compile_ecmascript("let await = 1; await + 1", SourceKind::Script, None).unwrap();
    assert!(matches!(
        script.as_slice(),
        [Stmt::Var(..), Stmt::Expr(Expr::Bin("+", _, _))]
    ));
    assert!(
        compile_ecmascript("async function f() { await 1; }", SourceKind::Script, None).is_ok()
    );
}
#[test]
fn standard_evaluation_uses_the_script_grammar_and_strict_runtime_rules() {
    use baby_js::{Context, EvalError, Value};

    let mut context = Context::new();
    assert!(matches!(
        context.eval_ecmascript("let await = 2; await + 1"),
        Ok(Value::Number(3.0))
    ));
    assert!(matches!(
        context.eval_ecmascript("return 1"),
        Err(EvalError::Syntax(_))
    ));
    assert!(matches!(
        context.eval_ecmascript("'use strict'; missing = 1"),
        Err(EvalError::Exception(Value::Object(error)))
            if matches!(error.get("name"), Some(Value::String(name)) if &*name == "ReferenceError")
    ));
}
