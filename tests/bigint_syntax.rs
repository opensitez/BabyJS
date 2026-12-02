use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile};

#[test]
fn bigint_ast_preserves_exact_magnitude_in_each_radix() {
    for (source, expected) in [
        ("0n", "0"),
        ("9_007_199_254_740_993n", "9007199254740993"),
        ("0b10_101n", "21"),
        ("0o1_000n", "512"),
        ("0X1_0000000000000000n", "18446744073709551616"),
    ] {
        let body = compile(source, SourceKind::Script, None).unwrap();
        let [Stmt::Expr(Expr::BigInt(value))] = body.as_slice() else {
            panic!("expected one BigInt literal in {source}");
        };
        assert_eq!(value.to_string(), expected, "{source}");
    }
    let body = compile("-1n / 2n", SourceKind::Script, None).unwrap();
    let [Stmt::Expr(Expr::Bin("/", lhs, rhs))] = body.as_slice() else {
        panic!("expected division, not a regexp");
    };
    assert!(matches!(lhs.as_ref(), Expr::Unary("-", value) if matches!(&**value, Expr::BigInt(_))));
    assert!(matches!(rhs.as_ref(), Expr::BigInt(_)));
}

#[test]
fn bigint_property_names_are_exact_decimal_strings() {
    let value = Context::new()
        .eval(
            r#"
            const obj = { 0x10000000000000000n: 40, get 1n() { return 2; } };
            const { 0x10000000000000000n: value } = obj;
            class C { get 0b10n() { return value; } }
            new C()["2"] + obj["1"]
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}

#[test]
fn bigint_suffix_boundaries_and_numeric_separators_are_validated() {
    for source in [
        "0n.toString()",
        "1_2n / 3n",
        "({ async 0x11n() {}, get 6n() {} })",
        "class C { 1n = 3; get 0b101n() { return 5; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }

    for source in [
        ".1n",
        "1.0n",
        "1e3n",
        "00n",
        "01n",
        "0_1n",
        "0xn",
        "0b2n",
        "0o8n",
        "0x_FFn",
        "0xFF_n",
        "1__2n",
        "1_n",
        "1n2",
        "1nname",
        r"1n\u0061",
        "1N",
        "({1n})",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
