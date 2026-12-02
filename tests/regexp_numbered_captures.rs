use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn numbered_references_work_with_named_forward_and_unmatched_captures() {
    check(
        r#"
        const named = /^(?<x>.)\1$/u.exec('😀😀');
        const forward = /^\2(a)(b)\1\2$/u.exec('abab');
        const absent = /^(?:(a)|b)\1$/u.exec('b');
        named.groups.x === '😀' && forward[0] === 'abab' &&
          absent[1] === undefined && !/^(?<x>.)\1$/u.test('😀a') &&
          /^(a)\1$/i.test('aA') && /^\1(a)$/.test('a') &&
          /^(a\1)\1$/u.test('aa') && /^(?:(a)|(b))+\1\2$/.test('abb');
    "#,
    );
}

#[test]
fn legacy_decimal_escapes_use_full_reference_numbers_or_octal_prefixes() {
    check(
        r#"
        /^(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)\10$/.test('abcdefghijj') &&
          /^(a)\10$/.test('a\x08') && /^(a)\18$/.test('a\x018') &&
          /^\400$/.test(' 0') && /^\377$/.test('\xFF') &&
          /^\08$/.test('\x008') && /^\899$/.test('899') &&
          /^(a)[\1]$/.test('a\x01') && /^[\9]$/.test('9') &&
          /^\0$/u.test('\0');
    "#,
    );
}

#[test]
fn direct_unicode_matcher_rejects_out_of_range_and_class_references() {
    for source in [r"(a)\2", r"\01", r"(a)[\1]"] {
        let utf16 = source.encode_utf16().collect::<Vec<_>>();
        assert!(Regex::new_utf16(&utf16, "u").is_err(), "{source}");
    }
}
