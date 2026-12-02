use super::{Context, Result, Value};
use crate::Vm;
use crate::runtime::intl::intl_collator::string_option;

pub(super) const UNITS: [&str; 10] = [
    "year",
    "month",
    "week",
    "day",
    "hour",
    "minute",
    "second",
    "millisecond",
    "microsecond",
    "nanosecond",
];
pub(super) const HOURS: usize = 4;
pub(super) const MINUTES: usize = 5;
pub(super) const SECONDS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Long,
    Short,
    Narrow,
    Digital,
    Numeric,
    TwoDigit,
    Fractional,
}

impl Style {
    fn from_option(value: &str) -> Self {
        match value {
            "long" => Self::Long,
            "short" => Self::Short,
            "narrow" => Self::Narrow,
            "digital" => Self::Digital,
            "numeric" => Self::Numeric,
            "2-digit" => Self::TwoDigit,
            _ => unreachable!("validated duration style"),
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Long => "long",
            Self::Short => "short",
            Self::Narrow => "narrow",
            Self::Digital => "digital",
            Self::Numeric | Self::Fractional => "numeric",
            Self::TwoDigit => "2-digit",
        }
    }

    pub(super) fn numeric(self) -> bool {
        matches!(self, Self::Numeric | Self::TwoDigit)
    }
}

#[derive(Clone, Copy)]
pub(super) struct UnitOptions {
    pub style: Style,
    pub always: bool,
}

pub(super) struct Options {
    pub style: Style,
    pub units: [UnitOptions; 10],
    pub fractional_digits: Option<i16>,
}

impl Options {
    pub(super) fn read(
        context: &mut Context,
        options: Value,
        two_digit_hours: bool,
    ) -> Result<Self> {
        let style = string_option(
            context,
            &options,
            "style",
            &["long", "short", "narrow", "digital"],
        )?
        .as_deref()
        .map_or(Style::Short, Style::from_option);
        let mut units = [UnitOptions {
            style,
            always: false,
        }; 10];
        let mut previous = Style::Short;
        for (index, (unit, resolved)) in UNITS.into_iter().zip(&mut units).enumerate() {
            let name = format!("{unit}s");
            let styles = ["long", "short", "narrow", "numeric", "2-digit"];
            let allowed = match index {
                ..HOURS => &styles[..3],
                HOURS..=SECONDS => &styles[..],
                _ => &styles[..4],
            };
            let explicit = string_option(context, &options, &name, allowed)?;
            let time_unit = (HOURS..=SECONDS).contains(&index);
            let (mut unit_style, mut always) = if let Some(value) = explicit.as_deref() {
                (Style::from_option(value), true)
            } else if style == Style::Digital {
                (
                    if index < HOURS {
                        Style::Short
                    } else {
                        Style::Numeric
                    },
                    time_unit,
                )
            } else if previous.numeric() || previous == Style::Fractional {
                (Style::Numeric, matches!(index, MINUTES | SECONDS))
            } else {
                (style, false)
            };
            if index > SECONDS && unit_style == Style::Numeric {
                unit_style = Style::Fractional;
                always = false;
            }
            if let Some(display) = string_option(
                context,
                &options,
                &format!("{name}Display"),
                &["auto", "always"],
            )? {
                always = display == "always";
            }
            if always && unit_style == Style::Fractional
                || previous == Style::Fractional && unit_style != Style::Fractional
                || previous.numeric() && !(unit_style.numeric() || unit_style == Style::Fractional)
            {
                return context
                    .range_error(format!("incompatible duration format options for {name}"));
            }
            if index == HOURS && two_digit_hours && unit_style.numeric()
                || matches!(index, MINUTES | SECONDS) && previous.numeric()
            {
                unit_style = Style::TwoDigit;
            }
            *resolved = UnitOptions {
                style: unit_style,
                always,
            };
            previous = unit_style;
        }
        let value = context.get(&options, "fractionalDigits")?;
        let fractional_digits = if matches!(value, Value::Undefined) {
            None
        } else {
            let value = context.coerce_number(value)?;
            if !(0.0..=9.0).contains(&value) {
                return context.range_error("invalid fractionalDigits option");
            }
            Some(value.floor() as i16)
        };
        Ok(Self {
            style,
            units,
            fractional_digits,
        })
    }
}
