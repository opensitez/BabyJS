use baby_js::regex::Regex;

fn regex(source: &str, flags: &str) -> Regex {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), flags).unwrap()
}

#[test]
fn sole_dot_capture_matches_a_large_input_without_backtracking() {
    let input = vec![u16::from(b'x'); 1_048_576];
    assert_eq!(
        regex("(.+)", "g").exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((0, input.len())), Some((0, input.len()))])
    );
}

#[test]
fn dot_capture_preserves_search_sticky_dotall_and_unicode_boundaries() {
    let input = "\n😀\u{2028}xy".encode_utf16().collect::<Vec<_>>();
    let search = regex("(.+)", "gu");
    assert_eq!(
        search.exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((1, 3)), Some((1, 3))])
    );
    assert_eq!(
        search.exec_at_utf16(&input, 3).unwrap(),
        Some(vec![Some((4, 6)), Some((4, 6))])
    );
    let sticky = regex("(.+)", "uy");
    assert_eq!(sticky.exec_at_utf16(&input, 0).unwrap(), None);
    assert_eq!(
        sticky.exec_at_utf16(&input, 2).unwrap(),
        Some(vec![Some((1, 3)), Some((1, 3))])
    );
    assert_eq!(
        regex("(?<all>.+)", "su").exec_at_utf16(&input, 0).unwrap(),
        Some(vec![Some((0, 6)), Some((0, 6))])
    );
    assert_eq!(search.exec_at_utf16(&input, input.len()).unwrap(), None);
    assert_eq!(
        regex("(.+?)", "").exec_at_utf16(&[97, 98], 0).unwrap(),
        Some(vec![Some((0, 1)), Some((0, 1))])
    );
    assert_eq!(
        regex("(.+)b", "").exec_at_utf16(&[97, 98], 0).unwrap(),
        Some(vec![Some((0, 2)), Some((0, 1))])
    );
}
