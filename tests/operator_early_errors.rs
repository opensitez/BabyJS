use baby_js::{SourceKind, compile};

#[test]
fn assignment_and_update_validate_identifier_targets() {
    for source in [
        "true = 1",
        "false += 1",
        "(null) ??= value",
        "'use strict'; eval = callback",
        "'use strict'; (arguments) ||= []",
        "'use strict'; f()++",
        "class C { method() { ++f() } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "eval = callback",
        "arguments = []",
        "'use strict'; obj.eval = callback",
        "'use strict'; obj.arguments++",
        "f()++",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn only_unqualified_identifier_delete_is_a_strict_syntax_error() {
    for source in [
        "'use strict'; delete x",
        "'use strict'; delete ((x))",
        "'use strict'; delete eval",
        "'use strict'; delete arguments",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "delete x",
        "'use strict'; delete obj.key",
        "'use strict'; delete (0, x)",
        "'use strict'; delete true",
        "'use strict'; delete null",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    assert!(compile("delete binding", SourceKind::Module, None).is_err());
}
