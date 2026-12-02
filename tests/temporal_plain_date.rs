use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn iso_date_uses_its_own_brand_and_formats_extended_years() {
    check(
        r#"
        class Subclass extends Temporal.PlainDate {}
        const date = new Subclass(-3, 2, 1, "ISO8601");
        const copy = Subclass.from(date);
        const yearEnd = new Temporal.PlainDate(2021, 1, 1);
        let rejected = false;
        try { Temporal.PlainDate.prototype.toString.call({year: 2021}); }
        catch (e) { rejected = e instanceof TypeError; }
        date instanceof Subclass && date instanceof Temporal.PlainDate
            && Object.getPrototypeOf(copy) === Temporal.PlainDate.prototype
            && copy !== date && copy.equals(date)
            && date.toString({calendarName: "critical"}) === "-000003-02-01[!u-ca=iso8601]"
            && date.toJSON() === "-000003-02-01" && date.monthCode === "M02"
            && yearEnd.weekOfYear === 53 && yearEnd.yearOfWeek === 2020
            && yearEnd.dayOfWeek === 5 && rejected
        "#,
    );
}

#[test]
fn raw_fields_convert_before_options_and_calendar_validation() {
    check(
        r#"
        let log = "";
        const fields = {
            get calendar() { log += "c"; return "2020-01"; },
            get day() { log += "d"; return { valueOf() { log += "D"; return 31; } }; },
            get month() { log += "m"; return 2; },
            get monthCode() { log += "M"; return "M02"; },
            get year() { log += "y"; return 2024; },
        };
        const options = {
            get overflow() { log += "o"; return { toString() { log += "O"; return "constrain"; } }; },
        };
        const date = Temporal.PlainDate.from(fields, options);
        let failure = false;
        try {
            Temporal.PlainDate.from(
                { year: 2024, monthCode: "M02L", day: 1 },
                { get overflow() { log += "!"; return "constrain"; } },
            );
        } catch (e) { failure = e instanceof RangeError; }
        log === "cdDmMyoO!" && date.day === 29 && date.inLeapYear && failure
        "#,
    );
}

#[test]
fn dates_parse_rfc9557_annotations_and_enforce_asymmetric_limits() {
    check(
        r#"
        const date = Temporal.PlainDate.from("20000229t152360,012+0030[!Europe/Paris][u-ca=ISO8601]");
        let failures = 0;
        for (const text of [
            "2000-02-29T15:23Z", "-000000-01-01",
            "2000-02-29[?bad=key]", "2000-02-29[UTC][UTC]",
            "2000-02-29[u-ca=iso8601][!u-ca=iso8601]",
            "2000-02-29T15:23:00.1234567890", "-271821-04-18", "+275760-09-14"
        ]) {
            try { Temporal.PlainDate.from(text); } catch (e) { if (e instanceof RangeError) failures++; }
        }
        date.toString() === "2000-02-29" && failures === 8
            && Temporal.PlainDate.from("-271821-04-19").day === 19
            && Temporal.PlainDate.from("+275760-09-13").day === 13
            && date.with({year: 1900}).day === 28
            && date.withCalendar("T15:23:30.1").calendarId === "iso8601"
        "#,
    );
}

#[test]
fn non_iso_fields_keep_the_iso_date_and_share_calendar_getters() {
    check(
        r#"
        const hebrew = Temporal.PlainDate.from(
            { calendar: "HEBREW", year: 5784, monthCode: "M05L", day: 1 },
            { overflow: "reject" },
        );
        const sameDay = Temporal.PlainDate.from("2024-02-10[u-ca=hebrew]");
        const dateTime = Temporal.PlainDateTime.from({
            calendar: "hebrew", year: 5784, monthCode: "M05L", day: 1, hour: 12,
        });
        const zoned = Temporal.ZonedDateTime.from({
            calendar: "hebrew", year: 5784, monthCode: "M05L", day: 1, timeZone: "UTC",
        });
        const era = Temporal.PlainDate.from({
            calendar: "gregory", era: "bc", eraYear: 44, month: 3, day: 15,
        });
        const nextMonth = hebrew.add({ months: 1 });
        const endpoint = new Temporal.PlainDate(-271821, 4, 19, "gregory");
        hebrew.equals(sameDay) && hebrew.calendarId === "hebrew" && hebrew.year === 5784
            && hebrew.month === 6 && hebrew.monthCode === "M05L" && hebrew.monthsInYear === 13
            && hebrew.inLeapYear && hebrew.weekOfYear === undefined
            && nextMonth.monthCode === "M06" && hebrew.until(nextMonth, {largestUnit: "month"}).months === 1
            && Temporal.Duration.from({ months: 1 }).total({ unit: "day", relativeTo: hebrew }) === 30
            && dateTime.toPlainDate().equals(hebrew) && dateTime.hour === 12
            && zoned.toPlainDate().equals(hebrew)
            && era.era === "bce" && era.year === -43 && era.eraYear === 44
            && era.withCalendar("iso8601").toString() === "-000043-03-15"
            && endpoint.eraYear === 271822 && endpoint.day === 19
        "#,
    );
}
