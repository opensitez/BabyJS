use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn formats_digital_durations_with_exact_subseconds_and_annotated_parts() {
    check(
        r#"
        const f = new Intl.DurationFormat("en", {style: "digital"});
        const exact = f.format({
            milliseconds: 4503599627370497_000,
            microseconds: 4503599627370495_000000,
        });
        const duration = {hours: -1, seconds: -3, milliseconds: -125};
        const parts = f.formatToParts(duration);
        exact === "0:00:9007199254740991.975424" &&
            f.format(duration) === "-1:00:03.125" &&
            f.format(duration) === parts.map(part => part.value).join("") &&
            parts[0].type === "minusSign" && parts[0].unit === "hour" &&
            parts[2].type === "literal" && !Object.hasOwn(parts[2], "unit") &&
            parts[7].type === "fraction" && parts[7].unit === "second";
    "#,
    );
}

#[test]
fn temporal_duration_uses_the_same_locale_formatter() {
    check(
        r#"
        const options = {style: "digital", fractionalDigits: 2};
        const f = new Intl.DurationFormat("fi", options);
        const duration = Temporal.Duration.from("PT1H2M3.125S");
        Object.defineProperty(Temporal.Duration.prototype, "hours", {
            get() { throw new Error("must read the internal duration slot"); },
        });
        const text = duration.toLocaleString("fi", options);
        text === "1.02.03,12" && text === f.format(duration);
    "#,
    );
}
