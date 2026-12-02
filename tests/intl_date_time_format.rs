use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn localizes_dates_in_named_and_fixed_offset_zones() {
    check(
        r#"
        const options = {
            timeZone: "america/new_york", year: "numeric", month: "numeric",
            day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
        };
        const formatter = new Intl.DateTimeFormat("en-US", options);
        const parts = formatter.formatToParts(0);
        const findPart = (parts, type) => parts.find(part => part.type === type).value;
        const fixed = new Intl.DateTimeFormat("en-US", {...options, timeZone: "+0130"});
        const fixedParts = fixed.formatToParts(0);
        const zeroOffset = new Temporal.ZonedDateTime(0n, "+00:00").toLocaleString("en");
        formatter.resolvedOptions().timeZone === "America/New_York" &&
            fixed.resolvedOptions().timeZone === "+01:30" &&
            findPart(parts, "year") === "1969" && findPart(parts, "hour") === "19" &&
            findPart(fixedParts, "hour") === "01" && findPart(fixedParts, "minute") === "30" &&
            zeroOffset.endsWith(" GMT") &&
            formatter.format(0) === parts.map(part => part.value).join("") &&
            formatter.format === formatter.format &&
            new Date(0).toLocaleString("en-US", options) === formatter.format(0);
    "#,
    );
}

#[test]
fn accepts_the_full_date_range_and_preserves_fractional_second_parts() {
    check(
        r#"
        const date = new Intl.DateTimeFormat("en-US", {
            timeZone: "UTC", year: "numeric", month: "numeric", day: "numeric",
        });
        const time = new Intl.DateTimeFormat("en-US", {
            timeZone: "UTC", hourCycle: "h23", hour: "2-digit",
            minute: "2-digit", second: "2-digit", fractionalSecondDigits: 3,
        });
        const parts = time.formatToParts(1999);
        const year = date.formatToParts(8640000000000000).find(part => part.type === "year");
        const sameRange = time.formatRangeToParts(1999, 1999);
        year.value === "275760" &&
            parts.find(part => part.type === "fractionalSecond").value === "999" &&
            sameRange.every(part => part.source === "shared") &&
            sameRange.map(part => part.value).join("") === time.format(1999);
    "#,
    );
}

#[test]
fn temporal_plain_dates_use_their_local_fields_and_ranges_check_both_arguments() {
    check(
        r#"
        const options = { timeZone: "Pacific/Apia", year: "numeric", month: "long", day: "numeric" };
        const day = new Temporal.PlainDate(2021, 2, 1);
        const dateTime = new Temporal.PlainDateTime(2021, 2, 1, 23, 59, 0);
        const formatter = new Intl.DateTimeFormat("en-US", options);
        let calls = 0;
        const number = { valueOf() { calls++; return NaN; } };
        let error;
        try { formatter.formatRange(day, number); } catch (thrown) { error = thrown; }
        formatter.format(day) === formatter.format(dateTime) &&
            formatter.format(day) === day.toLocaleString("en-US", options) &&
            formatter.formatToParts(day).find(part => part.type === "day").value === "1" &&
            error instanceof TypeError && calls === 1;
    "#,
    );
}
