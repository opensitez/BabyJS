use baby_js::{Context, SourceKind, Value, compile_ecmascript};

#[test]
fn let_is_a_sloppy_identifier_in_expression_loop_heads() {
    let result = Context::new().eval(
        r#"
        var let = 0;
        for (let = 1; let < 3; let++) {}
        var number = let;
        for (let in {key: true}) {}
        var name = let;
        for (l\u0065t of [3]) {}
        number === 3 && name === 'key' && let === 3
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    for source in [
        "var let; for (let; ;) break;",
        "var let; let in {key: 1};",
        "for (let of of values) {}",
        "for (let [key] of values) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "for (let of []) {}",
        "for (let let of []) {}",
        "for (let[0] in {}) {}",
        "'use strict'; for (let; ;) break;",
        "async function f() { let\n await 0; }",
        "function* f() { let\n yield 0; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn future_reserved_word_escapes_can_only_spell_sloppy_identifiers() {
    let result = Context::new().eval(
        r#"
        var impl\u0065ments = 3;
        var l\u0065t = 4;
        impl\u0065ments + l\u0065t
        "#,
    );
    assert!(matches!(result, Ok(Value::Number(7.0))), "{result:?}");
    for source in [
        r#"'use strict'; var impl\u0065ments = 3;"#,
        r#"'use strict'; (l\u0065t);"#,
        r"function* f() { var y\u0069eld; }",
        r"let l\u0065t;",
        r"var cl\u0061ss;",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript(r"var interfa\u0063e;", SourceKind::Module, None).is_err());
}
