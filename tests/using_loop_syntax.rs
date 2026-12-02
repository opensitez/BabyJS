use baby_js::{BindingPattern, SourceKind, Stmt, UsingMode, compile_ecmascript};

#[test]
fn resource_for_heads_keep_disposal_and_iteration_modes() {
    let program = compile_ecmascript(
        "for (using item of values) {} for await (await using of of values) {}",
        SourceKind::Module,
        None,
    )
    .unwrap();
    assert!(matches!(
        program.as_slice(),
        [
            Stmt::ForUsingOf {
                mode: UsingMode::Sync,
                await_iteration: false,
                binding: BindingPattern::Name(item),
                ..
            },
            Stmt::ForUsingOf {
                mode: UsingMode::Async,
                await_iteration: true,
                binding: BindingPattern::Name(of),
                ..
            },
        ] if item.as_ref() == "item" && of.as_ref() == "of"
    ));

    let program = compile_ecmascript(
        "for (using of of[0]) {} for (using of = null; false;) {}",
        SourceKind::Script,
        None,
    )
    .unwrap();
    assert!(matches!(
        program.as_slice(),
        [Stmt::ForOf(None, BindingPattern::Name(using), _, _, false), Stmt::For(Some(init), ..)]
            if using.as_ref() == "using" && matches!(init.as_ref(), Stmt::Using(UsingMode::Sync, _))
    ));
    assert!(
        compile_ecmascript(
            "async function f() { for (await using x = null; false;) break; }",
            SourceKind::Script,
            None,
        )
        .is_ok()
    );
}

#[test]
fn resource_iteration_bindings_respect_for_head_early_errors() {
    for source in [
        "for (using item in values) {}",
        "for (using item = null of values) {}",
        "for (using item of values) { var item; }",
        "for (using let of values) {}",
        "for (using item = null, item = null; false;) {}",
        "for (using item = null; false;) { var item; }",
        "async function f() { for await (using item = null; false;) {} }",
        "function f() { for (await using item of values) {} }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
