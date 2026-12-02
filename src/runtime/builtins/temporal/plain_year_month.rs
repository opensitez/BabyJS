use std::rc::Rc;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag,
    intl::iso_calendar::IsoDate, is_object, object::Prototype,
};
use super::{
    Calendar, ShowCalendar,
    date_difference::difference_year_month,
    duration::to_duration,
    integer, parse,
    plain_date::{
        DateFields, DateGetter, Overflow, PlainDate, add_date, calendar_with_default, iso_fields,
        new_date, number_field, overflow_option,
    },
    require_partial,
};

#[derive(Clone, Copy)]
pub(in crate::runtime) struct PlainYearMonth {
    pub(in crate::runtime) reference: IsoDate,
    pub(in crate::runtime) calendar: Calendar,
}

impl PlainYearMonth {
    fn checked(context: &Context, reference: IsoDate, calendar: Calendar) -> Result<Self> {
        if !((-271_821, 4)..=(275_760, 9)).contains(&(reference.year, reference.month)) {
            return context.range_error("month exceeds the Temporal.PlainYearMonth limit");
        }
        Ok(Self {
            reference,
            calendar,
        })
    }

    pub(super) fn from_date(date: PlainDate) -> Self {
        let day = date
            .calendar()
            .icu_date(date.date)
            .map_or(date.date.day, |date| i64::from(date.day_of_month().0));
        Self {
            reference: date.date.add_days(1 - day),
            calendar: date.calendar(),
        }
    }

    fn from_value(context: &mut Context, value: Value, options: Value) -> Result<Self> {
        if let Some(month) = as_year_month(&value) {
            overflow_option(context, options)?;
            return Ok(month);
        }
        if is_object(&value) {
            let calendar = calendar_with_default(context, &value)?;
            let fields = read_fields(context, &value, calendar)?;
            let overflow = overflow_option(context, options)?;
            return Self::from_fields(context, fields, calendar, overflow);
        }
        let parsed = match value {
            Value::String(text) => parse::plain_year_month(&text),
            Value::Utf16String(_) => None,
            _ => return context.type_error("expected a Temporal year-month, fields, or string"),
        };
        let Some((date, calendar)) = parsed else {
            return context.range_error("invalid Temporal.PlainYearMonth string");
        };
        overflow_option(context, options)?;
        let month = Self::from_date(PlainDate { date, calendar });
        Self::checked(context, month.reference, calendar)
    }

    fn from_fields(
        context: &Context,
        mut fields: DateFields,
        calendar: Calendar,
        overflow: Overflow,
    ) -> Result<Self> {
        fields.day = Some(1.0);
        let date = fields.resolve_calendar(context, calendar, overflow)?;
        Self::checked(context, date, calendar)
    }

    fn format(self, show: ShowCalendar) -> Value {
        let mut text = self.reference.to_string();
        if self.calendar == Calendar::Iso8601
            && matches!(show, ShowCalendar::Auto | ShowCalendar::Never)
        {
            text.truncate(text.len() - 3);
        }
        show.write(&mut text, self.calendar);
        Value::String(text.into())
    }

    fn to_date(self, context: &mut Context, input: Value) -> Result<Value> {
        if !is_object(&input) {
            return context.type_error("toPlainDate requires an object with a day");
        }
        let Some(day) = number_field(context, &input, "day", true)? else {
            return context.type_error("toPlainDate requires a day");
        };
        let mut fields = DateFields {
            day: Some(day),
            ..DateFields::default()
        };
        fields.merge_defaults(PlainDate {
            date: self.reference,
            calendar: self.calendar,
        });
        let date = fields.resolve(context, self.calendar, Overflow::Constrain)?;
        new_date(context, date, None)
    }
}

fn read_fields(context: &mut Context, input: &Value, calendar: Calendar) -> Result<DateFields> {
    let mut fields = DateFields::default();
    fields.read_era(context, input, calendar)?;
    fields.month = number_field(context, input, "month", true)?;
    fields.month_code = DateFields::read_month_code(context, input)?;
    fields.year = number_field(context, input, "year", false)?;
    Ok(fields)
}

fn as_year_month(value: &Value) -> Option<PlainYearMonth> {
    match value {
        Value::Object(object) => object.plain_year_month_state().copied(),
        _ => None,
    }
}

pub(super) fn new_year_month(
    context: &mut Context,
    month: PlainYearMonth,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.plain_year_month_prototype().clone()));
    Ok(Value::Object(Object::plain_year_month(prototype, month)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PlainYearMonthBuiltin {
    Constructor,
    From,
    Compare,
    Get(DateGetter),
    With,
    Add,
    Subtract,
    Until,
    Since,
    Equals,
    ToString,
    ToLocaleString,
    ToJson,
    ToPlainDate,
    ValueOf,
}

impl PlainYearMonthBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PlainYearMonth", 2),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Get(getter) => (getter.name(), 0),
            Self::With => ("with", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Until => ("until", 1),
            Self::Since => ("since", 1),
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
            Self::Constructor => return context.type_error("Temporal.PlainYearMonth requires new"),
            Self::ValueOf => {
                return context.type_error("use Temporal.PlainYearMonth.compare or equals");
            }
            Self::From => {
                let month = PlainYearMonth::from_value(
                    context,
                    first,
                    args.next().unwrap_or(Value::Undefined),
                )?;
                return new_year_month(context, month, None);
            }
            Self::Compare => {
                let left = PlainYearMonth::from_value(context, first, Value::Undefined)?;
                let right = PlainYearMonth::from_value(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    Value::Undefined,
                )?;
                return Ok(Value::Number(f64::from(
                    left.reference.cmp(&right.reference) as i8,
                )));
            }
            _ => {}
        }
        let Some(month) = as_year_month(&receiver) else {
            return context
                .type_error("Temporal.PlainYearMonth method requires a PlainYearMonth receiver");
        };
        match self {
            Self::Get(getter) => Ok(getter.get(PlainDate {
                date: month.reference,
                calendar: month.calendar,
            })),
            Self::With => {
                require_partial(context, &first)?;
                let mut fields = read_fields(context, &first, month.calendar)?;
                if fields.empty() {
                    return context.type_error("expected at least one Temporal year-month field");
                }
                fields.merge_defaults(PlainDate {
                    date: month.reference,
                    calendar: month.calendar,
                });
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let updated =
                    PlainYearMonth::from_fields(context, fields, month.calendar, overflow)?;
                new_year_month(context, updated, None)
            }
            Self::Add | Self::Subtract => {
                let duration = to_duration(context, first)?;
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let (years, months, weeks, _) = duration.date_parts();
                if weeks != 0 || duration.normalized_time() != 0 {
                    return context.range_error(
                        "Temporal.PlainYearMonth arithmetic requires years or months",
                    );
                }
                let start = PlainYearMonth::from_date(PlainDate {
                    date: month.reference,
                    calendar: month.calendar,
                })
                .reference;
                if !start.within_temporal_limits() {
                    return context.range_error("month start exceeds the Temporal.PlainDate limit");
                }
                let sign = if self == Self::Subtract { -1 } else { 1 };
                let end = add_date(
                    context,
                    PlainDate {
                        date: start,
                        calendar: month.calendar,
                    },
                    years * sign,
                    months * sign,
                    0,
                    overflow,
                )?;
                if !end.within_temporal_limits() {
                    return context
                        .range_error("shifted month start exceeds the Temporal.PlainDate limit");
                }
                let result = PlainYearMonth::checked(context, end, month.calendar)?;
                new_year_month(context, result, None)
            }
            Self::Until | Self::Since => {
                let other = PlainYearMonth::from_value(context, first, Value::Undefined)?;
                if month.calendar != other.calendar {
                    return context.range_error("Temporal.PlainYearMonth calendars must match");
                }
                let start = PlainDate {
                    date: month.reference,
                    calendar: month.calendar,
                };
                let end = PlainDate {
                    date: other.reference,
                    calendar: other.calendar,
                };
                difference_year_month(
                    context,
                    PlainDate {
                        date: PlainYearMonth::from_date(start).reference,
                        ..start
                    },
                    PlainDate {
                        date: PlainYearMonth::from_date(end).reference,
                        ..end
                    },
                    args.next().unwrap_or(Value::Undefined),
                    self == Self::Since,
                )
            }
            Self::Equals => {
                let other = PlainYearMonth::from_value(context, first, Value::Undefined)?;
                Ok(Value::Bool(
                    month.reference == other.reference && month.calendar == other.calendar,
                ))
            }
            Self::ToString => Ok(month.format(ShowCalendar::read(context, first)?)),
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(month.format(ShowCalendar::Auto)),
            Self::ToPlainDate => month.to_date(context, first),
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_plain_year_month(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let year = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let month = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let calendar = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => Some(Calendar::Iso8601),
            Value::String(name) => Calendar::canonicalize(&name),
            Value::Utf16String(_) => None,
            _ => return self.type_error("Temporal.PlainYearMonth calendar must be a string"),
        };
        let Some(calendar) = calendar else {
            return self.range_error("unknown Temporal.PlainYearMonth calendar");
        };
        let reference = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => 1.0,
            value => integer(self, value)?,
        };
        let date = iso_fields(self, year, month, reference)?;
        let result = PlainYearMonth::checked(self, date, calendar)?;
        new_year_month(self, result, target)
    }

    pub(in crate::runtime) fn plain_year_month_prototype(&self) -> &Rc<Object> {
        use PlainYearMonthBuiltin::*;
        self.plain_year_month_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                With,
                Add,
                Subtract,
                Until,
                Since,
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
                    NativeFunction::plain_year_month_builtin(method),
                    false,
                );
            }
            for getter in [
                DateGetter::CalendarId,
                DateGetter::Era,
                DateGetter::EraYear,
                DateGetter::Year,
                DateGetter::Month,
                DateGetter::MonthCode,
                DateGetter::DaysInMonth,
                DateGetter::DaysInYear,
                DateGetter::MonthsInYear,
                DateGetter::InLeapYear,
            ] {
                let name = getter
                    .name()
                    .strip_prefix("get ")
                    .expect("year-month accessor name");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::plain_year_month_builtin(Get(getter)),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.PlainYearMonth");
            prototype
        })
    }
}
