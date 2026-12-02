use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn date_time_round_trips_branded_date_and_time_without_reading_public_fields() {
    check(
        r#"
        const DateTime = Temporal.PlainDateTime;
        class Child extends DateTime {}
        const child = new Child(2000, 2, 29, 12, 34, 56, 7, 8, 9, "ISO8601");
        const date = child.toPlainDate();
        const time = child.toPlainTime();
        Object.defineProperty(child, "year", {get() { throw 1; }});
        Object.defineProperty(child, "hour", {get() { throw 2; }});
        Object.defineProperty(date, "year", {get() { throw 3; }});
        const copy = Child.from(child);
        child instanceof Child && copy !== child && Object.getPrototypeOf(copy) === DateTime.prototype
            && date.toPlainDateTime(time).equals(copy)
            && Temporal.PlainDate.from(child).day === 29
            && Temporal.PlainTime.from(child).hour === 12
            && DateTime.from(date).hour === 0 && copy.monthCode === "M02"
            && copy.toString({calendarName: "critical"}) === "2000-02-29T12:34:56.007008009[!u-ca=iso8601]"
        "#,
    );
}

#[test]
fn date_time_reads_interleaved_fields_and_regulates_after_options() {
    check(
        r#"
        const DateTime = Temporal.PlainDateTime;
        let log = "";
        const fields = {
            get calendar() { log += "a"; return "iso8601"; },
            get day() { log += "d"; return 31; },
            get hour() { log += "h"; return 24; },
            get microsecond() { log += "u"; return 60; },
            get month() { log += "m"; return 2; },
            get nanosecond() { log += "n"; return 50; },
            get year() { log += "y"; return 2000; },
        };
        const options = {get overflow() { log += "o"; return "constrain"; }};
        const date = DateTime.from(fields, options);
        const changed = date.with({month: 3, hour: 3});
        log === "adhumnyo" && date.toJSON() === "2000-02-29T23:00:00.00006005"
            && changed.toJSON() === "2000-03-29T03:00:00.00006005"
        "#,
    );
}

#[test]
fn date_time_balances_across_midnight_and_checks_asymmetric_limits() {
    check(
        r#"
        const DateTime = Temporal.PlainDateTime;
        const date = DateTime.from("2000-01-31T23:59:59.999999999-08:00");
        const next = date.add("P1MT0.000000001S");
        const before = next.subtract({nanoseconds: 1});
        let rejected = 0;
        for (const text of ["-271821-04-19T00:00", "+275760-09-14T00:00", "2000-01-01T01:00Z"]) {
            try { DateTime.from(text); } catch (e) { if (e instanceof RangeError) rejected++; }
        }
        rejected === 3 && date.round("day").toJSON() === "2000-02-01T00:00:00"
            && next.toJSON() === "2000-03-01T00:00:00"
            && before.toJSON() === "2000-02-29T23:59:59.999999999"
            && DateTime.from("-271821-04-19T00:00:00.000000001").nanosecond === 1
        "#,
    );
}

#[test]
fn date_time_differences_count_whole_days_at_the_receivers_wall_time() {
    check(
        r#"
        const DateTime = Temporal.PlainDateTime;
        const earlier = DateTime.from("2024-01-01T18:00");
        const later = DateTime.from("2024-01-02T17:00:00.000000001");
        const forward = earlier.until(later);
        const backward = later.until(earlier);
        forward instanceof Temporal.Duration && forward.days === 0 && forward.hours === 23
            && forward.nanoseconds === 1 && backward.days === 0 && backward.hours === -23
            && backward.nanoseconds === -1
            && later.since(earlier, {smallestUnit: "hours", roundingMode: "ceil"}).days === 1
            && earlier.until(later, {largestUnit: "minutes"}).minutes === 1380
        "#,
    );
}

#[test]
fn date_time_calendar_rounding_measures_fractional_progress_from_the_start_time() {
    check(
        r#"
        const DateTime = Temporal.PlainDateTime;
        const start = DateTime.from("2019-01-01T18:00");
        const early = DateTime.from("2019-02-15T17:59:59.999999999");
        const tie = DateTime.from("2019-02-15T18:00");
        const options = {smallestUnit: "months", roundingMode: "halfExpand"};
        const below = start.until(early, options);
        const rounded = start.until(tie, options);
        below.months === 1 && below.days === 0 && rounded.months === 2 && rounded.hours === 0
            && start.since(tie, {smallestUnit: "months", roundingMode: "halfCeil"}).months === -1
            && start.since(tie, {smallestUnit: "months", roundingMode: "halfFloor"}).months === -2
        "#,
    );
}
