use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn typed_search_distinguishes_missing_indices_and_observes_original_search_length() {
    check(
        r#"
        const buffer = new ArrayBuffer(3, {maxByteLength: 8});
        const view = new Uint8Array(buffer);
        view.set([4, 5, 6]);
        const foundMissing = view.includes(undefined, {valueOf() { buffer.resize(1); return 0; }});
        buffer.resize(3);
        const index = view.indexOf(undefined, {valueOf() { buffer.resize(1); return 0; }});
        const absentAfterGrowth = view.includes(9, {valueOf() { buffer.resize(3); view[2] = 9; return 0; }});
        foundMissing && index === -1 && absentAfterGrowth === false && view.includes(9)
        "#,
    );
}

#[test]
fn typed_search_preserves_nan_and_explicit_undefined_comparison_and_offset_rules() {
    check(
        r#"
        const values = new Float32Array([1, NaN, 1, 0, -0]);
        const big = new BigInt64Array([1n, 2n]);
        values.includes(NaN) && values.indexOf(NaN) === -1 && values.lastIndexOf(NaN) === -1 &&
          values.lastIndexOf(1) === 2 && values.lastIndexOf(1, undefined) === 0 &&
          values.indexOf(-0) === 3 && values.lastIndexOf(0) === 4 &&
          values.indexOf(1, Infinity) === -1 && values.lastIndexOf(1, -Infinity) === -1 &&
          big.includes(1n) && !big.includes(1) && [0, ,].includes(undefined)
        "#,
    );
}
