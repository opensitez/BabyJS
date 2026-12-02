use baby_js::regex::Regex;

fn compile(source: &str, flags: &str) -> Result<Regex, String> {
    Regex::new_utf16(&source.encode_utf16().collect::<Vec<_>>(), flags)
}

#[test]
fn deeply_wrapped_patterns_keep_capture_numbering_without_matcher_recursion() {
    let text = "ΧabY".encode_utf16().collect::<Vec<_>>();
    let body = r"(?<leaf>ab|cd)\1";
    let source = format!("{}{body}{}", "((".repeat(110), "))".repeat(110));
    let regexp = compile(&source, "u").unwrap();
    assert_eq!(
        regexp.named_captures().collect::<Vec<_>>(),
        vec![("leaf", &[221][..])]
    );
    let captures = regexp.exec_at_utf16(&text, 0).unwrap().unwrap();
    assert_eq!(captures, vec![Some((1, 3)); 222]);

    let source = format!("{}ab{}", "(?:".repeat(2_000), ")".repeat(2_000));
    let regexp = compile(&source, "").unwrap();
    assert_eq!(
        regexp.exec_at_utf16(&text, 0).unwrap(),
        Some(vec![Some((1, 3))])
    );
}

#[test]
fn complex_nesting_keeps_the_existing_guard() {
    let interleaved = format!("{}b{}", "(a".repeat(97), ")".repeat(97));
    let mutating_suffix = format!("{}a){}b)", "(".repeat(97), ")".repeat(95));
    let branches = format!("{}a)|b{}", "(".repeat(97), ")".repeat(96));
    for pattern in [&interleaved, &mutating_suffix, &branches] {
        assert!(matches!(compile(pattern, "u"), Err(message) if message.contains("nesting limit")));
    }
}
