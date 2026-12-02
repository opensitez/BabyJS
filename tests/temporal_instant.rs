use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn instant_has_precise_epoch_fields_and_its_own_brand() {
    check(
        r#"
        const Instant = Temporal.Instant;
        class Child extends Instant {}
        const child = new Child("-1");
        const copy = Child.from(child);
        let errors = 0;
        try { Instant(1n); } catch (e) { if (e instanceof TypeError) errors++; }
        try { new Instant(1); } catch (e) { if (e instanceof TypeError) errors++; }
        try { Instant.fromEpochMilliseconds(1.2); } catch (e) { if (e instanceof RangeError) errors++; }
        try { new Instant(8640000000000000000001n); } catch (e) { if (e instanceof RangeError) errors++; }
        const get = Object.getOwnPropertyDescriptor(Instant.prototype, "epochNanoseconds").get;
        try { get.call(Object.create(Instant.prototype)); } catch (e) { if (e instanceof TypeError) errors++; }
        child instanceof Child && copy !== child && Object.getPrototypeOf(copy) === Instant.prototype
            && child.epochMilliseconds === -1 && copy.epochNanoseconds === -1n
            && copy.toJSON() === "1969-12-31T23:59:59.999999999Z"
            && Instant.fromEpochMilliseconds(8640000000000000).epochNanoseconds === 8640000000000000000000n
            && errors === 5
        "#,
    );
}

#[test]
fn instant_applies_utc_offset_and_preserves_nanoseconds() {
    check(
        r#"
        const Instant = Temporal.Instant;
        const instant = Instant.from("1970-01-01T00:00:00.000000001Z");
        const shifted = Instant.from("19691231t225958,500000001-01:00:01.5[UTC][u-ca=unknown]");
        const leap = Instant.from("1972-06-30T23:59:60Z");
        let rejected = false;
        try { Instant.from("1970-01-01T00:00:00[UTC]"); }
        catch (e) { rejected = e instanceof RangeError; }
        instant.epochNanoseconds === 1n && shifted.equals(instant)
            && leap.toString() === "1972-06-30T23:59:59Z"
            && Instant.compare(instant, "1970-01-01T00:00:00.000000002Z") === -1
            && instant.toString({timeZone: "+05:30", fractionalSecondDigits: 9}) === "1970-01-01T05:30:00.000000001+05:30"
            && rejected
        "#,
    );
}

#[test]
fn instant_rounds_display_precision_across_epoch_and_adds_only_time_units() {
    check(
        r#"
        const Instant = Temporal.Instant;
        const last = new Instant(-1n);
        let rejected = false;
        try { last.add({days: 1}); } catch (e) { rejected = e instanceof RangeError; }
        const upper = new Instant(8640000000000000000000n);
        let overflow = false;
        try { upper.add({nanoseconds: 1}); } catch (e) { overflow = e instanceof RangeError; }
        last.toString({smallestUnit: "seconds"}) === "1969-12-31T23:59:59Z"
            && last.toString({smallestUnit: "seconds", roundingMode: "ceil"}) === "1970-01-01T00:00:00Z"
            && last.add("PT0.000000001S").epochNanoseconds === 0n
            && last.subtract({nanoseconds: 5}).epochNanoseconds === -6n
            && rejected && overflow
        "#,
    );
}

#[test]
fn instant_round_uses_epoch_intervals_and_rejects_incompatible_increments() {
    check(
        r#"
        const i = new Temporal.Instant(-1500000000n);
        const halfEven = i.round({smallestUnit: "seconds", roundingMode: "halfEven"});
        const halfExpand = i.round("second");
        const towardsFuture = i.round({smallestUnit: "hour", roundingIncrement: 24, roundingMode: "ceil"});
        let errors = 0;
        try { i.round({smallestUnit: "hours", roundingIncrement: 5}); }
        catch (e) { if (e instanceof RangeError) errors++; }
        try { i.round("day"); }
        catch (e) { if (e instanceof RangeError) errors++; }
        halfEven.epochNanoseconds === -2000000000n
            && halfExpand.epochNanoseconds === -1000000000n
            && towardsFuture.epochNanoseconds === 0n && errors === 2
        "#,
    );
}

#[test]
fn instant_differences_balance_time_and_use_signed_rounding() {
    check(
        r#"
        const start = new Temporal.Instant(-1n);
        const end = Temporal.Instant.from("1970-01-02T00:00:00.000000001Z");
        const raw = start.until(end);
        const hours = start.until(end, {largestUnit: "hour"});
        const options = {smallestUnit: "second", roundingMode: "ceil"};
        const earlier = start.since(end, options);
        const later = end.since(start, options);
        raw instanceof Temporal.Duration && raw.seconds === 86400 && raw.nanoseconds === 2
            && hours.hours === 24 && hours.days === 0 && hours.nanoseconds === 2
            && earlier.seconds === -86400 && earlier.nanoseconds === 0
            && later.seconds === 86401 && later.nanoseconds === 0
        "#,
    );
}

#[test]
fn instant_differences_coerce_the_other_instant_before_reading_options() {
    check(
        r#"
        const now = new Temporal.Instant(0n);
        let log = "";
        const other = {toString() { log += "o"; return "1970-01-01T00:00:00Z"; }};
        const options = {
            get largestUnit() { log += "l"; return "year"; },
            get roundingIncrement() { log += "i"; return 1; },
            get roundingMode() { log += "m"; return "floor"; },
            get smallestUnit() { log += "s"; return "hours"; },
        };
        try { now.until(other, options); }
        catch (e) { if (e instanceof RangeError) log += "!"; }
        log === "olims!"
        "#,
    );
}
