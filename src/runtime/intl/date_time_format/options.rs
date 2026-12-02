use crate::Vm;

use super::{Context, PlainKind, Result, Value, string_option};

const NUMBER: &[&str] = &["numeric", "2-digit"];
const TEXT: &[&str] = &["narrow", "short", "long"];
const MONTH: &[&str] = &["numeric", "2-digit", "narrow", "short", "long"];
const ZONE: &[&str] = &[
    "short",
    "long",
    "shortOffset",
    "longOffset",
    "shortGeneric",
    "longGeneric",
];
const STYLE: &[&str] = &["full", "long", "medium", "short"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::runtime) enum Defaults {
    DateTimeFormat,
    Date,
    Time,
    Both,
    Zoned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(super) enum Component {
    Weekday,
    Era,
    Year,
    Month,
    Day,
    DayPeriod,
    Hour,
    Minute,
    Second,
    Zone,
}

impl Component {
    pub(super) const ALL: [Self; 10] = [
        Self::Weekday,
        Self::Era,
        Self::Year,
        Self::Month,
        Self::Day,
        Self::DayPeriod,
        Self::Hour,
        Self::Minute,
        Self::Second,
        Self::Zone,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Weekday => "weekday",
            Self::Era => "era",
            Self::Year => "year",
            Self::Month => "month",
            Self::Day => "day",
            Self::DayPeriod => "dayPeriod",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::Zone => "timeZoneName",
        }
    }

    fn allowed(self) -> &'static [&'static str] {
        match self {
            Self::Weekday | Self::Era | Self::DayPeriod => TEXT,
            Self::Month => MONTH,
            Self::Zone => ZONE,
            _ => NUMBER,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Options {
    fields: [Option<String>; 10],
    pub(super) fraction: Option<u8>,
    pub(super) date_style: Option<String>,
    pub(super) time_style: Option<String>,
    defaulted: bool,
}

impl Options {
    pub(super) fn read(context: &mut Context, options: &Value, defaults: Defaults) -> Result<Self> {
        use Component::*;
        let mut fields = [const { None }; 10];
        for field in &Component::ALL[..9] {
            fields[*field as usize] =
                string_option(context, options, field.name(), field.allowed())?;
        }
        let fraction = context.get(options, "fractionalSecondDigits")?;
        let fraction = if matches!(fraction, Value::Undefined) {
            None
        } else {
            let number = context.coerce_number(fraction)?;
            if !(1.0..=3.0).contains(&number) {
                return context.range_error("invalid fractionalSecondDigits option");
            }
            Some(number as u8)
        };
        fields[Zone as usize] = string_option(context, options, Zone.name(), Zone.allowed())?;
        string_option(context, options, "formatMatcher", &["basic", "best fit"])?;
        let date_style = string_option(context, options, "dateStyle", STYLE)?;
        let time_style = string_option(context, options, "timeStyle", STYLE)?;
        let mut defaulted = false;
        if date_style.is_some() || time_style.is_some() {
            if fields.iter().any(Option::is_some) || fraction.is_some() {
                return context.type_error(
                    "dateStyle and timeStyle cannot be combined with date or time fields",
                );
            }
            if (defaults == Defaults::Date && time_style.is_some())
                || (defaults == Defaults::Time && date_style.is_some())
            {
                return context.type_error("incompatible Date locale formatting style");
            }
        } else {
            let matching_date = defaults != Defaults::Time
                && [Weekday, Year, Month, Day]
                    .iter()
                    .any(|field| fields[*field as usize].is_some());
            let matching_time = defaults != Defaults::Date
                && ([DayPeriod, Hour, Minute, Second]
                    .iter()
                    .any(|field| fields[*field as usize].is_some())
                    || fraction.is_some());
            if !matching_date && !matching_time {
                defaulted = true;
                if defaults != Defaults::Time {
                    for field in [Year, Month, Day] {
                        fields[field as usize] = Some("numeric".into());
                    }
                }
                if matches!(defaults, Defaults::Time | Defaults::Both | Defaults::Zoned) {
                    for field in [Hour, Minute, Second] {
                        fields[field as usize] = Some("numeric".into());
                    }
                }
                if defaults == Defaults::Zoned && fields[Zone as usize].is_none() {
                    fields[Zone as usize] = Some("short".into());
                }
            }
        }
        Ok(Self {
            fields,
            fraction,
            date_style,
            time_style,
            defaulted,
        })
    }

    pub(super) fn field(&self, field: Component) -> Option<&str> {
        self.fields[field as usize].as_deref()
    }

    pub(super) fn includes_hour(&self) -> bool {
        self.time_style.is_some() || self.field(Component::Hour).is_some()
    }

    pub(super) fn with_instant_defaults(&self) -> Self {
        let mut options = self.clone();
        if options.defaulted {
            for field in [Component::Hour, Component::Minute, Component::Second] {
                options.fields[field as usize] = Some("numeric".into());
            }
        }
        options
    }

    pub(super) fn project(&self, context: &Context, kind: PlainKind) -> Result<Self> {
        use Component::*;
        let mut options = self.clone();
        let date = kind != PlainKind::Time;
        let time = matches!(kind, PlainKind::Time | PlainKind::DateTime);
        options.fields[Zone as usize] = None;
        if !date {
            options.date_style = None;
            for field in [Weekday, Era, Year, Month, Day] {
                options.fields[field as usize] = None;
            }
        }
        if !time {
            options.time_style = None;
            options.fraction = None;
            for field in [DayPeriod, Hour, Minute, Second] {
                options.fields[field as usize] = None;
            }
        }
        if matches!(options.time_style.as_deref(), Some("full" | "long")) {
            options.time_style = Some("medium".into());
        }
        if matches!(kind, PlainKind::YearMonth | PlainKind::MonthDay) {
            options.fields[Weekday as usize] = None;
            let removed = if kind == PlainKind::YearMonth {
                Day
            } else {
                Year
            };
            options.fields[removed as usize] = None;
            if kind == PlainKind::MonthDay {
                options.fields[Era as usize] = None;
            }
            if let Some(style) = options.date_style.take() {
                let month = match style.as_str() {
                    "full" | "long" => "long",
                    "medium" => "short",
                    _ => "numeric",
                };
                options.fields[Month as usize] = Some(month.into());
                let field = if kind == PlainKind::YearMonth {
                    Year
                } else {
                    Day
                };
                let width = if field == Year && style == "short" {
                    "2-digit"
                } else {
                    "numeric"
                };
                options.fields[field as usize] = Some(width.into());
            }
        }
        if self.defaulted && time {
            for field in [Hour, Minute, Second] {
                options.fields[field as usize] = Some("numeric".into());
            }
        }
        if options.date_style.is_none()
            && options.time_style.is_none()
            && options.fraction.is_none()
            && options.fields.iter().all(Option::is_none)
        {
            return context
                .type_error("the formatter has no fields applicable to this Temporal value");
        }
        Ok(options)
    }
}

pub(in crate::runtime) fn unicode_option(
    context: &mut Context,
    options: &Value,
    name: &str,
) -> Result<Option<String>> {
    let value = string_option(context, options, name, &[])?;
    if value.as_deref().is_some_and(|value| {
        !value.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    }) {
        return context.range_error(format!("invalid {name} option"));
    }
    Ok(value.map(|value| value.to_ascii_lowercase()))
}
