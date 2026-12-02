use baby_js::{Context, Value};

#[test]
fn regexp_test_preserves_exec_lookup_coercion_and_fallback() {
    let result = Context::new().eval_ecmascript(
        r#"
        let log = '';
        const regexp = /a/dg;
        Object.defineProperty(regexp, 'exec', {
          configurable: true,
          get() {
            log += 'E';
            return RegExp.prototype.exec;
          }
        });
        const input = { toString() { log += 'S'; return 'ba'; } };
        const direct = regexp.test(input) && log === 'SE' && regexp.lastIndex === 2 &&
            RegExp.lastMatch === 'a';
        Object.defineProperty(regexp, 'exec', { value: 0, configurable: true });
        const fallback = !regexp.test('ba') && regexp.lastIndex === 0 && regexp.test('ba');
        const custom = { exec(text) { return this === custom && text === '42' ? {} : null; } };
        let rejected = false;
        try { RegExp.prototype.test.call({ exec() { return 1; } }, ''); }
        catch (error) { rejected = error instanceof TypeError; }
        direct && fallback && RegExp.prototype.test.call(custom, 42) && rejected;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    if let Err(error) = &result {
        panic!("{error}");
    }
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn string_match_preserves_captures_and_collects_global_full_matches() {
    check(
        r#"
        const one = 'x ab a'.match(/a(b)?/);
        const pattern = /a(b)?/g;
        pattern.lastIndex = 5;
        const every = 'x ab a'.match(pattern);
        const source = 'a'.match('a');
        one.length === 2 && one[0] === 'ab' && one[1] === 'b' &&
          one.index === 2 && one.input === 'x ab a' &&
          every.length === 2 && every[0] === 'ab' && every[1] === 'a' &&
          every.index === undefined && pattern.lastIndex === 0 &&
          source[0] === 'a' && ''.match(/z/g) === null;
    "#,
    );
}

#[test]
fn global_empty_matches_advance_using_utf16_or_unicode_indices() {
    check(
        r#"
        const raw = '😀'.match(/(?:)/g);
        const unicode = '😀'.match(/(?:)/gu);
        const lone = ('😀' + '\uD800').match(/./gu);
        raw.length === 3 && raw[2] === '' && unicode.length === 2 && unicode[1] === '' &&
          lone.length === 2 && lone[0] === '😀' && lone[1] === '\uD800';
    "#,
    );
}

#[test]
fn string_match_calls_custom_match_before_coercing_the_receiver() {
    check(
        r#"
        const receiver = { toString() { throw 'coerced'; } };
        const pattern = {
          [Symbol.match](text) { return text === receiver && this === pattern; },
        };
        const result = String.prototype.match.call(receiver, pattern);
        let rejected = false;
        try { 'x'.match({ [Symbol.match]: false }); }
        catch (error) { rejected = error instanceof TypeError; }
        result && rejected;
    "#,
    );
}

#[test]
fn regexp_match_uses_generic_exec_and_observable_last_index() {
    check(
        r#"
        let log = '';
        let count = 0;
        let last = -1;
        const fake = {
          get flags() { log += 'f'; return 'gv'; },
          get lastIndex() { log += 'g'; return last; },
          set lastIndex(index) { log += 's'; last = index; },
          exec(input) {
            log += 'e' + last;
            count++;
            if (count === 1) return { 0: '' };
            if (count === 2) return { 0: input };
            return null;
          },
        };
        const result = RegExp.prototype[Symbol.match].call(fake, '😀');
        log === 'fse0gse2e2' && result.length === 2 && result[0] === '' && result[1] === '😀';
    "#,
    );
}
