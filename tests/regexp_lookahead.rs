use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn positive_lookahead_is_atomic_and_exposes_its_first_captures() {
    check(
        r#"
        const result = /(?=(a+))a*b\1/.exec('baabac');
        const named = /^(?=(?<x>😀))\k<x>$/du.exec('😀');
        result.index === 2 && result[0] === 'aba' && result[1] === 'a' &&
          named.groups.x === '😀' && named.indices.groups.x[1] === 2 &&
          /^(?=(a))\1$/.test('a') && !/^(?=(a+))a\1$/.test('aaa');
    "#,
    );
}

#[test]
fn negative_and_failed_assertions_restore_capture_state() {
    check(
        r#"
        const missed = /^(?!a(?<x>b))a$/d.exec('a');
        const fallback = /^(?=(a))b|a$/.exec('a');
        missed.groups.x === undefined && missed.indices.groups.x === undefined &&
          fallback[1] === undefined && !/^(?!a(?<x>b))ab$/.test('ab') &&
          /^(?!(a))\1b$/.test('b') && /^(?=a)?a$/.test('a');
    "#,
    );
}

#[test]
fn unicode_quantification_remains_invalid_and_limits_are_not_success() {
    let quantifier = "^(?=a)?a$".encode_utf16().collect::<Vec<_>>();
    assert!(Regex::new_utf16(&quantifier, "u").is_err());
    let source = "^(?!(a+)+b)a+".encode_utf16().collect::<Vec<_>>();
    let pattern = Regex::new_utf16(&source, "").unwrap();
    assert_eq!(
        pattern.exec_at_utf16(&vec![u16::from(b'a'); 100], 0),
        Err("regular expression execution limit")
    );
}
