use baby_js::regex::Regex;

fn pattern(source: &str, flags: &str) -> Regex {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), flags).unwrap()
}

#[test]
fn absent_delimiter_avoids_retrying_the_same_long_class_run() {
    let mut input = vec![u16::from(b'a'); 2_000];
    input[100] = u16::from(b'-');
    for source in [r"[^-]*-([^-][^-]*-)*-", r"[^\]]*\]+", r"[^?]*\?+"] {
        assert_eq!(
            pattern(source, "").exec_at_utf16(&input, 0).unwrap(),
            None,
            "{source}"
        );
    }
}

#[test]
fn matches_still_use_the_original_capture_state_and_effective_flags() {
    let input = "abc--".encode_utf16().collect::<Vec<_>>();
    assert_eq!(
        pattern(r"[^-]*-([^-][^-]*-)*-", "u")
            .exec_at_utf16(&input, 0)
            .unwrap(),
        Some(vec![Some((0, 5)), None])
    );
    assert_eq!(
        pattern(r"[^q]*q", "i").exec_at_utf16(&[97, 81], 0).unwrap(),
        Some(vec![Some((0, 2))])
    );
    assert_eq!(
        pattern(r"[^-]*-?", "").exec_at_utf16(&[97], 0).unwrap(),
        Some(vec![Some((0, 1))])
    );
}
