use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile};

fn expression(source: &str) -> Expr {
    let body = compile(source, SourceKind::Script, None).unwrap();
    let [Stmt::Expr(expression)] = <[Stmt; 1]>::try_from(body).unwrap() else {
        panic!("expected one expression");
    };
    expression
}

#[test]
fn nested_new_preserves_constructor_arguments_and_member_precedence() {
    let Expr::New(outer, args) = expression("new new F(1)(2)") else {
        panic!("expected outer constructor");
    };
    assert!(matches!(args.as_slice(), [Expr::Num(2.0)]));
    assert!(matches!(*outer, Expr::New(inner, args)
        if matches!(&*inner, Expr::Id(name) if name.as_ref() == "F")
        && matches!(args.as_slice(), [Expr::Num(1.0)])));

    let Expr::New(callee, args) = expression("new new F().factory(3)") else {
        panic!("expected constructor around property access");
    };
    assert!(matches!(args.as_slice(), [Expr::Num(3.0)]));
    assert!(matches!(*callee, Expr::Member(receiver, name)
        if name.as_ref() == "factory" && matches!(*receiver, Expr::New(_, _))));

    assert!(matches!(expression("new F()(1)"), Expr::Call(callee, _)
        if matches!(*callee, Expr::New(_, _))));
    assert!(
        matches!(expression("new new RegExp"), Expr::New(callee, args)
        if args.is_empty() && matches!(*callee, Expr::New(_, _)))
    );
}

#[test]
fn nested_new_keeps_optional_chains_and_meta_properties_in_context() {
    for source in [
        "new (F?.factory)()",
        "new new F()()?.x",
        "function f() { return new new.target(); }",
        "function f() { return new.target?.name; }",
        "class Child extends new new Factory() {}",
        "class C extends B { constructor() { new (super())(); } }",
        "class C extends B { constructor() { new super.factory(); } }",
        "class C extends B { constructor() { new super[key](); } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "new F?.factory()",
        "new new F()?.x",
        "new new.target()",
        "function f() { return new new.\\u0074arget; }",
        "new new import('module')",
        "class C extends B { constructor() { new super(); } }",
        "class C extends B { constructor() { new new super().factory(); } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn nested_construction_runs_with_existing_runtime() {
    let value = Context::new()
        .eval(
            r#"
            function Factory() {
                return class Item { constructor(value) { this.result = value; } };
            }
            new new Factory()(42).result
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}
