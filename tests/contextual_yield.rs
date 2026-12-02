use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn sloppy_yield_is_an_identifier_in_references_and_patterns() {
    let result = Context::new()
        .eval(
            r#"
            let yield;
            ({ yield } = { yield: 39 });
            function read(\u0079ield) {
                return { yield }.yield + 1;
            }
            const arrow = () => yield + 2;
            read(arrow())
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Number(42.0)));
}

#[test]
fn function_bodies_keep_their_own_yield_grammar() {
    for source in [
        "let yield = 1; yield;",
        "let yield = 1; \\u0079ield;",
        "function* g() { yield 1; const nested = () => yield; }",
        "function* g() { const nested = () => { return yield; }; }",
        "function* g() { function nested() { return {yield}; } }",
        "function yield() { return 1; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "'use strict'; yield;",
        "'use strict'; \\u0079ield;",
        "'use strict'; function yield() {}",
        "function* g() { var yield = 1; }",
        "function* g() { const nested = yield => 1; }",
        "function* g() { function yield() {} }",
        "function* g() { return {yield}; }",
        "function* g() { return {\\u0079ield}; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(compile("yield;", SourceKind::Module, None).is_err());
}
