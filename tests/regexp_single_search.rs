use baby_js::regex::Regex;

fn pattern(source: &str, flags: &str) -> Regex {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), flags).unwrap()
}

#[test]
fn sole_class_search_is_linear_for_a_large_hit_or_miss() {
    let mut input = vec![0xd800; 600_000];
    for flags in ["", "u", "v"] {
        assert_eq!(
            pattern(r"\d", flags).exec_at_utf16(&input, 0).unwrap(),
            None
        );
    }
    input[599_999] = u16::from(b'5');
    assert_eq!(
        pattern(r"[\d]", "v").exec_at_utf16(&input, 4).unwrap(),
        Some(vec![Some((599_999, 600_000))])
    );
    assert_eq!(pattern(r"\d", "y").exec_at_utf16(&input, 4).unwrap(), None);
}

#[test]
fn sole_atoms_preserve_code_unit_offsets_and_sticky_mode() {
    let input = [u16::from(b'A'), 0xd83d, 0xde00, u16::from(b'7')];
    assert_eq!(
        pattern(r"\W", "uy").exec_at_utf16(&input, 2).unwrap(),
        Some(vec![Some((1, 3))])
    );
    assert_eq!(
        pattern(r"\W", "y").exec_at_utf16(&input, 2).unwrap(),
        Some(vec![Some((2, 3))])
    );
    assert_eq!(pattern(r"\W", "uy").exec_at_utf16(&input, 0).unwrap(), None);
    assert_eq!(
        pattern(".", "us")
            .exec_at_utf16(&input, input.len())
            .unwrap(),
        None
    );
    assert_eq!(
        pattern(r"\p{Lu}", "iv")
            .exec_at_utf16(&[u16::from(b'a')], 0)
            .unwrap(),
        Some(vec![Some((0, 1))])
    );
}
