use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn year_month_distinguishes_reference_day_from_its_canonical_conversion() {
    check(
        r#"
        const YearMonth = Temporal.PlainYearMonth;
        class Child extends YearMonth {}
        const input = new Child(2020, 2, "ISO8601", 29);
        const copy = Child.from(input);
        const converted = YearMonth.from("2020-02-29T01:00-08:00");
        const date = input.toPlainDate({day: 31});
        input instanceof Child && copy !== input && Object.getPrototypeOf(copy) === YearMonth.prototype
            && copy.equals(input) && !converted.equals(input) && YearMonth.compare(copy, converted) === 1
            && copy.toString({calendarName: "critical"}) === "2020-02-29[!u-ca=iso8601]"
            && copy.toJSON() === "2020-02" && copy.daysInMonth === 29
            && date.day === 29 && date.toPlainYearMonth().equals(converted)
        "#,
    );
}

#[test]
fn year_month_options_and_fields_have_observable_order() {
    check(
        r#"
        const YearMonth = Temporal.PlainYearMonth;
        let log = "";
        const input = {
            get calendar() { log += "a"; return "iso8601"; },
            get day() { throw 1; },
            get month() { log += "m"; return 13; },
            get monthCode() { log += "c"; },
            get year() { log += "y"; return 2000; },
        };
        const yearMonth = YearMonth.from(input, {get overflow() { log += "o"; return "constrain"; }});
        try {
            yearMonth.add({days: 1}, {get overflow() { log += "p"; return "reject"; }});
        } catch (e) { if (e instanceof RangeError) log += "!"; }
        try { new YearMonth(2000, 12, "unknown", {valueOf() { log += "x"; return 2; }}); }
        catch (e) { if (e instanceof RangeError) log += "?"; }
        log === "amcyop!?" && yearMonth.monthCode === "M12"
            && yearMonth.with({monthCode: "M02"}).month === 2
        "#,
    );
}

#[test]
fn year_month_arithmetic_respects_month_and_date_boundaries() {
    check(
        r#"
        const YearMonth = Temporal.PlainYearMonth;
        const min = YearMonth.from("-271821-04-18");
        const max = YearMonth.from("+275760-09-30");
        const start = YearMonth.from("2020-02");
        const end = start.add("P1Y2M");
        let rejected = 0;
        try { min.toPlainDate({day: 18}); } catch (e) { if (e instanceof RangeError) rejected++; }
        try { max.add({months: 1}); } catch (e) { if (e instanceof RangeError) rejected++; }
        try { min.until(start); } catch (e) { if (e instanceof RangeError) rejected++; }
        min.toPlainDate({day: 19}).day === 19 && max.subtract({months: 1}).month === 8
            && min.until(min).blank && rejected === 3
            && end.toJSON() === "2021-04" && start.until(end).toJSON() === "P1Y2M"
            && end.since(start, {largestUnit: "months"}).months === 14
        "#,
    );
}
