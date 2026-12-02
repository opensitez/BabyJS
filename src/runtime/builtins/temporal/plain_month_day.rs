use std::rc::Rc;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag,
    intl::iso_calendar::IsoDate, is_object, object::Prototype,
};
use super::{
    Calendar, ISO_MONTH_DAY_REFERENCE_YEAR, ShowCalendar, integer, parse,
    plain_date::{
        DateFields, DateGetter, Overflow, PlainDate, calendar_with_default, iso_fields, new_date,
        number_field, overflow_option,
    },
    require_partial,
};

#[derive(Clone, Copy)]
pub(in crate::runtime) struct PlainMonthDay {
    pub(in crate::runtime) reference: IsoDate,
    pub(in crate::runtime) calendar: Calendar,
}

impl PlainMonthDay {
    fn checked(context: &Context, reference: IsoDate, calendar: Calendar) -> Result<Self> {
        if !reference.within_temporal_limits() {
            return context.range_error("reference date exceeds the Temporal.PlainMonthDay limit");
        }
        Ok(Self {
            reference,
            calendar,
        })
    }

    pub(super) fn from_date(
        context: &Context,
        date: PlainDate,
        overflow: Overflow,
    ) -> Result<Self> {
        if date.calendar == Calendar::Iso8601 {
            return Ok(Self::canonical(date.date, date.calendar));
        }
        if !date.date.within_temporal_limits() {
            return context.range_error("reference date exceeds the Temporal.PlainMonthDay limit");
        }
        let mut fields = DateFields::default();
        fields.merge_month_day(date);
        let reference = date.calendar.resolve_icu(context, fields, overflow, true)?;
        Self::checked(context, reference, date.calendar)
    }

    fn canonical(date: IsoDate, calendar: Calendar) -> Self {
        let reference = IsoDate {
            year: ISO_MONTH_DAY_REFERENCE_YEAR,
            ..date
        };
        Self {
            reference,
            calendar,
        }
    }

    fn from_fields(
        context: &Context,
        mut fields: DateFields,
        calendar: Calendar,
        overflow: Overflow,
    ) -> Result<Self> {
        if calendar != Calendar::Iso8601 {
            if fields.month.is_some() && fields.year.is_none() && fields.era.is_none() {
                return context
                    .type_error("Temporal month-day requires a year with an ordinal month");
            }
            let date = calendar.resolve_icu(context, fields, overflow, true)?;
            return Self::from_date(context, PlainDate { date, calendar }, overflow);
        }
        // ISO uses the input year only to regulate month/day overflow.
        // Reduce arbitrary finite integer years to the Gregorian leap cycle.
        fields.year = Some(
            fields
                .year
                .unwrap_or(ISO_MONTH_DAY_REFERENCE_YEAR as f64)
                .rem_euclid(400.0),
        );
        let date = fields.resolve_iso(context, overflow)?;
        Ok(Self::canonical(date, calendar))
    }

    fn from_value(context: &mut Context, value: Value, options: Value) -> Result<Self> {
        if let Some(month_day) = as_month_day(&value) {
            overflow_option(context, options)?;
            return Ok(month_day);
        }
        if is_object(&value) {
            let calendar = calendar_with_default(context, &value)?;
            let fields = DateFields::read(context, &value, calendar)?;
            let overflow = overflow_option(context, options)?;
            return Self::from_fields(context, fields, calendar, overflow);
        }
        let parsed = match value {
            Value::String(text) => parse::plain_month_day(&text),
            Value::Utf16String(_) => None,
            _ => return context.type_error("expected a Temporal month-day, fields, or string"),
        };
        let Some((date, calendar)) = parsed else {
            return context.range_error("invalid Temporal.PlainMonthDay string");
        };
        overflow_option(context, options)?;
        Self::from_date(context, PlainDate { date, calendar }, Overflow::Constrain)
    }

    fn format(self, show: ShowCalendar) -> Value {
        let mut text = if self.calendar == Calendar::Iso8601
            && matches!(show, ShowCalendar::Auto | ShowCalendar::Never)
        {
            format!("{:02}-{:02}", self.reference.month, self.reference.day)
        } else {
            self.reference.to_string()
        };
        show.write(&mut text, self.calendar);
        Value::String(text.into())
    }

    fn to_date(self, context: &mut Context, input: Value) -> Result<Value> {
        if !is_object(&input) {
            return context.type_error("toPlainDate requires an object with a year");
        }
        let mut fields = DateFields::default();
        fields.read_era(context, &input, self.calendar)?;
        fields.year = number_field(context, &input, "year", false)?;
        fields.merge_month_day(PlainDate {
            date: self.reference,
            calendar: self.calendar,
        });
        let date = fields.resolve(context, self.calendar, Overflow::Constrain)?;
        new_date(context, date, None)
    }
}

fn as_month_day(value: &Value) -> Option<PlainMonthDay> {
    match value {
        Value::Object(object) => object.plain_month_day_state().copied(),
        _ => None,
    }
}

pub(super) fn new_month_day(
    context: &mut Context,
    month_day: PlainMonthDay,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.plain_month_day_prototype().clone()));
    Ok(Value::Object(Object::plain_month_day(prototype, month_day)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PlainMonthDayBuiltin {
    Constructor,
    From,
    Get(DateGetter),
    With,
    Equals,
    ToString,
    ToLocaleString,
    ToJson,
    ToPlainDate,
    ValueOf,
}

impl PlainMonthDayBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PlainMonthDay", 2),
            Self::From => ("from", 1),
            Self::Get(getter) => (getter.name(), 0),
            Self::With => ("with", 1),
            Self::Equals => ("equals", 1),
            Self::ToString => ("toString", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ToJson => ("toJSON", 0),
            Self::ToPlainDate => ("toPlainDate", 1),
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
            Self::Constructor => return context.type_error("Temporal.PlainMonthDay requires new"),
            Self::ValueOf => {
                return context.type_error("use Temporal.PlainMonthDay.equals or toString");
            }
            Self::From => {
                let month_day = PlainMonthDay::from_value(
                    context,
                    first,
                    args.next().unwrap_or(Value::Undefined),
                )?;
                return new_month_day(context, month_day, None);
            }
            _ => {}
        }
        let Some(month_day) = as_month_day(&receiver) else {
            return context
                .type_error("Temporal.PlainMonthDay method requires a PlainMonthDay receiver");
        };
        match self {
            Self::Get(getter) => Ok(getter.get(PlainDate {
                date: month_day.reference,
                calendar: month_day.calendar,
            })),
            Self::With => {
                require_partial(context, &first)?;
                let mut fields = DateFields::read(context, &first, month_day.calendar)?;
                if fields.empty() {
                    return context.type_error("expected at least one Temporal month-day field");
                }
                fields.merge_month_day(PlainDate {
                    date: month_day.reference,
                    calendar: month_day.calendar,
                });
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let updated =
                    PlainMonthDay::from_fields(context, fields, month_day.calendar, overflow)?;
                new_month_day(context, updated, None)
            }
            Self::Equals => {
                let other = PlainMonthDay::from_value(context, first, Value::Undefined)?;
                Ok(Value::Bool(
                    month_day.reference == other.reference && month_day.calendar == other.calendar,
                ))
            }
            Self::ToString => Ok(month_day.format(ShowCalendar::read(context, first)?)),
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(month_day.format(ShowCalendar::Auto)),
            Self::ToPlainDate => month_day.to_date(context, first),
            _ => unreachable!("static method and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_plain_month_day(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let month = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let day = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let calendar = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => Some(Calendar::Iso8601),
            Value::String(name) => Calendar::canonicalize(&name),
            Value::Utf16String(_) => None,
            _ => return self.type_error("Temporal.PlainMonthDay calendar must be a string"),
        };
        let Some(calendar) = calendar else {
            return self.range_error("unknown Temporal.PlainMonthDay calendar");
        };
        let year = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => ISO_MONTH_DAY_REFERENCE_YEAR as f64,
            value => integer(self, value)?,
        };
        let date = iso_fields(self, year, month, day)?;
        let result = PlainMonthDay::checked(self, date, calendar)?;
        new_month_day(self, result, target)
    }

    pub(in crate::runtime) fn plain_month_day_prototype(&self) -> &Rc<Object> {
        use PlainMonthDayBuiltin::*;
        self.plain_month_day_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                With,
                Equals,
                ToString,
                ToLocaleString,
                ToJson,
                ToPlainDate,
                ValueOf,
            ] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    method.name_length().0
                };
                prototype.define(
                    name.into(),
                    NativeFunction::plain_month_day_builtin(method),
                    false,
                );
            }
            for getter in [
                DateGetter::CalendarId,
                DateGetter::MonthCode,
                DateGetter::Day,
            ] {
                let name = getter
                    .name()
                    .strip_prefix("get ")
                    .expect("month-day accessor name");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::plain_month_day_builtin(Get(getter)),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.PlainMonthDay");
            prototype
        })
    }
}
