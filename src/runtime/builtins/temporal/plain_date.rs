use crate::Vm;
use std::rc::Rc;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value,
    builtins::collection::define_tag,
    intl::iso_calendar::{IsoDate, days_in_month, leap_year},
    is_object,
    object::Prototype,
    primitive::PrimitiveHint,
};
use super::{
    Calendar, ShowCalendar,
    calendar::month_code,
    calendar_identifier, calendar_slot,
    date_difference::difference,
    duration::to_duration,
    integer, option, parse,
    plain_date_time::{PlainDateTime, new_date_time},
    plain_month_day::{PlainMonthDay, new_month_day},
    plain_time::time_or_midnight,
    plain_year_month::{PlainYearMonth, new_year_month},
    require_partial,
    time_zone::{Disambiguation, Zone},
    zoned_date_time::{ZonedDateTime, new_zoned},
};

#[derive(Clone, Copy)]
pub(in crate::runtime) struct PlainDate {
    pub(in crate::runtime) date: IsoDate,
    pub(in crate::runtime) calendar: Calendar,
}

impl PlainDate {
    pub(super) fn calendar(self) -> Calendar {
        self.calendar
    }

    pub(super) fn checked(context: &Context, date: IsoDate, calendar: Calendar) -> Result<Self> {
        if !date.within_temporal_limits() {
            return context.range_error("date exceeds the Temporal.PlainDate limit");
        }
        Ok(Self { date, calendar })
    }

    fn format(self, show: ShowCalendar) -> Value {
        let mut text = self.date.to_string();
        show.write(&mut text, self.calendar);
        Value::String(text.into())
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DateGetter {
    CalendarId,
    Era,
    EraYear,
    Year,
    Month,
    MonthCode,
    Day,
    DayOfWeek,
    DayOfYear,
    WeekOfYear,
    YearOfWeek,
    DaysInWeek,
    DaysInMonth,
    DaysInYear,
    MonthsInYear,
    InLeapYear,
}

impl DateGetter {
    pub(super) const ALL: [Self; 16] = [
        Self::CalendarId,
        Self::Era,
        Self::EraYear,
        Self::Year,
        Self::Month,
        Self::MonthCode,
        Self::Day,
        Self::DayOfWeek,
        Self::DayOfYear,
        Self::WeekOfYear,
        Self::YearOfWeek,
        Self::DaysInWeek,
        Self::DaysInMonth,
        Self::DaysInYear,
        Self::MonthsInYear,
        Self::InLeapYear,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::CalendarId => "get calendarId",
            Self::Era => "get era",
            Self::EraYear => "get eraYear",
            Self::Year => "get year",
            Self::Month => "get month",
            Self::MonthCode => "get monthCode",
            Self::Day => "get day",
            Self::DayOfWeek => "get dayOfWeek",
            Self::DayOfYear => "get dayOfYear",
            Self::WeekOfYear => "get weekOfYear",
            Self::YearOfWeek => "get yearOfWeek",
            Self::DaysInWeek => "get daysInWeek",
            Self::DaysInMonth => "get daysInMonth",
            Self::DaysInYear => "get daysInYear",
            Self::MonthsInYear => "get monthsInYear",
            Self::InLeapYear => "get inLeapYear",
        }
    }

    pub(super) fn get(self, PlainDate { date, calendar }: PlainDate) -> Value {
        if self == Self::CalendarId {
            return Value::String(calendar.name().into());
        }
        if let Some(icu) = calendar.icu_date(date) {
            return match self {
                Self::CalendarId => unreachable!("calendar identifier handled above"),
                Self::Era => icu.year().era().map_or(Value::Undefined, |era| {
                    Value::String(era.era.as_str().into())
                }),
                Self::EraYear => icu
                    .year()
                    .era()
                    .map_or(Value::Undefined, |era| Value::Number(f64::from(era.year))),
                Self::Year => Value::Number(f64::from(icu.year().extended_year())),
                Self::Month => Value::Number(f64::from(icu.month().ordinal)),
                Self::MonthCode => Value::String(month_code(icu.month().to_input()).into()),
                Self::Day => Value::Number(f64::from(icu.day_of_month().0)),
                Self::DayOfWeek => Value::Number(date.day_of_week() as f64),
                Self::DayOfYear => Value::Number(f64::from(icu.day_of_year().0)),
                Self::WeekOfYear | Self::YearOfWeek => Value::Undefined,
                Self::DaysInWeek => Value::Number(7.0),
                Self::DaysInMonth => Value::Number(f64::from(icu.days_in_month())),
                Self::DaysInYear => Value::Number(f64::from(icu.days_in_year())),
                Self::MonthsInYear => Value::Number(f64::from(icu.months_in_year())),
                Self::InLeapYear => Value::Bool(icu.is_in_leap_year()),
            };
        }
        let integer = match self {
            Self::CalendarId => unreachable!("calendar identifier handled above"),
            Self::Era | Self::EraYear => return Value::Undefined,
            Self::Year => date.year,
            Self::Month => date.month,
            Self::MonthCode => return Value::String(format!("M{:02}", date.month).into()),
            Self::Day => date.day,
            Self::DayOfWeek => date.day_of_week(),
            Self::DayOfYear => date.day_of_year(),
            Self::WeekOfYear => date.iso_week().0,
            Self::YearOfWeek => date.iso_week().1,
            Self::DaysInWeek => 7,
            Self::DaysInMonth => days_in_month(date.year, date.month),
            Self::DaysInYear => 365 + i64::from(leap_year(date.year)),
            Self::MonthsInYear => 12,
            Self::InLeapYear => return Value::Bool(leap_year(date.year)),
        };
        Value::Number(integer as f64)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PlainDateBuiltin {
    Constructor,
    From,
    Compare,
    Get(DateGetter),
    Equals,
    Add,
    Subtract,
    Until,
    Since,
    With,
    WithCalendar,
    ToPlainDateTime,
    ToPlainYearMonth,
    ToPlainMonthDay,
    ToZonedDateTime,
    ToString,
    ToLocaleString,
    ToJson,
    ValueOf,
}

impl PlainDateBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PlainDate", 3),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Get(getter) => (getter.name(), 0),
            Self::Equals => ("equals", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Until => ("until", 1),
            Self::Since => ("since", 1),
            Self::With => ("with", 1),
            Self::WithCalendar => ("withCalendar", 1),
            Self::ToPlainDateTime => ("toPlainDateTime", 0),
            Self::ToPlainYearMonth => ("toPlainYearMonth", 0),
            Self::ToPlainMonthDay => ("toPlainMonthDay", 0),
            Self::ToZonedDateTime => ("toZonedDateTime", 1),
            Self::ToString => ("toString", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ToJson => ("toJSON", 0),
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
            Self::Constructor => return context.type_error("Temporal.PlainDate requires new"),
            Self::ValueOf => return context.type_error("use Temporal.PlainDate.compare or equals"),
            Self::From => {
                let plain = to_plain_date(context, first, args.next().unwrap_or(Value::Undefined))?;
                return new_date(context, plain, None);
            }
            Self::Compare => {
                let left = to_plain_date(context, first, Value::Undefined)?;
                let right = to_plain_date(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    Value::Undefined,
                )?;
                return Ok(Value::Number(left.date.cmp(&right.date) as i8 as f64));
            }
            _ => {}
        }
        let Some(plain) = as_plain_date(&receiver) else {
            return context.type_error("Temporal.PlainDate method requires a PlainDate receiver");
        };
        match self {
            Self::Get(getter) => Ok(getter.get(plain)),
            Self::ToLocaleString => context.format_temporal_locale(
                receiver,
                vec![first, args.next().unwrap_or(Value::Undefined)],
            ),
            Self::ToJson => Ok(plain.format(ShowCalendar::Auto)),
            Self::ToString => Ok(plain.format(ShowCalendar::read(context, first)?)),
            Self::ToPlainDateTime => {
                let time = time_or_midnight(context, first)?;
                let date_time = PlainDateTime::checked(context, plain, time)?;
                new_date_time(context, date_time, None)
            }
            Self::ToPlainYearMonth => {
                let month = PlainYearMonth::from_date(plain);
                new_year_month(context, month, None)
            }
            Self::ToPlainMonthDay => {
                let month_day = PlainMonthDay::from_date(context, plain, Overflow::Constrain)?;
                new_month_day(context, month_day, None)
            }
            Self::ToZonedDateTime => {
                let (zone, time) = if is_object(&first) {
                    let zone = context.get(&first, "timeZone")?;
                    if matches!(zone, Value::Undefined) {
                        (Zone::from_value(context, first, false)?, None)
                    } else {
                        let zone = Zone::from_value(context, zone, false)?;
                        let time = context.get(&first, "plainTime")?;
                        let time = if matches!(time, Value::Undefined) {
                            None
                        } else {
                            Some(time_or_midnight(context, time)?)
                        };
                        (zone, time)
                    }
                } else {
                    (Zone::from_value(context, first, false)?, None)
                };
                let zoned = ZonedDateTime::from_wall_time(
                    context,
                    plain,
                    time,
                    zone,
                    Disambiguation::Compatible,
                )?;
                new_zoned(context, zoned, None)
            }
            Self::Add | Self::Subtract => {
                let (years, months, weeks, days) = to_duration(context, first)?.date_parts();
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let sign = if self == Self::Add { 1 } else { -1 };
                let date = add_date(
                    context,
                    plain,
                    years * sign,
                    months * sign,
                    (7 * weeks + days) * sign,
                    overflow,
                )?;
                new_date(
                    context,
                    PlainDate::checked(context, date, plain.calendar)?,
                    None,
                )
            }
            Self::Until | Self::Since => {
                let other = to_plain_date(context, first, Value::Undefined)?;
                if plain.calendar != other.calendar {
                    return context.range_error("Temporal.PlainDate calendars must match");
                }
                let options = args.next().unwrap_or(Value::Undefined);
                difference(context, plain, other.date, options, self == Self::Since)
            }
            Self::Equals => {
                let other = to_plain_date(context, first, Value::Undefined)?;
                Ok(Value::Bool(
                    other.date == plain.date && other.calendar == plain.calendar,
                ))
            }
            Self::WithCalendar => {
                let calendar = calendar_identifier(context, &first)?;
                new_date(context, PlainDate { calendar, ..plain }, None)
            }
            Self::With => {
                let result = with_fields(
                    context,
                    plain,
                    first,
                    args.next().unwrap_or(Value::Undefined),
                )?;
                new_date(context, result, None)
            }
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

pub(super) fn add_date(
    context: &Context,
    plain: PlainDate,
    years: i64,
    months: i64,
    days: i64,
    overflow: Overflow,
) -> Result<IsoDate> {
    let date = plain.date;
    if (years != 0 || months != 0)
        && let Some(icu) = plain.calendar.icu_date(date)
    {
        use icu_calendar::{options::DateAddOptions, types::DateDuration};
        let (Ok(absolute_years), Ok(absolute_months)) = (
            u32::try_from(years.unsigned_abs()),
            u32::try_from(months.unsigned_abs()),
        ) else {
            return context.range_error("date exceeds the Temporal limit");
        };
        let duration = DateDuration {
            is_negative: years < 0 || months < 0,
            years: absolute_years,
            months: absolute_months,
            ..Default::default()
        };
        let mut options = DateAddOptions::default();
        options.overflow = Some(super::calendar::icu_overflow(overflow));
        let Ok(shifted) = icu.try_added_with_options(duration, options) else {
            return context.range_error("invalid resulting Temporal calendar date");
        };
        return Ok(super::calendar::iso_date(&shifted).add_days(days));
    }
    let shifted = date.shift_months_constrained(years, months);
    if overflow == Overflow::Reject && date.day != shifted.day {
        return context.range_error("day exceeds the maximum day in the target month");
    }
    Ok(shifted.add_days(days))
}

pub(super) fn as_plain_date(value: &Value) -> Option<PlainDate> {
    match value {
        Value::Object(object) => object.plain_date_state().copied(),
        _ => None,
    }
}

pub(super) fn new_date(
    context: &mut Context,
    plain: PlainDate,
    new_target: Option<&Value>,
) -> Result<Value> {
    let prototype = match new_target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.plain_date_prototype().clone()));
    Ok(Value::Object(Object::plain_date(prototype, plain)))
}

fn to_plain_date(context: &mut Context, value: Value, options: Value) -> Result<PlainDate> {
    if let Some(date) = as_plain_date(&value) {
        overflow_option(context, options)?;
        return Ok(date);
    }
    if let Value::Object(object) = &value
        && let Some(date_time) = object.plain_date_time_state()
    {
        overflow_option(context, options)?;
        return Ok(date_time.date);
    }
    if let Value::Object(object) = &value
        && let Some(zoned) = object.zoned_date_time_state()
    {
        overflow_option(context, options)?;
        return Ok(zoned.local().date);
    }
    if is_object(&value) {
        let calendar = calendar_with_default(context, &value)?;
        let fields = DateFields::read(context, &value, calendar)?;
        let overflow = overflow_option(context, options)?;
        return fields.resolve(context, calendar, overflow);
    }
    let parsed = match value {
        Value::String(text) => parse::plain_date(&text),
        Value::Utf16String(_) => None,
        _ => {
            return context
                .type_error("expected a Temporal.PlainDate, date fields, or date string");
        }
    };
    let Some((date, calendar)) = parsed else {
        return context.range_error("invalid Temporal.PlainDate string");
    };
    overflow_option(context, options)?;
    PlainDate::checked(context, date, calendar)
}

pub(super) fn calendar_with_default(context: &mut Context, value: &Value) -> Result<Calendar> {
    if let Some(calendar) = calendar_slot(value) {
        return Ok(calendar);
    }
    let calendar = context.get(value, "calendar")?;
    if matches!(calendar, Value::Undefined) {
        return Ok(Calendar::Iso8601);
    }
    calendar_identifier(context, &calendar)
}

fn with_fields(
    context: &mut Context,
    date: PlainDate,
    input: Value,
    options: Value,
) -> Result<PlainDate> {
    require_partial(context, &input)?;
    let mut fields = DateFields::read(context, &input, date.calendar)?;
    if fields.empty() {
        return context.type_error("partial Temporal date object has no date fields");
    }
    fields.merge_defaults(date);
    let overflow = overflow_option(context, options)?;
    fields.resolve(context, date.calendar, overflow)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Overflow {
    Constrain,
    Reject,
}

pub(super) fn overflow_option(context: &mut Context, options: Value) -> Result<Overflow> {
    match option(context, options, "overflow")?.as_deref() {
        None | Some("constrain") => Ok(Overflow::Constrain),
        Some("reject") => Ok(Overflow::Reject),
        _ => context.range_error("invalid Temporal overflow option"),
    }
}

pub(super) struct MonthCode {
    number: u8,
    leap: bool,
}

impl MonthCode {
    pub(super) fn to_icu(self) -> icu_calendar::types::Month {
        if self.leap {
            icu_calendar::types::Month::leap(self.number)
        } else {
            icu_calendar::types::Month::new(self.number)
        }
    }

    fn from_icu(month: icu_calendar::types::Month) -> Self {
        Self {
            number: month.number(),
            leap: month.is_leap(),
        }
    }

    fn read(context: &mut Context, value: Value) -> Result<Self> {
        let value = context.to_primitive(value, Some(PrimitiveHint::String))?;
        let text = match value {
            Value::String(text) => text,
            Value::Utf16String(_) => return context.range_error("invalid month code syntax"),
            _ => return context.type_error("Temporal month code must be a string"),
        };
        match text.as_bytes() {
            [b'M', a @ b'0'..=b'9', b @ b'0'..=b'9', suffix @ ..]
                if matches!(suffix, [] | [b'L']) =>
            {
                Ok(Self {
                    number: 10 * (a - b'0') + (b - b'0'),
                    leap: !suffix.is_empty(),
                })
            }
            _ => context.range_error("invalid month code syntax"),
        }
    }
}

#[derive(Default)]
pub(super) struct DateFields {
    pub(super) day: Option<f64>,
    pub(super) era: Option<Rc<str>>,
    pub(super) era_year: Option<f64>,
    pub(super) month: Option<f64>,
    pub(super) month_code: Option<MonthCode>,
    pub(super) year: Option<f64>,
}

impl DateFields {
    pub(super) fn read(context: &mut Context, item: &Value, calendar: Calendar) -> Result<Self> {
        let mut fields = Self {
            day: number_field(context, item, "day", true)?,
            ..Self::default()
        };
        fields.read_era(context, item, calendar)?;
        fields.month = number_field(context, item, "month", true)?;
        fields.month_code = Self::read_month_code(context, item)?;
        fields.year = number_field(context, item, "year", false)?;
        Ok(fields)
    }

    pub(super) fn read_era(
        &mut self,
        context: &mut Context,
        item: &Value,
        calendar: Calendar,
    ) -> Result<()> {
        if calendar.uses_eras() {
            let era = context.get(item, "era")?;
            if !matches!(era, Value::Undefined) {
                self.era = Some(context.coerce_string(era)?);
            }
            self.era_year = number_field(context, item, "eraYear", false)?;
        }
        Ok(())
    }

    pub(super) fn read_month_code(
        context: &mut Context,
        item: &Value,
    ) -> Result<Option<MonthCode>> {
        let value = context.get(item, "monthCode")?;
        if matches!(value, Value::Undefined) {
            return Ok(None);
        }
        MonthCode::read(context, value).map(Some)
    }

    pub(super) fn merge_defaults(&mut self, date: PlainDate) {
        if self.year.is_none() && self.era.is_none() && self.era_year.is_none() {
            let year = date
                .calendar
                .icu_date(date.date)
                .map_or(date.date.year, |date| {
                    i64::from(date.year().extended_year())
                });
            self.year = Some(year as f64);
        }
        self.merge_month_day(date);
    }

    pub(super) fn merge_month_day(&mut self, date: PlainDate) {
        if let Some(icu) = date.calendar.icu_date(date.date) {
            self.day.get_or_insert(f64::from(icu.day_of_month().0));
            if self.month.is_none() && self.month_code.is_none() {
                self.month_code = Some(MonthCode::from_icu(icu.month().to_input()));
            }
            return;
        }
        self.day.get_or_insert(date.date.day as f64);
        if self.month.is_none() && self.month_code.is_none() {
            self.month = Some(date.date.month as f64);
        }
    }

    pub(super) fn empty(&self) -> bool {
        self.day.is_none()
            && self.era.is_none()
            && self.era_year.is_none()
            && self.month.is_none()
            && self.month_code.is_none()
            && self.year.is_none()
    }

    pub(super) fn resolve(
        self,
        context: &Context,
        calendar: Calendar,
        overflow: Overflow,
    ) -> Result<PlainDate> {
        let date = self.resolve_calendar(context, calendar, overflow)?;
        PlainDate::checked(context, date, calendar)
    }

    pub(super) fn resolve_calendar(
        self,
        context: &Context,
        calendar: Calendar,
        overflow: Overflow,
    ) -> Result<IsoDate> {
        if calendar == Calendar::Iso8601 {
            self.resolve_iso(context, overflow)
        } else {
            calendar.resolve_icu(context, self, overflow, false)
        }
    }

    pub(super) fn resolve_iso(self, context: &Context, overflow: Overflow) -> Result<IsoDate> {
        let (Some(year), Some(mut day)) = (self.year, self.day) else {
            return context.type_error("Temporal date fields require year and day");
        };
        let mut month = match (self.month, self.month_code) {
            (month, Some(code)) => {
                if code.leap
                    || !(1..=12).contains(&code.number)
                    || month.is_some_and(|month| month != f64::from(code.number))
                {
                    return context.range_error("invalid or conflicting ISO month code");
                }
                f64::from(code.number)
            }
            (Some(month), None) => month,
            _ => return context.type_error("Temporal date fields require month or monthCode"),
        };
        if overflow == Overflow::Constrain {
            month = month.clamp(1.0, 12.0);
            day = day.clamp(1.0, days_in_month(year as i64, month as i64) as f64);
        }
        iso_fields(context, year, month, day)
    }
}

pub(super) fn number_field(
    context: &mut Context,
    item: &Value,
    name: &'static str,
    positive: bool,
) -> Result<Option<f64>> {
    let value = context.get(item, name)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let number = integer(context, value)?;
    if positive && number <= 0.0 {
        return context.range_error(format!("Temporal {name} must be positive"));
    }
    Ok(Some(number))
}

pub(super) fn checked_fields(
    context: &Context,
    year: f64,
    month: f64,
    day: f64,
    calendar: Calendar,
) -> Result<PlainDate> {
    let date = iso_fields(context, year, month, day)?;
    PlainDate::checked(context, date, calendar)
}

pub(super) fn iso_fields(context: &Context, year: f64, month: f64, day: f64) -> Result<IsoDate> {
    if !(-271_821.0..=275_760.0).contains(&year) {
        return context.range_error("year exceeds the Temporal ISO date limit");
    }
    let Some(date) = IsoDate::new(year as i64, month as i64, day as i64) else {
        return context.range_error("invalid ISO date fields");
    };
    Ok(date)
}

impl Context {
    pub(in crate::runtime) fn construct_plain_date(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let year = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let month = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let day = integer(self, args.next().unwrap_or(Value::Undefined))?;
        let calendar = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => Calendar::Iso8601,
            Value::String(text) => match Calendar::canonicalize(&text) {
                Some(calendar) => calendar,
                None => return self.range_error("unknown Temporal calendar"),
            },
            Value::Utf16String(_) => {
                return self.range_error("invalid Temporal calendar identifier");
            }
            _ => return self.type_error("Temporal.PlainDate calendar must be a string"),
        };
        let date = checked_fields(self, year, month, day, calendar)?;
        new_date(self, date, new_target)
    }

    pub(in crate::runtime) fn plain_date_prototype(&self) -> &Rc<Object> {
        use PlainDateBuiltin::*;
        self.plain_date_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                Equals,
                Add,
                Subtract,
                Until,
                Since,
                With,
                WithCalendar,
                ToPlainDateTime,
                ToPlainYearMonth,
                ToPlainMonthDay,
                ToZonedDateTime,
                ToString,
                ToLocaleString,
                ToJson,
                ValueOf,
            ] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    method.name_length().0
                };
                prototype.define(
                    name.into(),
                    NativeFunction::plain_date_builtin(method),
                    false,
                );
            }
            for getter in DateGetter::ALL {
                prototype.define_accessor(
                    getter
                        .name()
                        .strip_prefix("get ")
                        .expect("date accessor name")
                        .into(),
                    NativeFunction::plain_date_builtin(Get(getter)),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.PlainDate");
            prototype
        })
    }
}
