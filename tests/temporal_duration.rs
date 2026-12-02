use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn duration_reads_fields_in_order_and_copies_its_internal_slots() {
    check(
        r#"
        let log = "";
        const duration = Temporal.Duration.from({
            get years() { log += "y"; return 1; },
            get days() { log += "d"; return { valueOf() { log += "!"; return 2 } }; },
            get hours() { log += "h"; return 3; },
        });
        class Subclass extends Temporal.Duration {}
        const child = new Subclass(0, 0, 0, -2);
        Object.defineProperty(child, "days", { get() { throw 1; } });
        const copy = Temporal.Duration.from(child);
        log === "d!hy" && duration.toString() === "P1Y2DT3H"
            && copy !== child && copy.days === -2 && copy.sign === -1
            && child instanceof Subclass && copy.abs().days === 2
            && copy.with({days: 0}).blank
        "#,
    );
}

#[test]
fn duration_fractions_and_limits_use_exact_integer_nanoseconds() {
    check(
        r#"
        const input = Temporal.Duration.from("-pt46h66m71.50040904s");
        const halfHour = Temporal.Duration.from("PT0.500000001H");
        let rejected = 0;
        for (const value of [
            "P1.5D", "PT1.5H0M", "PT9007199254740992S",
            { seconds: 9007199254740991, milliseconds: 1000 },
            { years: 2, months: -1 }, { minutes: 2.5 },
        ]) {
            try { Temporal.Duration.from(value); } catch (e) { if (e instanceof RangeError) rejected++; }
        }
        input.toJSON() === "-PT46H66M71.50040904S"
            && halfHour.minutes === 30 && halfHour.microseconds === 3 && halfHour.nanoseconds === 600
            && Temporal.Duration.from("PT9007199254740991.999999999S").seconds === 9007199254740991
            && Temporal.Duration.from("PT1.25S").toString({fractionalSecondDigits: 1, roundingMode: "halfEven"}) === "PT1.2S"
            && Temporal.Duration.from("PT30M").add("PT45M").minutes === 75
            && rejected === 6
        "#,
    );
}

#[test]
fn plain_date_applies_calendar_fields_before_balancing_whole_days() {
    check(
        r#"
        let log = "";
        const date = Temporal.PlainDate.from("2024-01-31");
        const duration = { get months() { log += "d"; return 1; } };
        const options = { get overflow() { log += "o"; return "reject"; } };
        try { date.add(duration, options); } catch (e) { if (e instanceof RangeError) log += "!"; }
        const result = date.add("P1MT25H");
        log === "do!" && result.toString() === "2024-03-01"
            && result.subtract({hours: 23}).toString() === "2024-03-01"
            && result.subtract({hours: 48}).toString() === "2024-02-28"
            && date.subtract({months: 13}).toString() === "2022-12-31"
        "#,
    );
}

#[test]
fn duration_compare_uses_exact_nanoseconds_and_relative_calendar_units() {
    check(
        r#"
        const duration = Temporal.Duration;
        duration.compare("PT9007199254740991.999999999S", "PT9007199254740991.999999998S") === 1
            && duration.compare("-PT9007199254740991.999999999S", "-PT9007199254740991.999999998S") === -1
            && duration.compare("P1M", "P29D", {relativeTo: "2020-02-01"}) === 0
            && duration.compare("P1M", "P29D", {relativeTo: "2020-01-01"}) === 1
            && duration.compare("P1D", "PT24H", {relativeTo: "+275760-09-13"}) === 0
            && duration.compare("P1M", "P1M") === 0
        "#,
    );
}

#[test]
fn duration_compare_converts_operands_then_reads_relative_date_before_fast_paths() {
    check(
        r#"
        const limit = Temporal.PlainDate.from("+275760-09-13");
        let log = "";
        const left = {get months() { log += "l"; return 1; }};
        const right = {get months() { log += "r"; return 1; }};
        const options = {get relativeTo() { log += "o"; return limit; }};
        const equal = Temporal.Duration.compare(left, right, options);
        try { Temporal.Duration.compare("P1M", "P1D", options); }
        catch (e) { if (e instanceof RangeError) log += "!"; }
        try { Temporal.Duration.compare("P1M", "P1D"); }
        catch (e) { if (e instanceof RangeError) log += "?"; }
        try { Temporal.Duration.compare("P1D", "P1D", {get relativeTo() { throw 42; }}); }
        catch (e) { if (e === 42) log += "."; }
        equal === 0 && log === "lroo!?."
        "#,
    );
}

#[test]
fn duration_round_balances_fixed_time_and_preserves_positive_zero() {
    check(
        r#"
        const a = Temporal.Duration.from("PT89M59S").round({
            largestUnit: "hours", smallestUnit: "minutes", roundingIncrement: 15,
        });
        const b = Temporal.Duration.from("-PT12H").round({
            smallestUnit: "day", roundingMode: "halfTrunc",
        });
        const c = Temporal.Duration.from("P2DT3H").round({largestUnit: "hours"});
        a.hours === 1 && a.minutes === 30 && a.seconds === 0
            && b.blank && 1 / b.days === Infinity
            && c.days === 0 && c.hours === 51
        "#,
    );
}

#[test]
fn duration_round_reuses_relative_calendar_windows_and_carries_subday_time() {
    check(
        r#"
        const january = new Temporal.PlainDate(1968, 1, 31);
        const month = Temporal.Duration.from("P1MT2H").round({
            relativeTo: january, smallestUnit: "months", roundingMode: "ceil",
        });
        const rounded = Temporal.Duration.from("-PT23H45M").round({
            relativeTo: january, largestUnit: "day", smallestUnit: "hour",
        });
        const balanced = Temporal.Duration.from("P30DT23H30M").round({
            relativeTo: new Temporal.PlainDate(2000, 1, 1),
            largestUnit: "month", smallestUnit: "hour",
        });
        month.months === 2 && month.hours === 0
            && rounded.days === -1 && rounded.hours === 0
            && balanced.months === 1 && balanced.days === 0 && balanced.hours === 0
        "#,
    );
}

#[test]
fn duration_round_reads_all_options_before_checking_increment_compatibility() {
    check(
        r#"
        const d = Temporal.Duration.from("P1D");
        let log = "";
        const options = {
            get largestUnit() { log += "l"; return "day"; },
            get relativeTo() { log += "r"; return "2000-01-01"; },
            get roundingIncrement() { log += "i"; return 7; },
            get roundingMode() { log += "m"; },
            get smallestUnit() { log += "s"; return "hours"; },
        };
        try { d.round(options); } catch (e) { if (e instanceof RangeError) log += "!"; }
        log === "lrims!"
        "#,
    );
}

#[test]
fn duration_round_uses_zoned_day_length_for_half_day_and_clock_carry() {
    check(
        r#"
        const spring = "2024-03-09T12:00-05:00[America/New_York]";
        const afterSpring = "2024-03-10T12:00-04:00[America/New_York]";
        const autumn = "2024-11-02T12:00-04:00[America/New_York]";
        const atHalf = Temporal.Duration.from("PT11H30M");
        const from = Temporal.Duration.from;
        const clock = {largestUnit: "day", smallestUnit: "hour"};
        const positive = from("PT22H40M").round({...clock, relativeTo: spring});
        const negative = from("-PT22H40M").round({...clock, relativeTo: afterSpring});
        atHalf.round({smallestUnit: "day", relativeTo: spring}).days === 1
            && atHalf.round({smallestUnit: "day", relativeTo: autumn}).days === 0
            && positive.days === 1 && positive.hours === 0
            && negative.days === -1 && negative.hours === 0
        "#,
    );
}

#[test]
fn duration_round_validates_the_zoned_boundary_for_zero_duration() {
    check(
        r#"
        const relativeTo = new Temporal.ZonedDateTime(8640000000000000000000n, "UTC");
        let threw = false;
        try {
            new Temporal.Duration().round({largestUnit: "day", smallestUnit: "hour", relativeTo});
        } catch (e) {
            threw = e instanceof RangeError;
        }
        threw && new Temporal.Duration().round({largestUnit: "day", relativeTo}).blank
        "#,
    );
}
