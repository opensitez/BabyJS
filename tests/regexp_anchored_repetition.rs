use baby_js::regex::Regex;

fn pattern(source: &str, flags: &str) -> Regex {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), flags).unwrap()
}

#[test]
fn anchored_property_repetition_checks_an_entire_large_input() {
    for flags in ["u", "v"] {
        let pattern = pattern(r"^\P{ASCII}+$", flags);
        let mut input = vec![0xd800; 600_000];
        assert_eq!(
            pattern.exec_at_utf16(&input, 0).unwrap(),
            Some(vec![Some((0, 600_000))])
        );
        input[599_999] = 0x41;
        assert_eq!(pattern.exec_at_utf16(&input, 0).unwrap(), None);
    }
}

#[test]
fn whole_input_matching_preserves_limits_unicode_offsets_and_anchors() {
    let unicode = pattern("^.{1}$", "uy");
    let pair = [0xd83d, 0xde00];
    assert_eq!(
        unicode.exec_at_utf16(&pair, 1).unwrap(),
        Some(vec![Some((0, 2))])
    );
    assert_eq!(unicode.exec_at_utf16(&pair, 2).unwrap(), None);
    let nonunicode = pattern("^.{1}$", "y");
    assert_eq!(nonunicode.exec_at_utf16(&pair, 0).unwrap(), None);
    let multiline = pattern("^a+$", "m");
    let lines = [b'b' as u16, 10, b'a' as u16, 10];
    assert_eq!(
        multiline.exec_at_utf16(&lines, 0).unwrap(),
        Some(vec![Some((2, 3))])
    );
    let pathological = pattern("^(a+)+b$", "");
    assert_eq!(
        pathological.exec_at_utf16(&vec![b'a' as u16; 100], 0),
        Err("regular expression execution limit")
    );
}
