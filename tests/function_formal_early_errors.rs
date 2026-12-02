use baby_js::{SourceKind, compile};

#[test]
fn strict_functions_validate_names_and_duplicate_simple_formals_after_directives() {
    for source in [
        "'use strict'; function eval() {}",
        "function arguments() { 'use strict'; }",
        "const x = function eval() { 'use strict'; };",
        "const x = async function arguments() { 'use strict'; };",
        "'use strict'; function f(x, x) {}",
        "function f(x, x) { 'use strict'; }",
        "const f = function (x, x) { 'use strict'; };",
        "function* f(yield) {}",
        "function f(null) {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function eval(x, x) {}",
        "const f = function arguments(x, x) {};",
        "class C { eval(x) {} }",
        "const object = { arguments(x) {} };",
        "'use strict'; function f() { 'value'; return 1; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    assert!(compile("function f(x, x) {}", SourceKind::Module, None).is_err());
}

#[test]
fn arrows_enforce_unique_formals_and_the_line_break_restriction() {
    for source in [
        "(x, x) => x",
        "async (x, x) => x",
        "(x, x) => { return x; }",
        "null => null",
        "'use strict'; arguments => 1",
        "'use strict'; (eval) => 1",
        "x\n=> x",
        "(x)\n=> x",
        "async (x)\n=> x",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "eval => 1",
        "async (x) => x",
        "x =>\nx",
        "(x) /* comment */ => x",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
