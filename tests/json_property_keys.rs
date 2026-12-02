use baby_js::{Context, Value};

#[test]
fn reviver_gets_exact_json_keys_and_the_last_duplicates_source() {
    let result = Context::new().eval_ecmascript(
        r#"
        const high = '\uD800', low = '\uDC00';
        const seen = [];
        let source;
        const data = JSON.parse('{"z":0,"\\uD800":1,"\\uFFFD":2,"\\ud800":1e1,"\\uDC00":3,"2":4}',
          (key, value, details) => {
            seen.push(key);
            if (key === high) { source = details.source; return value + 5; }
            if (key === low) return undefined;
            return value;
          });
        seen.length === 6 && seen[0] === '2' && seen[1] === 'z' &&
          seen[2] === high && seen[3] === '\uFFFD' && seen[4] === low && seen[5] === '' &&
          source === '1e1' && data[high] === 15 && data['\uFFFD'] === 2 &&
          !Object.hasOwn(data, low) && JSON.parse('{"' + high + '": 9}')[high] === 9;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn stringify_keeps_exact_json_names_and_honors_replacer_order() {
    let result = Context::new().eval_ecmascript(
        r#"
        const high = '\uD800', low = '\uDC00';
        const seen = [];
        const data = {
            before: 1,
            [high]: {toJSON(key) { return key === high ? 2 : 99; }},
            '\uFFFD': 3,
            [low]: 4,
            2: 5,
            0: 6,
        };
        const filtered = JSON.stringify(data, (key, value) => {
            seen.push(key);
            return key === low ? undefined : value;
        });
        const ordered = JSON.stringify(data, [new String(low), 'before', high, low]);
        filtered === '{"0":6,"2":5,"before":1,"\\ud800":2,"�":3}' &&
          ordered === '{"\\udc00":4,"before":1,"\\ud800":2}' &&
          seen[0] === '' && seen[1] === '0' && seen[2] === '2' &&
          seen[3] === 'before' && seen[4] === high && seen[5] === '\uFFFD' && seen[6] === low;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
