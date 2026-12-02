use baby_js::{Context, Value};

#[test]
fn from_code_point_creates_exact_utf16() {
    let result = Context::new().eval_ecmascript(
        r#"
        const string = String.fromCodePoint('65', 0x1F600, 0xD800);
        string === 'A😀\uD800' && string.length === 4 && string.charCodeAt(3) === 0xD800 &&
          String.fromCodePoint(-0) === '\0' && String.fromCodePoint() === '' &&
          String.fromCodePoint.length === 1 && String.fromCodePoint.name === 'fromCodePoint';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn from_code_point_coerces_in_order_and_rejects_invalid_values() {
    let result = Context::new().eval_ecmascript(
        r#"
        let visited = '';
        const point = (id, value) => ({ valueOf() { visited += id; return value; } });
        let errors = 0;
        try { String.fromCodePoint(point('a', 97), point('b', -1), point('c', 98)); }
        catch (e) { if (e instanceof RangeError) errors++; }
        for (const point of [1.1, 0x110000, NaN, Infinity, undefined]) {
          try { String.fromCodePoint(point); }
          catch (e) { if (e instanceof RangeError) errors++; }
        }
        let typeError = false;
        try { String.fromCodePoint(1n); }
        catch (e) { typeError = e instanceof TypeError; }
        visited === 'ab' && errors === 6 && typeError;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
