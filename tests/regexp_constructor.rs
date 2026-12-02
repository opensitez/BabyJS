use baby_js::{Context, EvalError, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn constructors_specialize_the_prototype_and_clone_original_slots() {
    check(
        r#"
        const original = /a/g;
        original.lastIndex = 2;
        const copy = new RegExp(original);
        const override = new RegExp(original, 'i');
        class Custom extends RegExp {}
        const custom = new Custom('b', 'y');
        original[Symbol.match] = false;
        copy !== original && copy.flags === 'g' && copy.lastIndex === 0 &&
          override.source === 'a' && override.flags === 'i' && override.test('A') &&
          custom instanceof Custom && custom instanceof RegExp && custom.test('b') &&
          RegExp(copy) === copy && RegExp(original) !== original && RegExp().source === '(?:)';
    "#,
    );
}

#[test]
fn explicit_match_protocol_reads_source_and_flags_in_order() {
    check(
        r#"
        let effects = '';
        const like = {
          get [Symbol.match]() { effects += 'm'; return true; },
          get constructor() { effects += 'c'; return Object; },
          get source() {
            effects += 's';
            return { toString() { effects += 'p'; return 'a'; } };
          },
          get flags() {
            effects += 'f';
            return { toString() { effects += 'v'; return 'g'; } };
          },
        };
        const first = RegExp(like);
        const second = new RegExp(like, 'i');
        effects === 'mcsfpvmsp' && first.flags === 'g' && second.flags === 'i' &&
          first.test('a') && second.test('A');
    "#,
    );
}

#[test]
fn source_escapes_lexical_delimiters_and_preserves_exact_surrogates() {
    check(
        r#"
        const lone = '\uD800';
        const regexp = RegExp(lone + '/\n', 'u');
        const input = lone + '/\n';
        regexp.source === lone + '\\/\\n' &&
          regexp.toString() === '/' + lone + '\\/\\n/u' &&
          regexp.exec(input)[0] === input && eval(regexp.toString()).test(input) &&
          RegExp('[/]').source === '[/]' && RegExp('\\\n').source === '\\n' &&
          RegExp('[\n]', 'u').test('\n') && RegExp('/').test('/');
    "#,
    );
}

#[test]
fn invalid_patterns_have_syntax_errors_and_valid_unsupported_patterns_bail() {
    check(
        r#"
        let errors = 0;
        for (const [pattern, flags] of [['[', ''], ['a', 'gg'], ['a', 'uv'], ['a', '\uD800'],
            ['\\\n', 'u'], ['[z-a]', 'u'], ['(?<' + '\uDC00' + '>a)', 'u']]) {
          try { new RegExp(pattern, flags); }
          catch (error) { if (error instanceof SyntaxError) errors++; }
        }
        errors === 7;
    "#,
    );
    let deep = format!("new RegExp('{}b{}', 'iv')", "(a".repeat(97), ")".repeat(97));
    assert!(matches!(
        Context::new().eval_ecmascript(&deep),
        Err(EvalError::Unsupported(message)) if message.contains("nesting limit")
    ));
}

#[test]
fn host_utf16_values_can_supply_well_formed_flags() {
    let mut context = Context::new();
    context.set_global("flags", Value::Utf16String(vec![u16::from(b'i')].into()));
    assert!(matches!(
        context.eval_ecmascript("RegExp('a', flags).test('A')"),
        Ok(Value::Bool(true))
    ));
}
