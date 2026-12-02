use std::{cell::OnceCell, fmt};

use chrono::{Offset, TimeZone as _};
use chrono_tz::Tz;
use icu_calendar::{AnyCalendarKind, Iso, types::RataDie};
use icu_datetime::{
    DateTimeFormatter, DateTimeFormatterPreferences,
    fieldsets::{
        T, YMD,
        builder::{DateFields, FieldSetBuilder, ZoneStyle},
        enums::CompositeFieldSet,
    },
    input::{Date, DateTime, Time, TimeZone, TimeZoneInfo, UtcOffset, ZonedDateTime},
    options::{Length, SubsecondDigits, TimePrecision, YearStyle},
    pattern::{DateTimePattern, FixedCalendarDateTimeNames},
    preferences::{CalendarAlgorithm, HourCycle},
    range::DateRangeFormatter,
};
use icu_locale::{
    Locale,
    extensions::unicode::{Value as UnicodeValue, key},
};
use icu_time::zone::{iana::IanaParserExtended, models::AtTime};
use writeable::{Part, PartsWrite, TryWriteable, Writeable};

use super::options::{Component, Options};
use super::{Context, Result, Value};
use crate::runtime::intl::number_format::render::{DecimalLocale, supported_locale};

pub(super) struct LocaleData {
    pub(super) resolved: String,
    pub(super) calendar: &'static str,
    pub(super) numbering: String,
    pub(super) hour_cycle: &'static str,
    digits: [char; 10],
    english: bool,
    american_english: bool,
    chinese_language: bool,
    preferences: DateTimeFormatterPreferences,
}

impl LocaleData {
    pub(super) fn resolve(
        context: &Context,
        requested: &[Locale],
        calendar: Option<String>,
        numbering: Option<String>,
        hour12: Option<bool>,
        hour_cycle: Option<String>,
    ) -> Result<Self> {
        let decimal = DecimalLocale::resolve(context, requested, numbering)?;
        let mut resolved: Locale = decimal.locale.parse().expect("resolved decimal locale");
        let candidate = requested
            .iter()
            .find(|locale| supported_locale(&locale.id).is_some());
        let mut preferences = DateTimeFormatterPreferences::from(&resolved);
        let ext_calendar = candidate
            .and_then(|locale| locale.extensions.unicode.keywords.get(&key!("ca")))
            .map(ToString::to_string)
            .and_then(|value| calendar_choice(&value));
        let option_calendar = calendar.as_deref().and_then(calendar_choice);
        if let Some((name, algorithm)) = option_calendar.or(ext_calendar) {
            preferences.calendar_algorithm = Some(algorithm);
            if ext_calendar.is_some_and(|(extension, _)| extension == name) {
                resolved
                    .extensions
                    .unicode
                    .keywords
                    .set(key!("ca"), UnicodeValue::try_from_str(name).unwrap());
            }
        }
        let ext_hour = candidate
            .and_then(|locale| locale.extensions.unicode.keywords.get(&key!("hc")))
            .map(ToString::to_string)
            .as_deref()
            .and_then(valid_hour_cycle);
        let hour_option = hour_cycle.as_deref().and_then(valid_hour_cycle);
        let hour_cycle = match hour12 {
            Some(true) => {
                if resolved.id.language.as_str() == "ja" {
                    "h11"
                } else {
                    "h12"
                }
            }
            Some(false) => "h23",
            None => {
                if let Some(extension) =
                    ext_hour.filter(|hour| hour_option.is_none_or(|option| option == *hour))
                {
                    resolved
                        .extensions
                        .unicode
                        .keywords
                        .set(key!("hc"), UnicodeValue::try_from_str(extension).unwrap());
                }
                hour_option
                    .or(ext_hour)
                    .unwrap_or_else(|| default_hour_cycle(preferences))
            }
        };
        preferences.hour_cycle = Some(match hour_cycle {
            "h11" | "h12" => HourCycle::H12,
            _ => HourCycle::H23,
        });
        let numbering = decimal.numbering;
        if let Ok(extension) = format!("und-u-nu-{numbering}").parse::<Locale>() {
            preferences.numbering_system =
                DateTimeFormatterPreferences::from(&extension).numbering_system;
        }
        let calendar = calendar_name(
            AnyCalendarKind::try_new((&preferences).into()).unwrap_or(AnyCalendarKind::Gregorian),
        );
        let english = resolved.id.language.as_str() == "en";
        let american_english = english
            && resolved
                .id
                .region
                .is_none_or(|region| region.as_str() == "US");
        Ok(Self {
            chinese_language: resolved.id.language.as_str() == "zh",
            resolved: resolved.to_string(),
            calendar,
            numbering,
            hour_cycle,
            digits: decimal.digits,
            english,
            american_english,
            preferences,
        })
    }
}

fn calendar_choice(value: &str) -> Option<(&'static str, CalendarAlgorithm)> {
    let value = match value {
        "islamicc" => "islamic-civil",
        "islamic" | "islamic-rgsa" => return None,
        value => value,
    };
    let code = UnicodeValue::try_from_str(value).ok()?;
    let algorithm = CalendarAlgorithm::try_from(&code).ok()?;
    let kind = AnyCalendarKind::try_from(algorithm).ok()?;
    Some((calendar_name(kind), algorithm))
}

fn calendar_name(kind: AnyCalendarKind) -> &'static str {
    match kind {
        AnyCalendarKind::Buddhist => "buddhist",
        AnyCalendarKind::Chinese => "chinese",
        AnyCalendarKind::Coptic => "coptic",
        AnyCalendarKind::Dangi => "dangi",
        AnyCalendarKind::Ethiopian => "ethiopic",
        AnyCalendarKind::EthiopianAmeteAlem => "ethioaa",
        AnyCalendarKind::Hebrew => "hebrew",
        AnyCalendarKind::Indian => "indian",
        AnyCalendarKind::HijriTabularTypeIIFriday => "islamic-civil",
        AnyCalendarKind::HijriTabularTypeIIThursday => "islamic-tbla",
        AnyCalendarKind::HijriUmmAlQura => "islamic-umalqura",
        AnyCalendarKind::Iso => "iso8601",
        AnyCalendarKind::Japanese => "japanese",
        AnyCalendarKind::Persian => "persian",
        AnyCalendarKind::Roc => "roc",
        _ => "gregory",
    }
}

fn valid_hour_cycle(value: &str) -> Option<&'static str> {
    match value {
        "h11" => Some("h11"),
        "h12" => Some("h12"),
        "h23" => Some("h23"),
        "h24" => Some("h24"),
        _ => None,
    }
}

fn default_hour_cycle(preferences: DateTimeFormatterPreferences) -> &'static str {
    let sample = Time::try_new(13, 30, 0, 0).unwrap();
    let pattern = DateTimeFormatter::try_new(preferences, icu_datetime::fieldsets::T::hm())
        .ok()
        .map(|fmt| fmt.format(&sample).pattern().to_string());
    if pattern.is_some_and(|pattern| pattern.contains('h')) {
        "h12"
    } else {
        "h23"
    }
}

pub(super) struct Zone {
    pub(super) label: String,
    id: TimeZone,
    offset: i32,
    named: Option<Tz>,
}

type Zoned = ZonedDateTime<Iso, TimeZoneInfo<AtTime>>;

impl Zone {
    pub(super) fn read(context: &mut Context, value: Value) -> Result<Self> {
        let label = if matches!(value, Value::Undefined) {
            "UTC".into()
        } else {
            context.coerce_string(value)?.to_string()
        };
        if let Some(offset) = offset_seconds(&label) {
            let (hours, minutes) = (
                offset.unsigned_abs() / 3600,
                offset.unsigned_abs() / 60 % 60,
            );
            let sign = if offset < 0 { '-' } else { '+' };
            return Ok(Self {
                label: format!("{sign}{hours:02}:{minutes:02}"),
                id: TimeZone::UNKNOWN,
                offset,
                named: None,
            });
        }
        let zone = IanaParserExtended::new().parse(&label);
        if zone.time_zone.is_unknown() {
            return context.range_error("invalid Intl.DateTimeFormat timeZone");
        }
        let named = zone
            .normalized
            .parse::<Tz>()
            .or_else(|_| zone.canonical.parse::<Tz>())
            .ok();
        Ok(Self {
            label: zone.normalized.into(),
            id: zone.time_zone,
            offset: 0,
            named,
        })
    }

    fn at(&self, timestamp: i64, local_input: bool) -> Zoned {
        let offset = if local_input {
            0
        } else {
            self.named.map_or(self.offset, |zone| {
                let seconds = timestamp
                    .div_euclid(1000)
                    .clamp(-8_000_000_000_000, 8_000_000_000_000);
                let utc = chrono::DateTime::from_timestamp(seconds, 0)
                    .expect("bounded timezone timestamp");
                zone.offset_from_utc_datetime(&utc.naive_utc())
                    .fix()
                    .local_minus_utc()
            })
        };
        let local = timestamp + i64::from(offset) * 1000;
        let days = local.div_euclid(86_400_000);
        let wall = local.rem_euclid(86_400_000);
        let date = Date::from_rata_die(RataDie::new(days + 719_163), Iso);
        let time = Time::try_new(
            (wall / 3_600_000) as u8,
            (wall / 60_000 % 60) as u8,
            (wall / 1000 % 60) as u8,
            (wall % 1000) as u32 * 1_000_000,
        )
        .expect("valid wall time");
        let zone = self
            .id
            .with_offset(Some(UtcOffset::from_seconds_unchecked(offset)))
            .at_date_time(DateTime { date, time });
        Zoned { date, time, zone }
    }
}

fn offset_seconds(label: &str) -> Option<i32> {
    let (&sign, fields) = label.as_bytes().split_first()?;
    let sign = match sign {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let pair = |digits: &[u8]| {
        let [a, b] = digits else { return None };
        (a.is_ascii_digit() && b.is_ascii_digit())
            .then(|| i32::from(a - b'0') * 10 + i32::from(b - b'0'))
    };
    let (hours, minutes) = match fields {
        [_, _] => (pair(fields)?, 0),
        [_, _, _, _] => (pair(&fields[..2])?, pair(&fields[2..])?),
        [_, _, b':', _, _] => (pair(&fields[..2])?, pair(&fields[3..])?),
        _ => return None,
    };
    (hours < 24 && minutes < 60).then_some(sign * (hours * 60 + minutes) * 60)
}

pub(super) struct Renderer {
    single: DateTimeFormatter<CompositeFieldSet>,
    settings: CompositeFieldSet,
    range: OnceCell<Option<DateRangeFormatter<CompositeFieldSet>>>,
    day_period: Option<(FixedCalendarDateTimeNames<(), T>, DateTimePattern)>,
}

impl Renderer {
    pub(super) fn new(context: &Context, locale: &LocaleData, options: &Options) -> Result<Self> {
        let settings = fields(options);
        let Ok(single) = DateTimeFormatter::try_new(locale.preferences, settings) else {
            return context.range_error("date and time formatting data unavailable");
        };
        Ok(Self {
            single,
            settings,
            range: OnceCell::new(),
            day_period: options.field(Component::DayPeriod).and_then(|width| {
                let pattern: DateTimePattern = match width {
                    "narrow" => "BBBBB",
                    "long" => "BBBB",
                    _ => "B",
                }
                .parse()
                .ok()?;
                let mut names =
                    FixedCalendarDateTimeNames::<(), T>::try_new(locale.preferences).ok()?;
                names.include_for_pattern(&pattern).ok()?;
                Some((names, pattern))
            }),
        })
    }

    pub(super) fn format(
        &self,
        locale: &LocaleData,
        zone: &Zone,
        options: &Options,
        timestamp: i64,
        local_input: bool,
    ) -> Vec<DatePart> {
        let input = zone.at(timestamp, local_input);
        let mut parts = collect(&self.single.format(&input));
        adjust(&mut parts, locale, options);
        if locale.chinese_language
            && locale.calendar == "chinese"
            && options.field(Component::Year).is_some()
            && Component::ALL
                .into_iter()
                .all(|field| field == Component::Year || options.field(field).is_none())
            && options.fraction.is_none()
        {
            use_chinese_year_name(&mut parts, locale);
        }
        if let Some((names, pattern)) = &self.day_period
            && let Ok(period) = names
                .with_pattern_unchecked(pattern)
                .format(&input.time)
                .try_write_to_string()
        {
            let period = if locale.english && matches!(period.as_ref(), "AM" | "PM" | "a" | "p") {
                english_day_period(
                    input.time,
                    options.field(Component::DayPeriod) == Some("narrow"),
                )
            } else {
                period.as_ref()
            };
            if let Some(index) = parts.iter().position(|part| part.kind == "dayPeriod") {
                parts[index].text = period.into();
                if locale.english && index > 0 && parts[index - 1].kind == "literal" {
                    parts[index - 1].text = parts[index - 1].text.replace('\u{202f}', " ");
                }
            } else if parts.is_empty() {
                parts.push(DatePart::new("dayPeriod", period));
            }
        }
        parts
    }

    pub(super) fn format_range(
        &self,
        locale: &LocaleData,
        zone: &Zone,
        options: &Options,
        start: i64,
        end: i64,
        local_input: bool,
    ) -> Vec<DatePart> {
        let first = self.format(locale, zone, options, start, local_input);
        let last = self.format(locale, zone, options, end, local_input);
        if first == last {
            return first;
        }
        if locale.american_english
            && let Some((prefix, suffix)) = compact_date_range(&first, &last, options)
        {
            return join_range(&first, &last, prefix, suffix, "\u{2009}–\u{2009}");
        }
        let filtered_time = options.field(Component::Hour).is_none()
            && (options.field(Component::Minute).is_some()
                || options.field(Component::Second).is_some()
                || options.fraction.is_some());
        let mut result = if !filtered_time
            && let Some(range) = self
                .range
                .get_or_init(|| DateRangeFormatter::try_new(locale.preferences, self.settings).ok())
        {
            let mut parts =
                collect(&range.format(&zone.at(start, local_input), &zone.at(end, local_input)));
            adjust(&mut parts, locale, options);
            parts
        } else {
            Vec::new()
        };
        if result.is_empty() || result == first || result == last {
            let separator = if locale.english {
                "\u{2009}–\u{2009}"
            } else {
                " – "
            };
            return join_range(&first, &last, 0, 0, separator);
        }
        assign_range_sources(&mut result, &first, &last);
        result
    }
}

fn use_chinese_year_name(parts: &mut Vec<DatePart>, locale: &LocaleData) {
    let Some(year) = parts
        .iter()
        .find(|part| part.kind == "relatedYear")
        .cloned()
    else {
        return;
    };
    let digits: String = year
        .text
        .chars()
        .map(|ch| {
            locale
                .digits
                .iter()
                .position(|digit| *digit == ch)
                .map_or(ch, |index| char::from(b'0' + index as u8))
        })
        .collect();
    let Ok(number) = digits.parse::<i32>() else {
        return;
    };
    let cycle = (number - 4).rem_euclid(60) as usize;
    let name: String = [
        "甲乙丙丁戊己庚辛壬癸".chars().nth(cycle % 10).unwrap(),
        "子丑寅卯辰巳午未申酉戌亥".chars().nth(cycle % 12).unwrap(),
    ]
    .into_iter()
    .collect();
    *parts = vec![
        year,
        DatePart::new("yearName", &name),
        DatePart::literal("年"),
    ];
}

fn compact_date_range(
    first: &[DatePart],
    last: &[DatePart],
    options: &Options,
) -> Option<(usize, usize)> {
    // A single local date is shared when a date-time range varies only in clock fields.
    let time_start = |parts: &[DatePart]| {
        parts
            .iter()
            .position(|part| matches!(part.kind, "hour" | "minute" | "second" | "dayPeriod"))
    };
    match (time_start(first), time_start(last)) {
        (Some(start), Some(end)) if start > 0 && first[..start] == last[..end] => Some((start, 0)),
        (None, None)
            if matches!(
                options.field(Component::Month),
                Some("short" | "long" | "narrow")
            ) =>
        {
            let year_or_era =
                |part: &&DatePart| matches!(part.kind, "year" | "relatedYear" | "yearName" | "era");
            if !first
                .iter()
                .filter(year_or_era)
                .eq(last.iter().filter(year_or_era))
            {
                return None;
            }
            let prefix = first
                .iter()
                .zip(last)
                .take_while(|(first, last)| first == last)
                .count();
            let suffix = first[prefix..]
                .iter()
                .rev()
                .zip(last[prefix..].iter().rev())
                .take_while(|(first, last)| first == last)
                .count();
            (prefix + suffix > 0).then_some((prefix, suffix))
        }
        _ => None,
    }
}

fn join_range(
    first: &[DatePart],
    last: &[DatePart],
    prefix: usize,
    suffix: usize,
    separator: &str,
) -> Vec<DatePart> {
    let mut parts = first[..prefix].to_vec();
    for (side, source) in [(first, "startRange"), (last, "endRange")] {
        if source == "endRange" {
            parts.push(DatePart::literal(separator));
        }
        parts.extend(
            side[prefix..side.len() - suffix]
                .iter()
                .cloned()
                .map(|mut part| {
                    part.source = source;
                    part
                }),
        );
    }
    parts.extend_from_slice(&last[last.len() - suffix..]);
    parts
}

// The ICU data baked for English's regular time skeletons contains AM/PM
// but omits the English flexible day periods requested explicitly by ECMA-402.
fn english_day_period(time: Time, narrow: bool) -> &'static str {
    match time.hour.number() {
        0..=11 => "in the morning",
        12 if time.minute.is_zero() && time.second.is_zero() && time.subsecond.is_zero() => {
            if narrow {
                "n"
            } else {
                "noon"
            }
        }
        12..=17 => "in the afternoon",
        18..=20 => "in the evening",
        _ => "at night",
    }
}

fn fields(options: &Options) -> CompositeFieldSet {
    use Component::*;
    let has = |field| options.field(field).is_some();
    let mut builder = FieldSetBuilder::new();
    builder.length = Some(
        match options
            .date_style
            .as_deref()
            .or_else(|| options.field(Month))
            .or_else(|| options.field(Weekday))
        {
            Some("full" | "long") => Length::Long,
            Some("medium" | "short") if options.date_style.as_deref() != Some("short") => {
                Length::Medium
            }
            _ => Length::Short,
        },
    );
    builder.date_fields = if let Some(style) = options.date_style.as_deref() {
        Some(if style == "full" {
            DateFields::YMDE
        } else {
            DateFields::YMD
        })
    } else {
        match (has(Year) || has(Era), has(Month), has(Day), has(Weekday)) {
            (false, false, false, false) => None,
            (false, false, false, true) => Some(DateFields::E),
            (false, false, true, false) => Some(DateFields::D),
            (false, false, true, true) => Some(DateFields::DE),
            (false, true, false, false) => Some(DateFields::M),
            (false, true, _, true) => Some(DateFields::MDE),
            (false, true, true, false) => Some(DateFields::MD),
            (true, false, false, false) => Some(DateFields::Y),
            (true, true, false, false) => Some(DateFields::YM),
            (true, _, _, true) => Some(DateFields::YMDE),
            (true, _, _, false) => Some(DateFields::YMD),
        }
    };
    if has(Year) || has(Era) {
        builder.year_style = Some(if has(Era) {
            YearStyle::WithEra
        } else {
            YearStyle::Full
        });
    }
    builder.time_precision = if let Some(style) = options.time_style.as_deref() {
        Some(if style == "short" {
            TimePrecision::Minute
        } else {
            TimePrecision::Second
        })
    } else if let Some(digits) = options.fraction {
        Some(TimePrecision::Subsecond(match digits {
            1 => SubsecondDigits::S1,
            2 => SubsecondDigits::S2,
            _ => SubsecondDigits::S3,
        }))
    } else if has(Second) {
        Some(TimePrecision::Second)
    } else if has(Minute) {
        Some(TimePrecision::Minute)
    } else if has(Hour) || has(DayPeriod) {
        Some(TimePrecision::Hour)
    } else {
        None
    };
    builder.zone_style = match options
        .field(Zone)
        .or_else(|| match options.time_style.as_deref() {
            Some("full") => Some("long"),
            Some("long") => Some("short"),
            _ => None,
        }) {
        Some("long") => Some(ZoneStyle::SpecificLong),
        Some("short") => Some(ZoneStyle::SpecificShort),
        Some("shortOffset") => Some(ZoneStyle::LocalizedOffsetShort),
        Some("longOffset") => Some(ZoneStyle::LocalizedOffsetLong),
        Some("shortGeneric") => Some(ZoneStyle::GenericShort),
        Some("longGeneric") => Some(ZoneStyle::GenericLong),
        _ => None,
    };
    if let Ok(settings) = builder.clone().build_composite() {
        return settings;
    }
    if builder
        .date_fields
        .is_some_and(DateFields::is_calendar_period)
    {
        builder.date_fields = Some(DateFields::YMD);
    }
    builder.build_composite().unwrap_or_else(|_| {
        CompositeFieldSet::Date(icu_datetime::fieldsets::enums::DateFieldSet::YMD(
            YMD::medium(),
        ))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DatePart {
    pub(super) kind: &'static str,
    pub(super) text: String,
    pub(super) source: &'static str,
}

impl DatePart {
    fn new(kind: &'static str, text: &str) -> Self {
        Self {
            kind,
            text: text.into(),
            source: "shared",
        }
    }

    fn literal(text: &str) -> Self {
        Self::new("literal", text)
    }
}

#[derive(Default)]
struct AnnotatedText {
    text: String,
    fields: Vec<(usize, usize, Part)>,
}

impl fmt::Write for AnnotatedText {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.text.push_str(text);
        Ok(())
    }
}

impl PartsWrite for AnnotatedText {
    type SubPartsWrite = Self;
    fn with_part(
        &mut self,
        part: Part,
        mut write: impl FnMut(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        let start = self.text.len();
        write(self)?;
        let end = self.text.len();
        if start != end {
            self.fields.push((start, end, part));
        }
        Ok(())
    }
}

fn collect(value: &impl Writeable) -> Vec<DatePart> {
    let mut output = AnnotatedText::default();
    let _ = value.write_to_parts(&mut output);
    let mut parts = Vec::new();
    let mut cursor = 0;
    output.fields.sort_by_key(|(start, _, _)| *start);
    for &(start, end, part) in &output.fields {
        if part.category != "datetime" || start < cursor {
            continue;
        }
        if start > cursor {
            parts.push(DatePart::literal(&output.text[cursor..start]));
        }
        let fraction = if part.value == "second" {
            output.fields.iter().find(|(fst, last, part)| {
                *fst >= start && *last <= end && *part == icu_decimal::parts::FRACTION
            })
        } else {
            None
        };
        if let Some(&(fraction_start, _, _)) = fraction {
            let decimal_start = output
                .fields
                .iter()
                .find_map(|&(fst, last, part)| {
                    (fst >= start && last == fraction_start && part == icu_decimal::parts::DECIMAL)
                        .then_some(fst)
                })
                .unwrap_or(fraction_start);
            parts.push(DatePart::new("second", &output.text[start..decimal_start]));
            if decimal_start < fraction_start {
                parts.push(DatePart::literal(
                    &output.text[decimal_start..fraction_start],
                ));
            }
            parts.push(DatePart::new(
                "fractionalSecond",
                &output.text[fraction_start..end],
            ));
        } else {
            parts.push(DatePart::new(part.value, &output.text[start..end]));
        }
        cursor = end;
    }
    if cursor < output.text.len() {
        parts.push(DatePart::literal(&output.text[cursor..]));
    }
    parts
}

fn adjust(parts: &mut Vec<DatePart>, locale: &LocaleData, options: &Options) {
    let styled = options.date_style.is_some() || options.time_style.is_some();
    let is_digit = |ch: char| ch.is_numeric() || locale.digits.contains(&ch);
    for part in parts.iter_mut() {
        if part.kind == "hour" {
            let replacement = match (locale.hour_cycle, part.text.as_str()) {
                ("h11", "12") => Some("0"),
                ("h24", "0" | "00") => Some("24"),
                _ => None,
            };
            if let Some(value) = replacement {
                part.text = value.into();
            }
        }
        let requested = Component::ALL
            .into_iter()
            .find(|field| field.name() == part.kind)
            .and_then(|field| options.field(field));
        let short_year = part.kind == "year"
            && locale.american_english
            && options.date_style.as_deref() == Some("short")
            && matches!(locale.calendar, "iso8601" | "gregory");
        if (requested == Some("2-digit") || short_year) && part.text.chars().all(is_digit) {
            if part.text.chars().count() == 1 {
                part.text.insert(0, locale.digits[0]);
            } else if part.kind == "year" {
                let start = part
                    .text
                    .char_indices()
                    .rev()
                    .nth(1)
                    .map_or(0, |(start, _)| start);
                part.text.drain(..start);
            }
        }
        if matches!(
            part.kind,
            "year"
                | "relatedYear"
                | "month"
                | "day"
                | "hour"
                | "minute"
                | "second"
                | "fractionalSecond"
        ) && locale.numbering != "latn"
            && part.text.bytes().any(|byte| byte.is_ascii_digit())
        {
            part.text = part
                .text
                .chars()
                .map(|ch| {
                    ch.to_digit(10)
                        .map_or(ch, |number| locale.digits[number as usize])
                })
                .collect();
        }
        if locale.english && part.kind == "timeZoneName" {
            part.text = part.text.replace('−', "-");
            if matches!(part.text.as_str(), "GMT+0" | "GMT+00:00") {
                part.text = "GMT".into();
            }
        }
        if requested == Some("narrow")
            && matches!(part.kind, "month" | "weekday" | "era")
            && !part.text.chars().any(is_digit)
        {
            if let Some(first) = part.text.chars().next() {
                part.text.truncate(first.len_utf8());
            }
        }
    }
    if matches!(locale.numbering.as_str(), "arab" | "arabext") {
        for index in 1..parts.len().saturating_sub(1) {
            if parts[index].kind == "literal"
                && parts[index].text == "."
                && parts[index - 1].kind == "second"
                && parts[index + 1].kind == "fractionalSecond"
            {
                parts[index].text = "٫".into();
            }
        }
    }
    if locale.english && locale.numbering == "hanidec" {
        for index in 1..parts.len() {
            if parts[index].kind == "dayPeriod" && parts[index - 1].kind == "literal" {
                parts[index - 1].text = parts[index - 1].text.replace('\u{202f}', " ");
            }
        }
    }
    if styled {
        return;
    }
    let wanted = |part: &DatePart| match part.kind {
        "relatedYear" | "yearName" => options.field(Component::Year).is_some(),
        "era" if locale.calendar != "gregory" && locale.calendar != "iso8601" => {
            options.field(Component::Year).is_some() || options.field(Component::Era).is_some()
        }
        "dayPeriod" => {
            options.field(Component::DayPeriod).is_some()
                || options.field(Component::Hour).is_some()
        }
        "fractionalSecond" => options.fraction.is_some(),
        kind => Component::ALL
            .into_iter()
            .any(|field| field.name() == kind && options.field(field).is_some()),
    };
    if parts
        .iter()
        .filter(|part| part.kind != "literal")
        .all(&wanted)
    {
        return;
    }
    let mut filtered = Vec::new();
    let mut literal = None;
    for part in std::mem::take(parts) {
        if part.kind == "literal" {
            literal.get_or_insert(part);
        } else if wanted(&part) {
            if !filtered.is_empty() {
                filtered.extend(literal.take());
            }
            filtered.push(part);
            literal = None;
        }
    }
    *parts = filtered;
}

fn assign_range_sources(parts: &mut [DatePart], first: &[DatePart], last: &[DatePart]) {
    let separator = parts
        .iter()
        .position(|part| part.kind == "literal" && part.text.contains(['–', '—']));
    let mut counts = std::collections::HashMap::new();
    for part in parts.iter() {
        *counts.entry(part.kind).or_insert(0usize) += 1;
    }
    for (index, part) in parts
        .iter_mut()
        .enumerate()
        .filter(|(_, part)| part.kind != "literal")
    {
        part.source = match (first.contains(part), last.contains(part)) {
            (true, false) => "startRange",
            (false, true) => "endRange",
            (true, true) if counts[part.kind] > 1 && separator.is_some() => {
                if index < separator.unwrap() {
                    "startRange"
                } else {
                    "endRange"
                }
            }
            _ => "shared",
        };
    }
    for index in 1..parts.len().saturating_sub(1) {
        if parts[index].kind == "literal" && parts[index - 1].source == parts[index + 1].source {
            parts[index].source = parts[index - 1].source;
        }
    }
}
