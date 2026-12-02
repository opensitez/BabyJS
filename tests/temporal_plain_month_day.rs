use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn month_day_preserves_constructor_reference_and_canonicalizes_strings() {
    check(
        r#"
        const MonthDay = Temporal.PlainMonthDay;
        class Child extends MonthDay {}
        const original = new Child(2, 29, "ISO8601", 2000);
        const copy = Child.from(original);
        const canonical = MonthDay.from("2000-02-29T09:30-08:00[UTC]");
        const min = MonthDay.from("-999999-10-01");
        let rejected = 0;
        try { new MonthDay(9, 14, "iso8601", 275760); }
        catch (e) { if (e instanceof RangeError) rejected++; }
        try { MonthDay.from("2000-02-29T09:30Z"); }
        catch (e) { if (e instanceof RangeError) rejected++; }
        original instanceof Child && copy !== original && Object.getPrototypeOf(copy) === MonthDay.prototype
            && copy.equals(original) && !copy.equals(canonical) && canonical.equals("--0229")
            && original.toJSON() === "02-29" && min.toJSON() === "10-01"
            && canonical.toString({calendarName: "critical"}) === "1972-02-29[!u-ca=iso8601]"
            && copy.toString({calendarName: "always"}) === "2000-02-29[u-ca=iso8601]"
            && rejected === 2
        "#,
    );
}

#[test]
fn month_day_uses_property_bag_year_only_for_leap_year_overflow() {
    check(
        r#"
        const MonthDay = Temporal.PlainMonthDay;
        let log = "";
        const fields = {
            get calendar() { log += "a"; return "iso8601"; },
            get day() { log += "d"; return 29; },
            get month() { log += "m"; return 2; },
            get monthCode() { log += "c"; return "M02"; },
            get year() { log += "y"; return -999999; },
        };
        const result = MonthDay.from(fields, {get overflow() { log += "o"; return "constrain"; }});
        try { MonthDay.from(fields, {overflow: "reject"}); }
        catch (e) { if (e instanceof RangeError) log += "!"; }
        const leap = MonthDay.from({monthCode: "M02", day: 29, year: -1000000});
        log === "admcyoadmcy!" && result.toString({calendarName: "always"}) === "1972-02-28[u-ca=iso8601]"
            && leap.day === 29 && leap.with({year: 2100}).day === 28
        "#,
    );
}

#[test]
fn month_day_and_plain_date_materialize_each_others_iso_fields() {
    check(
        r#"
        const date = new Temporal.PlainDate(2000, 2, 29);
        const monthDay = date.toPlainMonthDay();
        Object.defineProperty(date, "month", {get() { throw 1; }});
        Object.defineProperty(date, "day", {get() { throw 2; }});
        const copy = date.toPlainMonthDay();
        const materialized = copy.toPlainDate({year: 2100, get day() { throw 3; }});
        const calendarDate = Temporal.PlainDate.from({year: 2020, month: 2, day: 29, calendar: monthDay});
        copy.equals(monthDay) && copy.monthCode === "M02" && copy.day === 29
            && materialized.toJSON() === "2100-02-28" && calendarDate.toPlainMonthDay().equals(copy)
        "#,
    );
}
