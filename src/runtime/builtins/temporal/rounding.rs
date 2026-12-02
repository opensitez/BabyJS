use crate::runtime::{Context, Result, Value, is_object};
use super::{duration::Field, option};
use crate::Vm;

#[derive(Clone, Copy)]
pub(super) enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    pub(super) fn read(context: &mut Context, options: Value, default: Self) -> Result<Self> {
        Ok(match option(context, options, "roundingMode")?.as_deref() {
            None => default,
            Some("ceil") => Self::Ceil,
            Some("floor") => Self::Floor,
            Some("expand") => Self::Expand,
            Some("trunc") => Self::Trunc,
            Some("halfCeil") => Self::HalfCeil,
            Some("halfFloor") => Self::HalfFloor,
            Some("halfExpand") => Self::HalfExpand,
            Some("halfTrunc") => Self::HalfTrunc,
            Some("halfEven") => Self::HalfEven,
            _ => return context.range_error("invalid Temporal roundingMode"),
        })
    }

    pub(super) fn negate(self) -> Self {
        match self {
            Self::Ceil => Self::Floor,
            Self::Floor => Self::Ceil,
            Self::HalfCeil => Self::HalfFloor,
            Self::HalfFloor => Self::HalfCeil,
            other => other,
        }
    }

    pub(super) fn read_increment(context: &mut Context, options: &Value) -> Result<i64> {
        if matches!(options, Value::Undefined) {
            return Ok(1);
        }
        let value = context.get(options, "roundingIncrement")?;
        if matches!(value, Value::Undefined) {
            return Ok(1);
        }
        let increment = context.coerce_number(value)?.trunc();
        if !(1.0..=1_000_000_000.0).contains(&increment) {
            return context
                .range_error("Temporal roundingIncrement must be between 1 and 1000000000");
        }
        Ok(increment as i64)
    }

    pub(super) fn round_epoch(self, value: i128, increment: i128) -> i128 {
        let quotient = value.div_euclid(increment);
        let remainder = value.rem_euclid(increment);
        // Round epoch values in the positive direction, while retaining
        // the parity of the quotient for half-even ties.
        let parity_offset = quotient.rem_euclid(2) * increment;
        quotient * increment + self.round(parity_offset + remainder, increment) - parity_offset
    }

    pub(super) fn round(self, value: i128, increment: i128) -> i128 {
        let magnitude = value.abs();
        let quotient = magnitude / increment;
        let remainder = magnitude % increment;
        if remainder == 0 {
            return value;
        }
        let away = match self {
            Self::Ceil => value > 0,
            Self::Floor => value < 0,
            Self::Expand => true,
            Self::Trunc => false,
            half => match (2 * remainder).cmp(&increment) {
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Equal => match half {
                    Self::HalfCeil => value > 0,
                    Self::HalfFloor => value < 0,
                    Self::HalfExpand => true,
                    Self::HalfTrunc => false,
                    Self::HalfEven => quotient % 2 != 0,
                    _ => unreachable!("directed rounding modes are handled above"),
                },
            },
        };
        (quotient + i128::from(away)) * increment * value.signum()
    }
}

#[derive(Clone, Copy)]
pub(super) struct RoundSettings {
    pub(super) largest: Field,
    pub(super) smallest: Field,
    pub(super) increment: i64,
    pub(super) mode: RoundingMode,
}

impl RoundSettings {
    pub(super) fn for_difference(
        context: &mut Context,
        options: Value,
        since: bool,
        units: DifferenceUnits,
    ) -> Result<Self> {
        if !matches!(options, Value::Undefined) && !is_object(&options) {
            return context.type_error("Temporal options must be an object");
        }
        let largest = match option(context, options.clone(), "largestUnit")?.as_deref() {
            None | Some("auto") => None,
            Some(name) => Some(unit_field(context, name)?),
        };
        let increment = RoundingMode::read_increment(context, &options)?;
        let mode = RoundingMode::read(context, options.clone(), RoundingMode::Trunc)?;
        let smallest = option(context, options, "smallestUnit")?
            .map(|name| unit_field(context, &name))
            .transpose()?;
        let (default_smallest, default_largest) = match units {
            DifferenceUnits::Date => (Field::Days, Field::Days),
            DifferenceUnits::YearMonth => (Field::Months, Field::Years),
            DifferenceUnits::DateTime => (Field::Nanoseconds, Field::Days),
            DifferenceUnits::ZonedDateTime => (Field::Nanoseconds, Field::Hours),
            DifferenceUnits::Time { largest } => (Field::Nanoseconds, largest),
        };
        let smallest = smallest.unwrap_or(default_smallest);
        let largest = largest.unwrap_or(default_largest.min(smallest));
        if largest > smallest || !units.allows(largest) || !units.allows(smallest) {
            return context.range_error("invalid Temporal difference unit range");
        }
        if !valid_duration_increment(smallest, increment) {
            return context.range_error("invalid Temporal difference rounding increment");
        }
        Ok(Self {
            largest,
            smallest,
            increment,
            mode: if since { mode.negate() } else { mode },
        })
    }

    pub(super) fn round_time(self, time: i128) -> i128 {
        self.mode.round(
            time,
            i128::from(self.increment) * self.smallest.nanoseconds(),
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum DifferenceUnits {
    Date,
    DateTime,
    ZonedDateTime,
    YearMonth,
    Time { largest: Field },
}

impl DifferenceUnits {
    fn allows(self, field: Field) -> bool {
        match self {
            Self::Date => field <= Field::Days,
            Self::DateTime | Self::ZonedDateTime => true,
            Self::YearMonth => field <= Field::Months,
            Self::Time { .. } => field > Field::Days,
        }
    }
}

fn unit_field(context: &Context, name: &str) -> Result<Field> {
    match Field::from_unit(name) {
        Some(unit) => Ok(unit),
        None => context.range_error("invalid Temporal unit"),
    }
}

pub(super) fn valid_duration_increment(unit: Field, increment: i64) -> bool {
    let maximum = match unit {
        Field::Hours => 24,
        Field::Minutes | Field::Seconds => 60,
        Field::Milliseconds | Field::Microseconds | Field::Nanoseconds => 1000,
        _ => return true,
    };
    increment < maximum && maximum % increment == 0
}

pub(super) fn clock_round_options(
    context: &mut Context,
    options: Value,
    include_day: bool,
) -> Result<(Field, i64, RoundingMode)> {
    let (name, increment, mode) = match options {
        Value::String(unit) => (unit, 1, RoundingMode::HalfExpand),
        Value::Utf16String(_) => return context.range_error("invalid Temporal rounding unit"),
        options if is_object(&options) => {
            let increment = RoundingMode::read_increment(context, &options)?;
            let mode = RoundingMode::read(context, options.clone(), RoundingMode::HalfExpand)?;
            let Some(unit) = option(context, options, "smallestUnit")? else {
                return context.range_error("Temporal round requires smallestUnit");
            };
            (unit, increment, mode)
        }
        _ => return context.type_error("Temporal round requires a unit or options object"),
    };
    let Some(unit) = Field::from_unit(&name)
        .filter(|&field| field > Field::Days || (include_day && field == Field::Days))
    else {
        return context.range_error("invalid Temporal time rounding unit");
    };
    Ok((unit, increment, mode))
}
