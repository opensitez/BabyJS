use fixed_decimal::{
    Decimal, RoundingIncrement, SignDisplay, SignedRoundingMode, UnsignedRoundingMode,
};

use crate::Vm;

use super::{Context, Result, Value};
use crate::runtime::intl::intl_collator::{locales::string_text, string_option};

pub(in crate::runtime) struct FormatOptions {
    pub style: String,
    pub currency: Option<String>,
    pub currency_display: String,
    pub currency_sign: String,
    pub unit: Option<String>,
    pub unit_display: String,
    pub notation: String,
    pub compact_display: String,
    pub grouping: Grouping,
    pub sign: String,
    pub digits: Digits,
}

#[derive(Clone, Copy)]
pub(in crate::runtime) enum Grouping {
    Never,
    Auto,
    Always,
    Min2,
}

impl Grouping {
    fn read(context: &mut Context, options: &Value, default: Self) -> Result<Self> {
        let raw = context.get(options, "useGrouping")?;
        match raw {
            Value::Undefined => return Ok(default),
            Value::Bool(true) => return Ok(Self::Always),
            _ if !Context::truthy(&raw) => return Ok(Self::Never),
            _ => {}
        }
        let raw = context.coerce_string_value(raw)?;
        match string_text(&raw).as_deref() {
            Some("min2") => Ok(Self::Min2),
            Some("auto") => Ok(Self::Auto),
            Some("always") => Ok(Self::Always),
            Some("true" | "false") => Ok(default),
            _ => context.range_error("invalid useGrouping option"),
        }
    }

    pub fn value(self) -> Value {
        match self {
            Self::Never => Value::Bool(false),
            Self::Auto => string_value("auto"),
            Self::Always => string_value("always"),
            Self::Min2 => string_value("min2"),
        }
    }
}

impl FormatOptions {
    pub fn read(context: &mut Context, options: &Value) -> Result<Self> {
        let style = option(
            context,
            options,
            "style",
            &["decimal", "percent", "currency", "unit"],
        )?;
        let currency = string_option(context, options, "currency", &[])?;
        if let Some(code) = &currency {
            if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_alphabetic()) {
                return context.range_error("invalid currency code");
            }
        } else if style == "currency" {
            return context.type_error("currency style requires a currency code");
        }
        let currency = currency.map(|code| code.to_ascii_uppercase());
        let currency_display = option(
            context,
            options,
            "currencyDisplay",
            &["symbol", "narrowSymbol", "code", "name"],
        )?;
        let currency_sign = option(
            context,
            options,
            "currencySign",
            &["standard", "accounting"],
        )?;
        let unit = string_option(context, options, "unit", &[])?;
        if let Some(unit) = &unit {
            if !well_formed_unit(unit) {
                return context.range_error("invalid unit identifier");
            }
        } else if style == "unit" {
            return context.type_error("unit style requires a unit identifier");
        }
        let unit_display = option(
            context,
            options,
            "unitDisplay",
            &["short", "narrow", "long"],
        )?;
        let notation = option(
            context,
            options,
            "notation",
            &["standard", "scientific", "engineering", "compact"],
        )?;
        let fraction_defaults = match style.as_str() {
            "currency" if notation == "standard" => {
                let digits = currency_digits(currency.as_deref().unwrap());
                (digits, digits)
            }
            "percent" => (0, 0),
            _ => (0, 3),
        };
        let digits = Digits::read(context, options, fraction_defaults, notation == "compact")?;
        let compact_display = option(context, options, "compactDisplay", &["short", "long"])?;
        let grouping = Grouping::read(
            context,
            options,
            if notation == "compact" {
                Grouping::Min2
            } else {
                Grouping::Auto
            },
        )?;
        let sign = option(
            context,
            options,
            "signDisplay",
            &["auto", "never", "always", "exceptZero", "negative"],
        )?;
        Ok(Self {
            style,
            currency,
            currency_display,
            currency_sign,
            unit,
            unit_display,
            notation,
            compact_display,
            grouping,
            sign,
            digits,
        })
    }

    pub fn sign_display(&self) -> SignDisplay {
        match self.sign.as_str() {
            "never" => SignDisplay::Never,
            "always" => SignDisplay::Always,
            "exceptZero" => SignDisplay::ExceptZero,
            "negative" => SignDisplay::Negative,
            _ => SignDisplay::Auto,
        }
    }
}

pub(in crate::runtime) struct Digits {
    pub integer: i16,
    pub fraction: Option<(i16, i16)>,
    pub significant: Option<(i16, i16)>,
    pub increment: i16,
    pub mode: String,
    pub priority: String,
    pub trailing: String,
}

impl Digits {
    pub(in crate::runtime) fn read(
        context: &mut Context,
        options: &Value,
        (default_min, mut default_max): (i16, i16),
        compact: bool,
    ) -> Result<Self> {
        let min_integer = context.get(options, "minimumIntegerDigits")?;
        let integer = number_option(context, min_integer, 1, 21)?.unwrap_or(1);
        let min_fraction = context.get(options, "minimumFractionDigits")?;
        let max_fraction = context.get(options, "maximumFractionDigits")?;
        let min_significant = context.get(options, "minimumSignificantDigits")?;
        let max_significant = context.get(options, "maximumSignificantDigits")?;
        let increment = context.get(options, "roundingIncrement")?;
        let increment = number_option(context, increment, 1, 5000)?.unwrap_or(1);
        if !matches!(
            increment,
            1 | 2 | 5 | 10 | 20 | 25 | 50 | 100 | 200 | 250 | 500 | 1000 | 2000 | 2500 | 5000
        ) {
            return context.range_error("invalid rounding increment");
        }
        let mode = option(
            context,
            options,
            "roundingMode",
            &[
                "halfExpand",
                "ceil",
                "floor",
                "expand",
                "trunc",
                "halfCeil",
                "halfFloor",
                "halfTrunc",
                "halfEven",
            ],
        )?;
        let mut priority = option(
            context,
            options,
            "roundingPriority",
            &["auto", "morePrecision", "lessPrecision"],
        )?;
        let trailing = option(
            context,
            options,
            "trailingZeroDisplay",
            &["auto", "stripIfInteger"],
        )?;
        let fraction_given = !matches!(
            (&min_fraction, &max_fraction),
            (Value::Undefined, Value::Undefined)
        );
        let significant_given = !matches!(
            (&min_significant, &max_significant),
            (Value::Undefined, Value::Undefined)
        );
        let extended = priority != "auto";
        let mut significant = None;
        let mut fraction = None;
        if extended || significant_given {
            let min = number_option(context, min_significant, 1, 21)?.unwrap_or(1);
            let max = number_option(context, max_significant, min, 21)?.unwrap_or(21);
            significant = Some((min, max));
        }
        if extended || (!significant_given && (fraction_given || !compact)) {
            if increment != 1 {
                default_max = default_min;
            }
            let min = number_option(context, min_fraction, 0, 100)?;
            let max = number_option(context, max_fraction, 0, 100)?;
            let min = min.unwrap_or_else(|| default_min.min(max.unwrap_or(default_max)));
            let max = max.unwrap_or_else(|| default_max.max(min));
            if min > max {
                return context.range_error("minimumFractionDigits exceeds maximumFractionDigits");
            }
            fraction = Some((min, max));
        }
        if fraction.is_none() && significant.is_none() {
            priority = "morePrecision".into();
            fraction = Some((0, 0));
            significant = Some((1, 2));
        }
        if increment != 1 {
            if significant.is_some() {
                return context.type_error("roundingIncrement requires fraction digit rounding");
            }
            if fraction.is_some_and(|(min, max)| min != max) {
                return context
                    .range_error("roundingIncrement requires equal fraction digit limits");
            }
        }
        Ok(Self {
            integer,
            fraction,
            significant,
            increment,
            mode,
            priority,
            trailing,
        })
    }

    pub fn round(&self, decimal: &mut Decimal) {
        use SignedRoundingMode as Signed;
        use UnsignedRoundingMode as Unsigned;
        let mode = match self.mode.as_str() {
            "ceil" => Signed::Ceil,
            "floor" => Signed::Floor,
            "expand" => Signed::Unsigned(Unsigned::Expand),
            "trunc" => Signed::Unsigned(Unsigned::Trunc),
            "halfCeil" => Signed::HalfCeil,
            "halfFloor" => Signed::HalfFloor,
            "halfTrunc" => Signed::Unsigned(Unsigned::HalfTrunc),
            "halfEven" => Signed::Unsigned(Unsigned::HalfEven),
            _ => Signed::Unsigned(Unsigned::HalfExpand),
        };
        let magnitude = decimal.nonzero_magnitude_start();
        let use_fraction = match (self.fraction, self.significant) {
            (Some((_, max_fraction)), Some((_, max_significant))) => {
                let fraction_more_precise =
                    -max_fraction < magnitude.saturating_sub(max_significant - 1);
                (self.priority == "morePrecision") == fraction_more_precise
            }
            (Some(_), None) => true,
            _ => false,
        };
        if use_fraction {
            let (min, max) = self.fraction.unwrap();
            let mut position = -max;
            let mut coefficient = self.increment;
            while coefficient % 10 == 0 {
                coefficient /= 10;
                position += 1;
            }
            let increment = match coefficient {
                2 => RoundingIncrement::MultiplesOf2,
                5 => RoundingIncrement::MultiplesOf5,
                25 => RoundingIncrement::MultiplesOf25,
                _ => RoundingIncrement::MultiplesOf1,
            };
            decimal.round_with_mode_and_increment(position, mode, increment);
            decimal.trim_end();
            decimal.pad_end(-min);
        } else {
            let (min, max) = self.significant.unwrap();
            decimal.round_with_mode(magnitude.saturating_sub(max - 1), mode);
            decimal.trim_end();
            let padding = decimal.nonzero_magnitude_start().saturating_sub(min - 1);
            decimal.pad_end(padding);
        }
        if self.trailing == "stripIfInteger" {
            decimal.trim_end_if_integer();
        }
        decimal.trim_start();
        decimal.pad_start(self.integer);
    }
}

fn number_option(context: &mut Context, value: Value, min: i16, max: i16) -> Result<Option<i16>> {
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let number = context.coerce_number(value)?;
    if !((min as f64)..=(max as f64)).contains(&number) {
        return context.range_error("number formatting digit option out of range");
    }
    Ok(Some(number.floor() as i16))
}

fn option(context: &mut Context, options: &Value, name: &str, allowed: &[&str]) -> Result<String> {
    Ok(string_option(context, options, name, allowed)?.unwrap_or_else(|| allowed[0].into()))
}

pub(super) fn string_value(text: &str) -> Value {
    Value::String(text.into())
}

fn currency_digits(currency: &str) -> i16 {
    match currency {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

pub(in crate::runtime) const SIMPLE_UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

fn well_formed_unit(unit: &str) -> bool {
    let is_simple = |unit: &str| SIMPLE_UNITS.binary_search(&unit).is_ok();
    if let Some((numerator, denominator)) = unit.split_once("-per-") {
        is_simple(numerator) && is_simple(denominator)
    } else {
        is_simple(unit)
    }
}
