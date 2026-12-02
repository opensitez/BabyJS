use crate::runtime::{Context, Result, Value, is_object};
use super::{
    date_difference::{calendar_total, duration_endpoint, epoch_ns, zoned_calendar_total},
    duration::{Duration, Field},
    option,
    plain_date::Overflow,
    zoned_date_time::{RelativeTo, relative_to_option},
};

pub(super) fn total(context: &mut Context, duration: Duration, options: Value) -> Result<Value> {
    let (unit, relative_to) = match options {
        Value::String(text) => (text, None),
        Value::Utf16String(_) => return context.range_error("invalid Temporal total unit"),
        options if is_object(&options) => {
            let date = relative_to_option(context, &options)?;
            let Some(unit) = option(context, options, "unit")? else {
                return context.range_error("Temporal.Duration.total requires a unit");
            };
            (unit, date)
        }
        _ => {
            return context.type_error("Temporal.Duration.total requires a unit or options object");
        }
    };
    let Some(unit) = Field::from_unit(&unit) else {
        return context.range_error("invalid Temporal total unit");
    };
    let normalized = duration.normalized_time();
    let (numerator, denominator) = if let Some(RelativeTo::Zoned(start)) = relative_to {
        let end = start.add_duration(context, duration, Overflow::Constrain, false)?;
        if unit > Field::Days {
            (end.instant.0 - start.instant.0, unit.nanoseconds())
        } else {
            zoned_calendar_total(context, start, end, unit)?
        }
    } else if let Some(RelativeTo::Plain(start)) = relative_to {
        let end_ns = duration_endpoint(context, start, duration)?;
        let elapsed = end_ns - epoch_ns(start.date, 0);
        if elapsed == 0 {
            return Ok(Value::Number(0.0));
        }
        if unit < Field::Days {
            calendar_total(context, start, end_ns, unit)?
        } else {
            (elapsed, unit.nanoseconds())
        }
    } else {
        if duration.largest_field() < Field::Days || unit < Field::Days {
            return context.range_error("calendar duration totals require a relative date");
        }
        (normalized, unit.nanoseconds())
    };
    Ok(Value::Number(to_number(numerator, denominator)))
}

fn to_number(numerator: i128, denominator: i128) -> f64 {
    if numerator == 0 {
        return 0.0;
    }
    let negative = numerator < 0;
    let numerator = numerator.unsigned_abs();
    let denominator = denominator as u128;
    // Scale the exact fraction so the integer quotient has 53 bits. Round
    // that quotient once, avoiding an intermediate float before division.
    let mut exponent = denominator.leading_zeros() as i32 - numerator.leading_zeros() as i32;
    let below = if exponent >= 0 {
        numerator < denominator << exponent
    } else {
        numerator << -exponent < denominator
    };
    if below {
        exponent -= 1;
    }
    let shift = 52 - exponent;
    let (numerator, denominator) = if shift >= 0 {
        (numerator << shift, denominator)
    } else {
        (numerator, denominator << -shift)
    };
    let quotient = numerator / denominator;
    let remainder = numerator % denominator;
    let round_up =
        remainder * 2 > denominator || (remainder * 2 == denominator && quotient % 2 != 0);
    let result = (quotient + u128::from(round_up)) as f64 * 2.0_f64.powi(-shift);
    if negative { -result } else { result }
}
