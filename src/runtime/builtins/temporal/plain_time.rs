use std::rc::Rc;

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag, is_object,
    object::Prototype,
};
use super::{
    clock_format::Precision,
    duration::{Field, NS_PER_DAY, new_balanced_duration, to_duration},
    integer, parse,
    plain_date::{Overflow, overflow_option},
    require_partial,
    rounding::{DifferenceUnits, RoundSettings, clock_round_options, valid_duration_increment},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ClockField {
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
}

impl ClockField {
    pub(super) const ALL: [Self; 6] = [
        Self::Hour,
        Self::Minute,
        Self::Second,
        Self::Millisecond,
        Self::Microsecond,
        Self::Nanosecond,
    ];
    const PROPERTY_ORDER: [Self; 6] = [
        Self::Hour,
        Self::Microsecond,
        Self::Millisecond,
        Self::Minute,
        Self::Nanosecond,
        Self::Second,
    ];

    pub(super) fn getter(self) -> &'static str {
        match self {
            Self::Hour => "get hour",
            Self::Minute => "get minute",
            Self::Second => "get second",
            Self::Millisecond => "get millisecond",
            Self::Microsecond => "get microsecond",
            Self::Nanosecond => "get nanosecond",
        }
    }

    fn name(self) -> &'static str {
        &self.getter()[4..]
    }

    fn nanoseconds(self) -> i128 {
        match self {
            Self::Hour => Field::Hours,
            Self::Minute => Field::Minutes,
            Self::Second => Field::Seconds,
            Self::Millisecond => Field::Milliseconds,
            Self::Microsecond => Field::Microseconds,
            Self::Nanosecond => Field::Nanoseconds,
        }
        .nanoseconds()
    }

    fn max(self) -> i32 {
        match self {
            Self::Hour => 23,
            Self::Minute | Self::Second => 59,
            _ => 999,
        }
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::runtime) struct PlainTime(pub(in crate::runtime) i128);

impl PlainTime {
    pub(super) fn value(self, field: ClockField) -> f64 {
        (self.0 / field.nanoseconds() % i128::from(field.max() + 1)) as f64
    }

    fn from_value(context: &mut Context, input: Value, options: Value) -> Result<Self> {
        if let Some(time) = as_plain_time(&input) {
            overflow_option(context, options)?;
            return Ok(time);
        }
        if let Value::Object(object) = &input
            && let Some(date_time) = object.plain_date_time_state()
        {
            overflow_option(context, options)?;
            return Ok(date_time.time);
        }
        if let Value::Object(object) = &input
            && let Some(zoned) = object.zoned_date_time_state()
        {
            overflow_option(context, options)?;
            return Ok(zoned.local().time);
        }
        if is_object(&input) {
            let fields = ClockFields::default().read(context, &input)?;
            let overflow = overflow_option(context, options)?;
            return fields.regulate(context, overflow);
        }
        let time = match input {
            Value::String(text) => parse::plain_time(&text),
            Value::Utf16String(_) => None,
            _ => {
                return context.type_error("expected a Temporal time, time fields, or time string");
            }
        };
        let Some(time) = time else {
            return context.range_error("invalid Temporal.PlainTime string");
        };
        overflow_option(context, options)?;
        Ok(Self(time))
    }

    fn with(self, context: &mut Context, input: Value, options: Value) -> Result<Self> {
        require_partial(context, &input)?;
        let fields =
            ClockFields(ClockField::ALL.map(|field| self.value(field))).read(context, &input)?;
        let overflow = overflow_option(context, options)?;
        fields.regulate(context, overflow)
    }

    fn format(self, precision: Precision) -> Value {
        let mut text = String::new();
        precision.write(&mut text, self.0);
        Value::String(text.into())
    }

    fn wrap(time: i128) -> Self {
        Self(time.rem_euclid(NS_PER_DAY))
    }
}

#[derive(Default)]
pub(super) struct ClockFields(pub(super) [f64; 6]);

impl ClockFields {
    fn read(mut self, context: &mut Context, input: &Value) -> Result<Self> {
        let mut any = false;
        for field in ClockField::PROPERTY_ORDER {
            any |= self.read_field(context, input, field)?;
        }
        if !any {
            return context.type_error("time-like object requires a time field");
        }
        Ok(self)
    }

    pub(super) fn read_field(
        &mut self,
        context: &mut Context,
        input: &Value,
        field: ClockField,
    ) -> Result<bool> {
        let value = context.get(input, field.name())?;
        if matches!(value, Value::Undefined) {
            return Ok(false);
        }
        self.0[field as usize] = integer(context, value)?;
        Ok(true)
    }

    pub(super) fn from_args(
        context: &mut Context,
        args: impl Iterator<Item = Value>,
    ) -> Result<Self> {
        let mut fields = Self::default();
        for (slot, value) in fields.0.iter_mut().zip(args) {
            if !matches!(value, Value::Undefined) {
                *slot = integer(context, value)?;
            }
        }
        Ok(fields)
    }

    pub(super) fn regulate(self, context: &Context, overflow: Overflow) -> Result<PlainTime> {
        let mut time = 0;
        for (field, value) in ClockField::ALL.into_iter().zip(self.0) {
            let bounded = value.clamp(0.0, f64::from(field.max()));
            if overflow == Overflow::Reject && bounded != value {
                return context.range_error("time field is out of range");
            }
            time += bounded as i128 * field.nanoseconds();
        }
        Ok(PlainTime(time))
    }
}

pub(super) fn time_or_midnight(context: &mut Context, input: Value) -> Result<PlainTime> {
    if matches!(input, Value::Undefined) {
        return Ok(PlainTime(0));
    }
    PlainTime::from_value(context, input, Value::Undefined)
}

fn as_plain_time(value: &Value) -> Option<PlainTime> {
    match value {
        Value::Object(object) => object.plain_time_state().copied(),
        _ => None,
    }
}

pub(super) fn new_time(
    context: &mut Context,
    time: PlainTime,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.plain_time_prototype().clone()));
    Ok(Value::Object(Object::plain_time(prototype, time)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PlainTimeBuiltin {
    Constructor,
    From,
    Compare,
    Get(ClockField),
    Equals,
    With,
    Add,
    Subtract,
    Since,
    Until,
    Round,
    ToString,
    ToJson,
    ToLocaleString,
    ValueOf,
}

impl PlainTimeBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PlainTime", 0),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Get(field) => (field.getter(), 0),
            Self::Equals => ("equals", 1),
            Self::With => ("with", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Since => ("since", 1),
            Self::Until => ("until", 1),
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
            Self::Constructor => return context.type_error("Temporal.PlainTime requires new"),
            Self::ValueOf => return context.type_error("use Temporal.PlainTime.compare or equals"),
            Self::From => {
                let time =
                    PlainTime::from_value(context, first, args.next().unwrap_or(Value::Undefined))?;
                return new_time(context, time, None);
            }
            Self::Compare => {
                let left = PlainTime::from_value(context, first, Value::Undefined)?;
                let right = PlainTime::from_value(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    Value::Undefined,
                )?;
                return Ok(Value::Number(f64::from(left.cmp(&right) as i8)));
            }
            _ => {}
        }
        let Some(time) = as_plain_time(&receiver) else {
            return context.type_error("Temporal.PlainTime method requires a PlainTime receiver");
        };
        match self {
            Self::Get(field) => Ok(Value::Number(time.value(field))),
            Self::Equals => Ok(Value::Bool(
                time == PlainTime::from_value(context, first, Value::Undefined)?,
            )),
            Self::With => {
                let next = time.with(context, first, args.next().unwrap_or(Value::Undefined))?;
                new_time(context, next, None)
            }
            Self::Add | Self::Subtract => {
                let delta = to_duration(context, first)?.normalized_time();
                let delta = if self == Self::Subtract {
                    -delta
                } else {
                    delta
                };
                new_time(context, PlainTime::wrap(time.0 + delta), None)
            }
            Self::Since | Self::Until => {
                let other = PlainTime::from_value(context, first, Value::Undefined)?;
                let since = self == Self::Since;
                let settings = RoundSettings::for_difference(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    since,
                    DifferenceUnits::Time {
                        largest: Field::Hours,
                    },
                )?;
                let difference = settings.round_time(other.0 - time.0);
                let time = if since { -difference } else { difference };
                new_balanced_duration(context, [0; 4], time, settings.largest)
            }
            Self::Round => {
                let (unit, increment, mode) = clock_round_options(context, first, false)?;
                if !valid_duration_increment(unit, increment) {
                    return context.range_error("invalid Temporal.PlainTime rounding increment");
                }
                let rounded = mode.round(time.0, i128::from(increment) * unit.nanoseconds());
                new_time(context, PlainTime::wrap(rounded), None)
            }
            Self::ToString => {
                let (precision, mode) = Precision::read(context, first)?;
                let Some(precision) = precision else {
                    return context.range_error("invalid Temporal.PlainTime smallestUnit");
                };
                let rounded = mode.round(time.0, precision.increment());
                Ok(PlainTime::wrap(rounded).format(precision))
            }
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(time.format(Precision::Auto)),
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_plain_time(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let fields = ClockFields::from_args(self, args.into_iter())?;
        let time = fields.regulate(self, Overflow::Reject)?;
        new_time(self, time, target)
    }

    pub(in crate::runtime) fn plain_time_prototype(&self) -> &Rc<Object> {
        use PlainTimeBuiltin::*;
        self.plain_time_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                Equals,
                With,
                Add,
                Subtract,
                Since,
                Until,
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
                prototype.define(
                    name.into(),
                    NativeFunction::plain_time_builtin(method),
                    false,
                );
            }
            for field in ClockField::ALL {
                prototype.define_accessor(
                    field.name().into(),
                    NativeFunction::plain_time_builtin(Get(field)),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.PlainTime");
            prototype
        })
    }
}
