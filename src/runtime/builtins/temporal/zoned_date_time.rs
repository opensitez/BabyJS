use std::rc::Rc;

use crate::Vm;
use num_bigint::BigInt;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::bigint,
    builtins::collection::define_tag, intl::iso_calendar::IsoDate, is_object, object::Prototype,
    primitive::PrimitiveHint,
};
use super::{
    Calendar, ShowCalendar, calendar_identifier,
    clock_format::Precision,
    date_difference::{epoch_ns, zoned_difference},
    duration::{
        Duration, Field, NS_PER_DAY, NS_PER_SECOND, fractional_digits, new_balanced_duration,
        to_duration,
    },
    instant::{Instant, new_instant},
    option, parse,
    plain_date::{
        DateFields, DateGetter, Overflow, PlainDate, add_date, as_plain_date,
        calendar_with_default, new_date, number_field, overflow_option,
    },
    plain_date_time::{PlainDateTime, new_date_time},
    plain_time::{ClockField, ClockFields, PlainTime, new_time, time_or_midnight},
    require_partial,
    rounding::{
        DifferenceUnits, RoundSettings, RoundingMode, clock_round_options, valid_duration_increment,
    },
    time_zone::{
        Disambiguation, InputOffset, OffsetOption, TransitionDirection, Zone, format_offset,
    },
};

#[derive(Clone, Copy)]
pub(in crate::runtime) struct ZonedDateTime {
    pub(super) instant: Instant,
    pub(super) zone: Zone,
    pub(super) calendar: Calendar,
}

impl ZonedDateTime {
    pub(super) fn local(self) -> PlainDateTime {
        let local = self.instant.0 + self.zone.offset(self.instant.0);
        PlainDateTime {
            date: PlainDate {
                date: IsoDate::from_epoch_days(local.div_euclid(NS_PER_DAY) as i64),
                calendar: self.calendar,
            },
            time: PlainTime(local.rem_euclid(NS_PER_DAY)),
        }
    }

    fn from_value(context: &mut Context, value: Value, options: Value) -> Result<Self> {
        if let Some(zoned) = as_zoned(&value) {
            ZonedOptions::read(context, options, OffsetOption::Reject)?;
            return Ok(zoned);
        }
        if is_object(&value) {
            let calendar = calendar_with_default(context, &value)?;
            let (date, time, zone, offset) =
                read_fields(context, &value, calendar, FieldSource::RequireZone)?;
            let zone = zone.expect("a required timeZone cannot be absent");
            let options = ZonedOptions::read(context, options, OffsetOption::Reject)?;
            let date = date.resolve(context, calendar, options.overflow)?;
            let time = time.regulate(context, options.overflow)?;
            return Self::from_local(context, date, Some(time), zone, offset, options);
        }
        let text = match value {
            Value::String(text) => text,
            Value::Utf16String(_) => {
                return context.range_error("invalid Temporal.ZonedDateTime string");
            }
            _ => {
                return context
                    .type_error("expected a Temporal zoned date-time, fields, or string");
            }
        };
        let Some(parsed) = parse::zoned(&text) else {
            return context.range_error("invalid Temporal.ZonedDateTime string");
        };
        Self::from_parsed(context, parsed, options)
    }

    fn from_parsed(
        context: &mut Context,
        parsed: parse::Zoned<'_>,
        options: Value,
    ) -> Result<Self> {
        let zone = Zone::from_parsed(context, parsed.zone)?;
        let Some(calendar) = Calendar::canonicalize(parsed.calendar.unwrap_or("iso8601")) else {
            return context.range_error("unknown Temporal calendar");
        };
        let options = ZonedOptions::read(context, options, OffsetOption::Reject)?;
        let date = PlainDate {
            date: parsed.date,
            calendar,
        };
        Self::from_local(
            context,
            date,
            parsed.time.map(PlainTime),
            zone,
            parsed.offset,
            options,
        )
    }

    fn from_local(
        context: &Context,
        date: PlainDate,
        time: Option<PlainTime>,
        zone: Zone,
        offset: InputOffset,
        options: ZonedOptions,
    ) -> Result<Self> {
        let epoch = if let Some(time) = time {
            let checked = PlainDateTime::checked(context, date, time)?;
            let local = epoch_ns(checked.date.date, checked.time.0);
            zone.resolve(
                context,
                local,
                offset,
                options.disambiguation,
                options.offset,
            )?
        } else {
            zone.start_of_day(context, epoch_ns(date.date, 0))?
        };
        let instant = Instant::checked(context, epoch)?;
        Ok(Self {
            instant,
            zone,
            calendar: date.calendar(),
        })
    }

    pub(super) fn from_wall_time(
        context: &Context,
        date: PlainDate,
        time: Option<PlainTime>,
        zone: Zone,
        disambiguation: Disambiguation,
    ) -> Result<Self> {
        let options = ZonedOptions {
            disambiguation,
            offset: OffsetOption::Reject,
            overflow: Overflow::Constrain,
        };
        Self::from_local(context, date, time, zone, InputOffset::Wall, options)
    }

    pub(super) fn add_duration(
        self,
        context: &Context,
        duration: Duration,
        overflow: Overflow,
        subtract: bool,
    ) -> Result<Self> {
        let (years, months, weeks, days) = duration.calendar_parts();
        let sign = if subtract { -1 } else { 1 };
        let mut epoch = self.instant.0;
        if (years, months, weeks, days) != (0, 0, 0, 0) {
            let local = self.local();
            let date = add_date(
                context,
                local.date,
                sign * years,
                sign * months,
                sign * (weeks * 7 + days),
                overflow,
            )?;
            let date = PlainDate { date, ..local.date };
            let intermediate = Self::from_wall_time(
                context,
                date,
                Some(local.time),
                self.zone,
                Disambiguation::Compatible,
            )?;
            epoch = intermediate.instant.0;
        }
        epoch += duration.elapsed_time() * i128::from(sign);
        let instant = Instant::checked(context, epoch)?;
        Ok(Self { instant, ..self })
    }

    fn difference(
        self,
        context: &mut Context,
        other: Value,
        options: Value,
        since: bool,
    ) -> Result<Value> {
        let other = Self::from_value(context, other, Value::Undefined)?;
        if self.calendar != other.calendar {
            return context.range_error("Temporal.ZonedDateTime calendars must match");
        }
        let settings =
            RoundSettings::for_difference(context, options, since, DifferenceUnits::ZonedDateTime)?;
        if settings.largest <= Field::Days && !self.zone.equivalent(other.zone) {
            return context.range_error("calendar differences require matching time zones");
        }
        if self.instant.0 == other.instant.0 {
            return new_balanced_duration(context, [0; 4], 0, Field::Hours);
        }
        zoned_difference(context, self, other, settings, since)
    }

    fn with_fields(self, context: &mut Context, fields: Value, options: Value) -> Result<Self> {
        require_partial(context, &fields)?;
        let (date, time, _, offset) =
            read_fields(context, &fields, self.calendar, FieldSource::Partial(self))?;
        let options = ZonedOptions::read(context, options, OffsetOption::Prefer)?;
        let date = date.resolve(context, self.calendar, options.overflow)?;
        let time = time.regulate(context, options.overflow)?;
        Self::from_local(context, date, Some(time), self.zone, offset, options)
    }

    fn round(self, context: &mut Context, options: Value) -> Result<Self> {
        let (unit, increment, mode) = clock_round_options(context, options, true)?;
        if !valid_duration_increment(unit, increment) || (unit == Field::Days && increment != 1) {
            return context.range_error("invalid Temporal.ZonedDateTime rounding increment");
        }
        if unit == Field::Nanoseconds && increment == 1 {
            return Ok(self);
        }

        let local = self.local();
        if unit == Field::Days {
            let start = self
                .zone
                .start_of_day(context, epoch_ns(local.date.date, 0))?;
            let end = self
                .zone
                .start_of_day(context, epoch_ns(local.date.date.add_days(1), 0))?;
            // A backward transition across midnight can repeat part of this
            // date after the next date already started. Still round to one of
            // the two original starts of day.
            let progress = self.instant.0.min(end - 1) - start;
            let epoch = start + mode.round(progress, end - start);
            let instant = Instant::checked(context, epoch)?;
            return Ok(Self { instant, ..self });
        }

        let rounded = mode.round(local.time.0, unit.nanoseconds() * i128::from(increment));
        let date = PlainDate {
            date: local.date.date.add_days((rounded / NS_PER_DAY) as i64),
            ..local.date
        };
        let time = PlainTime(rounded % NS_PER_DAY);
        let input = InputOffset::Match {
            nanoseconds: self.zone.offset(self.instant.0),
            minute_precision: false,
        };
        let options = ZonedOptions {
            disambiguation: Disambiguation::Compatible,
            offset: OffsetOption::Prefer,
            overflow: Overflow::Constrain,
        };
        Self::from_local(context, date, Some(time), self.zone, input, options)
    }

    fn start_of_day(self, context: &Context) -> Result<i128> {
        self.zone
            .start_of_day(context, epoch_ns(self.local().date.date, 0))
    }

    fn format(
        self,
        precision: Precision,
        calendar: ShowCalendar,
        offset: bool,
        zone: ShowZone,
    ) -> Value {
        let local = self.local();
        let mut text = format!("{}T", local.date.date);
        precision.write(&mut text, local.time.0);
        if offset {
            let rounded = RoundingMode::HalfExpand
                .round(self.zone.offset(self.instant.0), 60 * NS_PER_SECOND);
            text.push_str(&format_offset(rounded));
        }
        if zone != ShowZone::Never {
            text.push('[');
            if zone == ShowZone::Critical {
                text.push('!');
            }
            text.push_str(&self.zone.identifier());
            text.push(']');
        }
        calendar.write(&mut text, self.calendar);
        Value::String(text.into())
    }

    fn format_options(self, context: &mut Context, options: Value) -> Result<Value> {
        let calendar = ShowCalendar::read(context, options.clone())?;
        let digits = fractional_digits(context, &options)?;
        let print_offset = match option(context, options.clone(), "offset")?.as_deref() {
            None | Some("auto") => true,
            Some("never") => false,
            _ => return context.range_error("invalid Temporal offset display option"),
        };
        let mode = RoundingMode::read(context, options.clone(), RoundingMode::Trunc)?;
        let unit = option(context, options.clone(), "smallestUnit")?;
        let precision = Precision::select(context, unit.as_deref(), digits)?;
        let zone = match option(context, options, "timeZoneName")?.as_deref() {
            None | Some("auto") => ShowZone::Auto,
            Some("never") => ShowZone::Never,
            Some("critical") => ShowZone::Critical,
            _ => return context.range_error("invalid Temporal timeZoneName option"),
        };
        let Some(precision) = precision else {
            return context.range_error("invalid Temporal.ZonedDateTime smallestUnit");
        };
        let instant = Instant::checked(
            context,
            mode.round_epoch(self.instant.0, precision.increment()),
        )?;
        Ok(Self { instant, ..self }.format(precision, calendar, print_offset, zone))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ShowZone {
    Auto,
    Never,
    Critical,
}

struct ZonedOptions {
    disambiguation: Disambiguation,
    offset: OffsetOption,
    overflow: Overflow,
}

impl ZonedOptions {
    fn read(context: &mut Context, options: Value, offset_default: OffsetOption) -> Result<Self> {
        let disambiguation = Disambiguation::read(context, options.clone())?;
        let offset = OffsetOption::read(context, options.clone(), offset_default)?;
        let overflow = overflow_option(context, options)?;
        Ok(Self {
            disambiguation,
            offset,
            overflow,
        })
    }
}

#[derive(Clone, Copy)]
enum FieldSource {
    RequireZone,
    OptionalZone,
    Partial(ZonedDateTime),
}

fn read_fields(
    context: &mut Context,
    value: &Value,
    calendar: Calendar,
    source: FieldSource,
) -> Result<(DateFields, ClockFields, Option<Zone>, InputOffset)> {
    use ClockField::*;
    let mut date = DateFields::default();
    let original = match source {
        FieldSource::Partial(zoned) => Some(zoned.local()),
        _ => None,
    };
    let mut time = original.map_or_else(ClockFields::default, |local| {
        ClockFields(ClockField::ALL.map(|field| local.time.value(field)))
    });

    date.day = number_field(context, value, "day", true)?;
    date.read_era(context, value, calendar)?;
    let mut has_time = false;
    for field in [Hour, Microsecond, Millisecond, Minute] {
        has_time |= time.read_field(context, value, field)?;
    }
    date.month = number_field(context, value, "month", true)?;
    date.month_code = DateFields::read_month_code(context, value)?;
    has_time |= time.read_field(context, value, Nanosecond)?;
    let offset = context.get(value, "offset")?;
    let mut offset = if matches!(offset, Value::Undefined) {
        InputOffset::Wall
    } else {
        let offset = context.to_primitive(offset, Some(PrimitiveHint::String))?;
        let ns = match offset {
            Value::String(text) => parse::offset_nanoseconds(&text),
            Value::Utf16String(_) => None,
            _ => return context.type_error("Temporal offset must be a string"),
        };
        let Some(nanoseconds) = ns else {
            return context.range_error("invalid Temporal UTC offset");
        };
        InputOffset::Match {
            nanoseconds,
            minute_precision: false,
        }
    };
    has_time |= time.read_field(context, value, Second)?;
    let zone = if original.is_some() {
        None
    } else {
        let zone = context.get(value, "timeZone")?;
        match (source, &zone) {
            (FieldSource::OptionalZone, Value::Undefined) => None,
            _ => Some(Zone::from_value(context, zone, false)?),
        }
    };
    date.year = number_field(context, value, "year", false)?;
    if let (FieldSource::Partial(zoned), Some(original)) = (source, original) {
        if matches!(offset, InputOffset::Wall) {
            if !has_time && date.empty() {
                return context.type_error("expected at least one Temporal zoned date-time field");
            }
            offset = InputOffset::Match {
                nanoseconds: zoned.zone.offset(zoned.instant.0),
                minute_precision: false,
            };
        }
        date.merge_defaults(original.date);
    }
    Ok((date, time, zone, offset))
}

pub(super) enum RelativeTo {
    Plain(PlainDate),
    Zoned(ZonedDateTime),
}

pub(super) fn relative_to_option(
    context: &mut Context,
    options: &Value,
) -> Result<Option<RelativeTo>> {
    if matches!(options, Value::Undefined) {
        return Ok(None);
    }
    if !is_object(options) {
        return context.type_error("Temporal options must be an object");
    }
    let value = context.get(options, "relativeTo")?;
    if let Some(zoned) = as_zoned(&value) {
        return Ok(Some(RelativeTo::Zoned(zoned)));
    }
    if let Some(plain) = as_plain_date(&value) {
        return Ok(Some(RelativeTo::Plain(plain)));
    }
    if let Value::Object(object) = &value
        && let Some(date_time) = object.plain_date_time_state()
    {
        return Ok(Some(RelativeTo::Plain(date_time.date)));
    }
    if is_object(&value) {
        let calendar = calendar_with_default(context, &value)?;
        let (date, time, zone, offset) =
            read_fields(context, &value, calendar, FieldSource::OptionalZone)?;
        let date = date.resolve(context, calendar, Overflow::Constrain)?;
        if let Some(zone) = zone {
            let time = time.regulate(context, Overflow::Constrain)?;
            let options = ZonedOptions {
                disambiguation: Disambiguation::Compatible,
                offset: OffsetOption::Reject,
                overflow: Overflow::Constrain,
            };
            let zoned =
                ZonedDateTime::from_local(context, date, Some(time), zone, offset, options)?;
            return Ok(Some(RelativeTo::Zoned(zoned)));
        }
        return Ok(Some(RelativeTo::Plain(date)));
    }
    match value {
        Value::Undefined => Ok(None),
        Value::String(text) => {
            if let Some(zoned) = parse::zoned(&text) {
                return ZonedDateTime::from_parsed(context, zoned, Value::Undefined)
                    .map(|zoned| Some(RelativeTo::Zoned(zoned)));
            }
            let Some((date, calendar, false)) = parse::relative_date(&text) else {
                return context.range_error("invalid Temporal relativeTo date string");
            };
            let plain = PlainDate::checked(context, date, calendar)?;
            Ok(Some(RelativeTo::Plain(plain)))
        }
        Value::Utf16String(_) => context.range_error("invalid Temporal relativeTo date string"),
        _ => context.type_error("Temporal relativeTo must be a date, fields, or string"),
    }
}

fn as_zoned(value: &Value) -> Option<ZonedDateTime> {
    match value {
        Value::Object(object) => object.zoned_date_time_state().copied(),
        _ => None,
    }
}

pub(super) fn new_zoned(
    context: &mut Context,
    zoned: ZonedDateTime,
    target: Option<&Value>,
) -> Result<Value> {
    let prototype = match target {
        Some(target) => context.constructor_prototype(target)?,
        None => None,
    }
    .unwrap_or_else(|| Prototype::Object(context.zoned_date_time_prototype().clone()));
    Ok(Value::Object(Object::zoned_date_time(prototype, zoned)))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ZonedDateTimeBuiltin {
    Constructor,
    From,
    Compare,
    Date(DateGetter),
    Time(ClockField),
    EpochMilliseconds,
    EpochNanoseconds,
    Offset,
    OffsetNanoseconds,
    TimeZoneId,
    HoursInDay,
    Equals,
    Add,
    Subtract,
    Until,
    Since,
    Round,
    With,
    WithCalendar,
    WithTimeZone,
    WithPlainTime,
    StartOfDay,
    GetTimeZoneTransition,
    ToInstant,
    ToPlainDate,
    ToPlainTime,
    ToPlainDateTime,
    ToString,
    ToJson,
    ToLocaleString,
    ValueOf,
}

impl ZonedDateTimeBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("ZonedDateTime", 2),
            Self::From => ("from", 1),
            Self::Compare => ("compare", 2),
            Self::Date(field) => (field.name(), 0),
            Self::Time(field) => (field.getter(), 0),
            Self::EpochMilliseconds => ("get epochMilliseconds", 0),
            Self::EpochNanoseconds => ("get epochNanoseconds", 0),
            Self::Offset => ("get offset", 0),
            Self::OffsetNanoseconds => ("get offsetNanoseconds", 0),
            Self::TimeZoneId => ("get timeZoneId", 0),
            Self::HoursInDay => ("get hoursInDay", 0),
            Self::Equals => ("equals", 1),
            Self::Add => ("add", 1),
            Self::Subtract => ("subtract", 1),
            Self::Until => ("until", 1),
            Self::Since => ("since", 1),
            Self::Round => ("round", 1),
            Self::With => ("with", 1),
            Self::WithCalendar => ("withCalendar", 1),
            Self::WithTimeZone => ("withTimeZone", 1),
            Self::WithPlainTime => ("withPlainTime", 0),
            Self::StartOfDay => ("startOfDay", 0),
            Self::GetTimeZoneTransition => ("getTimeZoneTransition", 1),
            Self::ToInstant => ("toInstant", 0),
            Self::ToPlainDate => ("toPlainDate", 0),
            Self::ToPlainTime => ("toPlainTime", 0),
            Self::ToPlainDateTime => ("toPlainDateTime", 0),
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
            Self::Constructor => return context.type_error("Temporal.ZonedDateTime requires new"),
            Self::ValueOf => {
                return context.type_error("use Temporal.ZonedDateTime.compare or equals");
            }
            Self::From => {
                let zdt = ZonedDateTime::from_value(
                    context,
                    first,
                    args.next().unwrap_or(Value::Undefined),
                )?;
                return new_zoned(context, zdt, None);
            }
            Self::Compare => {
                let left = ZonedDateTime::from_value(context, first, Value::Undefined)?;
                let right = ZonedDateTime::from_value(
                    context,
                    args.next().unwrap_or(Value::Undefined),
                    Value::Undefined,
                )?;
                return Ok(Value::Number(f64::from(
                    left.instant.0.cmp(&right.instant.0) as i8,
                )));
            }
            _ => {}
        }

        let Some(zdt) = as_zoned(&receiver) else {
            return context
                .type_error("Temporal.ZonedDateTime method requires a ZonedDateTime receiver");
        };
        match self {
            Self::Date(getter) => Ok(getter.get(zdt.local().date)),
            Self::Time(getter) => Ok(Value::Number(zdt.local().time.value(getter))),
            Self::EpochMilliseconds => {
                Ok(Value::Number(zdt.instant.0.div_euclid(1_000_000) as f64))
            }
            Self::EpochNanoseconds => Ok(bigint::value(BigInt::from(zdt.instant.0))),
            Self::Offset => Ok(Value::String(
                format_offset(zdt.zone.offset(zdt.instant.0)).into(),
            )),
            Self::OffsetNanoseconds => Ok(Value::Number(zdt.zone.offset(zdt.instant.0) as f64)),
            Self::TimeZoneId => Ok(Value::String(zdt.zone.identifier().into())),
            Self::HoursInDay => {
                let date = zdt.local().date.date;
                let start = zdt.start_of_day(context)?;
                let end = zdt
                    .zone
                    .start_of_day(context, epoch_ns(date.add_days(1), 0))?;
                Ok(Value::Number(
                    (end - start) as f64 / (3600 * NS_PER_SECOND) as f64,
                ))
            }
            Self::Equals => {
                let other = ZonedDateTime::from_value(context, first, Value::Undefined)?;
                Ok(Value::Bool(
                    zdt.instant.0 == other.instant.0
                        && zdt.zone.equivalent(other.zone)
                        && zdt.calendar == other.calendar,
                ))
            }
            Self::Add | Self::Subtract => {
                let duration = to_duration(context, first)?;
                let overflow = overflow_option(context, args.next().unwrap_or(Value::Undefined))?;
                let result =
                    zdt.add_duration(context, duration, overflow, self == Self::Subtract)?;
                new_zoned(context, result, None)
            }
            Self::Until | Self::Since => zdt.difference(
                context,
                first,
                args.next().unwrap_or(Value::Undefined),
                self == Self::Since,
            ),
            Self::Round => {
                let result = zdt.round(context, first)?;
                new_zoned(context, result, None)
            }
            Self::With => {
                let result =
                    zdt.with_fields(context, first, args.next().unwrap_or(Value::Undefined))?;
                new_zoned(context, result, None)
            }
            Self::WithCalendar => {
                let calendar = calendar_identifier(context, &first)?;
                new_zoned(context, ZonedDateTime { calendar, ..zdt }, None)
            }
            Self::WithTimeZone => {
                let zone = Zone::from_value(context, first, false)?;
                new_zoned(context, ZonedDateTime { zone, ..zdt }, None)
            }
            Self::WithPlainTime => {
                let time = if matches!(first, Value::Undefined) {
                    None
                } else {
                    Some(time_or_midnight(context, first)?)
                };
                let result = ZonedDateTime::from_wall_time(
                    context,
                    zdt.local().date,
                    time,
                    zdt.zone,
                    Disambiguation::Compatible,
                )?;
                new_zoned(context, result, None)
            }
            Self::StartOfDay => {
                let instant = Instant::checked(context, zdt.start_of_day(context)?)?;
                new_zoned(context, ZonedDateTime { instant, ..zdt }, None)
            }
            Self::GetTimeZoneTransition => {
                let direction = TransitionDirection::read(context, first)?;
                match zdt.zone.transition(zdt.instant, direction) {
                    Some(instant) => new_zoned(context, ZonedDateTime { instant, ..zdt }, None),
                    None => Ok(Value::Null),
                }
            }
            Self::ToInstant => new_instant(context, zdt.instant, None),
            Self::ToPlainDate => new_date(context, zdt.local().date, None),
            Self::ToPlainTime => new_time(context, zdt.local().time, None),
            Self::ToPlainDateTime => new_date_time(context, zdt.local(), None),
            Self::ToString => zdt.format_options(context, first),
            Self::ToLocaleString => context.format_zoned_locale(
                vec![first, args.next().unwrap_or(Value::Undefined)],
                &zdt.zone.identifier(),
                zdt.calendar.name(),
                zdt.instant.0,
            ),
            Self::ToJson => {
                Ok(zdt.format(Precision::Auto, ShowCalendar::Auto, true, ShowZone::Auto))
            }
            _ => unreachable!("static methods and valueOf dispatch above"),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn construct_zoned_date_time(
        &mut self,
        args: Vec<Value>,
        target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let instant = Instant::from_bigint(self, args.next().unwrap_or(Value::Undefined))?;
        let zone = Zone::from_value(self, args.next().unwrap_or(Value::Undefined), true)?;
        let calendar = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => Some(Calendar::Iso8601),
            Value::String(name) => Calendar::canonicalize(&name),
            Value::Utf16String(_) => None,
            _ => return self.type_error("Temporal.ZonedDateTime calendar must be a string"),
        };
        let Some(calendar) = calendar else {
            return self.range_error("unknown Temporal.ZonedDateTime calendar");
        };
        new_zoned(
            self,
            ZonedDateTime {
                instant,
                zone,
                calendar,
            },
            target,
        )
    }

    pub(in crate::runtime) fn zoned_date_time_prototype(&self) -> &Rc<Object> {
        use ZonedDateTimeBuiltin::*;
        self.zoned_date_time_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                Constructor,
                Equals,
                Add,
                Subtract,
                Until,
                Since,
                Round,
                With,
                WithCalendar,
                WithTimeZone,
                WithPlainTime,
                StartOfDay,
                GetTimeZoneTransition,
                ToInstant,
                ToPlainDate,
                ToPlainTime,
                ToPlainDateTime,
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
                    NativeFunction::zoned_date_time_builtin(method),
                    false,
                );
            }
            for method in DateGetter::ALL
                .into_iter()
                .map(Date)
                .chain(ClockField::ALL.into_iter().map(Time))
                .chain([
                    EpochMilliseconds,
                    EpochNanoseconds,
                    Offset,
                    OffsetNanoseconds,
                    TimeZoneId,
                    HoursInDay,
                ])
            {
                let name = method
                    .name_length()
                    .0
                    .strip_prefix("get ")
                    .expect("zoned date-time accessor");
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::zoned_date_time_builtin(method),
                    true,
                    false,
                );
            }
            define_tag(&prototype, "Temporal.ZonedDateTime");
            prototype
        })
    }
}
