use baby_js::{Context, Value};

#[test]
fn regexp_indices_are_exact_utf16_pairs_with_undefined_unmatched_slots() {
    let result = Context::new().eval_ecmascript(
        r#"
        const pattern = /(😀)(a)?/gdu;
        const matches = pattern.exec('x😀z😀a');
        const second = pattern.exec('x😀z😀a');
        const descriptor = Object.getOwnPropertyDescriptor(matches, 'indices');
        pattern.hasIndices && pattern.flags === 'dgu' && pattern.lastIndex === 7 &&
          matches.indices.length === 3 && matches.indices.groups === undefined &&
          matches.indices[0][0] === 1 && matches.indices[0][1] === 3 &&
          matches.indices[1][0] === 1 && matches.indices[1][1] === 3 &&
          matches.indices[2] === undefined &&
          second.indices[0][0] === 4 && second.indices[0][1] === 7 &&
          second.indices[2][0] === 6 && second.indices[2][1] === 7 &&
          descriptor.writable && descriptor.enumerable && descriptor.configurable &&
          /a/.exec('a').indices === undefined;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
