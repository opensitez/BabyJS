use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn unicode_simple_case_folding_covers_ranges_captures_and_word_boundaries() {
    check(
        r#"
        /^[a-z]+$/iu.test('Kſ') && !/^[a-z]+$/i.test('Kſ') &&
          /^(?<letter>s)\k<letter>$/iu.test('ſS') &&
          /^\u0390$/iv.test('\u1FD3') && /^\u13A0$/iu.test('\uAB70') &&
          /^\u1E9E$/iu.test('\u00DF') && !/^\u00DF$/iu.test('ss') &&
          /^i$/iu.test('I') && !/^i$/iu.test('\u0130') && !/^i$/iu.test('\u0131') &&
          /^\b\w+\b$/iv.test('Kſ') && /^\W$/v.test('K') &&
          /^\p{ASCII}$/iv.test('K') && !/^\P{ASCII}$/iv.test('K') &&
          !/^[^\p{ASCII}]$/iv.test('ſ') && /^\P{ASCII}$/iu.test('K');
    "#,
    );
}

#[test]
fn legacy_ignore_case_ranges_include_inverse_canonical_mappings() {
    check(
        r#"
        /^[µ-¶]$/i.test('Μ') && /^[µ-¶]$/i.test('μ') &&
            !/^[^µ-¶]$/i.test('Μ') && /^[µ-¶]+$/i.test('µΜμ') &&
            /^[ϐ-ϑ]$/i.test('β') && /^[ς-σ]$/i.test('Σ') &&
            /^[a-z]$/i.test('Z') && /^[A-Z]$/i.test('a') &&
            !/^[a-z]$/i.test('ſ') && !/^[a-z]$/i.test('K') &&
            !/^[ẞ-ẟ]$/i.test('ß') && /^[ẞ-ẟ]$/iu.test('ß');
        "#,
    );
}

#[test]
fn v_mode_folds_each_set_operand_before_algebra_and_strings_keep_their_width() {
    check(
        r#"
        /^[a&&A]$/iv.test('a') && !/^[a--A]$/iv.test('a') &&
          /^[[^a]&&[A-Z]]$/iv.test('b') && !/^[[^a]&&[A-Z]]$/iv.test('A') &&
          /^(?i:[a&&A])$/v.test('A') && !/^(?-i:[a&&A])$/iv.test('a') &&
          /^[\q{Ks|ss}]+$/iv.test('KſkS') &&
          /^[\q{a}&&A]$/iv.test('A') && /^[\q{a}]$/iv.test('A') &&
          !/^[\q{ss}]$/iv.test('ß') && /^[\p{RGI_Emoji}--\q{👍🏽}]$/iv.test('😀') &&
          !/^[\p{RGI_Emoji}--\q{👍🏽}]$/iv.test('👍🏽');
    "#,
    );
}
