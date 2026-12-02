use baby_js::{Context, Value, regex::Regex};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn scoped_modifiers_restore_outer_flags_and_keep_flag_properties() {
    check(
        r#"
        const scoped = /^(?i:a(?-i:b)c)d$/;
        const inherited = /^(?-i:[a-c])d$/i;
        scoped.test('AbCd') && !scoped.test('ABCd') && !scoped.test('AbCD') &&
          inherited.test('bD') && !inherited.test('BD') &&
          !scoped.ignoreCase && inherited.ignoreCase && scoped.flags === '' &&
          /(?im-s:^a$)/s.test('x\nA\ny');
    "#,
    );
}

#[test]
fn assertions_and_repetitions_use_their_own_effective_flags() {
    check(
        r#"
        /(?m:^abc$)/.test('x\nabc\ny') && !/(?m:^abc$)d/.test('x\nabc\ny') &&
          /^[\q{ab|xy}](?s:.)$/v.test('ab\n') &&
          /^(?s:.)+$/.test('x\n') && !/^(?-s:.)+$/s.test('x\n') &&
          /(?<=(?m:^a))b/.test('x\nab') &&
          /^(?i:\b\w\b)$/u.test('\u017F') && !/^(?-i:\b\w\b)$/iu.test('\u212A');
    "#,
    );
}

#[test]
fn reference_case_mode_is_set_where_it_occurs() {
    check(
        r#"
        /^(?<part>[a-z])(?i:\k<part>)$/.test('aA') &&
          /^(?i:(a))\1$/.test('AA') && !/^(?i:(a))\1$/.test('Aa') &&
          /^(a)(?-i:\1)$/i.test('AA') && !/^(a)(?-i:\1)$/i.test('Aa');
    "#,
    );
}

#[test]
fn duplicate_or_unknown_scoped_flags_fail_direct_compilation() {
    for source in ["(?ii:a)", "(?i-i:a)", "(?-:a)", "(?g:a)"] {
        let units = source.encode_utf16().collect::<Vec<_>>();
        assert!(Regex::new_utf16(&units, "").is_err(), "{source}");
    }
}
