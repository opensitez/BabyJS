use super::duration_round::round;
use super::{
    option,
    plain_date::{Overflow, PlainDate, add_date},
    rounding::RoundingMode,
    total::total,
    zoned_date_time::{RelativeTo, relative_to_option},
};
use crate::Vm;
use std::{fmt::Write, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag,
    intl::iso_calendar::IsoDate, is_object, object::Prototype,
};

pub(super) const NS_PER_SECOND: i128 = 1_000_000_000;
pub(super) const NS_PER_DAY: i128 = 86_400 * NS_PER_SECOND;
const LIMIT: i128 = (1_i128 << 53) * NS_PER_SECOND;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::runtime) enum Field {
    Years,
    Months,
    Weeks,
    Days,
    Hours,
    Minutes,
    Seconds,
    Milliseconds,
    Microseconds,
    Nanoseconds,
}

impl Field {
    const ALL: [Self; 10] = [
        Self::Years,
        Self::Months,
        Self::Weeks,
        Self::Days,
        Self::Hours,
        Self::Minutes,
        Self::Seconds,
        Self::Milliseconds,
        Self::Microseconds,
        Self::Nanoseconds,
    ];
    const PROPERTY_ORDER: [Self; 10] = [
        Self::Days,
        Self::Hours,
        Self::Microseconds,
        Self::Milliseconds,
        Self::Minutes,
        Self::Months,
        Self::Nanoseconds,
        Self::Seconds,
        Self::Weeks,
        Self::Years,
    ];
    const TIME: [Self; 7] = [
        Self::Days,
        Self::Hours,
        Self::Minutes,
        Self::Seconds,
        Self::Milliseconds,
        Self::Microseconds,
        Self::Nanoseconds,
    ];

    pub(super) fn from_unit(unit: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| {
            let name = field.name();
            name == unit || name.strip_suffix('s') == Some(unit)
        })
    }

    fn getter(self) -> &'static str {
        match self {
            Self::Years => "get years",
            Self::Months => "get months",
            Self::Weeks => "get weeks",
            Self::Days => "get days",
            Self::Hours => "get hours",
            Self::Minutes => "get minutes",
            Self::Seconds => "get seconds",
            Self::Milliseconds => "get milliseconds",
            Self::Microseconds => "get microseconds",
            Self::Nanoseconds => "get nanoseconds",
        }
    }

    fn name(self) -> &'static str {
        &self.getter()[4..]
    }

    pub(super) fn nanoseconds(self) -> i128 {
        match self {
            Self::Days => NS_PER_DAY,
            Self::Hours => 3_600 * NS_PER_SECOND,
            Self::Minutes => 60 * NS_PER_SECOND,
            Self::Seconds => NS_PER_SECOND,
            Self::Milliseconds => 1_000_000,
            Self::Microseconds => 1_000,
            Self::Nanoseconds => 1,
            _ => unreachable!("calendar units have variable lengths"),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(in crate::runtime) struct Duration([f64; 10]);

impl Duration {
    pub(in crate::runtime) fn fields(self) -> [f64; 10] {
        self.0
    }

    fn get(self, field: Field) -> f64 {
        self.0[field as usize]
    }

    fn set(&mut self, field: Field, value: f64) {
        self.0[field as usize] = if value == 0.0 { 0.0 } else { value };
    }

    fn sign(self) -> i8 {
        match self.0.into_iter().find(|&field| field != 0.0) {
            Some(value) if value < 0.0 => -1,
            Some(_) => 1,
            None => 0,
        }
    }

    fn check(self, context: &Context) -> Result<Self> {
        let sign = self.sign();
        if self
            .0
            .iter()
            .any(|&value| (sign > 0 && value < 0.0) || (sign < 0 && value > 0.0))
        {
            return context.range_error("Temporal.Duration fields must have the same sign");
        }
        if self.0[..3]
            .iter()
            .any(|value| value.abs() >= (1_u64 << 32) as f64)
            || !self.valid_time()
        {
            return context.range_error("duration exceeds the Temporal.Duration limit");
        }
        Ok(self)
    }

    fn valid_time(self) -> bool {
        // Each field must fit the limit by itself because the signs agree.
        // This guard also bounds the exact integer multiplication below.
        Field::TIME
            .into_iter()
            .all(|field| self.get(field).abs() < LIMIT as f64)
            && self.normalized_time().abs() < LIMIT
    }

    pub(super) fn normalized_time(self) -> i128 {
        Field::TIME
            .into_iter()
            .map(|field| self.get(field) as i128 * field.nanoseconds())
            .sum()
    }

    pub(super) fn largest_field(self) -> Field {
        Field::ALL
            .into_iter()
            .find(|&field| self.get(field) != 0.0)
            .unwrap_or(Field::Nanoseconds)
    }

    fn balance(mut self, mut time: i128, largest: Field) -> Self {
        let sign = time.signum();
        time = time.abs();
        for field in Field::TIME {
            if (field as usize) >= largest as usize {
                let unit = field.nanoseconds();
                self.set(field, self.get(field) + ((time / unit) * sign) as f64);
                time %= unit;
            }
        }
        self
    }

    fn add(self, context: &mut Context, other: Value, subtract: bool) -> Result<Self> {
        let other = to_duration(context, other)?;
        let largest = self.largest_field().min(other.largest_field());
        if largest < Field::Days {
            return context.range_error("calendar duration arithmetic requires a relative date");
        }
        let other_time = other.normalized_time();
        let time = self.normalized_time() + if subtract { -other_time } else { other_time };
        if time.abs() >= LIMIT {
            return context.range_error("duration exceeds the Temporal.Duration limit");
        }
        Self::default().balance(time, largest).check(context)
    }

    pub(super) fn calendar_date(
        self,
        context: &Context,
        start: PlainDate,
        days: i64,
    ) -> Result<IsoDate> {
        let years = self.get(Field::Years) as i64;
        let months = self.get(Field::Months) as i64;
        let weeks = self.get(Field::Weeks) as i64;
        add_date(
            context,
            start,
            years,
            months,
            7 * weeks + days,
            Overflow::Constrain,
        )
    }

    fn comparison_time(self, context: &Context, relative_to: Option<PlainDate>) -> Result<i128> {
        let time = self.normalized_time();
        if self.largest_field() >= Field::Days {
            return Ok(time);
        }
        let Some(start) = relative_to else {
            return context.range_error("calendar duration comparison requires a relative date");
        };
        // Convert only years, months and weeks at the anchor before adding
        // the duration's exact fixed-length part.
        let end = self.calendar_date(context, start, 0)?;
        if !end.within_temporal_limits() {
            return context.range_error("duration comparison exceeds the Temporal date limit");
        }
        let time = time + i128::from(end.epoch_days() - start.date.epoch_days()) * NS_PER_DAY;
        if time.abs() >= LIMIT {
            return context.range_error("duration comparison exceeds the Temporal.Duration limit");
        }
        Ok(time)
    }

    pub(super) fn calendar_parts(self) -> (i64, i64, i64, i64) {
        (
            self.get(Field::Years) as i64,
            self.get(Field::Months) as i64,
            self.get(Field::Weeks) as i64,
            self.get(Field::Days) as i64,
        )
    }

    pub(super) fn elapsed_time(self) -> i128 {
        self.normalized_time() - self.get(Field::Days) as i128 * NS_PER_DAY
    }

    pub(super) fn date_parts(self) -> (i64, i64, i64, i64) {
        (
            self.get(Field::Years) as i64,
            self.get(Field::Months) as i64,
            self.get(Field::Weeks) as i64,
            (self.normalized_time() / NS_PER_DAY) as i64,
        )
    }

    fn scaled(self, factor: f64) -> Self {
        Self(
            self.0
                .map(|value| if value == 0.0 { 0.0 } else { value * factor }),
        )
    }

    fn read_fields(mut self, context: &mut Context, input: &Value) -> Result<Self> {
        let mut found = false;
        for field in Field::PROPERTY_ORDER {
            let value = context.get(input, field.name())?;
            if !matches!(value, Value::Undefined) {
                self.set(field, integral(context, value)?);
                found = true;
            }
        }
        if !found {
            return context.type_error("duration-like object requires at least one duration field");
        }
        self.check(context)
    }

    fn from_value(context: &mut Context, input: Value) -> Result<Self> {
        if let Some(duration) = as_duration(&input) {
            return Ok(duration);
        }
        if is_object(&input) {
            return Self::default().read_fields(context, &input);
        }
        match input {
            Value::String(text) => parse(&text).map_or_else(
                || context.range_error("invalid Temporal.Duration string"),
                |duration| duration.check(context),
            ),
            Value::Utf16String(_) => context.range_error("invalid Temporal.Duration string"),
            _ => context.type_error("expected a duration object, fields, or string"),
        }
    }

    fn format_with_options(self, context: &mut Context, options: Value) -> Result<Value> {
        let mut digits = fractional_digits(context, &options)?;
        let mode = RoundingMode::read(context, options.clone(), RoundingMode::Trunc)?;
        if let Some(unit) = option(context, options, "smallestUnit")? {
            digits = Some(match &*unit {
                "second" | "seconds" => 0,
                "millisecond" | "milliseconds" => 3,
                "microsecond" | "microseconds" => 6,
                "nanosecond" | "nanoseconds" => 9,
                _ => return context.range_error("invalid smallest unit for duration formatting"),
            });
        }
        let Some(digits) = digits else {
            return Ok(self.format(None));
        };
        if digits == 9 {
            return Ok(self.format(Some(digits)));
        }

        let mut date = self;
        date.0[Field::Hours as usize..].fill(0.0);
        let time = self.normalized_time() - self.get(Field::Days) as i128 * NS_PER_DAY;
        let rounded = mode.round(time, 10_i128.pow(9 - u32::from(digits)));
        let largest = self.largest_field().min(Field::Seconds);
        let rounded = date.balance(rounded, largest).check(context)?;
        Ok(rounded.format(Some(digits)))
    }

    fn format(self, digits: Option<u8>) -> Value {
        let mut text = if self.sign() < 0 {
            "-P".to_owned()
        } else {
            "P".to_owned()
        };
        for (field, suffix) in [
            (Field::Years, 'Y'),
            (Field::Months, 'M'),
            (Field::Weeks, 'W'),
            (Field::Days, 'D'),
        ] {
            let value = self.get(field).abs();
            if value != 0.0 {
                let _ = write!(text, "{value:.0}{suffix}");
            }
        }
        let hours = self.get(Field::Hours).abs();
        let minutes = self.get(Field::Minutes).abs();
        let subminute = Field::TIME[3..]
            .iter()
            .map(|&field| self.get(field).abs() as i128 * field.nanoseconds())
            .sum::<i128>();
        let blank = self.sign() == 0;
        if blank || digits.is_some() || hours != 0.0 || minutes != 0.0 || subminute != 0 {
            text.push('T');
            if hours != 0.0 {
                let _ = write!(text, "{hours:.0}H");
            }
            if minutes != 0.0 {
                let _ = write!(text, "{minutes:.0}M");
            }
            if blank || digits.is_some() || subminute != 0 {
                let _ = write!(text, "{}", subminute / NS_PER_SECOND);
                let fraction = format!("{:09}", subminute % NS_PER_SECOND);
                let fraction = match digits {
                    Some(digits) => &fraction[..usize::from(digits)],
                    None => fraction.trim_end_matches('0'),
                };
                if !fraction.is_empty() {
                    text.push('.');
                    text.push_str(fraction);
                }
                text.push('S');
            }
        }
        Value::String(text.into())
    }
}

pub(super) fn fractional_digits(context: &mut Context, options: &Value) -> Result<Option<u8>> {
    if matches!(options, Value::Undefined) {
        return Ok(None);
    }
    if !is_object(options) {
        return context.type_error("Temporal options must be an object");
    }
    match context.get(options, "fractionalSecondDigits")? {
        Value::Undefined => Ok(None),
        Value::Number(digits) if (0.0..=9.0).contains(&digits.floor()) => Ok(Some(digits as u8)),
        Value::Number(_) => context.range_error("fractionalSecondDigits must be between 0 and 9"),
        value => match context.coerce_string_value(value)? {
            Value::String(text) if &*text == "auto" => Ok(None),
            _ => context.range_error("invalid fractionalSecondDigits option"),
        },
    }
}

fn integral(context: &mut Context, value: Value) -> Result<f64> {
    let number = context.coerce_number(value)?;
    if !number.is_finite() || number.trunc() != number {
        return context.range_error("Temporal.Duration fields must be finite integers");
    }
    Ok(number)
}

fn parse(mut input: &str) -> Option<Duration> {
    let sign = if let Some(rest) = input.strip_prefix('-') {
        input = rest;
        -1.0
    } else {
        input = input.strip_prefix('+').unwrap_or(input);
        1.0
    };
    input = input.strip_prefix(['p', 'P'])?;
    let mut duration = Duration::default();
    let mut next = 0;
    let mut in_time = false;
    let mut found = false;
    while !input.is_empty() {
        if !in_time && let Some(rest) = input.strip_prefix(['t', 'T']) {
            if rest.is_empty() {
                return None;
            }
            in_time = true;
            input = rest;
        }
        let end = input.bytes().take_while(u8::is_ascii_digit).count();
        let integral = input[..end].parse::<f64>().ok()?;
        input = &input[end..];
        let mut decimal = None;
        if in_time && let Some(rest) = input.strip_prefix(['.', ',']) {
            let end = rest.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=9).contains(&end) {
                return None;
            }
            decimal = Some(rest[..end].parse::<i128>().ok()? * 10_i128.pow(9 - end as u32));
            input = &rest[end..];
        }
        let (&suffix, _) = input.as_bytes().split_first()?;
        let field = match (in_time, suffix.to_ascii_uppercase()) {
            (false, b'Y') => Field::Years,
            (false, b'M') => Field::Months,
            (false, b'W') => Field::Weeks,
            (false, b'D') => Field::Days,
            (true, b'H') => Field::Hours,
            (true, b'M') => Field::Minutes,
            (true, b'S') => Field::Seconds,
            _ => return None,
        };
        input = &input[1..];
        if (field as usize) < next || (decimal.is_some() && !input.is_empty()) {
            return None;
        }
        next = field as usize + 1;
        duration.set(field, integral * sign);
        if let Some(decimal) = decimal {
            let mut remainder = decimal * field.nanoseconds() / NS_PER_SECOND;
            for &smaller in &Field::ALL[next..] {
                let unit = smaller.nanoseconds();
                duration.set(smaller, (remainder / unit) as f64 * sign);
                remainder %= unit;
            }
        }
        found = true;
    }
    found.then_some(duration)
}

fn as_duration(value: &Value) -> Option<Duration> {
    match value {
        Value::Object(object) => object.duration_state().copied(),
        _ => None,
    }
}

fn new_duration(
    context: &mut Context,
    duration: Duration,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.duration_prototype().clone()));
    Ok(Value::Object(Object::duration(prototype, duration)))
}

pub(super) fn new_balanced_duration(
    context: &mut Context,
    date_values: [i64; 4],
    time: i128,
    largest: Field,
) -> Result<Value> {
    let mut duration = Duration::default();
    for (field, value) in Field::ALL.into_iter().zip(date_values) {
        duration.set(field, value as f64);
    }
    let duration = duration.balance(time, largest);
    new_duration(context, duration.check(context)?, None)
}

pub(in crate::runtime) fn to_duration(context: &mut Context, value: Value) -> Result<Duration> {
    Duration::from_value(context, value)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DurationBuiltin {
    Constructor,
    From,
    Compare,
    Get(Field),
    Sign,
    Blank,
    With,
    Add,
    Subtract,
    Negated,
    Abs,
    Total,
    Round,
    ToString,
    ToJson,
    ToLocaleString,
    ValueOf,
}

impl DurationBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("Duration", 0),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Get(field) => (field.getter(), 0),
            Self::Sign => ("get sign", 0),
            Self::Blank => ("get blank", 0),
            Self::With => ("with", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Negated => ("negated", 0),
            Self::Abs => ("abs", 0),
            Self::Total => ("total", 1),
            Self::Round => ("round", 1),
            Self::ToString => ("toString", 0),
            Self::ToJson => ("toJSON", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ValueOf => ("valueOf", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        match self {
            Self::Constructor => return context.type_error("Temporal.Duration requires new"),
            Self::ValueOf => {
                return context.type_error("use Temporal.Duration.compare or toString");
            }
            Self::From => {
                let duration = to_duration(context, first)?;
                return new_duration(context, duration, None);
            }
            Self::Compare => {
                let left = to_duration(context, first)?;
                let right = to_duration(context, args.next().unwrap_or(Value::Undefined))?;
                let relative_to =
                    relative_to_option(context, &args.next().unwrap_or(Value::Undefined))?;
                if left.0 == right.0 {
                    return Ok(Value::Number(0.0));
                }
                let (left, right) = match relative_to {
                    Some(RelativeTo::Zoned(start))
                        if left.largest_field().min(right.largest_field()) <= Field::Days =>
                    {
                        let left = start.add_duration(context, left, Overflow::Constrain, false)?;
                        let right =
                            start.add_duration(context, right, Overflow::Constrain, false)?;
                        (left.instant.0, right.instant.0)
                    }
                    relative => {
                        let date = match relative {
                            Some(RelativeTo::Plain(date)) => Some(date),
                            _ => None,
                        };
                        (
                            left.comparison_time(context, date)?,
                            right.comparison_time(context, date)?,
                        )
                    }
                };
                return Ok(Value::Number(f64::from(left.cmp(&right) as i8)));
            }
            _ => {}
        }
        let Some(duration) = as_duration(&receiver) else {
            return context.type_error("Temporal.Duration method requires a Duration receiver");
        };
        match self {
            Self::Get(field) => Ok(Value::Number(duration.get(field))),
            Self::Sign => Ok(Value::Number(f64::from(duration.sign()))),
            Self::Blank => Ok(Value::Bool(duration.sign() == 0)),
            Self::With => {
                if !is_object(&first) {
                    return context.type_error("Temporal.Duration.with requires an object");
                }
                let result = duration.read_fields(context, &first)?;
                new_duration(context, result, None)
            }
            Self::Negated => new_duration(context, duration.scaled(-1.0), None),
            Self::Abs => new_duration(context, duration.scaled(f64::from(duration.sign())), None),
            Self::Add | Self::Subtract => {
                let result = duration.add(context, first, self == Self::Subtract)?;
                new_duration(context, result, None)
            }
            Self::Total => total(context, duration, first),
            Self::Round => round(context, duration, first),
            Self::ToString => duration.format_with_options(context, first),
            Self::ToJson => Ok(duration.format(None)),
            Self::ToLocaleString => context.format_duration_locale(
                duration,
                first,
                args.next().unwrap_or(Value::Undefined),
            ),
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_duration(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let mut duration = Duration::default();
        for (field, value) in Field::ALL.into_iter().zip(args) {
            if !matches!(value, Value::Undefined) {
                duration.set(field, integral(self, value)?);
            }
        }
        new_duration(self, duration.check(self)?, target)
    }

    pub(in crate::runtime) fn duration_prototype(&self) -> &Rc<Object> {
        use DurationBuiltin::*;
        self.duration_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                With,
                Add,
                Subtract,
                Negated,
                Abs,
                Total,
                Round,
                ToString,
                ToJson,
                ToLocaleString,
                ValueOf,
            ] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    method.name_length().0
                };
                prototype.define(name.into(), NativeFunction::duration_builtin(method), false);
            }
            for getter in Field::ALL.into_iter().map(Get).chain([Sign, Blank]) {
                let name = getter
                    .name_length()
                    .0
                    .strip_prefix("get ")
                    .expect("duration getter");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::duration_builtin(getter),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.Duration");
            prototype
        })
    }
}
