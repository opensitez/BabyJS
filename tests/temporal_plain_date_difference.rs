use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn month_difference_uses_original_days_and_rounds_relative_to_receiver() {
    check(
        r#"
        const start = Temporal.PlainDate.from("2019-01-31");
        const end = Temporal.PlainDate.from("2019-02-28");
        const longest = start.until(end, {largestUnit: "months"});
        const rounded = start.until(end, {smallestUnit: "months", roundingMode: "expand"});
        const earlier = Temporal.PlainDate.from("2019-01-01");
        const later = Temporal.PlainDate.from("2019-02-15");
        const options = {smallestUnit: "month", roundingMode: "halfExpand"};
        longest instanceof Temporal.Duration && longest.months === 0 && longest.days === 28
            && rounded.months === 1 && rounded.days === 0
            && earlier.until(later, options).months === 2
            && later.until(earlier, options).months === -1
            && later.since(earlier, options).months === 1
        "#,
    );
}

#[test]
fn rounding_bubbles_and_uses_directional_since_modes() {
    check(
        r#"
        const a = Temporal.PlainDate.from("2022-01-01");
        const b = Temporal.PlainDate.from("2023-12-25");
        const carry = a.until(b, {largestUnit: "year", smallestUnit: "month", roundingMode: "expand"});
        const c = Temporal.PlainDate.from("2022-01-06");
        const up = {roundingIncrement: 2, roundingMode: "ceil"};
        const down = {roundingIncrement: 2, roundingMode: "floor"};
        carry.years === 2 && carry.months === 0 && carry.days === 0
            && a.until(c, up).days === 6
            && a.since(c, up).days === -4
            && a.since(c, down).days === -6
        "#,
    );
}

#[test]
fn difference_reads_options_before_rejecting_unit_categories() {
    check(
        r#"
        const date = Temporal.PlainDate.from("2000-01-01");
        let log = "";
        const options = {
            get largestUnit() { log += "l"; return "hour"; },
            get roundingIncrement() { log += "i"; return 1; },
            get roundingMode() { log += "m"; return "trunc"; },
            get smallestUnit() { log += "s"; return "nanosecond"; },
        };
        try { date.until(date, options); } catch (e) { if (e instanceof RangeError) log += "!"; }
        log === "lims!"
        "#,
    );
}

#[test]
fn half_rounding_uses_the_exact_calendar_interval_and_quotient_parity() {
    check(
        r#"
        const oddStart = new Temporal.PlainDate(2019, 1, 1);
        const evenStart = new Temporal.PlainDate(2018, 1, 1);
        const end = new Temporal.PlainDate(2020, 7, 2);
        const years = {smallestUnit: "years", roundingMode: "halfEven"};
        const months = {smallestUnit: "month", roundingMode: "halfEven"};
        const leapYearOdd = oddStart.until(end, years);
        const leapYearEven = evenStart.until(end, years);
        const monthEnd = new Temporal.PlainDate(2019, 2, 15);
        const monthEven = new Temporal.PlainDate(2018, 12, 1);
        leapYearOdd.years === 2 && leapYearEven.years === 2
            && oddStart.until(monthEnd, months).months === 2
            && monthEven.until(monthEnd, months).months === 2
            && oddStart.since(end, {smallestUnit: "year", roundingMode: "halfCeil"}).years === -1
            && oddStart.since(end, {smallestUnit: "year", roundingMode: "halfFloor"}).years === -2
        "#,
    );
}
