use baby_js::{Context, Value};

#[test]
fn number_range_preserves_exact_endpoints_and_rounded_identity() {
    let result = Context::new().eval_ecmascript(
        r#"
        const fmt = new Intl.NumberFormat("en-US", { maximumFractionDigits: 0 });
        const rounded = fmt.formatRangeToParts(2.9, 3.1);
        const separated = fmt.formatRangeToParts("987654321987654321", "987654321987654322");
        const trace = [];
        const marker = {};
        let caught;
        try {
          fmt.formatRange(
            { valueOf() { trace.push("start"); return NaN; } },
            { valueOf() { trace.push("end"); throw marker; } }
          );
        } catch (error) {
          caught = error;
        }
        rounded.every(part => part.source === "shared") &&
          rounded[0].type === "approximatelySign" &&
          rounded.map(part => part.value).join("") === "~3" &&
          fmt.formatRange(-3, 2) === "-3 – 2" &&
          separated.map(part => part.value).join("") === "987,654,321,987,654,321–987,654,321,987,654,322" &&
          separated[0].source === "startRange" && separated.at(-1).source === "endRange" &&
          trace.join(",") === "start,end" && caught === marker
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn number_and_date_legacy_chains_share_the_realm_symbol() {
    let result = Context::new().eval_ecmascript(
        r#"
        const number = Object.create(Intl.NumberFormat.prototype);
        const date = Object.create(Intl.DateTimeFormat.prototype);
        const chainedNumber = Intl.NumberFormat.call(number, "en-US");
        const chainedDate = Intl.DateTimeFormat.call(date, "en-US");
        const key = Object.getOwnPropertySymbols(number)[0];
        const data = Object.getOwnPropertyDescriptor(number, key);
        let rangeRejected = false;
        try { number.formatRange(1, 2); }
        catch (error) { rangeRejected = error instanceof TypeError; }
        chainedNumber === number && chainedDate === date &&
          key === Object.getOwnPropertySymbols(date)[0] &&
          typeof data.value.formatRange === "function" &&
          !data.configurable && !data.enumerable && !data.writable &&
          number.format(5) === "5" && number.resolvedOptions().locale === "en-US" &&
          rangeRejected
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
