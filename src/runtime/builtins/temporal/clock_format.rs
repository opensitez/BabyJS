use std::fmt::Write;

use crate::runtime::{Context, Result, Value};
use super::{
    duration::{Field, NS_PER_SECOND, fractional_digits},
    option,
    rounding::RoundingMode,
};

#[derive(Clone, Copy)]
pub(super) enum Precision {
    Auto,
    Digits(u8),
    Minute,
}

impl Precision {
    pub(super) fn read(
        context: &mut Context,
        options: Value,
    ) -> Result<(Option<Self>, RoundingMode)> {
        let digits = fractional_digits(context, &options)?;
        let mode = RoundingMode::read(context, options.clone(), RoundingMode::Trunc)?;
        let unit = option(context, options, "smallestUnit")?;
        Ok((Self::select(context, unit.as_deref(), digits)?, mode))
    }

    pub(super) fn select(
        context: &Context,
        unit: Option<&str>,
        digits: Option<u8>,
    ) -> Result<Option<Self>> {
        let field = match unit {
            None | Some("auto") => None,
            Some(name) => match Field::from_unit(name) {
                Some(field) => Some(field),
                None => return context.range_error("invalid Temporal smallestUnit"),
            },
        };
        // Category validation happens after Instant reads its timeZone option.
        let precision = match field {
            Some(Field::Minutes) => Some(Self::Minute),
            Some(Field::Seconds) => Some(Self::Digits(0)),
            Some(Field::Milliseconds) => Some(Self::Digits(3)),
            Some(Field::Microseconds) => Some(Self::Digits(6)),
            Some(Field::Nanoseconds) => Some(Self::Digits(9)),
            None if unit.is_none() => Some(digits.map_or(Self::Auto, Self::Digits)),
            _ => None,
        };
        Ok(precision)
    }

    pub(super) fn increment(self) -> i128 {
        match self {
            Self::Minute => 60 * NS_PER_SECOND,
            Self::Digits(count) => 10_i128.pow(9 - u32::from(count)),
            Self::Auto => 1,
        }
    }

    pub(super) fn write(self, text: &mut String, time: i128) {
        let second = time / NS_PER_SECOND;
        let hour = second / 3600;
        let minute = second / 60 % 60;
        let _ = write!(text, "{hour:02}:{minute:02}");
        if matches!(self, Self::Minute) {
            return;
        }
        let _ = write!(text, ":{:02}", second % 60);
        let fraction = format!("{:09}", time % NS_PER_SECOND);
        let fraction = match self {
            Self::Auto => fraction.trim_end_matches('0'),
            Self::Digits(count) => &fraction[..usize::from(count)],
            Self::Minute => unreachable!("minute precision has no seconds"),
        };
        if !fraction.is_empty() {
            text.push('.');
            text.push_str(fraction);
        }
    }
}
