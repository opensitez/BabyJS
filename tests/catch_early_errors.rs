use baby_js::{SourceKind, compile};

#[test]
fn catch_binding_redeclarations_follow_the_body_scope() {
    for source in [
        "try {} catch (e) { let e; }",
        "try {} catch (e) { function e() {} }",
        "try {} catch ({x: e}) { class e {} }",
        "try {} catch ({x: e}) { if (flag) { var e; } }",
        "try {} catch ([e]) { for (var e of items) {} }",
        "try {} catch ([e, e]) {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "try {} catch (e) { var e; }",
        "'use strict'; try {} catch (e) { { var e; } }",
        "try {} catch (e) { for (var e of items) {} }",
        "try {} catch ([e]) { { let e; } }",
        "try {} catch ([e]) { function f() { var e; } }",
        "try {} catch { let e; } finally {}",
        "try {} finally {}",
        "let obj = { catch: 1, finally() {} }; obj.catch",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn try_clauses_and_lexical_let_are_early_errors() {
    for source in [
        "try {}",
        "try {} catch {} catch {}",
        "catch",
        "finally",
        "const value = catch;",
        "let\nlet;",
        "const\nlet = 1;",
        "{ let {key: let} = object; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "var let;",
        "let {let: key} = object;",
        "try {} catch (let) {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
