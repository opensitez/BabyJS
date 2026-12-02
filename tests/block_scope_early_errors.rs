use baby_js::{SourceKind, compile};

#[test]
fn block_and_case_lexical_redeclarations_are_early_errors() {
    for source in [
        "{ let x; let x; }",
        "{ let x; const {a: x} = {}; }",
        "{ class x {} let x; }",
        "{ async function f() {} function f() {} }",
        "{ function* f() {} function f() {} }",
        "'use strict'; { function f() {} function f() {} }",
        "switch (0) { case 0: let x; default: const x = 1; }",
        "switch (0) { case 0: class X {} case 1: let X; }",
        "switch (0) { case 0: async function f() {} default: function f() {} }",
        "'use strict'; switch (0) { case 0: function f() {} default: function f() {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(
        compile(
            "{ function f() {} function f() {} }",
            SourceKind::Module,
            None
        )
        .is_err()
    );
}

#[test]
fn scope_validation_distinguishes_nested_var_and_nested_lexical_names() {
    for source in [
        "{ let x; if (flag) { var x; } }",
        "{ var {a: x} = {}; const x = 1; }",
        "{ let x; for (var x of entries) {} }",
        "{ class X {} label: { var X; } }",
        "switch (0) { case 0: let x; default: { var x; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "{ let x; { const x = 1; } }",
        "{ let x; function nested() { var x; } }",
        "{ let x; for (let x of entries) {} }",
        "{ function f() {} function f() {} }",
        "switch (0) { case 0: function f() {} default: function f() {} }",
        "switch (0) { case 0: { let x; } default: { let x; } }",
        "switch (0) { case 0: var x; default: var x; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
