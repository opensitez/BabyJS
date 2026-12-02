use baby_js::{SourceKind, compile};

#[test]
fn statement_restrictions_account_for_line_terminators_and_switch_boundaries() {
    for source in [
        "function f() { throw\n1; }",
        "function f() { throw /*\r*/ 1; }",
        "function f() { throw /*\u{2028}*/ 1; }",
        "switch (n) { default: break; case 1: break; default: break; }",
        "(debugger);",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function f() { throw /* same line */ 1; }",
        "function f() { throw (\n1); }",
        "switch (n) { default: switch (m) { default: break; } }",
        "switch (n) { case 0: default: case 1: break; }",
        "({debugger: 1}).debugger",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn private_names_require_a_member_access_or_relational_brand_check() {
    for source in [
        "class C { #x; m() { return #x in #x in this; } }",
        "class C { #x; m() { return !#x in this; } }",
        "class C { #x; m() { return 1 + #x in this; } }",
        "class C { #x; m() { return typeof #x in this; } }",
        "class C { #x; m() { const {#x: value} = this; } }",
        "class C { #x; m() { ({#x: value} = this); } }",
        "class C { #x; m() { return {get #x() { return 1; }}; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "class C { #x; m(obj) { return #x in obj; } }",
        "class C { #x; m(obj) { return !(#x in obj); } }",
        "class C { #x; m(obj) { return #x in (#x in obj); } }",
        "class C { #x; m(obj) { return #x in obj in obj; } }",
        "class C { get #x() { return 1; } m() { return this.#x; } }",
        "const {'#x': value} = {'#x': 1};",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn shorthand_properties_require_identifier_references() {
    for source in [
        "({this})",
        "({false})",
        "({true})",
        "({null})",
        "({return})",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "({this: 1, false: 2, true() {}, null: 3, return: 4})",
        "'use strict'; ({eval, arguments})",
        "({let, async})",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
