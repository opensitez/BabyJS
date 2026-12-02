use baby_js::{Context, Value};

fn assert_script(context: &mut Context, source: &str) {
    let result = context.eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn updates_the_program_before_resetting_last_index() {
    assert_script(
        &mut Context::new(),
        r#"
        const regexp = /old/g;
        regexp.lastIndex = 5;
        const source = /new/i;
        Object.defineProperty(source, 'source', { get() { throw 13; } });
        Object.defineProperty(source, 'flags', { get() { throw 13; } });
        const changed = regexp.compile(source) === regexp && regexp.source === 'new' &&
            regexp.lastIndex === 0 && regexp.test('NEW') && !regexp.test('old');
        Object.defineProperty(regexp, 'lastIndex', { value: 18, writable: false });
        let resetError = false;
        try { regexp.compile('fresh'); } catch (error) { resetError = error instanceof TypeError; }
        changed && resetError && regexp.lastIndex === 18 &&
            regexp.source === 'fresh' && regexp.test('fresh');
        "#,
    );
}

#[test]
fn recompilation_during_primitive_coercion_uses_the_new_matcher() {
    assert_script(
        &mut Context::new(),
        r#"
        const regexp = /a/g;
        regexp.lastIndex = { valueOf() { regexp.compile('b', 'g'); return 1; } };
        const match = regexp.exec('ab');
        const input = { toString() { regexp.compile('c'); return 'c'; } };
        match[0] === 'b' && match.index === 1 && regexp.exec(input)[0] === 'c';
        "#,
    );
}

#[test]
fn legacy_compilation_requires_a_direct_instance_in_the_active_realm() {
    let mut first = Context::new();
    let mut second = Context::new();
    second.set_global("foreign", first.eval_ecmascript("/old/").unwrap());
    assert_script(
        &mut second,
        r#"
        function rejects(regexp) {
            try { RegExp.prototype.compile.call(regexp, 'new'); }
            catch (error) { return error instanceof TypeError; }
            return false;
        }
        const subclass = new (class extends RegExp {})('old');
        const direct = /old/;
        Object.setPrototypeOf(direct, null);
        rejects(foreign) && rejects(subclass) && rejects(RegExp.prototype) &&
            RegExp.prototype.compile.call(direct, 'new') === direct;
        "#,
    );
}
