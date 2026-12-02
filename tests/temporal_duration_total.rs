use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn total_rounds_the_exact_nanosecond_ratio_to_number_once() {
    check(
        r#"
        const a = Temporal.Duration.from({hours: 4000, nanoseconds: 1});
        const b = Temporal.Duration.from("PT4000H59M59.999999999S");
        a.total("hours") === 4000.0000000000005
            && a.negated().total("hour") === -4000.0000000000005
            && b.total("hours") === 4000.9999999999995
            && Temporal.Duration.from("PT9007199254740991.999999999S").total("seconds") === 9007199254740992
        "#,
    );
}

#[test]
fn total_uses_relative_month_lengths_and_preserves_fractional_days() {
    check(
        r#"
        const earlier = new Temporal.PlainDate(2020, 2, 29);
        const leap = Temporal.Duration.from("P1YT1H").total({unit: "years", relativeTo: earlier});
        const month = Temporal.Duration.from("P1MT10H").total({
            unit: "months", relativeTo: { year: 2020, monthCode: "M01", day: 31 },
        });
        const negativeWeek = Temporal.Duration.from("-P6DT20H").total({
            unit: "weeks", relativeTo: "2020-01-01T05:16-03:30",
        });
        const result = leap === 1.0001141552511414 && month === 1.0134408602150538
            && negativeWeek === -41 / 42;
        result && Temporal.Duration.from("P1M").total({unit: "days", relativeTo: "2020-02-01"}) === 29
        "#,
    );
}

#[test]
fn total_validates_relative_fields_before_reading_unit() {
    check(
        r#"
        let log = "";
        const d = Temporal.Duration.from("P2D");
        const relativeTo = {
            get calendar() { log += "a"; },
            get day() { log += "b"; return 2; },
            get hour() { log += "c"; return 3; },
            get month() { log += "d"; return 5; },
            get offset() { log += "e"; return "+00:00"; },
            get second() { log += "f"; return 0; },
            get timeZone() { log += "g"; },
            get year() { log += "h"; return 2000; },
        };
        const number = d.total({
            get relativeTo() { log += "r"; return relativeTo; },
            get unit() { log += "u"; return "days"; },
        });
        try { d.total({}); } catch (e) { if (e instanceof RangeError) log += "!"; }
        try { d.total({ relativeTo: 42, get unit() { log += "x"; } }); }
        catch (e) { if (e instanceof TypeError) log += "?"; }
        try { d.total({ unit: "days", relativeTo: "+275760-09-12" }); }
        catch (e) { if (e instanceof RangeError) log += "."; }
        number === 2 && log === "rabcdefghu!?."
        "#,
    );
}

#[test]
fn total_uses_actual_zoned_day_lengths_and_elapsed_hours() {
    check(
        r#"
        const Duration = Temporal.Duration;
        const spring = "2024-03-09T12:00-05:00[America/New_York]";
        const autumn = "2024-11-02T12:00-04:00[America/New_York]";
        const lordHowe = "2024-10-05T12:00+10:30[Australia/Lord_Howe]";
        const day = Duration.from("P1D");
        day.total({unit: "hours", relativeTo: spring}) === 23
            && day.total({unit: "hours", relativeTo: autumn}) === 25
            && day.total({unit: "hours", relativeTo: lordHowe}) === 23.5
            && day.total({unit: "days", relativeTo: spring}) === 1
            && Duration.from("PT12H").total({unit: "days", relativeTo: spring}) === 12 / 23
            && Duration.from("PT24H").total({unit: "days", relativeTo: autumn}) === 24 / 25
        "#,
    );
}

#[test]
fn total_uses_the_exact_relative_instant_in_an_overlap() {
    check(
        r#"
        const start = Temporal.ZonedDateTime.from("2024-11-03T01:30-05:00[America/New_York]");
        const duration = Temporal.Duration.from("PT12H");
        duration.total({unit: "day", relativeTo: start}) === 0.5
        "#,
    );
}
