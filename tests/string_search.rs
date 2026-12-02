use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn string_search_uses_utf16_positions_and_matches_unpaired_surrogates() {
    check(
        r#"
        const text = '🦀x';
        text.startsWith('\udd80', 1) && text.endsWith('\ud83e', 1) &&
          text.includes('\udd80x', 1) && !text.includes('\udd80x', 2) &&
          text.endsWith('', -10) && 'aaaaaaab'.includes('aaaab') && !'aaaaaaab'.includes('aaaac')
        "#,
    );
}

#[test]
fn string_search_coerces_receiver_then_observes_match_and_search_before_position() {
    check(
        r#"
        let log = '';
        const receiver = {toString() { log += 'r'; return 'abc'; }};
        const needle = {
          get [Symbol.match]() { log += 'm'; return false; },
          toString() { log += 's'; return 'b'; }
        };
        const position = {valueOf() { log += 'p'; return 1; }};
        const starts = String.prototype.startsWith.call(receiver, needle, position);
        const regex = /x/;
        let rejected = 0;
        for (const method of ['startsWith', 'endsWith', 'includes']) {
          try { 'x'[method](regex); }
          catch (error) { if (error instanceof TypeError) rejected++; }
        }
        regex[Symbol.match] = false;
        starts && log === 'rmsp' && rejected === 3 && '/x/'.startsWith(regex)
        "#,
    );
}
