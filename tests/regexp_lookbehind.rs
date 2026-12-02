use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn backwards_matching_preserves_source_order_for_capture_slots_and_alternatives() {
    check(
        r#"
        const result = /(?<=(?<left>[ab]+)(?<right>[bc]+))$/d.exec('abc');
        const longest = /(?<=(?<value>[\q{😀ab|ab}]))x/dv.exec('😀abx');
        const alternative = /(?<=(?<value>a|ba))c/.exec('bac');
        result.groups.left === 'a' && result.groups.right === 'bc' &&
          result.indices.groups.left[0] === 0 && result.indices.groups.right[1] === 3 &&
          longest.groups.value === '😀ab' && longest.indices.groups.value[1] === 4 &&
          alternative.groups.value === 'a';
    "#,
    );
}

#[test]
fn backwards_references_capture_according_to_matching_direction() {
    check(
        r#"
        /(?<=\1(a))b/u.test('aab') && !/(?<=\1(a))b/u.test('ab') &&
          /(?<=(a)\1)b/u.test('ab') &&
          /(?<=\k<pair>(?<pair>😀))x/u.test('😀😀x') &&
          !/(?<=\k<pair>(?<pair>😀))x/u.test('😀x') &&
          /(?<=a(?=b))b/.test('ab') && /(?=(?<=a)b)b/.test('ab');
    "#,
    );
}

#[test]
fn assertions_are_atomic_and_do_not_leak_negative_captures() {
    check(
        r#"
        const none = /(?<!(?<word>[a-z]))x/d.exec('x');
        none.groups.word === undefined && none.indices.groups.word === undefined &&
          !/(?<![a-z])x/.test('ax') && /(?<=^a)b/.test('ab') &&
          !/(?<=^a)b/.test('zab') &&
          !/(?<=([abc]+)).\1/.test('abcdbc');
    "#,
    );
}

#[test]
fn leading_lookbehind_checks_the_required_character_before_scanning_prefixes() {
    let source = r"(?<=^(?<prefix>[\q{a|ba|}]+))X"
        .encode_utf16()
        .collect::<Vec<_>>();
    let text = format!("{}X", "ba".repeat(2_000));
    let input = text.encode_utf16().collect::<Vec<_>>();
    let pattern = Regex::new_utf16(&source, "v").unwrap();
    assert_eq!(
        pattern.exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((4_000, 4_001)), Some((0, 4_000))])
    );
    assert_eq!(pattern.exec_at_utf16(&input[..4_000], 0), Ok(None));
}

#[test]
fn leading_lookbehind_filter_preserves_anchors_flags_and_sticky_positions() {
    check(
        r#"
        const first = /(?<=^(?<prefix>a))X/dgim.exec('q\naX');
        const negative = /(?<!(a))X/d.exec('aXbX');
        const sticky = /(?<=^a)😀/duy;
        sticky.lastIndex = 2;
        const astral = sticky.exec('a😀');
        sticky.lastIndex = 0;
        first.index === 3 && first.groups.prefix === 'a' &&
          first.indices.groups.prefix[0] === 2 && /(?<=^a)X/iu.test('ax') &&
          !/(?<=^a)X/u.test('baX') && negative.index === 3 &&
          negative[1] === undefined && astral.index === 1 && astral.indices[0][1] === 3 &&
          sticky.exec('a😀') === null && sticky.lastIndex === 0;
        "#,
    );
}

#[test]
fn reverse_matcher_keeps_its_limits_and_disallows_lookbehind_quantification() {
    let quantifier = "(?<=a)?x".encode_utf16().collect::<Vec<_>>();
    assert!(Regex::new_utf16(&quantifier, "").is_err());
    let source = r"(?<!b(a+)+)c".encode_utf16().collect::<Vec<_>>();
    let pattern = Regex::new_utf16(&source, "").unwrap();
    let mut input = vec![u16::from(b'a'); 100];
    input.push(u16::from(b'c'));
    assert_eq!(
        pattern.exec_at_utf16(&input, 0),
        Err("regular expression execution limit")
    );
}
