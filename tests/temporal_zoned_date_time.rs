use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn fixed_offset_zoned_date_time_preserves_epoch_and_cross_brand_slots() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        class Child extends Zoned {}
        const original = new Child(-1n, "+05:30");
        const copy = Child.from(original);
        const wall = original.toPlainDateTime();
        const date = original.toPlainDate();
        const instant = original.toInstant();
        original instanceof Child && copy !== original && Object.getPrototypeOf(copy) === Zoned.prototype
            && copy.equals("1970-01-01T05:29:59.999999999+05:30[+05:30]")
            && copy.timeZoneId === "+05:30" && copy.offsetNanoseconds === 19800000000000
            && wall.toZonedDateTime("+05:30").epochNanoseconds === -1n
            && date.toZonedDateTime({timeZone: "+05:30", plainTime: original.toPlainTime()}).equals(original)
            && Temporal.Instant.from(original).equals(instant)
            && instant.toZonedDateTimeISO("+05:30").equals(original)
            && copy.epochMilliseconds === -1
        "#,
    );
}

#[test]
fn named_zone_disambiguates_gaps_overlaps_and_day_lengths() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const gap = "2024-03-10T02:30[America/New_York]";
        const overlap = "2024-11-03T01:30[america/new_york]";
        const earlier = Zoned.from(gap, {disambiguation: "earlier"});
        const later = Zoned.from(gap);
        const first = Zoned.from(overlap, {disambiguation: "earlier"});
        const last = Zoned.from(overlap, {disambiguation: "later"});
        let rejected = false;
        try { Zoned.from(overlap, {disambiguation: "reject"}); }
        catch (e) { rejected = e instanceof RangeError; }
        earlier.hour === 1 && earlier.offset === "-05:00" && later.hour === 3 && later.offset === "-04:00"
            && first.epochNanoseconds + 3600000000000n === last.epochNanoseconds
            && first.timeZoneId === "America/New_York" && last.hoursInDay === 25 && later.hoursInDay === 23
            && last.startOfDay().hour === 0 && rejected
        "#,
    );
}

#[test]
fn named_zone_aliases_keep_their_ids_and_share_the_primary_zone() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const canberra = new Zoned(0n, "australia/canberra");
        const sydney = new Zoned(0n, "Australia/Sydney");
        const legacy = new Zoned(0n, "cSt6cDt");
        const chicago = new Zoned(0n, "America/Chicago");
        const truk = new Zoned(0n, "Pacific/Truk");
        const chuuk = new Zoned(0n, "Pacific/Chuuk");
        const prague = new Zoned(0n, "Europe/Prague");
        const bratislava = new Zoned(0n, "Europe/Bratislava");
        const gmt = new Zoned(0n, "Etc/GMT+0");
        const utc = new Zoned(0n, "UTC");
        canberra.timeZoneId === "Australia/Canberra" && canberra.equals(sydney)
            && canberra.toString().endsWith("[Australia/Canberra]")
            && canberra.until(sydney.add({days: 1}), {largestUnit: "day"}).days === 1
            && sydney.since(canberra.subtract({days: 1}), {largestUnit: "day"}).days === 1
            && legacy.timeZoneId === "CST6CDT" && legacy.equals(chicago)
            && truk.equals(chuuk) && !prague.equals(bratislava)
            && gmt.timeZoneId === "Etc/GMT+0" && gmt.equals(utc)
            && !utc.equals(new Zoned(0n, "+00:00"))
        "#,
    );
}

#[test]
fn named_zone_offset_options_match_local_candidates_before_disambiguation() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const text = "2024-11-03T01:30-05:00[America/New_York]";
        const chosen = Zoned.from(text, {disambiguation: "reject"});
        const ignored = Zoned.from(text, {offset: "ignore", disambiguation: "earlier"});
        const exact = Zoned.from("2024-11-03T01:30Z[America/New_York]");
        const instant = exact.toInstant();
        let prevented = false;
        try { Zoned.from("2024-11-03T01:30-06:00[America/New_York]"); }
        catch (e) { prevented = e instanceof RangeError; }
        chosen.offset === "-05:00" && ignored.offset === "-04:00" && prevented
            && instant.toJSON() === "2024-11-03T01:30:00Z"
            && instant.toString({timeZone: "America/New_York"}) === "2024-11-02T21:30:00-04:00"
        "#,
    );
}

#[test]
fn named_zone_transition_search_is_strictly_before_or_after_the_instant() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const start = Zoned.from("2024-01-01T00:00[America/New_York]");
        const spring = start.getTimeZoneTransition("next");
        const fall = spring.getTimeZoneTransition({direction: "next"});
        const justAfter = spring.add({nanoseconds: 1});
        spring.toInstant().toString() === "2024-03-10T07:00:00Z"
            && fall.toInstant().toString() === "2024-11-03T06:00:00Z"
            && fall.getTimeZoneTransition("previous").equals(spring)
            && spring.getTimeZoneTransition("previous").toInstant().toString() === "2023-11-05T06:00:00Z"
            && justAfter.getTimeZoneTransition("previous").equals(spring)
            && spring.timeZoneId === start.timeZoneId && spring.calendarId === start.calendarId
        "#,
    );
}

#[test]
fn with_keeps_the_original_offset_when_both_local_offsets_are_possible() {
    check(
        r#"
        const original = Temporal.ZonedDateTime.from("2024-11-03T01:30-05:00[America/New_York]");
        const preferred = original.with({minute: 40});
        const ignored = original.with({minute: 40}, {offset: "ignore"});
        preferred.offset === "-05:00" && ignored.offset === "-04:00"
            && preferred.epochNanoseconds - ignored.epochNanoseconds === 3600000000000n
            && preferred.minute === ignored.minute && preferred.minute === 40
        "#,
    );
}

#[test]
fn zoned_calendar_days_and_elapsed_hours_diverge_across_dst() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const start = Zoned.from("2024-03-09T12:00-05:00[America/New_York]");
        const calendar = start.add({days: 1});
        const elapsed = start.add({hours: 24});
        const combined = Zoned.from("2024-03-09T02:30-05:00[America/New_York]").add("P1DT1H");
        const fall = Zoned.from("2024-11-03T12:00-05:00[America/New_York]");
        calendar.hour === 12 && elapsed.hour === 13
            && calendar.epochNanoseconds - start.epochNanoseconds === 82800000000000n
            && elapsed.epochNanoseconds - start.epochNanoseconds === 86400000000000n
            && combined.hour === 4 && combined.minute === 30
            && fall.epochNanoseconds - fall.subtract({days: 1}).epochNanoseconds === 90000000000000n
            && calendar.subtract({days: 1}).equals(start)
        "#,
    );
}

#[test]
fn elapsed_zoned_addition_keeps_the_later_occurrence_of_an_overlap() {
    check(
        r#"
        const Zoned = Temporal.ZonedDateTime;
        const second = Zoned.from("2024-11-03T01:30-05:00[America/New_York]");
        let reads = 0;
        const copy = second.add({hours: 0}, {get overflow() { reads++; return "reject"; }});
        const plus = copy.add({minutes: 15});
        reads === 1 && copy !== second && copy.equals(second)
            && plus.offset === "-05:00" && plus.hour === 1 && plus.minute === 45
        "#,
    );
}

#[test]
fn duration_compare_balances_calendar_units_against_zoned_relative_days() {
    check(
        r#"
        const compare = Temporal.Duration.compare;
        const spring = "2024-03-09T12:00-05:00[America/New_York]";
        const autumn = {year: 2024, month: 11, day: 2, hour: 12, timeZone: "America/New_York"};
        const fixed = new Temporal.ZonedDateTime(0n, "+05:30");
        let rejected = false;
        try { compare("P1D", "P1D", {relativeTo: "2024-03-09T12:00-06:00[America/New_York]"}); }
        catch (e) { rejected = e instanceof RangeError; }
        compare("P1D", "PT24H", {relativeTo: spring}) === -1
            && compare("P1D", "PT24H", {relativeTo: autumn}) === 1
            && compare("P1D", "PT24H", {relativeTo: fixed}) === 0
            && compare("PT23H", "P1D", {relativeTo: spring}) === 0 && rejected
        "#,
    );
}

#[test]
fn differences_distinguish_calendar_days_from_elapsed_hours() {
    check(
        r#"
        const start = Temporal.ZonedDateTime.from("2024-03-09T12:00-05:00[America/New_York]");
        const end = start.add({days: 1});
        const calendar = {largestUnit: "day"};
        const utc = end.withTimeZone("UTC");
        let mismatched = false;
        try {
            start.until(utc, calendar);
        } catch (e) {
            mismatched = e instanceof RangeError;
        }
        start.until(end).hours === 23 && start.until(end, calendar).days === 1
            && end.since(start, calendar).days === 1 && start.since(end, calendar).days === -1
            && start.until(utc).hours === 23 && mismatched
        "#,
    );
}

#[test]
fn round_resolves_local_dst_gaps_and_preserves_the_selected_overlap_offset() {
    check(
        r#"
        const zdt = Temporal.ZonedDateTime;
        const gap = zdt.from("2024-03-10T01:50-05:00[America/New_York]").round("hour");
        const fold = zdt.from("2024-11-03T01:29-05:00[America/New_York]").round("hour");
        const day = zdt.from("2024-03-10T12:30-04:00[America/New_York]").round("day");
        gap.toString() === "2024-03-10T03:00:00-04:00[America/New_York]"
            && fold.toString() === "2024-11-03T01:00:00-05:00[America/New_York]"
            && day.toString() === "2024-03-11T00:00:00-04:00[America/New_York]"
        "#,
    );
}
