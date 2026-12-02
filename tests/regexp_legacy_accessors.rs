use baby_js::{Context, Value};

#[test]
fn static_properties_preserve_utf16_captures_and_aliases() {
    let result = Context::new().eval_ecmascript(
        r#"
        const initial = RegExp.input === '' && RegExp.lastMatch === '' && RegExp.$9 === '';
        const lone = '\uD800';
        const subject = '😀' + lone + 'ab';
        /(\uD800)(a)(z)?/.test(subject);
        const before = RegExp.input === subject && RegExp.$_ === subject &&
            RegExp.lastMatch === lone + 'a' && RegExp['$&'] === lone + 'a' &&
            RegExp.$1 === lone && RegExp.$2 === 'a' && RegExp.$3 === '' && RegExp.$9 === '' &&
            RegExp.lastParen === '' && RegExp['$+'] === '' &&
            RegExp.leftContext === '😀' && RegExp.rightContext === 'b';
        RegExp.$_ = { toString() { return 'changed'; } };
        /never/.test('anything');
        initial && before && RegExp.input === 'changed' && RegExp.leftContext === '😀' &&
            RegExp.rightContext === 'b' && RegExp.lastMatch === lone + 'a';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn subclass_matches_invalidate_shared_state_until_next_direct_match() {
    let result = Context::new().eval_ecmascript(
        r#"
        /abc/.test('abc');
        new (class extends RegExp {})('other').test('other');
        let rejected = false;
        try { RegExp.lastMatch; } catch (error) { rejected = error instanceof TypeError; }
        RegExp.input = 'manual';
        const manual = RegExp.input === 'manual';
        /xyz/.test('xyz');
        rejected && manual && RegExp.input === 'xyz' && RegExp.lastMatch === 'xyz';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn direct_foreign_matches_leave_the_local_state_unchanged() {
    let mut home = Context::new();
    let regexp = home.eval_ecmascript("/foreign/").unwrap();
    let mut away = Context::new();
    away.set_global("foreign", regexp);
    let result = away.eval_ecmascript(
        r#"
        /local/.test('local');
        RegExp.prototype.test.call(foreign, 'foreign') &&
            RegExp.input === 'local' && RegExp.lastMatch === 'local';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
