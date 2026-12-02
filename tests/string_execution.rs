use baby_js::{Context, Value};

#[test]
fn html_wrappers_coerce_content_before_the_attribute_and_preserve_utf16() {
    let result = Context::new().eval_ecmascript(
        r#"
        let log = '';
        const receiver = {
            [Symbol.toPrimitive](hint) { log += 'content:' + hint + ';'; return '\uD800<&"😀'; }
        };
        const attribute = {
            [Symbol.toPrimitive](hint) { log += 'attribute:' + hint + ';'; return '"&\uDC00"'; }
        };
        const link = String.prototype.link;
        const text = link.call(receiver, attribute);
        let rejected = false;
        try { link.call(null, attribute); }
        catch (error) { rejected = error instanceof TypeError; }

        log === 'content:string;attribute:string;' && rejected
            && text === '<a href="&quot;&\uDC00&quot;">\uD800<&"😀</a>'
            && 'x'.anchor() === '<a name="undefined">x</a>'
            && String.prototype.bold.call(42, {toString() { throw 'unexpected'; }}) === '<b>42</b>'
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn locale_compare_sorts_accented_text_and_respects_canonical_equivalence() {
    let result = Context::new().eval_ecmascript(
        r#"
        const sorted = ['Zürich', 'éclair', 'apple'].sort((a, b) => a.localeCompare(b));
        const lone = String.fromCharCode(0xD800);
        sorted.join(',') === 'apple,éclair,Zürich' &&
          Object.is('é'.localeCompare('e\u0301'), 0) &&
          Object.is('a\u200D'.localeCompare('a'), 0) &&
          Object.is((lone + 'é').localeCompare(lone + 'e\u0301'), 0) &&
          lone.localeCompare('\uFFFD') !== 0;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn string_converts_primitive_values_and_distinguishes_an_omitted_argument() {
    let mut context = Context::new();
    let result = context.eval(
        r#"typeof String === "function" && String() === "" && String(undefined) === "undefined" &&
            String(null) === "null" && String(true) === "true" && String("test", 3) === "test""#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn number_conversion_uses_ecmascript_decimal_and_exponential_thresholds() {
    let mut context = Context::new();
    let result = context.eval(
        r#"String(-0) === "0" && String(NaN) === "NaN" &&
            String(Infinity) === "Infinity" && String(-Infinity) === "-Infinity" &&
            String(1e-6) === "0.000001" && String(1e-7) === "1e-7" &&
            String(1e19) === "10000000000000000000" &&
            String(1e20) === "100000000000000000000" &&
            String(1e21) === "1e+21" && String(-1.25e21) === "-1.25e+21" &&
            String(5e-324) === "5e-324" && String(1000000000000000128) === "1000000000000000100" &&
            String(723327230821330.25) === "723327230821330.2""#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn string_code_unit_methods_preserve_surrogates_and_coercion_order() {
    let result = Context::new().eval_ecmascript(
        r#"
        let order = '';
        const receiver = { toString() { order += 's'; return '😀'; } };
        const position = { valueOf() { order += 'i'; return 1.9; } };
        const low = String.prototype.charCodeAt.call(receiver, position);
        const made = String.fromCharCode(
            { valueOf() { order += 'a'; return 0x1D800; } },
            { valueOf() { order += 'b'; return -1; } },
        );
        order === 'siab' &&
          low === 0xDE00 &&
          made === '\uD800\uFFFF' &&
          made.charCodeAt() === 0xD800 &&
          made.charCodeAt(1) === 0xFFFF &&
          '😀'.charCodeAt(0) === 0xD83D &&
          Number.isNaN(made.charCodeAt(2)) &&
          Number.isNaN(made.charCodeAt(Infinity)) &&
          Number.isNaN(made.charCodeAt(-1)) &&
          String.fromCharCode() === '' &&
          String.fromCharCode(0xD83D, 0xDE00) === '😀';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
