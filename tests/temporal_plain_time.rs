use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn plain_time_constructs_and_regulates_fields_in_observable_order() {
    check(
        r#"
        const Time = Temporal.PlainTime;
        class Child extends Time {}
        const child = new Child(12, 30, 45, 123, 456, 789);
        const copy = Child.from(child);
        let log = "";
        const fields = {
            get hour() { log += "h"; return 25; },
            get microsecond() { log += "u"; return 400; },
            get minute() { log += "m"; return -1; },
        };
        const options = { get overflow() { log += "o"; return "constrain"; } };
        const regulated = Time.from(fields, options);
        try { child.with({second: 60}, {overflow: "reject"}); }
        catch (e) { if (e instanceof RangeError) log += "!"; }
        child instanceof Child && copy !== child && Object.getPrototypeOf(copy) === Time.prototype
            && copy.toJSON() === "12:30:45.123456789"
            && regulated.hour === 23 && regulated.minute === 0 && regulated.microsecond === 400
            && log === "humo!"
        "#,
    );
}

#[test]
fn plain_time_parses_local_fields_and_rejects_ambiguous_iso_strings() {
    check(
        r#"
        const Time = Temporal.PlainTime;
        const parsed = Time.from("2000-01-01T23:59:60.000000001-07:15[UTC][u-ca=unknown]");
        let rejected = 0;
        for (const input of ["2000-01-01", "12:34Z", "1214", "2021-12[UTC]", "12:14[!unknown=1]"]) {
            try { Time.from(input); } catch (e) { if (e instanceof RangeError) rejected++; }
        }
        parsed.toString() === "23:59:59.000000001"
            && Time.from("T1214").equals({hour: 12, minute: 14})
            && Time.from("T2021-12[UTC]").equals("20:21")
            && Time.compare(parsed, "T00:00") === 1
            && rejected === 5
        "#,
    );
}

#[test]
fn plain_time_arithmetic_wraps_and_differences_use_signed_clock_time() {
    check(
        r#"
        const Time = Temporal.PlainTime;
        const late = Time.from("23:59:59.999999999");
        const midnight = Time.from("00:00");
        const diff = late.until(midnight);
        const forward = late.since(midnight, {smallestUnit: "seconds", roundingMode: "ceil"});
        const wrapped = late.add("P1Y2DT0.000000001S");
        const rounded = late.round("hours");
        diff instanceof Temporal.Duration && diff.hours === -23 && diff.nanoseconds === -999
            && forward.hours === 24
            && wrapped.equals(midnight) && rounded.equals(midnight)
            && midnight.subtract({nanoseconds: 1}).equals(late)
            && late.toString({smallestUnit: "minutes", roundingMode: "ceil"}) === "00:00"
        "#,
    );
}
