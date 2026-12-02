use baby_js::{Context, Value, regex::Regex};

#[test]
fn long_braced_escapes_keep_their_original_source() {
    let zeroes = "0".repeat(70_000);
    let pattern = format!(r"^\u{{{zeroes}41}}[\u{{{zeroes}}}]$");
    let mut context = Context::new();
    context.set_global("pattern", Value::String(pattern.as_str().into()));
    let source = format!(
        r#"
        const literal = /{pattern}/u;
        const constructed = new RegExp(pattern, 'u');
        literal.test('A\0') && constructed.test('A\0') &&
            literal.source === pattern && constructed.source === pattern;
        "#,
    );
    let result = context.eval_ecmascript(&source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn long_unicode_escapes_compile_in_capture_names_and_set_strings() {
    let zeroes = "0".repeat(70_000);
    for (pattern, flags) in [
        (format!(r"(?<\u{{{zeroes}61}}>x)\k<a>"), "u"),
        (format!(r"[\q{{\u{{{zeroes}78}}x}}]"), "v"),
    ] {
        let units: Vec<_> = pattern.encode_utf16().collect();
        let compiled = Regex::new_utf16(&units, flags).unwrap();
        let input = [u16::from(b'x'); 2];
        assert_eq!(compiled.original_utf16(), Some(units.as_slice()));
        assert_eq!(
            compiled.exec_at_utf16(&input, 0).unwrap().unwrap()[0],
            Some((0, 2))
        );
    }
}

#[test]
fn normalization_preserves_the_meaningful_pattern_limit() {
    let zeroes = "0".repeat(70_000);
    for (pattern, flags) in [
        ("a".repeat(70_000), "u"),
        (format!(r"\u{{{zeroes}41}}"), ""),
        (format!(r"\\u{{{zeroes}41}}"), "u"),
        (format!(r"\u{{{zeroes}41}}{}", "a".repeat(70_000)), "v"),
    ] {
        let units: Vec<_> = pattern.encode_utf16().collect();
        assert!(matches!(
            Regex::new_utf16(&units, flags),
            Err(message) if message == "regular expression pattern length limit"
        ));
    }
}
