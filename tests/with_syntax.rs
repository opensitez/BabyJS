use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile_ecmascript};

#[test]
fn with_parses_an_object_expression_and_a_statement_in_sloppy_code() {
    let script = compile_ecmascript(
        "with (source) { var value = key; }",
        SourceKind::Script,
        None,
    )
    .unwrap();
    assert!(
        matches!(script.as_slice(), [Stmt::With(Expr::Id(name), body)]
            if name.as_ref() == "source" && matches!(body.as_ref(), Stmt::Block(_)))
    );
    for source in [
        "with ({}) /abc/.test('abc');",
        "while (true) with ({}) break;",
        "function f() { with ({}) return 1; }",
        "obj.with({}) / 2;",
        "let value; with ({}) { var other; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn with_has_the_standard_strict_and_statement_body_early_errors() {
    for source in [
        "'use strict'; with ({}) {}",
        "function f() { 'use strict'; with ({}) {} }",
        "class C { m() { with ({}) {} } }",
        "with ({}) const value = 1;",
        "with ({}) function f() {}",
        "with ({}) break;",
        "let value; with ({}) { var value; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript("with ({}) {}", SourceKind::Module, None).is_err());
}

#[test]
fn with_executes_object_evaluation_and_var_initialization() {
    let mut context = Context::new();
    let outcome = context.eval("var n = 0; with (++n) { n += 1; } n;");
    assert!(matches!(outcome, Ok(Value::Number(2.0))), "{outcome:?}");
}
