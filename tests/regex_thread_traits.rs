use baby_js::regex::Regex;

#[test]
fn regex_keeps_send_and_sync_when_created_from_utf16() {
    fn require_send_sync<T: Send + Sync>() {}
    require_send_sync::<Regex>();
    let pattern = Regex::new_utf16(&[0xd800], "u").unwrap();
    assert_eq!(pattern.original_utf16(), Some(&[0xd800][..]));
}
