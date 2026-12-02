use baby_js::{Context, EvalError, Value, regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn ordinary_regexp_literals_have_fresh_state_and_capture_arrays() {
    check(
        r#"
        function create() { return /a(b)?/g; }
        const regexp = create();
        const first = regexp.exec('za ab');
        const second = regexp.exec('za ab');
        const desc = Object.getOwnPropertyDescriptor(regexp, 'lastIndex');
        regexp !== create() && regexp instanceof RegExp &&
          regexp.constructor === RegExp && Object.prototype.toString.call(regexp) === '[object RegExp]' &&
          first[0] === 'a' && first[1] === undefined && first.index === 1 &&
          first.input === 'za ab' && first.groups === undefined &&
          second[0] === 'ab' && second[1] === 'b' && second.index === 3 &&
          desc.value === 5 && desc.writable && !desc.enumerable && !desc.configurable &&
          regexp.exec('za ab') === null && regexp.lastIndex === 0;
        "#,
    );
}

#[test]
fn large_decimal_quantifiers_keep_their_bounds() {
    check(
        r#"
        let reversed = false;
        try {
          new RegExp('a{18446744073709551618,18446744073709551617}', 'u');
        } catch (error) {
          reversed = error instanceof SyntaxError;
        }
        reversed &&
          !/^a{4294967296}$/.test('a{4294967296}') &&
          !/^a{4294967296}$/u.test('aaa') &&
          /^a{2,4294967296}$/u.test('aaa') &&
          /^a{0002,00018446744073709551616}$/u.test('aaa') &&
          !/^a{18446744073709551616,}$/u.test('aaa') &&
          /^a{4294967296,no}$/.test('a{4294967296,no}');
        "#,
    );
}

#[test]
fn raw_utf16_patterns_and_captures_do_not_turn_into_replacement_characters() {
    check(
        r#"
        const lone = '\uD800';
        const raw = eval('/(' + lone + ')/gu');
        const input = '😀' + lone + '\uFFFD';
        const found = raw.exec(input);
        const end = raw.lastIndex;
        raw.source === '(' + lone + ')' && raw.flags === 'gu' &&
          found[0] === lone && found[1] === lone && found.input === input &&
          found.index === 2 && end === 3 && !raw.test('\uFFFD') && raw.lastIndex === 0 &&
          /[\uD800-\uDFFF]/.test('😀') && !/[\uD800-\uDFFF]/u.test('😀') &&
          /\uD800/u.test(lone) && /\u{1F600}/u.test('😀') && /\uD83D\uDE00/u.test('😀');
        "#,
    );
}

#[test]
fn sticky_unicode_indices_and_overridden_exec_follow_the_js_protocol() {
    check(
        r#"
        const regexp = /./uy;
        regexp.lastIndex = 1;
        const pair = regexp.exec('😀x');
        const tail = regexp.exec('😀x');
        let called = '';
        const other = { exec(text) { called = text; return null; } };
        const overridden = RegExp.prototype.test.call(other, 7);
        pair.index === 0 && pair[0] === '😀' &&
          tail.index === 2 && tail[0] === 'x' && regexp.lastIndex === 3 &&
          !regexp.test('😀x') && regexp.lastIndex === 0 && !overridden && called === '7';
        "#,
    );
}

#[test]
fn bounded_utf16_matching_keeps_the_legacy_scalar_entry_point() {
    let legacy = regex::Regex::new("😀", "").unwrap();
    assert_eq!(legacy.exec_at(&['x', '😀'], 0), Some(vec![Some((1, 2))]));
    let pathological =
        regex::Regex::new_utf16(&"(a+)+b".encode_utf16().collect::<Vec<_>>(), "").unwrap();
    assert_eq!(
        pathological.exec_at_utf16(&vec![u16::from(b'a'); 400], 0),
        Err("regular expression execution limit")
    );
}

#[test]
fn repeat_captures_are_reset_and_nesting_limit_is_explicit() {
    check(
        r#"
        const match = /(a(b)?)+/.exec('aba');
        match[0] === 'aba' && match[1] === 'a' && match[2] === undefined &&
          /\cA/u.test('\u0001') &&
          !/\u212A/i.test('k') && /\u212A/iu.test('k') &&
          !/[\u212A]/i.test('k') && /[\u212A]/iu.test('k');
        "#,
    );
    let deep = format!("/{}b{}/u", "(a".repeat(97), ")".repeat(97));
    assert!(matches!(
        Context::new().eval_ecmascript(&deep),
        Err(EvalError::Unsupported(message)) if message.contains("nesting limit")
    ));
}
