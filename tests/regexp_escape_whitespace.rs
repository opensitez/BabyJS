use baby_js::{Context, EvalError, Value, regex::Regex};

#[test]
fn legacy_property_escape_letters_are_identity_escapes() {
    let result = Context::new().eval_ecmascript(
        r#"
        /^\P$/.test('P') && /^\p{3}$/.test('ppp') &&
          /^\p{Lu}$/.test('p{Lu}') && /^[\p\P]$/.test('P') &&
          /^\P{Lu}$/u.test('a') && !/^\P{Lu}$/u.test('A');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    assert!(matches!(
        Context::new().eval_ecmascript(r"/\P/u"),
        Err(EvalError::Syntax(_))
    ));
}

#[test]
fn whitespace_uses_ecmascript_code_points_in_all_exact_modes() {
    let yes = [
        0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0xa0, 0x1680, 0x2007, 0x2028, 0x2029, 0x202f, 0x205f,
        0x3000, 0xfeff,
    ];
    let no = [0, 0x85, 0x180e, 0x200b, 0x2060, 0xd800, 0x10];
    for flags in ["", "u", "v"] {
        let whitespace =
            Regex::new_utf16(&r"^\s+$".encode_utf16().collect::<Vec<_>>(), flags).unwrap();
        let other = Regex::new_utf16(&r"^\S+$".encode_utf16().collect::<Vec<_>>(), flags).unwrap();
        assert!(
            whitespace.exec_at_utf16(&yes, 0).unwrap().is_some(),
            "{flags}"
        );
        assert!(other.exec_at_utf16(&no, 0).unwrap().is_some(), "{flags}");
        assert_eq!(whitespace.exec_at_utf16(&no, 0).unwrap(), None, "{flags}");
        assert_eq!(other.exec_at_utf16(&yes, 0).unwrap(), None, "{flags}");
    }
}
