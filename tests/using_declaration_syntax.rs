use baby_js::{SourceKind, Stmt, UsingMode, compile_ecmascript};

#[test]
fn resource_declarations_retain_their_disposal_mode_and_binding_list() {
    let program = compile_ecmascript(
        "using a = null, b = null; await using c = null;",
        SourceKind::Module,
        None,
    )
    .unwrap();
    assert!(matches!(
        program.as_slice(),
        [Stmt::Using(UsingMode::Sync, sync), Stmt::Using(UsingMode::Async, asynchronous)]
            if sync.len() == 2 && asynchronous.len() == 1
    ));
    for source in [
        "{ using resource = null; }",
        "function f() { using resource = null; }",
        "async function f() { await using resource = null; }",
        "class C { static { using resource = null; } }",
        "switch (true) { case true: { using resource = null; } }",
        "var using, let; { using\n let = 1; }",
        "async function f() { var using, let; await using\n let = 1; }",
        "var using = []; using[0] = 1;",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn resource_declarations_obey_scope_context_and_binding_errors() {
    for source in [
        "using resource = null;",
        "function f() { await using resource = null; }",
        "async function f() { await\nusing resource = null; }",
        "function f() { using resource; }",
        "function f() { using resource = null, [other] = null; }",
        "function f() { using resource = null, resource = null; }",
        "function f(resource) { using resource = null; }",
        "function f() { using resource = null; var resource; }",
        "try {} catch (resource) { using resource = null; }",
        "class C { static { using resource = null; let resource; } }",
        "if (p) using resource = null;",
        "label: using resource = null;",
        "switch (true) { case true: using resource = null; }",
        r"{ us\u0069ng resource = null; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(
        compile_ecmascript(
            "using resource = null; export {resource};",
            SourceKind::Module,
            None
        )
        .is_ok()
    );
    assert!(compile_ecmascript("export using resource = null;", SourceKind::Module, None).is_err());
}
