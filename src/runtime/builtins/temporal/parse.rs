use crate::runtime::intl::iso_calendar::IsoDate;
use super::{
    Calendar, ISO_MONTH_DAY_REFERENCE_YEAR, duration::NS_PER_SECOND,
};

pub(super) struct Zoned<'a> {
    pub(super) date: IsoDate,
    pub(super) time: Option<i128>,
    pub(super) zone: Zone<'a>,
    pub(super) offset: super::time_zone::InputOffset,
    pub(super) calendar: Option<&'a str>,
}

pub(super) fn zoned(input: &str) -> Option<Zoned<'_>> {
    use super::time_zone::InputOffset;
    let mut parser = Parser::new(input);
    let date = parser.date()?;
    let mut offset = InputOffset::Wall;
    let time = if parser.date_time_separator() {
        let time = parser.clock(Some(60))?;
        if parser.take(b'Z') || parser.take(b'z') {
            offset = InputOffset::Exact(0);
        } else if matches!(parser.next(), Some(b'+' | b'-')) {
            let start = parser.rest;
            let nanoseconds = parser.offset(Some(59))?;
            let written = &start[..start.len() - parser.rest.len()];
            offset = InputOffset::Match {
                nanoseconds,
                minute_precision: fixed_offset(written).is_some(),
            };
        }
        Some(time)
    } else {
        None
    };
    let (calendar, zone) = parser.annotations_with_zone()?;
    Some(Zoned {
        date,
        time,
        zone: Zone::identifier(zone?)?,
        offset,
        calendar,
    })
}

pub(super) fn instant(input: &str) -> Option<(IsoDate, i128, i128)> {
    let mut parser = Parser::new(input);
    let date = parser.date()?;
    if !parser.date_time_separator() {
        return None;
    }
    let time = parser.clock(Some(60))?;
    let offset = if parser.take(b'Z') || parser.take(b'z') {
        0
    } else {
        parser.offset(Some(59))?
    };
    parser.annotations()?;
    Some((date, time, offset))
}

pub(super) enum Zone<'a> {
    Offset(i128),
    Named(&'a str),
}

impl<'a> Zone<'a> {
    pub(super) fn identifier(input: &'a str) -> Option<Self> {
        if let Some(offset) = fixed_offset(input) {
            return Some(Self::Offset(offset));
        }
        time_zone(input).then_some(Self::Named(input))
    }
}

pub(super) fn zone(input: &str) -> Option<Zone<'_>> {
    if let Some(zone) = Zone::identifier(input) {
        return Some(zone);
    }
    let mut parser = Parser::new(input);
    parser.date()?;
    let mut inline = None;
    if parser.date_time_separator() {
        parser.clock(Some(60))?;
        if parser.take(b'Z') || parser.take(b'z') {
            inline = Some(Zone::Named("UTC"));
        } else if matches!(parser.next(), Some(b'+' | b'-')) {
            let start = parser.rest;
            parser.offset(Some(59))?;
            let offset = &start[..start.len() - parser.rest.len()];
            inline = fixed_offset(offset).map(Zone::Offset);
        }
    }
    let (_, annotation) = parser.annotations_with_zone()?;
    if let Some(annotation) = annotation {
        return Zone::identifier(annotation);
    }
    inline
}

fn fixed_offset(input: &str) -> Option<i128> {
    let mut parser = Parser::new(input);
    let offset = parser.offset(None)?;
    parser.rest.is_empty().then_some(offset)
}

pub(super) fn plain_time(input: &str) -> Option<i128> {
    let mut parser = Parser::new(input);
    if parser.date().is_some() && parser.date_time_separator() {
        return parser.plain_clock();
    }

    let mut parser = Parser::new(input);
    let explicit = parser.take(b'T') || parser.take(b't');
    let time = parser.plain_clock()?;
    if !explicit {
        for goal in [CalendarGoal::YearMonth, CalendarGoal::MonthDay] {
            let mut ambiguous = Parser::new(input);
            if ambiguous.calendar_subject(goal).is_some() && ambiguous.annotations().is_some() {
                return None;
            }
        }
    }
    Some(time)
}

pub(super) fn plain_month_day(input: &str) -> Option<(IsoDate, Calendar)> {
    let mut parser = Parser::new(input);
    if let Some(rest) = parser.rest.strip_prefix("--") {
        parser.rest = rest;
    }
    if let Some(month) = parser.digits(2) {
        parser.take(b'-');
        if let Some(date) = parser
            .digits(2)
            .and_then(|day| IsoDate::new(ISO_MONTH_DAY_REFERENCE_YEAR, month, day))
            && let Some(calendar) = parser.annotations()
        {
            let calendar = Calendar::canonicalize(calendar.unwrap_or("iso8601"))?;
            return (calendar == Calendar::Iso8601).then_some((date, calendar));
        }
    }
    plain_date_time(input).map(|(date, calendar, _)| (date, calendar))
}

pub(super) fn plain_year_month(input: &str) -> Option<(IsoDate, Calendar)> {
    let mut parser = Parser::new(input);
    if let Some(year) = parser.year() {
        parser.take(b'-');
        if let Some(date) = parser
            .digits(2)
            .and_then(|month| IsoDate::new(year, month, 1))
            && let Some(calendar) = parser.annotations()
        {
            let calendar = Calendar::canonicalize(calendar.unwrap_or("iso8601"))?;
            return (calendar == Calendar::Iso8601).then_some((date, calendar));
        }
    }
    plain_date_time(input).map(|(date, calendar, _)| (date, calendar))
}

pub(super) fn plain_date_time(input: &str) -> Option<(IsoDate, Calendar, i128)> {
    let mut parser = Parser::new(input);
    let date = parser.date()?;
    let time = if parser.date_time_separator() {
        parser.local_clock()?
    } else {
        0
    };
    let calendar = parser.annotations()?.unwrap_or("iso8601");
    Some((date, Calendar::canonicalize(calendar)?, time))
}

pub(super) fn plain_date(input: &str) -> Option<(IsoDate, Calendar)> {
    let mut parser = Parser::new(input);
    let date = parser.date()?;
    if parser.date_time_separator() && parser.time_with_offset()? {
        // A UTC designator describes an instant and is forbidden for PlainDate.
        return None;
    }
    let calendar = parser.annotations()?.unwrap_or("iso8601");
    Some((date, Calendar::canonicalize(calendar)?))
}

pub(super) fn relative_date(input: &str) -> Option<(IsoDate, Calendar, bool)> {
    let mut parser = Parser::new(input);
    let date = parser.date()?;
    let utc = parser.date_time_separator() && parser.time_with_offset()?;
    let (calendar, zone) = parser.annotations_with_zone()?;
    let has_zone = zone.is_some();
    if utc && !has_zone {
        return None;
    }
    let calendar = Calendar::canonicalize(calendar.unwrap_or("iso8601"))?;
    Some((date, calendar, has_zone))
}

pub(super) fn offset_nanoseconds(input: &str) -> Option<i128> {
    let mut parser = Parser::new(input);
    let offset = parser.offset(Some(59))?;
    parser.rest.is_empty().then_some(offset)
}

pub(super) fn calendar_string(input: &str) -> Option<&str> {
    // A bare identifier is returned directly for canonicalization.
    if input
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && !matches!(input.as_bytes().get(..2), Some([b'T' | b't', b'0'..=b'9']))
    {
        return Some(input);
    }
    for goal in [
        CalendarGoal::Date,
        CalendarGoal::YearMonth,
        CalendarGoal::MonthDay,
        CalendarGoal::Time,
    ] {
        let mut parser = Parser::new(input);
        if parser.calendar_subject(goal).is_some()
            && let Some(calendar) = parser.annotations()
        {
            return Some(calendar.unwrap_or("iso8601"));
        }
    }
    None
}

#[derive(Clone, Copy)]
enum CalendarGoal {
    Date,
    YearMonth,
    MonthDay,
    Time,
}

struct Parser<'a> {
    rest: &'a str,
}

impl<'a> Parser<'a> {
    fn new(rest: &'a str) -> Self {
        Self { rest }
    }

    fn next(&self) -> Option<u8> {
        self.rest.as_bytes().first().copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.next() == Some(byte) {
            self.rest = &self.rest[1..];
            return true;
        }
        false
    }

    fn digits(&mut self, count: usize) -> Option<i64> {
        let digits = self.rest.as_bytes().get(..count)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.rest = &self.rest[count..];
        Some(
            digits
                .iter()
                .fold(0, |value, &digit| value * 10 + i64::from(digit - b'0')),
        )
    }

    fn year(&mut self) -> Option<i64> {
        if self.take(b'-') {
            let year = self.digits(6)?;
            (year != 0).then_some(-year)
        } else if self.take(b'+') {
            self.digits(6)
        } else {
            self.digits(4)
        }
    }

    fn date(&mut self) -> Option<IsoDate> {
        let year = self.year()?;
        let extended = self.take(b'-');
        let month = self.digits(2)?;
        if extended && !self.take(b'-') {
            return None;
        }
        IsoDate::new(year, month, self.digits(2)?)
    }

    fn date_time_separator(&mut self) -> bool {
        self.take(b'T') || self.take(b't') || self.take(b' ')
    }

    fn time_with_offset(&mut self) -> Option<bool> {
        self.clock(Some(60))?;
        if self.take(b'Z') || self.take(b'z') {
            return Some(true);
        }
        if self.take(b'+') || self.take(b'-') {
            self.clock(Some(59))?;
        }
        Some(false)
    }

    fn plain_clock(&mut self) -> Option<i128> {
        let time = self.local_clock()?;
        self.annotations()?;
        Some(time)
    }

    fn local_clock(&mut self) -> Option<i128> {
        let time = self.clock(Some(60))?;
        if matches!(self.next(), Some(b'+' | b'-')) {
            self.offset(Some(59))?;
        }
        Some(time)
    }

    fn offset(&mut self, seconds_limit: Option<i64>) -> Option<i128> {
        let sign = if self.take(b'+') {
            1
        } else if self.take(b'-') {
            -1
        } else {
            return None;
        };
        self.clock(seconds_limit).map(|time| time * sign)
    }

    fn clock(&mut self, seconds_limit: Option<i64>) -> Option<i128> {
        let hour = self.digits(2)?;
        if hour > 23 {
            return None;
        }
        let mut seconds = hour * 3600;
        let extended = self.take(b':');
        if !(extended || self.next().is_some_and(|byte| byte.is_ascii_digit())) {
            return Some(i128::from(seconds) * NS_PER_SECOND);
        }
        let minute = self.digits(2)?;
        if minute > 59 {
            return None;
        }
        seconds += minute * 60;
        let has_seconds = if extended {
            self.take(b':')
        } else {
            self.next().is_some_and(|byte| byte.is_ascii_digit())
        };
        let mut fraction = 0;
        if has_seconds {
            let second = self.digits(2)?;
            if second > seconds_limit? {
                return None;
            }
            seconds += second.min(59);
            if self.take(b'.') || self.take(b',') {
                let count = self.rest.bytes().take_while(u8::is_ascii_digit).count();
                if !(1..=9).contains(&count) {
                    return None;
                }
                fraction = i128::from(self.digits(count)?) * 10_i128.pow(9 - count as u32);
            }
        }
        Some(i128::from(seconds) * NS_PER_SECOND + fraction)
    }

    fn calendar_subject(&mut self, goal: CalendarGoal) -> Option<()> {
        match goal {
            CalendarGoal::Date => {
                self.date()?;
                if self.date_time_separator() {
                    self.time_with_offset()?;
                }
            }
            CalendarGoal::YearMonth => {
                let year = self.year()?;
                self.take(b'-');
                IsoDate::new(year, self.digits(2)?, 1)?;
            }
            CalendarGoal::MonthDay => {
                if let Some(rest) = self.rest.strip_prefix("--") {
                    self.rest = rest;
                }
                let month = self.digits(2)?;
                self.take(b'-');
                IsoDate::new(ISO_MONTH_DAY_REFERENCE_YEAR, month, self.digits(2)?)?;
            }
            CalendarGoal::Time => {
                let _ = self.take(b'T') || self.take(b't');
                self.time_with_offset()?;
            }
        }
        Some(())
    }

    fn annotations(&mut self) -> Option<Option<&'a str>> {
        self.annotations_with_zone().map(|(calendar, _)| calendar)
    }

    fn annotations_with_zone(&mut self) -> Option<(Option<&'a str>, Option<&'a str>)> {
        let mut calendar = None;
        let mut zone = None;
        let mut calendar_critical = false;
        let mut may_see_zone = true;
        while self.take(b'[') {
            let (annotation, rest) = self.rest.split_once(']')?;
            self.rest = rest;
            let (critical, annotation) = annotation
                .strip_prefix('!')
                .map_or((false, annotation), |value| (true, value));
            if let Some((key, value)) = annotation.split_once('=') {
                if !annotation_key(key) || !annotation_value(value) {
                    return None;
                }
                may_see_zone = false;
                if key == "u-ca" {
                    if calendar.is_some() && (critical || calendar_critical) {
                        return None;
                    }
                    calendar.get_or_insert(value);
                    calendar_critical = critical;
                } else if critical {
                    return None;
                }
            } else {
                if !may_see_zone || !time_zone(annotation) {
                    return None;
                }
                may_see_zone = false;
                zone = Some(annotation);
            }
        }
        self.rest.is_empty().then_some((calendar, zone))
    }
}

fn annotation_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'_'))
        && bytes.all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn annotation_value(value: &str) -> bool {
    value
        .split('-')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn time_zone(zone: &str) -> bool {
    let mut parser = Parser::new(zone);
    if parser.take(b'+') || parser.take(b'-') {
        return parser.clock(None).is_some() && parser.rest.is_empty();
    }
    zone.split('/').all(|segment| {
        let mut bytes = segment.bytes();
        matches!(bytes.next(), Some(b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'.'))
            && !matches!(segment, "." | "..")
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.'))
    })
}
