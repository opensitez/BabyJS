use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn unicode_property_escapes_use_general_category_script_and_script_extensions() {
    check(
        r#"
        /\p{General_Category=Decimal_Number}/u.test('٣') && /\p{Nd}/u.test('٣') &&
          /\p{sc=Grek}/u.test('λ') && !/\p{Script=Hiragana}/u.test('ー') &&
          /\p{scx=Hira}/u.test('ー') &&
          !/\p{scx=Grek}/u.test('a') &&
          /[\p{scx=Hira}\p{Nd}]/u.test('ー') && /[\p{scx=Hira}\p{Nd}]/u.test('٣');
    "#,
    );
}

#[test]
fn binary_properties_and_their_negations_handle_surrogates_and_astral_characters() {
    check(
        r#"
        const lone = '\uD800';
        const matched = ('A' + lone + '😀').match(/\P{ASCII}/gu);
        /\p{Alphabetic}/u.test('é') && new RegExp('\\p{Alpha}', 'u').test('λ') &&
          /\p{Emoji}/u.test('😀') && !/\p{Assigned}/u.test('\u0378') &&
          /\p{Any}/u.test(lone) && /\p{Cs}/u.test(lone) && !/\p{Cs}/u.test('😀') &&
          /\p{space}/u.test(' ') && /[^\p{ASCII}]/u.test('λ') &&
          matched.length === 2 && matched[0] === lone && matched[1] === '😀';
    "#,
    );
}

#[test]
fn case_insensitive_property_complements_fold_in_the_order_selected_by_the_flags() {
    check(
        r#"
        /^\p{Lu}$/iu.test('a') && /^\p{Lu}$/iv.test('a') &&
          /^\P{Lu}$/iu.test('a') && !/^\P{Lu}$/iv.test('a') &&
          /^\P{Lu}$/iv.test('0') && !/^[^\p{Lu}]$/iu.test('a') &&
          /^[^\p{Lu}]$/iv.test('0') &&
          /(?i:\p{Lu})/u.test('a') && !/(?-i:\p{Lu})/iu.test('a') &&
          /[\p{Lu}&&\p{Ll}]/iv.test('A') && !/[\p{Lu}&&\p{Ll}]/v.test('A') &&
          !/[\p{Lu}--\q{A}]/iv.test('a') && /[\p{Lu}--\q{A}]/iv.test('b');
    "#,
    );
}
