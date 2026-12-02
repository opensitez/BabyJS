use crate::runtime::{Context, Result, Value, is_object};
use super::{
    date_difference::{duration_endpoint, relative_duration_round, zoned_difference},
    duration::{Duration, Field, new_balanced_duration},
    option,
    plain_date::Overflow,
    rounding::{RoundSettings, RoundingMode},
    zoned_date_time::{RelativeTo, relative_to_option},
};

pub(super) fn round(context: &mut Context, duration: Duration, options: Value) -> Result<Value> {
    let existing_largest = duration.largest_field();
    let (relative_to, settings) = settings(context, options, existing_largest)?;
    match relative_to {
        Some(RelativeTo::Zoned(start)) => {
            let end = start.add_duration(context, duration, Overflow::Constrain, false)?;
            return zoned_difference(context, start, end, settings, false);
        }
        Some(RelativeTo::Plain(start)) => {
            let end = duration_endpoint(context, start, duration)?;
            return relative_duration_round(context, start, end, settings);
        }
        None => {}
    }
    if existing_largest < Field::Days || settings.largest < Field::Days {
        return context.range_error("calendar duration rounding requires a relative date");
    }
    let rounded = settings.round_time(duration.normalized_time());
    new_balanced_duration(context, [0; 4], rounded, settings.largest)
}

fn settings(
    context: &mut Context,
    options: Value,
    existing_largest: Field,
) -> Result<(Option<RelativeTo>, RoundSettings)> {
    let (largest, relative_to, increment, mode, smallest, has_largest) = match options {
        Value::String(text) => (
            None,
            None,
            1,
            RoundingMode::HalfExpand,
            Some(read_unit(context, &text)?),
            false,
        ),
        Value::Utf16String(_) => return context.range_error("invalid Temporal rounding unit"),
        options if is_object(&options) => {
            let text = option(context, options.clone(), "largestUnit")?;
            let has_largest = text.is_some();
            let largest = match text.as_deref() {
                None | Some("auto") => None,
                Some(unit) => Some(read_unit(context, unit)?),
            };
            let relative_to = relative_to_option(context, &options)?;
            let increment = RoundingMode::read_increment(context, &options)?;
            let mode = RoundingMode::read(context, options.clone(), RoundingMode::HalfExpand)?;
            let smallest = option(context, options, "smallestUnit")?
                .map(|unit| read_unit(context, &unit))
                .transpose()?;
            (largest, relative_to, increment, mode, smallest, has_largest)
        }
        _ => {
            return context.type_error("Temporal.Duration.round requires a unit or options object");
        }
    };

    if !has_largest && smallest.is_none() {
        return context.range_error("duration rounding requires largestUnit or smallestUnit");
    }
    let smallest = smallest.unwrap_or(Field::Nanoseconds);
    let largest = largest.unwrap_or_else(|| existing_largest.min(smallest));
    if largest > smallest {
        return context.range_error("largestUnit must be at least as large as smallestUnit");
    }
    let valid = match smallest {
        Field::Hours => increment < 24 && 24 % increment == 0,
        Field::Minutes | Field::Seconds => increment < 60 && 60 % increment == 0,
        Field::Milliseconds | Field::Microseconds | Field::Nanoseconds => {
            increment < 1000 && 1000 % increment == 0
        }
        _ => increment == 1 || largest == smallest,
    };
    if !valid {
        return context.range_error("invalid Temporal duration rounding increment");
    }

    Ok((
        relative_to,
        RoundSettings {
            largest,
            smallest,
            increment,
            mode,
        },
    ))
}

fn read_unit(context: &Context, name: &str) -> Result<Field> {
    match Field::from_unit(name) {
        Some(field) => Ok(field),
        None => context.range_error("invalid Temporal rounding unit"),
    }
}
