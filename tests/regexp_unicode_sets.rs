use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn v_mode_set_algebra_uses_nested_operands_and_whole_string_membership() {
    check(
        r#"
        const consonant = /[[a-z]--[aeiou]]/v;
        const hexLetter = /[\p{ASCII_Hex_Digit}&&[A-z]&&[^G-z]]/v;
        consonant.test('z') && !consonant.test('e') && !consonant.test('6') &&
          hexLetter.test('D') && !hexLetter.test('3') && !hexLetter.test('G') &&
          /^[\q{ab|a}&&\q{ab}]$/v.test('ab') &&
          !/^[\q{ab|a}&&\q{ab}]$/v.test('a') &&
          /^[\q{ab|a}--[a]]$/v.test('ab') &&
          !/^[\q{ab|a}--[a]]$/v.test('a') &&
          /[\q{a|b}--b]/v.test('a') && !/[^\q{a|b}]/v.test('a') &&
          /[[^a]&&[b-c]]/v.test('b') && !/[[^a]&&[b-c]]/v.test('z') &&
          /[\s]/v.test('\uFEFF') && !/[\s]/v.test('\u0085') && /^\S$/v.test('\u0085');
    "#,
    );
}

#[test]
fn string_class_members_try_longest_first_then_backtrack() {
    check(
        r#"
        const longest = /[\q{a|ab|abc}]/v.exec('abc');
        const fallback = /[\q{ab|a}]b/v.exec('ab');
        const empty = /x[\q{|abc}]y/v.test('xy');
        const order = /[\q{z|za}b]/v.exec('za');
        longest[0] === 'abc' && fallback[0] === 'ab' && empty && order[0] === 'za' &&
          !/[\q{a|ab}--\q{a|ab}]/v.test('ab');
    "#,
    );
}

#[test]
fn string_properties_mix_with_character_properties_and_count_utf16() {
    check(
        r#"
        const keycap = '7\uFE0F\u20E3';
        const keycapSet = /\p{Emoji_Keycap_Sequence}/v;
        const emoji = /\p{Basic_Emoji}/v;
        const scoped = /[\p{Emoji_Keycap_Sequence}--\q{8\uFE0F\u20E3}]/v;
        const sticky = /[\q{😀x|😀}]/dvy;
        const match = sticky.exec('😀x');
        keycapSet.test(keycap) && !keycapSet.test('7\u20E3') &&
          emoji.test('😀') && emoji.test('♥\uFE0F') && !emoji.test('♥') &&
          scoped.test(keycap) && !scoped.test('8\uFE0F\u20E3') &&
          sticky.unicodeSets && !sticky.unicode && sticky.lastIndex === 3 &&
          match[0] === '😀x' && match.indices[0][1] === 3 &&
          /[\uD800]/v.test('\uD800') && !/[\uD800-\uDFFF]/v.test('😀') &&
          new RegExp('[\\q{xy|z}&&\\q{xy}]', 'v').test('xy');
    "#,
    );
}

#[test]
fn matcher_limits_remain_explicit() {
    let bad_escape = r"\a".encode_utf16().collect::<Vec<_>>();
    assert!(Regex::new_utf16(&bad_escape, "v").is_err());
    let source = r"^[\p{ASCII}--\d]+$".encode_utf16().collect::<Vec<_>>();
    let pattern = Regex::new_utf16(&source, "v").unwrap();
    let input = vec![u16::from(b'a'); 2_000];
    assert_eq!(
        pattern.exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((0, 2_000))])
    );
}
