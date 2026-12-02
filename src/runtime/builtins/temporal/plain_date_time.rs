use std::rc::Rc;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag, is_object,
    object::Prototype,
};
use super::{
    Calendar, ShowCalendar, calendar_identifier,
    clock_format::Precision,
    date_difference::{difference_date_time, epoch_ns},
    duration::{Field, NS_PER_DAY, to_duration},
    integer, parse,
    plain_date::{
        DateFields, DateGetter, Overflow, PlainDate, add_date, as_plain_date,
        calendar_with_default, checked_fields, new_date, number_field, overflow_option,
    },
    plain_time::{ClockField, ClockFields, PlainTime, new_time, time_or_midnight},
    require_partial,
    rounding::{clock_round_options, valid_duration_increment},
    time_zone::{Disambiguation, Zone},
    zoned_date_time::{ZonedDateTime, new_zoned},
};

#[derive(Clone, Copy)]
pub(in crate::runtime) struct PlainDateTime {
    pub(in crate::runtime) date: PlainDate,
    pub(in crate::runtime) time: PlainTime,
}

impl PlainDateTime {
    pub(super) fn checked(context: &Context, date: PlainDate, time: PlainTime) -> Result<Self> {
        if epoch_ns(date.date, time.0).abs() >= 100_000_001 * NS_PER_DAY {
            return context.range_error("date and time exceed the Temporal.PlainDateTime limit");
        }
        Ok(Self { date, time })
    }

    fn compare(self, other: Self) -> std::cmp::Ordering {
        (self.date.date, self.time).cmp(&(other.date.date, other.time))
    }

    fn from_value(context: &mut Context, input: Value, options: Value) -> Result<Self> {
        if let Some(date_time) = as_date_time(&input) {
            overflow_option(context, options)?;
            return Ok(date_time);
        }
        if let Some(date) = as_plain_date(&input) {
            overflow_option(context, options)?;
            return Self::checked(context, date, PlainTime(0));
        }
        if let Value::Object(object) = &input
            && let Some(zoned) = object.zoned_date_time_state()
        {
            overflow_option(context, options)?;
            return Ok(zoned.local());
        }
        if is_object(&input) {
            let calendar = calendar_with_default(context, &input)?;
            return from_fields(context, &input, options, calendar, None);
        }
        let parsed = match input {
            Value::String(text) => parse::plain_date_time(&text),
            Value::Utf16String(_) => None,
            _ => return context.type_error("expected a Temporal date-time, fields, or string"),
        };
        let Some((date, calendar, time)) = parsed else {
            return context.range_error("invalid Temporal.PlainDateTime string");
        };
        overflow_option(context, options)?;
        Self::checked(context, PlainDate { date, calendar }, PlainTime(time))
    }

    fn with_time(self, context: &Context, time: i128) -> Result<Self> {
        let date = self.date.date.add_days(time.div_euclid(NS_PER_DAY) as i64);
        let time = PlainTime(time.rem_euclid(NS_PER_DAY));
        Self::checked(context, PlainDate { date, ..self.date }, time)
    }

    fn format(self, precision: Precision, show: ShowCalendar) -> Value {
        let mut text = format!("{}T", self.date.date);
        precision.write(&mut text, self.time.0);
        show.write(&mut text, self.date.calendar());
        Value::String(text.into())
    }
}

fn from_fields(
    context: &mut Context,
    input: &Value,
    options: Value,
    calendar: Calendar,
    partial: Option<PlainDateTime>,
) -> Result<PlainDateTime> {
    use ClockField::*;
    let mut date = DateFields::default();
    let mut time = partial.map_or_else(ClockFields::default, |date_time| {
        ClockFields(ClockField::ALL.map(|field| date_time.time.value(field)))
    });

    date.day = number_field(context, input, "day", true)?;
    date.read_era(context, input, calendar)?;
    let mut has_time = false;
    for field in [Hour, Microsecond, Millisecond, Minute] {
        has_time |= time.read_field(context, input, field)?;
    }
    date.month = number_field(context, input, "month", true)?;
    date.month_code = DateFields::read_month_code(context, input)?;
    for field in [Nanosecond, Second] {
        has_time |= time.read_field(context, input, field)?;
    }
    date.year = number_field(context, input, "year", false)?;

    if let Some(original) = partial {
        if !has_time && date.empty() {
            return context.type_error("expected at least one Temporal date-time field");
        }
        date.merge_defaults(original.date);
    }
    let overflow = overflow_option(context, options)?;
    let date = date.resolve(context, calendar, overflow)?;
    let time = time.regulate(context, overflow)?;
    PlainDateTime::checked(context, date, time)
}

fn as_date_time(value: &Value) -> Option<PlainDateTime> {
    match value {
        Value::Object(object) => object.plain_date_time_state().copied(),
        _ => None,
    }
}

pub(super) fn new_date_time(
    context: &mut Context,
    date_time: PlainDateTime,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.plain_date_time_prototype().clone()));
    Ok(Value::Object(Object::plain_date_time(prototype, date_time)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PlainDateTimeBuiltin {
    Constructor,
    From,
    Compare,
    Date(DateGetter),
    Time(ClockField),
    With,
    WithPlainTime,
    WithCalendar,
    Add,
    Subtract,
    Until,
    Since,
    Round,
    Equals,
    ToString,
    ToLocaleString,
    ToJson,
    ToPlainDate,
    ToPlainTime,
    ToZonedDateTime,
    ValueOf,
}

impl PlainDateTimeBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PlainDateTime", 3),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Date(field) => (field.name(), 0),
            Self::Time(field) => (field.getter(), 0),
            Self::With => ("with", 1),
            Self::WithPlainTime => ("withPlainTime", 0),
            Self::WithCalendar => ("withCalendar", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Until => ("until", 1),
            Self::Since => ("since", 1),
            Self::Round => ("round", 1),
            Self::Equals => ("equals", 1),
            Self::ToString => ("toString", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ToJson => ("toJSON", 0),
            Self::ToPlainDate => ("toPlainDate", 0),
            Self::ToPlainTime => ("toPlainTime", 0),
            Self::ToZonedDateTime => ("toZonedDateTime", 1),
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
            Self::Constructor => return context.type_error("Temporal.PlainDateTime requires new"),
            Self::ValueOf => {
                return context.type_error("use Temporal.PlainDateTime.compare or equals");
            }
            Self::From => {
                let date_time = PlainDateTime::from_value(
                    context,
                    first,
                    args.next().unwrap_or(Value::Undefined),
                )?;
                return new_date_time(context, date_time, None);
            }
            Self::Compare => {
                let left = PlainDateTime::from_value(context, first, Value::Undefined)?;
                let right = PlainDateTime::from_value(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    Value::Undefined,
                )?;
                return Ok(Value::Number(f64::from(left.compare(right) as i8)));
            }
            _ => {}
        }
        let Some(date_time) = as_date_time(&receiver) else {
            return context
                .type_error("Temporal.PlainDateTime method requires a PlainDateTime receiver");
        };
        match self {
            Self::Date(field) => Ok(field.get(date_time.date)),
            Self::Time(field) => Ok(Value::Number(date_time.time.value(field))),
            Self::With => {
                require_partial(context, &first)?;
                let updated = from_fields(
                    context,
                    &first,
                    args.next().unwrap_or(Value::Undefined),
                    date_time.date.calendar(),
                    Some(date_time),
                )?;
                new_date_time(context, updated, None)
            }
            Self::WithPlainTime => {
                let time = time_or_midnight(context, first)?;
                let updated = PlainDateTime::checked(context, date_time.date, time)?;
                new_date_time(context, updated, None)
            }
            Self::WithCalendar => {
                let calendar = calendar_identifier(context, &first)?;
                let date = PlainDate {
                    calendar,
                    ..date_time.date
                };
                new_date_time(context, PlainDateTime { date, ..date_time }, None)
            }
            Self::Equals => {
                let other = PlainDateTime::from_value(context, first, Value::Undefined)?;
                Ok(Value::Bool(
                    date_time.compare(other).is_eq()
                        && date_time.date.calendar() == other.date.calendar(),
                ))
            }
            Self::Add | Self::Subtract => {
                let duration = to_duration(context, first)?;
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let (years, months, weeks, _) = duration.date_parts();
                let sign = if self == Self::Subtract { -1 } else { 1 };
                let time = date_time.time.0 + duration.normalized_time() * i128::from(sign);
                let days = time.div_euclid(NS_PER_DAY) as i64 + weeks * sign * 7;
                let date = add_date(
                    context,
                    date_time.date,
                    years * sign,
                    months * sign,
                    days,
                    overflow,
                )?;
                let result = PlainDateTime::checked(
                    context,
                    PlainDate {
                        date,
                        ..date_time.date
                    },
                    PlainTime(time.rem_euclid(NS_PER_DAY)),
                )?;
                new_date_time(context, result, None)
            }
            Self::Until | Self::Since => {
                let other = PlainDateTime::from_value(context, first, Value::Undefined)?;
                if date_time.date.calendar() != other.date.calendar() {
                    return context.range_error("Temporal.PlainDateTime calendars must match");
                }
                let options = args.next().unwrap_or(Value::Undefined);
                difference_date_time(context, date_time, other, options, self == Self::Since)
            }
            Self::Round => {
                let (unit, increment, mode) = clock_round_options(context, first, true)?;
                if (unit == Field::Days && increment != 1)
                    || !valid_duration_increment(unit, increment)
                {
                    return context
                        .range_error("invalid Temporal.PlainDateTime rounding increment");
                }
                let time = mode.round(date_time.time.0, i128::from(increment) * unit.nanoseconds());
                let result = date_time.with_time(context, time)?;
                new_date_time(context, result, None)
            }
            Self::ToString => {
                let show = ShowCalendar::read(context, first.clone())?;
                let (precision, mode) = Precision::read(context, first)?;
                let Some(precision) = precision else {
                    return context.range_error("invalid Temporal.PlainDateTime smallestUnit");
                };
                let time = mode.round(date_time.time.0, precision.increment());
                Ok(date_time.with_time(context, time)?.format(precision, show))
            }
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(date_time.format(Precision::Auto, ShowCalendar::Auto)),
            Self::ToPlainDate => new_date(context, date_time.date, None),
            Self::ToPlainTime => new_time(context, date_time.time, None),
            Self::ToZonedDateTime => {
                let zone = Zone::from_value(context, first, false)?;
                let disambiguation =
                    Disambiguation::read(context, args.next().unwrap_or(Value::Undefined))?;
                let zoned = ZonedDateTime::from_wall_time(
                    context,
                    date_time.date,
                    Some(date_time.time),
                    zone,
                    disambiguation,
                )?;
                new_zoned(context, zoned, None)
            }
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_plain_date_time(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let year = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let month = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let day = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let fields = ClockFields::from_args(self, args.by_ref().take(6))?;
        let calendar = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => Some(Calendar::Iso8601),
            Value::String(name) => Calendar::canonicalize(&name),
            Value::Utf16String(_) => None,
            _ => return self.type_error("Temporal.PlainDateTime calendar must be a string"),
        };
        let Some(calendar) = calendar else {
            return self.range_error("unknown Temporal.PlainDateTime calendar");
        };
        let date = checked_fields(self, year, month, day, calendar)?;
        let time = fields.regulate(self, Overflow::Reject)?;
        let date_time = PlainDateTime::checked(self, date, time)?;
        new_date_time(self, date_time, target)
    }

    pub(in crate::runtime) fn plain_date_time_prototype(&self) -> &Rc<Object> {
        use PlainDateTimeBuiltin::*;
        self.plain_date_time_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                With,
                WithPlainTime,
                WithCalendar,
                Add,
                Subtract,
                Until,
                Since,
                Round,
                Equals,
                ToString,
                ToLocaleString,
                ToJson,
                ToPlainDate,
                ToPlainTime,
                ToZonedDateTime,
                ValueOf,
            ] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    method.name_length().0
                };
                prototype.define(
                    name.into(),
                    NativeFunction::plain_date_time_builtin(method),
                    false,
                );
            }
            for method in DateGetter::ALL
                .into_iter()
                .map(Date)
                .chain(ClockField::ALL.into_iter().map(Time))
            {
                let name = method
                    .name_length()
                    .0
                    .strip_prefix("get ")
                    .expect("date-time accessor");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::plain_date_time_builtin(method),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.PlainDateTime");
            prototype
        })
    }
}
