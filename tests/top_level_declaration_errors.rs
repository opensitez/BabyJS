use baby_js::{SourceKind, compile};

#[test]
fn script_and_function_body_check_lexical_and_var_collisions() {
    for source in [
        "let x; let x;",
        "let x; if (flag) { var x; }",
        "let x; function x() {}",
        "function f() { let x; const x = 1; }",
        "function f() { class X {} for (var X of items) {} }",
        "function f() { function inner() {} let inner; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "'use strict'; function repeated() {} function repeated() {}",
        "function f() { 'use strict'; function inner() {} var inner; }",
        "let x; function nested() { var x; }",
        "function f() { let x; { let x; } }",
        "function f(x) { var x; function x() {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn body_lexical_names_are_checked_against_original_formal_names() {
    for source in [
        "function f(x) { let x; }",
        "function f({x}) { class x {} }",
        "function f(...x) { const x = 1; }",
        "function f({a: {x}} = {}) { let x; }",
        "((x) => { const x = 1; })",
        "(({x}) => { let x; })",
        "class C { method(x) { let x; } }",
        "({ set value(x) { let x; } })",
        "async function* g({x}) { let x; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function f(x) { { let x; } }",
        "function f({x}) { var x; }",
        "({ method(x) { { const x = 1; } } })",
        "(({x}) => { { let x; } })",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn module_imports_and_function_declarations_are_lexical() {
    for source in [
        "import x from 'lib'; let x;",
        "import {one as x, two as x} from 'lib';",
        "import x from 'lib'; { var x; }",
        "export function x() {} function x() {}",
        "function x() {} var x;",
        "export default 1; export default 2;",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "import x from 'lib'; function f() { var x; }",
        "let x; export {x};",
        "var x; var x; export {x};",
        "import 'lib'; export function f() {}",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}
