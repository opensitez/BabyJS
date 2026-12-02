use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn slice_preserves_unpaired_utf16_units_at_boundaries() {
    check(
        r#"
        const text = "A\u{1F600}B";
        const hi = text.slice(1, 2);
        const lo = text.slice(2, -1);
        hi === "\uD83D" && lo === "\uDE00" && hi + lo === "\u{1F600}" &&
          lo.slice() === lo && text.slice(1, 3) === hi + lo
        "#,
    );
}

#[test]
fn slice_coerces_the_receiver_before_bounds_and_clamps_them() {
    check(
        r#"
        let log = "";
        const receiver = { toString() { log += "s"; return "abcd"; } };
        const start = { valueOf() { log += "a"; return -3.5; } };
        const end = { valueOf() { log += "b"; return -1.5; } };
        const sliced = String.prototype.slice.call(receiver, start, end);
        log === "sab" && sliced === "bc" && "abcd".slice(-Infinity, Infinity) === "abcd" &&
          "abcd".slice(Infinity) === "" && "abcd".slice(1, undefined) === "bcd"
        "#,
    );
}

#[test]
fn array_default_sort_accepts_lone_utf16_units() {
    check(
        r#"
        const high = "\u{1F600}".slice(0, 1);
        const source = ["\uE000", high, "\u{1F600}", "z"];
        source.sort() === source && source[0] === "z" && source[1] === high &&
          source[2] === "\u{1F600}" && source[3] === "\uE000"
        "#,
    );
}
