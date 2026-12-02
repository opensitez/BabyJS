use baby_js::{Context, EvalError, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn legacy_literal_and_constructed_reversed_ranges_throw_syntax_error() {
    assert!(matches!(
        Context::new().eval_ecmascript(r"/[\10b-G]/"),
        Err(EvalError::Syntax(_))
    ));
    assert!(matches!(
        Context::new().eval_ecmascript("/[😀-A]/"),
        Err(EvalError::Syntax(_))
    ));
    check(
        r#"
        let errors = 0;
        for (const [pattern, flags] of [['[\\10b-G]', ''], ['[\\u0062-G]', ''],
            ['[a--]', ''], ['[\\d-a]', 'u'], ['\\x', 'u'], ['[\\c_]', 'u']]) {
          try { new RegExp(pattern, flags); }
          catch (error) { if (error instanceof SyntaxError) errors++; }
        }
        errors === 6;
    "#,
    );
}

#[test]
fn legacy_class_ranges_and_class_escape_endpoints_match_utf16() {
    check(
        r#"
        /^[\x30-\x39]$/.test('4') && !/^[\x30-\x39]$/.test('a') &&
          /^[😀]$/.test('\uD83D') && !/^[😀]$/.test('😀') &&
          /^[\d-a-z]$/.test('z') && !/^[\d-a-z]$/.test('b') &&
          /^[a-\d]$/.test('-') && /^[a-\d]$/.test('7') &&
          /^[\c0-\c_]$/.test('\x15') && /^[\c!]$/.test('\\') &&
          /^[\c!]$/.test('c') && /^[\8]$/.test('8') && /[z\-a]/.test('-');
    "#,
    );
}

#[test]
fn incomplete_legacy_escapes_are_identity_escapes_or_literal_backslash() {
    check(
        r#"
        /^\x$/.test('x') && /^\u12$/.test('u12') && /^[\xz]$/.test('x') &&
          /^\c*$/.test('\\') && /^\c*$/.test('\\ccc') && !/^\c*$/.test('c') &&
          'x'.split(/\x/).length === 2 && 'x'.split(/\X/).length === 1;
    "#,
    );
}
