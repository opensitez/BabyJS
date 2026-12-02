use baby_js::{Context, Value};

#[test]
fn eval_lexes_raw_surrogates_in_strings_templates_and_comments() {
    let result = Context::new().eval_ecmascript(
        r#"
        const raw = String.fromCharCode(0xD800);
        const quote = "'";
        const literal = eval(quote + raw + '�' + quote);
        const escaped = eval(quote + '\\' + raw + quote);
        const untagged = eval('`a' + raw + '`');
        const tagged = eval('(text => text)`' + raw + '\r\n\\uX`');
        literal === raw + '�' && literal[0] !== literal[1] &&
          escaped === raw && untagged === 'a' + raw &&
          tagged[0] === undefined && tagged.raw[0] === raw + '\n\\uX' &&
          eval('/*' + raw + '*/ 42') === 42;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn eval_rejects_raw_surrogates_in_identifiers_and_regexp_group_names() {
    let result = Context::new().eval_ecmascript(
        r#"
        const invalid = source => {
            try { eval(source); return false; }
            catch (error) { return error instanceof SyntaxError; }
        };
        const high = String.fromCharCode(0xD801);
        const low = String.fromCharCode(0xDCA4);
        invalid('var a' + high + ' = 1') &&
          invalid('/(?<a' + high + '>.)/') &&
          invalid('/(?<a' + low + '>.)/') &&
          invalid('/(?<a' + high + '>.)/u') &&
          invalid('/(?<a' + low + '>.)/u');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn raw_surrogates_keep_their_numeric_order_in_unicode_regexp_ranges() {
    let result = Context::new().eval_ecmascript(
        r#"
        const raw = String.fromCharCode(0xD800);
        const suffix = '�';
        const valid = flag => eval('if (false) /[' + raw + '-' + suffix + ']/' + flag + '; 42');
        const invalid = flag => {
            try {
                eval('if (false) /[' + suffix + '-' + raw + ']/' + flag);
                return false;
            } catch (error) {
                return error instanceof SyntaxError;
            }
        };
        valid('u') === 42 && invalid('u') &&
          valid('v') === 42 && invalid('v');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
