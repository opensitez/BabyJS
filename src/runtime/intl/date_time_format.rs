mod options;
mod render;

use std::{cell::RefCell, rc::Rc};

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, PropertyKey, Result, Symbol, Value,
    builtins::date::wall_time_nanoseconds,
    builtins::reflection::define_property,
    intl::intl_collator::{
        arguments, coerce_options, define_tag, locale_matcher, locales::canonicalize_list,
        string_option,
    },
    intl::number_format::render::supported_locale,
    object::{PropertyDescriptor, Prototype},
};
use options::{Component, Options};
use render::{DatePart, LocaleData, Renderer, Zone};

pub(in crate::runtime) use options::Defaults;
pub(in crate::runtime) use options::unicode_option;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DateTimeFormatBuiltin {
    Constructor,
    SupportedLocalesOf,
    GetFormat,
    Format,
    FormatToParts,
    FormatRange,
    FormatRangeToParts,
    ResolvedOptions,
}

pub(in crate::runtime) struct DateTimeFormatState {
    locale: LocaleData,
    zone: Zone,
    options: Options,
    renderer: Renderer,
    pub(in crate::runtime) bound_format: RefCell<Option<Value>>,
}

impl DateTimeFormatBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("DateTimeFormat", 0),
            Self::SupportedLocalesOf => ("supportedLocalesOf", 1),
            Self::GetFormat => ("get format", 0),
            Self::Format => ("", 1),
            Self::FormatToParts => ("formatToParts", 1),
            Self::FormatRange => ("formatRange", 2),
            Self::FormatRangeToParts => ("formatRangeToParts", 2),
            Self::ResolvedOptions => ("resolvedOptions", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Constructor => {
                let formatted = context.construct_date_time_format(args, None)?;
                let constructor = NativeFunction::date_time_format_builtin(Self::Constructor);
                if Context::truthy(&context.ordinary_has_instance(&constructor, &receiver)?) {
                    let key = PropertyKey::Symbol(legacy_symbol(context));
                    let descriptor = PropertyDescriptor {
                        value: Some(formatted),
                        writable: Some(false),
                        enumerable: Some(false),
                        configurable: Some(false),
                        ..Default::default()
                    };
                    if !define_property(context, &receiver, key, descriptor)? {
                        return context
                            .type_error("cannot initialize the Intl.DateTimeFormat receiver");
                    }
                    return Ok(receiver);
                }
                return Ok(formatted);
            }
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let requested = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let supported = requested
                    .into_iter()
                    .filter(|locale| supported_locale(&locale.id).is_some())
                    .map(|locale| string(&locale.to_string()))
                    .collect();
                return Ok(context.create_array(supported));
            }
            _ => {}
        }
        let receiver = if matches!(self, Self::GetFormat | Self::ResolvedOptions) {
            unwrap_legacy_receiver(context, receiver)?
        } else {
            receiver
        };
        let Value::Object(object) = &receiver else {
            return context.type_error("Intl.DateTimeFormat requires a DateTimeFormat receiver");
        };
        let Some(state) = object.date_time_format_state() else {
            return context.type_error("Intl.DateTimeFormat requires a DateTimeFormat receiver");
        };
        match self {
            Self::GetFormat => {
                if let Some(bound) = state.bound_format.borrow().as_ref() {
                    return Ok(bound.clone());
                }
                let bound = context.allocate_anonymous_bound_function(
                    NativeFunction::date_time_format_builtin(Self::Format),
                    receiver.clone(),
                    1,
                );
                *state.bound_format.borrow_mut() = Some(bound.clone());
                context.heap.record_internal_mutation(&receiver);
                Ok(bound)
            }
            Self::ResolvedOptions => Ok(state.resolved_options(context)),
            Self::Format | Self::FormatToParts => {
                let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                let input = if matches!(arg, Value::Undefined) {
                    Input::Number(wall_time_nanoseconds(context).div_euclid(1_000_000) as f64)
                } else {
                    Input::read(context, arg)?
                };
                let parts = state.format(context, input)?;
                Ok(if self == Self::Format {
                    format_text(parts)
                } else {
                    format_parts(context, parts, false)
                })
            }
            Self::FormatRange | Self::FormatRangeToParts => {
                let (start, end) = arguments(args);
                if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
                    return context.type_error(
                        "both arguments to Intl.DateTimeFormat range formatting are required",
                    );
                }
                let start = Input::read(context, start)?;
                let end = Input::read(context, end)?;
                let parts = state.format_range(context, start, end)?;
                Ok(if self == Self::FormatRange {
                    format_text(parts)
                } else {
                    format_parts(context, parts, true)
                })
            }
            _ => unreachable!(),
        }
    }
}

pub(in crate::runtime) fn legacy_symbol(context: &Context) -> Symbol {
    context
        .intl_legacy_symbol
        .get_or_init(|| Symbol::new(Some("IntlLegacyConstructedSymbol".into()), false))
        .clone()
}

fn unwrap_legacy_receiver(context: &mut Context, receiver: Value) -> Result<Value> {
    if matches!(&receiver, Value::Object(object) if object.date_time_format_state().is_some()) {
        return Ok(receiver);
    }
    let constructor = NativeFunction::date_time_format_builtin(DateTimeFormatBuiltin::Constructor);
    if Context::truthy(&context.ordinary_has_instance(&constructor, &receiver)?) {
        let symbol = legacy_symbol(context);
        return context.get_symbol(&receiver, &symbol);
    }
    Ok(receiver)
}

impl Context {
    pub(in crate::runtime) fn date_time_format_prototype(&self) -> &Rc<Object> {
        self.date_time_format_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            let native = NativeFunction::date_time_format_builtin;
            use DateTimeFormatBuiltin::*;
            prototype.define("constructor".into(), native(Constructor), false);
            prototype.define_accessor("format".into(), native(GetFormat), true, false);
            for method in [
                FormatToParts,
                FormatRange,
                FormatRangeToParts,
                ResolvedOptions,
            ] {
                prototype.define(method.name_length().0.into(), native(method), false);
            }
            define_tag(&prototype, "Intl.DateTimeFormat");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_date_time_format(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.date_time_format_prototype().clone())
        })?;
        let state = DateTimeFormatState::read(self, args, Defaults::DateTimeFormat, None)?;
        Ok(Value::Object(Object::date_time_format(prototype, state)))
    }

    pub(in crate::runtime) fn format_date_locale(
        &mut self,
        time: f64,
        args: Vec<Value>,
        defaults: Defaults,
    ) -> Result<Value> {
        if time.is_nan() {
            return Ok(string("Invalid Date"));
        }
        let state = DateTimeFormatState::read(self, args, defaults, None)?;
        Ok(format_text(state.format(self, Input::Number(time))?))
    }

    pub(in crate::runtime) fn format_temporal_locale(
        &mut self,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let input = Input::read(self, receiver)?;
        let defaults = match input.kind() {
            InputKind::Plain(PlainKind::Date | PlainKind::YearMonth | PlainKind::MonthDay) => {
                Defaults::Date
            }
            InputKind::Plain(PlainKind::Time) => Defaults::Time,
            _ => Defaults::Both,
        };
        let state = DateTimeFormatState::read(self, args, defaults, None)?;
        Ok(format_text(state.format(self, input)?))
    }

    pub(in crate::runtime) fn format_zoned_locale(
        &mut self,
        args: Vec<Value>,
        zone: &str,
        calendar: &str,
        nanos: i128,
    ) -> Result<Value> {
        let state = DateTimeFormatState::read(self, args, Defaults::Zoned, Some(zone))?;
        if calendar != "iso8601" && calendar != state.locale.calendar {
            return self.range_error("Temporal calendar does not match the formatter calendar");
        }
        Ok(format_text(state.format(self, Input::Instant(nanos))?))
    }
}

impl DateTimeFormatState {
    fn read(
        context: &mut Context,
        args: Vec<Value>,
        defaults: Defaults,
        forced_zone: Option<&str>,
    ) -> Result<Self> {
        let (locales, options) = arguments(args);
        let requested = canonicalize_list(context, locales)?;
        let options = coerce_options(context, options)?;
        locale_matcher(context, &options)?;
        let calendar = unicode_option(context, &options, "calendar")?;
        let numbering = unicode_option(context, &options, "numberingSystem")?;
        let hour12 = context.get(&options, "hour12")?;
        let hour12 = (!matches!(hour12, Value::Undefined)).then(|| Context::truthy(&hour12));
        let hour_cycle = string_option(
            context,
            &options,
            "hourCycle",
            &["h11", "h12", "h23", "h24"],
        )?;
        let locale =
            LocaleData::resolve(context, &requested, calendar, numbering, hour12, hour_cycle)?;
        let mut zone = context.get(&options, "timeZone")?;
        if let Some(forced) = forced_zone {
            if !matches!(zone, Value::Undefined) {
                return context.type_error(
                    "timeZone is not an option for Temporal.ZonedDateTime locale formatting",
                );
            }
            zone = string(forced);
        }
        let zone = Zone::read(context, zone)?;
        let options = Options::read(context, &options, defaults)?;
        let renderer = Renderer::new(context, &locale, &options)?;
        Ok(Self {
            locale,
            zone,
            options,
            renderer,
            bound_format: RefCell::new(None),
        })
    }

    fn format(&self, context: &Context, input: Input) -> Result<Vec<DatePart>> {
        let timestamp = input.timestamp(context, &self.locale)?;
        let (options, projected) = self.renderer_for(context, input.kind())?;
        let formatter = projected.as_ref().unwrap_or(&self.renderer);
        Ok(formatter.format(
            &self.locale,
            &self.zone,
            &options,
            timestamp,
            input.is_local(),
        ))
    }

    fn format_range(&self, context: &Context, start: Input, end: Input) -> Result<Vec<DatePart>> {
        if start.kind() != end.kind() {
            return context.type_error("Intl.DateTimeFormat requires two values of the same kind");
        }
        let start_time = start.timestamp(context, &self.locale)?;
        let end_time = end.timestamp(context, &self.locale)?;
        let (options, projected) = self.renderer_for(context, start.kind())?;
        let formatter = projected.as_ref().unwrap_or(&self.renderer);
        Ok(formatter.format_range(
            &self.locale,
            &self.zone,
            &options,
            start_time,
            end_time,
            start.is_local(),
        ))
    }

    fn renderer_for(
        &self,
        context: &Context,
        kind: InputKind,
    ) -> Result<(Options, Option<Renderer>)> {
        let options = match kind {
            InputKind::Plain(kind) => self.options.project(context, kind)?,
            InputKind::Instant => self.options.with_instant_defaults(),
            _ => return Ok((self.options.clone(), None)),
        };
        let projected = if options != self.options {
            Some(Renderer::new(context, &self.locale, &options)?)
        } else {
            None
        };
        Ok((options, projected))
    }

    fn resolved_options(&self, context: &Context) -> Value {
        let mut properties = vec![
            ("locale", string(&self.locale.resolved)),
            ("calendar", string(self.locale.calendar)),
            ("numberingSystem", string(&self.locale.numbering)),
            ("timeZone", string(&self.zone.label)),
        ];
        if self.options.includes_hour() {
            let hour_cycle = self.locale.hour_cycle;
            properties.push(("hourCycle", string(hour_cycle)));
            properties.push(("hour12", Value::Bool(matches!(hour_cycle, "h11" | "h12"))));
        }
        if self.options.date_style.is_some() || self.options.time_style.is_some() {
            for (name, value) in [
                ("dateStyle", self.options.date_style.as_deref()),
                ("timeStyle", self.options.time_style.as_deref()),
            ] {
                if let Some(value) = value {
                    properties.push((name, string(value)));
                }
            }
        } else {
            for field in Component::ALL {
                if field == Component::Zone
                    && let Some(digits) = self.options.fraction
                {
                    properties.push(("fractionalSecondDigits", Value::Number(f64::from(digits))));
                }
                if let Some(value) = self.options.field(field) {
                    properties.push((field.name(), string(value)));
                }
            }
        }
        context.host_object(properties)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlainKind {
    Date,
    Time,
    DateTime,
    YearMonth,
    MonthDay,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Number,
    Instant,
    Zoned,
    Plain(PlainKind),
}

enum Input {
    Number(f64),
    Instant(i128),
    Zoned,
    Plain {
        kind: PlainKind,
        timestamp: i64,
        calendar: Option<&'static str>,
    },
}

impl Input {
    fn read(context: &mut Context, value: Value) -> Result<Self> {
        if let Value::Object(object) = &value {
            if let Some(instant) = object.instant_state() {
                return Ok(Self::Instant(instant.0));
            }
            if object.zoned_date_time_state().is_some() {
                return Ok(Self::Zoned);
            }
            if let Some(date_time) = object.plain_date_time_state() {
                return Ok(Self::plain(
                    PlainKind::DateTime,
                    date_time.date.date,
                    date_time.time.0,
                    date_time.date.calendar.name(),
                ));
            }
            if let Some(date) = object.plain_date_state() {
                return Ok(Self::plain(
                    PlainKind::Date,
                    date.date,
                    0,
                    date.calendar.name(),
                ));
            }
            if let Some(time) = object.plain_time_state() {
                return Ok(Self::Plain {
                    kind: PlainKind::Time,
                    timestamp: time.0.div_euclid(1_000_000) as i64,
                    calendar: None,
                });
            }
            if let Some(month) = object.plain_year_month_state() {
                return Ok(Self::plain(
                    PlainKind::YearMonth,
                    month.reference,
                    0,
                    month.calendar.name(),
                ));
            }
            if let Some(day) = object.plain_month_day_state() {
                return Ok(Self::plain(
                    PlainKind::MonthDay,
                    day.reference,
                    0,
                    day.calendar.name(),
                ));
            }
        }
        context.coerce_number(value).map(Self::Number)
    }

    fn plain(
        kind: PlainKind,
        date: crate::runtime::intl::iso_calendar::IsoDate,
        nanos: i128,
        calendar: &'static str,
    ) -> Self {
        let timestamp = date.epoch_days() * 86_400_000 + nanos.div_euclid(1_000_000) as i64;
        Self::Plain {
            kind,
            timestamp,
            calendar: Some(calendar),
        }
    }

    fn kind(&self) -> InputKind {
        match self {
            Self::Number(_) => InputKind::Number,
            Self::Instant(_) => InputKind::Instant,
            Self::Zoned => InputKind::Zoned,
            Self::Plain { kind, .. } => InputKind::Plain(*kind),
        }
    }

    fn is_local(&self) -> bool {
        matches!(self, Self::Plain { .. })
    }

    fn timestamp(&self, context: &Context, locale: &LocaleData) -> Result<i64> {
        match *self {
            Self::Number(number) => clip(context, number),
            Self::Instant(nanos) => Ok(nanos.div_euclid(1_000_000) as i64),
            Self::Zoned => context
                .type_error("Intl.DateTimeFormat requires an instant or plain Temporal value"),
            Self::Plain {
                kind,
                timestamp,
                calendar,
            } => {
                if calendar.is_some_and(|calendar| {
                    calendar != locale.calendar
                        && (calendar != "iso8601"
                            || matches!(kind, PlainKind::YearMonth | PlainKind::MonthDay))
                }) {
                    return context
                        .range_error("Temporal calendar does not match the formatter calendar");
                }
                Ok(timestamp)
            }
        }
    }
}

fn clip(context: &Context, time: f64) -> Result<i64> {
    if time.abs() <= 8_640_000_000_000_000.0 {
        Ok(time as i64)
    } else {
        context.range_error("invalid date value")
    }
}

fn string(value: &str) -> Value {
    Value::String(value.into())
}

fn format_text(parts: Vec<DatePart>) -> Value {
    Value::String(
        parts
            .into_iter()
            .map(|part| part.text)
            .collect::<String>()
            .into(),
    )
}

fn format_parts(context: &Context, parts: Vec<DatePart>, range: bool) -> Value {
    let output = parts
        .into_iter()
        .map(|part| {
            let props = [
                ("type", string(part.kind)),
                ("value", string(&part.text)),
                ("source", string(part.source)),
            ];
            context.host_object(props.into_iter().take(if range { 3 } else { 2 }))
        })
        .collect();
    context.create_array(output)
}
