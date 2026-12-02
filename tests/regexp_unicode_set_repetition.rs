use baby_js::regex::Regex;

fn pattern(source: &str) -> Regex {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), "v").unwrap()
}

#[test]
fn variable_width_repetition_can_match_long_inputs_and_backtrack() {
    let input = "😀ab".repeat(2_000).encode_utf16().collect::<Vec<_>>();
    let regexp = pattern(r"^([\q{😀ab|😀a|b}]+)b$");
    assert_eq!(
        regexp.exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((0, 8_000)), Some((0, 7_999)),])
    );
    let regexp = pattern(r"^([\q{a|ab}]+?)(b|ab)$");
    assert_eq!(
        regexp.exec_at_utf16(&[97, 98, 97, 98], 0).unwrap(),
        Some(vec![Some((0, 4)), Some((0, 2)), Some((2, 4)),])
    );
}

#[test]
fn empty_alternatives_satisfy_minimum_without_unbounded_repetition() {
    for source in [r"^[\q{a|}]{3}b$", r"^[\q{a|}]{3}?b$", r"^[\q{a|}]*b$"] {
        assert_eq!(
            pattern(source).exec_at_utf16(&[98], 0).unwrap(),
            Some(vec![Some((0, 1))])
        );
    }
    let source = r"^[\q{a|aa}]+b$";
    let input = vec![97; 100];
    assert_eq!(
        pattern(source).exec_at_utf16(&input, 0),
        Err("regular expression execution limit")
    );
}

#[test]
fn backwards_repetition_keeps_width_order_without_recursive_depth() {
    let text = format!("{}X", "😀ab".repeat(2_000));
    let input = text.encode_utf16().collect::<Vec<_>>();
    let regexp = pattern(r"(?=X)(?<=^([\q{😀ab|ab|}]+))X");
    assert_eq!(
        regexp.exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((8_000, 8_001)), Some((0, 8_000))])
    );
    let regexp = pattern(r"(?=X)(?<=^(😀)([\q{😀ab|ab|}]{2,}?))X");
    let short = "😀abX".encode_utf16().collect::<Vec<_>>();
    assert_eq!(
        regexp.exec_at_utf16(&short, 0).unwrap(),
        Some(vec![Some((4, 5)), Some((0, 2)), Some((2, 4))])
    );

    let regexp = pattern(r"(?=X)(?<=^b[\q{a|aa}]+)X");
    let input = format!("{}X", "a".repeat(100))
        .encode_utf16()
        .collect::<Vec<_>>();
    assert_eq!(
        regexp.exec_at_utf16(&input, 0),
        Err("regular expression execution limit")
    );
}
