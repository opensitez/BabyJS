use baby_js::{SourceKind, compile};

#[test]
fn conditional_and_loop_bodies_reject_declarations_without_blocks() {
    for source in [
        "if (flag) let x = 1;",
        "if (flag) {} else let x;",
        "if (flag) const x = 1;",
        "if (flag) class C {}",
        "if (flag) function* f() {}",
        "if (flag) async function f() {}",
        "'use strict'; if (flag) function f() {}",
        "while (flag) const x = 1;",
        "while (flag) function f() {}",
        "while (flag) let [x] = entries;",
        "do let x; while (flag);",
        "do class C {} while (flag);",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn statement_bodies_keep_blocks_sloppy_let_and_annex_b_if_functions() {
    for source in [
        "if (flag) function f() {}",
        "if (flag) {} else function f() {}",
        "if (flag) { let x = 1; } else { const x = 2; }",
        "while (flag) { class C {} }",
        "do { let x; } while (flag);",
        "while (flag) let\nother = 1;",
        "if (flag) let\n{}",
        "if (flag) async\nfunction f() {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
