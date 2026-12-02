use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn primitive_property_writes_preserve_receiver_and_proxy_key() {
    check(
        r#"
        const marker = Symbol('marker');
        const log = [];
        Object.defineProperty(Number.prototype, 'own', {
            set(value) { 'use strict'; log.push([this, value]); },
        });
        const proxy = new Proxy({}, {
            set(target, key, value, receiver) {
                log.push([receiver, key, value]);
                return key === marker;
            },
        });
        Object.setPrototypeOf(String.prototype, proxy);
        (42).own = true;
        ('text')[marker] = 8;
        ('text').discarded = 10;
        function strict() { 'use strict'; 'text'.discarded = 10; }
        let typeError = false;
        try { strict(); } catch (error) { typeError = error instanceof TypeError; }
        log.length === 4 && log[0][0] === 42 && log[0][1] === true &&
            log[1][0] === 'text' && log[1][1] === marker && log[1][2] === 8 &&
            log[2][0] === 'text' && log[3][1] === 'discarded' && typeError;
        "#,
    );
}

#[test]
fn primitive_deletion_and_assignment_respect_string_index_properties() {
    check(
        r#"
        let writes = 0;
        Object.defineProperty(String.prototype, '0', {
            set() { writes++; },
        });
        ('x')[0] = 42;
        ('')[0] = 42;
        let failures = 0;
        function strictAssign() { 'use strict'; ('x').length = 0; }
        function strictDelete() { 'use strict'; return delete ('\ud800')[0]; }
        try { strictAssign(); } catch (error) { if (error instanceof TypeError) failures++; }
        try { strictDelete(); } catch (error) { if (error instanceof TypeError) failures++; }
        writes === 1 && failures === 2 &&
            !delete ('😀')[1] && !delete ('').length &&
            delete ('😀')[2] && delete (true).unowned && delete ('x').toUpperCase;
        "#,
    );
}
