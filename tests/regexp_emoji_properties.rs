use baby_js::{Context, Value};

#[test]
fn emoji_sequence_properties_exclude_unqualified_and_unlisted_sequences() {
    let result = Context::new().eval_ecmascript(
        r#"
        const flag = /^\p{RGI_Emoji_Flag_Sequence}$/v;
        const modifier = /^\p{RGI_Emoji_Modifier_Sequence}$/v;
        const tag = /^\p{RGI_Emoji_Tag_Sequence}$/v;
        const zwj = /^\p{RGI_Emoji_ZWJ_Sequence}$/v;
        const rgi = /^\p{RGI_Emoji}$/v;
        const england = '\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}';
        flag.test('🇨🇦') && !flag.test('🇦🇦') &&
          modifier.test('👍🏽') && !modifier.test('😀🏽') &&
          tag.test(england) && !tag.test(england.slice(0, -2)) &&
          zwj.test('👩‍⚕️') && !zwj.test('👩‍⚕') && !zwj.test('😀‍😀') &&
          rgi.test('👍🏽') && rgi.test('🏽') && rgi.test('❤️') &&
          rgi.test('7\uFE0F\u20E3') && !rgi.test('❤') && !rgi.test('7\u20E3') &&
          /^[\p{RGI_Emoji}--\p{RGI_Emoji_Flag_Sequence}]$/v.test('👍🏽') &&
          !/^[\p{RGI_Emoji}--\p{RGI_Emoji_Flag_Sequence}]$/v.test('🇨🇦');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
