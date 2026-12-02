mod calendar;
mod clock_format;
mod date_difference;
mod duration;
mod duration_round;
mod instant;
mod now;
mod parse;
mod plain_date;
mod plain_date_time;
mod plain_month_day;
mod plain_time;
mod plain_year_month;
mod rounding;
mod time_zone;
mod total;
mod zoned_date_time;

pub(in crate::runtime) use duration::{Duration, DurationBuiltin, to_duration};
pub(in crate::runtime) use instant::{Instant, InstantBuiltin};
pub(in crate::runtime) use plain_date::{PlainDate, PlainDateBuiltin};
pub(in crate::runtime) use plain_date_time::{PlainDateTime, PlainDateTimeBuiltin};
pub(in crate::runtime) use plain_month_day::{PlainMonthDay, PlainMonthDayBuiltin};
pub(in crate::runtime) use plain_time::{PlainTime, PlainTimeBuiltin};
pub(in crate::runtime) use plain_year_month::{PlainYearMonth, PlainYearMonthBuiltin};
pub(in crate::runtime) use zoned_date_time::{ZonedDateTime, ZonedDateTimeBuiltin};

use crate::Vm;
use std::rc::Rc;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag, is_object,
};
pub(in crate::runtime) use calendar::Calendar;

const ISO_MONTH_DAY_REFERENCE_YEAR: i64 = 1972;

#[derive(Clone, Copy, Eq, PartialEq)]
enum ShowCalendar {
    Auto,
    Always,
    Never,
    Critical,
}

impl ShowCalendar {
    fn read(context: &mut Context, options: Value) -> Result<Self> {
        match option(context, options, "calendarName")?.as_deref() {
            None | Some("auto") => Ok(Self::Auto),
            Some("always") => Ok(Self::Always),
            Some("never") => Ok(Self::Never),
            Some("critical") => Ok(Self::Critical),
            _ => context.range_error("invalid calendarName option"),
        }
    }

    fn write(self, text: &mut String, calendar: Calendar) {
        if matches!(self, Self::Always | Self::Critical)
            || (self == Self::Auto && calendar != Calendar::Iso8601)
        {
            text.push('[');
            if self == Self::Critical {
                text.push('!');
            }
            text.push_str("u-ca=");
            text.push_str(calendar.name());
            text.push(']');
        }
    }
}

fn require_partial(context: &mut Context, input: &Value) -> Result<()> {
    if !is_object(input)
        || matches!(input, Value::Object(object) if object.plain_date_state().is_some()
            || object.plain_time_state().is_some() || object.plain_date_time_state().is_some() || object.plain_year_month_state().is_some() || object.plain_month_day_state().is_some() || object.zoned_date_time_state().is_some())
    {
        return context.type_error("expected partial Temporal fields");
    }
    for name in ["calendar", "timeZone"] {
        if !matches!(context.get(input, name)?, Value::Undefined) {
            return context
                .type_error("partial Temporal fields cannot specify a calendar or time zone");
        }
    }
    Ok(())
}

fn option(
    context: &mut Context,
    options: Value,
    property: &'static str,
) -> Result<Option<Rc<str>>> {
    if matches!(options, Value::Undefined) {
        return Ok(None);
    }
    if !is_object(&options) {
        return context.type_error("Temporal options must be an object");
    }
    let value = context.get(&options, property)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    match context.coerce_string_value(value)? {
        Value::String(text) => Ok(Some(text)),
        Value::Utf16String(_) => context.range_error(format!("invalid {property} option")),
        _ => unreachable!("string coercion returns a string"),
    }
}

fn integer(context: &mut Context, value: Value) -> Result<f64> {
    let number = context.coerce_number(value)?;
    if !number.is_finite() {
        return context.range_error("Temporal fields require finite numbers");
    }
    Ok(number.trunc())
}

fn calendar_slot(value: &Value) -> Option<Calendar> {
    let Value::Object(object) = value else {
        return None;
    };
    object
        .plain_date_state()
        .map(|date| date.calendar())
        .or_else(|| {
            object
                .plain_date_time_state()
                .map(|date_time| date_time.date.calendar())
        })
        .or_else(|| {
            object
                .plain_year_month_state()
                .map(|year_month| year_month.calendar)
        })
        .or_else(|| {
            object
                .plain_month_day_state()
                .map(|month_day| month_day.calendar)
        })
        .or_else(|| object.zoned_date_time_state().map(|zoned| zoned.calendar))
}

fn calendar_identifier(context: &Context, value: &Value) -> Result<Calendar> {
    if let Some(calendar) = calendar_slot(value) {
        return Ok(calendar);
    }
    let text = match value {
        Value::String(value) => value,
        Value::Utf16String(_) => return context.range_error("invalid Temporal calendar string"),
        _ => return context.type_error("expected a Temporal calendar string or object"),
    };
    parse::calendar_string(text)
        .and_then(Calendar::canonicalize)
        .map_or_else(
            || context.range_error("unknown or invalid Temporal calendar"),
            Ok,
        )
}

impl Context {
    pub(in crate::runtime) fn temporal_object(&self) -> &Rc<Object> {
        self.temporal.get_or_init(|| {
            let object = self.ordinary_object();
            object.define(
                "PlainDate".into(),
                NativeFunction::plain_date_builtin(PlainDateBuiltin::Constructor),
                false,
            );
            object.define(
                "Duration".into(),
                NativeFunction::duration_builtin(DurationBuiltin::Constructor),
                false,
            );
            object.define(
                "Instant".into(),
                NativeFunction::instant_builtin(InstantBuiltin::Constructor),
                false,
            );
            object.define(
                "PlainTime".into(),
                NativeFunction::plain_time_builtin(PlainTimeBuiltin::Constructor),
                false,
            );
            object.define(
                "PlainDateTime".into(),
                NativeFunction::plain_date_time_builtin(PlainDateTimeBuiltin::Constructor),
                false,
            );
            object.define(
                "PlainYearMonth".into(),
                NativeFunction::plain_year_month_builtin(PlainYearMonthBuiltin::Constructor),
                false,
            );
            object.define(
                "PlainMonthDay".into(),
                NativeFunction::plain_month_day_builtin(PlainMonthDayBuiltin::Constructor),
                false,
            );
            object.define(
                "ZonedDateTime".into(),
                NativeFunction::zoned_date_time_builtin(ZonedDateTimeBuiltin::Constructor),
                false,
            );
            object.define("Now".into(), Value::Object(now::object(self)), false);
            define_tag(&object, "Temporal");
            object
        })
    }
}
