use baby_js::regex::Regex;

#[test]
fn repeatedly_matching_one_unit_does_not_consume_recursive_depth() {
    let mut input = vec![u16::from(b'a'); 24_000];
    input.push(u16::from(b'b'));
    for source in [r"^a+(a+b)$", r"^a+?(a+b)$", r"^\p{ASCII}+(ab)$"] {
        let pattern = Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), "u").unwrap();
        let captures = pattern.exec_at_utf16(&input, 0).unwrap().unwrap();
        assert_eq!(captures[0], Some((0, 24_001)), "{source}");
        let expected = if source.contains("+?") {
            (1, 24_001)
        } else {
            (23_999, 24_001)
        };
        assert_eq!(captures[1], Some(expected), "{source}");
    }
}
