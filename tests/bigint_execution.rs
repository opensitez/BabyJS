use baby_js::{Context, EvalError, Value};

fn assert_true(source: &str) {
    let result = Context::new().eval(source);
    assert!(
        matches!(result, Ok(Value::Bool(true))),
        "{source}: {result:?}"
    );
}

#[test]
fn bigint_literals_and_updates_preserve_exact_integer_values() {
    let result = Context::new().eval("0x1_0000000000000000n + 5n").unwrap();
    assert!(matches!(&result, Value::BigInt(_)));
    assert_eq!(result.to_string(), "18446744073709551621");
    assert_true(
        r#"
        let value = 9007199254740993n;
        const first = value++;
        const second = ++value;
        value -= 2n;
        first === value && second === 9007199254740995n &&
            typeof value === "bigint" && Boolean(value) && !0n &&
            Object.is(0n, -0n) && value !== 9007199254740993
        "#,
    );
}

#[test]
fn bigint_arithmetic_covers_signed_division_bitwise_operators_and_shifts() {
    assert_true(
        r#"
        -7n / 3n === -2n && -7n % 3n === -1n && 7n % -3n === 1n &&
            2n ** 128n === 340282366920938463463374607431768211456n &&
            0n ** 0n === 1n && (-1n) ** 999999999999999999999999999n === -1n &&
            0x100000000n * 0x100000000n === (1n << 64n) &&
            ~4n === -5n && (-2n & 7n) === 6n && (-2n | 1n) === -1n &&
            (-2n ^ 7n) === -7n && (8n << -2n) === 2n &&
            (8n >> -2n) === 32n && (-9n >> 3n) === -2n &&
            (-1n >> 9999999999999999999999n) === -1n &&
            (1n >> 9999999999999999999999n) === 0n
        "#,
    );
}

#[test]
fn numerical_errors_preserve_type_and_do_not_change_compound_assignment_targets() {
    let mut context = Context::new();
    for source in [
        "1n + 1",
        "1 - 1n",
        "2n ** 1",
        "1n << 1",
        "1n >>> 1n",
        "+1n",
        "1n * true",
        "1n & null",
        "1n ^ undefined",
    ] {
        let result = context.eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref error)))
            if matches!(error.get("name"), Some(Value::String(name)) if &*name == "TypeError")),
            "{source}: {result:?}"
        );
    }
    for source in ["1n / 0n", "1n % 0n", "2n ** -1n", "BigInt(1.5)"] {
        let result = context.eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref error)))
            if matches!(error.get("name"), Some(Value::String(name)) if &*name == "RangeError")),
            "{source}: {result:?}"
        );
    }
    context
        .eval("let value = 3n; try { value += 2; } catch (error) {}")
        .unwrap();
    assert_eq!(context.get_global("value").unwrap().to_string(), "3");
    assert!(matches!(
        context.eval("2n ** 999999999999999999999999999n"),
        Err(EvalError::Unsupported(_))
    ));
}

#[test]
fn bigint_comparisons_and_conversion_keep_the_number_boundary_exact() {
    assert_true(
        r#"
        9007199254740993n > 9007199254740992 &&
            9007199254740992 < 9007199254740993n &&
            9007199254740993n != 9007199254740993 &&
            9007199254740992n == 9007199254740992 &&
            -1n > -1.5 && 1.5 > 1n && 0n == false && 1n == true &&
            !(1n <= NaN) && 1n > -Infinity && 1n < Infinity &&
            16n == "0x10" && 123n == "+123" && 0n == "   " &&
            !(16n == "+0x10") && !(16n > "15.5") && 0n <= null &&
            BigInt("  0b1101  ") === 13n && BigInt(true) === 1n &&
            BigInt(9007199254740993) === 9007199254740992n &&
            Number(9007199254740993n) === 9007199254740992 &&
            String(-12n) === "-12" && 1234n + "n" === "1234n" &&
            `${0xFFFFn}` === "65535" && (-255n).toString(16) === "-ff" &&
            Object(2n).valueOf() === 2n && Object.getPrototypeOf(2n) === BigInt.prototype &&
            ({ [9007199254740993n]: 1 })["9007199254740993"] === 1
        "#,
    );
}

#[test]
fn bigint_conversion_observes_numeric_hint_methods_and_their_receivers() {
    assert_true(
        r#"
        let order = "";
        const source = {
            valueOf() { order += "v"; return this; },
            toString() { order += "s"; return this === source ? "12" : "0"; }
        };
        BigInt(source) === 12n && order === "vs" && BigInt(Object(13n)) === 13n
        "#,
    );
    let result = Context::new().eval("BigInt(Object(Infinity))");
    assert!(
        matches!(result, Err(EvalError::Exception(Value::Object(ref error)))
        if matches!(error.get("name"), Some(Value::String(name)) if &*name == "RangeError")),
        "{result:?}"
    );
}

#[test]
fn fixed_width_bigint_operations_wrap_and_preserve_exact_values() {
    assert_true(
        r#"
        BigInt.asIntN(8, 255n) === -1n &&
        BigInt.asIntN(8, -129n) === 127n &&
        BigInt.asIntN(8, -128n) === -128n &&
        BigInt.asUintN(8, -1n) === 255n &&
        BigInt.asUintN(0, 123n) === 0n &&
        BigInt.asUintN(65, -1n) === 36893488147419103231n &&
        BigInt.asIntN(9007199254740991, -1n) === -1n &&
        BigInt.asUintN(9007199254740991, 1n) === 1n &&
        BigInt.asUintN("8", "257") === 1n &&
        BigInt.asUintN(["8"], [257n]) === 1n &&
        BigInt.asIntN(8, Object(255n)) === -1n &&
        Object.getOwnPropertyDescriptor(BigInt, "asUintN").value === BigInt.asUintN &&
        BigInt.asIntN !== BigInt.asUintN && BigInt.asIntN.length === 2
        "#,
    );
}

#[test]
fn fixed_width_bigint_converts_width_before_value_and_rejects_invalid_types() {
    assert_true(
        r#"
        let log = "";
        BigInt.asIntN(
            { valueOf() { log += "w"; return 8; } },
            { valueOf() { log += "v"; return 255n; } }
        );
        log === "wv"
        "#,
    );
    for (source, expected_name) in [
        ("BigInt.asIntN(8n, 1n)", "TypeError"),
        ("BigInt.asIntN(8, 1)", "TypeError"),
        ("BigInt.asIntN(0, 1)", "TypeError"),
        ("BigInt.asUintN(-1, 1n)", "RangeError"),
        ("BigInt.asUintN(Infinity, 1n)", "RangeError"),
        ("BigInt.asUintN(8, '1.5')", "SyntaxError"),
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref error)))
                if matches!(error.get("name"), Some(Value::String(name)) if &*name == expected_name)),
            "{source} produced {result:?}"
        );
    }
}
