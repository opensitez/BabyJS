use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn bitwise_operators_truncate_wrap_and_mask_shift_counts() {
    check(
        r#"
        let compound = 0;
        compound |= 5;
        compound <<= 33;
        compound ^= 1;
        compound === 11 && (~0) === -1 && (~Infinity) === -1 &&
        ((-1) >>> 0) === 4294967295 && ((-8) >> 33) === -4 &&
        ((-1) >>> -1) === 1 && ((4294967296 + 3.9) & 7) === 3 &&
        ((-4294967296 - 3.9) | 0) === -3 && (NaN | 1) === 1;
    "#,
    );
}

#[test]
fn equality_uses_primitive_conversion_and_object_identity() {
    check(
        r#"
        const obj = {};
        null == undefined && null != 0 && true == 1 && false == '0' &&
        '01' != '1' && '0x10' == 16 && '0o20' == 16 && '0b10000' == 16 &&
        '\uFEFF 12 ' == 12 && '\u0085' != 0 && '+0x10' != 16 && 'inf' != Infinity &&
        '0x10000000000000001' == 18446744073709551616 &&
        obj == obj && obj != {} && obj != null && NaN != NaN;
    "#,
    );
}

#[test]
fn comparisons_use_utf16_order_and_exponentiation_handles_nonfinite_inputs() {
    check(
        r#"
        '𐀀' < '\uE000' && '\uE000' >= '𐀀' && '15' < 20 && !(NaN <= 2) &&
        (1 ** Infinity) !== (1 ** Infinity) && (1 ** NaN) !== (1 ** NaN) &&
        NaN ** 0 === 1 && 1 / ((-0) ** 3) === -Infinity &&
        ((-2) ** 3) === -8;
    "#,
    );
}

#[test]
fn number_conversion_and_predicates_distinguish_coercion_from_type_checks() {
    check(
        r#"
        Number() === 0 && Number.isNaN(Number(undefined)) && Number('0x10') === 16 &&
        1 / Number('-0') === -Infinity && Number.isFinite(1) && !Number.isFinite('1') &&
        Number.isNaN(NaN) && !Number.isNaN('NaN') && Number.isInteger(-0) &&
        !Number.isInteger(1.5) && !Number.isInteger(Infinity) &&
        Number.isSafeInteger(Number.MAX_SAFE_INTEGER) &&
        !Number.isSafeInteger(Number.MAX_SAFE_INTEGER + 1) &&
        Number.MIN_SAFE_INTEGER === -Number.MAX_SAFE_INTEGER &&
        Number.MIN_VALUE === 5e-324 && Number.isNaN !== Number.isFinite;
    "#,
    );
}
