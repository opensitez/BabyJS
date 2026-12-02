use chrono::{DateTime, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::{GapInfo, Tz};
use icu_time::zone::iana::IanaParserExtended;

use crate::runtime::{
    Context, Result, Value, intl::intl_supported_values::primary_zone_identifier,
};
use super::{
    duration::{NS_PER_DAY, NS_PER_SECOND},
    instant::Instant,
    option, parse,
    rounding::RoundingMode,
};

const NS_PER_MINUTE: i128 = 60 * NS_PER_SECOND;

// The locked chrono-tz 0.10.4 tables have transitions from December 1844
// through November 2099 and at least 597,600 seconds between consecutive
// entries in any zone. Probe within that span at intervals smaller than
// the minimum, then binary search the second where the UTC offset changes.
const FIRST_TRANSITION_PROBE: i64 = -3_976_214_400; // 1844-01-01 UTC
const LAST_TRANSITION_PROBE: i64 = 4_102_444_800; // 2100-01-01 UTC
const TRANSITION_PROBE_INTERVAL: i64 = 6 * 86_400;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Zone {
    Fixed(i128),
    Named(Tz),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Disambiguation {
    Compatible,
    Earlier,
    Later,
    Reject,
}

#[derive(Clone, Copy)]
pub(super) enum TransitionDirection {
    Next,
    Previous,
}

impl TransitionDirection {
    pub(super) fn read(context: &mut Context, value: Value) -> Result<Self> {
        let direction = match value {
            Value::Undefined => return context.type_error("Temporal direction is required"),
            Value::String(text) => Some(text),
            Value::Utf16String(_) => None,
            options => option(context, options, "direction")?,
        };
        match direction.as_deref() {
            Some("next") => Ok(Self::Next),
            Some("previous") => Ok(Self::Previous),
            _ => context.range_error("invalid Temporal transition direction"),
        }
    }
}

impl Disambiguation {
    pub(super) fn read(context: &mut Context, options: Value) -> Result<Self> {
        match option(context, options, "disambiguation")?.as_deref() {
            None | Some("compatible") => Ok(Self::Compatible),
            Some("earlier") => Ok(Self::Earlier),
            Some("later") => Ok(Self::Later),
            Some("reject") => Ok(Self::Reject),
            _ => context.range_error("invalid Temporal disambiguation option"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum OffsetOption {
    Ignore,
    Prefer,
    Use,
    Reject,
}

impl OffsetOption {
    pub(super) fn read(context: &mut Context, options: Value, default: Self) -> Result<Self> {
        match option(context, options, "offset")?.as_deref() {
            None => Ok(default),
            Some("ignore") => Ok(Self::Ignore),
            Some("prefer") => Ok(Self::Prefer),
            Some("use") => Ok(Self::Use),
            Some("reject") => Ok(Self::Reject),
            _ => context.range_error("invalid Temporal offset option"),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum InputOffset {
    Wall,
    Exact(i128),
    Match {
        nanoseconds: i128,
        minute_precision: bool,
    },
}

impl Zone {
    pub(super) fn from_parsed(context: &Context, value: parse::Zone<'_>) -> Result<Self> {
        match value {
            parse::Zone::Offset(ns) => Ok(Self::Fixed(ns)),
            parse::Zone::Named(name) => {
                let zone = name.parse::<Tz>().ok().or_else(|| {
                    let identifier = IanaParserExtended::new().parse(name);
                    identifier.normalized.parse::<Tz>().ok()
                });
                match zone {
                    Some(zone) => Ok(Self::Named(zone)),
                    None => context.range_error("unknown Temporal time zone"),
                }
            }
        }
    }

    pub(super) fn from_value(context: &Context, value: Value, string_only: bool) -> Result<Self> {
        match value {
            Value::String(name) => {
                let parsed = if string_only {
                    parse::Zone::identifier(&name)
                } else {
                    parse::zone(&name)
                };
                let Some(parsed) = parsed else {
                    return context.range_error("invalid Temporal time zone");
                };
                Self::from_parsed(context, parsed)
            }
            Value::Utf16String(_) => context.range_error("invalid Temporal time zone"),
            Value::Object(object) if !string_only => match object.zoned_date_time_state() {
                Some(zoned) => Ok(zoned.zone),
                None => context.type_error("Temporal time zone must be a string or ZonedDateTime"),
            },
            _ => context.type_error("Temporal time zone must be a string"),
        }
    }

    pub(super) fn identifier(self) -> String {
        match self {
            Self::Fixed(ns) => format_offset(ns),
            Self::Named(zone) => zone.name().to_owned(),
        }
    }

    pub(super) fn equivalent(self, other: Self) -> bool {
        if self == other {
            return true;
        }
        match (self, other) {
            (Self::Named(left), Self::Named(right)) => {
                named_zone_primary_identifier(left) == named_zone_primary_identifier(right)
            }
            _ => false,
        }
    }

    pub(super) fn offset(self, epoch: i128) -> i128 {
        match self {
            Self::Fixed(ns) => ns,
            Self::Named(zone) => {
                let utc = chrono_datetime(epoch);
                // The embedded transition tables use their terminal offsets outside
                // the recorded span, including when Temporal exceeds chrono's range.
                let utc = utc.unwrap_or(if epoch < 0 {
                    DateTime::<Utc>::MIN_UTC
                } else {
                    DateTime::<Utc>::MAX_UTC
                });
                offset_ns(zone.offset_from_utc_datetime(&utc.naive_utc()))
            }
        }
    }

    pub(super) fn transition(
        self,
        instant: Instant,
        direction: TransitionDirection,
    ) -> Option<Instant> {
        let Self::Named(zone) = self else { return None };
        if named_zone_primary_identifier(zone) == "UTC" {
            return None;
        }
        let (start, end, step) = match direction {
            TransitionDirection::Next => (
                instant.0.div_euclid(NS_PER_SECOND),
                LAST_TRANSITION_PROBE,
                TRANSITION_PROBE_INTERVAL,
            ),
            TransitionDirection::Previous => (
                (instant.0 - 1).div_euclid(NS_PER_SECOND),
                FIRST_TRANSITION_PROBE,
                -TRANSITION_PROBE_INTERVAL,
            ),
        };
        if (step > 0 && start >= i128::from(end)) || (step < 0 && start <= i128::from(end)) {
            return None;
        }
        let mut probe = start.clamp(
            i128::from(FIRST_TRANSITION_PROBE),
            i128::from(LAST_TRANSITION_PROBE),
        ) as i64;
        let offset = |seconds| self.offset(i128::from(seconds) * NS_PER_SECOND);
        let original = offset(probe);
        while probe != end {
            let next = if step > 0 {
                (probe + step).min(end)
            } else {
                (probe + step).max(end)
            };
            let next_offset = offset(next);
            if next_offset != original {
                let (mut before, mut after, after_offset) = if step > 0 {
                    (probe, next, next_offset)
                } else {
                    (next, probe, original)
                };
                while after - before > 1 {
                    let midpoint = before + (after - before) / 2;
                    if offset(midpoint) == after_offset {
                        after = midpoint;
                    } else {
                        before = midpoint;
                    }
                }
                return Some(Instant(i128::from(after) * NS_PER_SECOND));
            }
            probe = next;
        }
        None
    }

    pub(super) fn resolve(
        self,
        context: &Context,
        local: i128,
        input: InputOffset,
        disambiguation: Disambiguation,
        offset_option: OffsetOption,
    ) -> Result<i128> {
        if let InputOffset::Exact(offset) = input {
            return Ok(local - offset);
        }
        if let InputOffset::Match { nanoseconds, .. } = input
            && offset_option == OffsetOption::Use
        {
            return Ok(local - nanoseconds);
        }
        // Offset matching interprets the supplied local fields as UTC first.
        // Wall-time conversion validates the converted instant instead.
        if matches!(input, InputOffset::Match { .. })
            && offset_option != OffsetOption::Ignore
            && local.div_euclid(NS_PER_DAY).abs() > 100_000_000
        {
            return context.range_error("local ISO date exceeds the Temporal epoch day range");
        }
        let candidates = self.candidates(local);
        if let InputOffset::Match {
            nanoseconds,
            minute_precision,
        } = input
            && offset_option != OffsetOption::Ignore
        {
            if let Some(candidate) = candidates.iter().find(|&epoch| {
                let offset = local - epoch;
                offset == nanoseconds
                    || (minute_precision
                        && RoundingMode::HalfExpand.round(offset, NS_PER_MINUTE) == nanoseconds)
            }) {
                return Ok(candidate);
            }
            if offset_option == OffsetOption::Reject {
                return context.range_error("offset does not match the local Temporal time zone");
            }
        }
        match candidates {
            Candidates::Single(epoch) => Ok(epoch),
            Candidates::Overlap(first, last) => match disambiguation {
                Disambiguation::Reject => context.range_error("ambiguous Temporal local time"),
                Disambiguation::Later => Ok(last),
                _ => Ok(first),
            },
            Candidates::Gap => {
                if disambiguation == Disambiguation::Reject {
                    return context.range_error("nonexistent Temporal local time");
                }
                let Some(gap) = self.gap(local) else {
                    return context.range_error("Temporal time zone gap could not be determined");
                };
                let (Some((_, before)), Some(after)) = (gap.begin, gap.end) else {
                    return context.range_error("Temporal time zone gap exceeds recorded offsets");
                };
                let offset = if disambiguation == Disambiguation::Earlier {
                    offset_ns(*after.offset())
                } else {
                    offset_ns(before)
                };
                Ok(local - offset)
            }
        }
    }

    pub(super) fn start_of_day(self, context: &Context, local_midnight: i128) -> Result<i128> {
        let epoch = match self.candidates(local_midnight) {
            Candidates::Single(epoch) | Candidates::Overlap(epoch, _) => epoch,
            Candidates::Gap => match self.gap(local_midnight).and_then(|gap| gap.end) {
                Some(after) => epoch_ns(after),
                None => {
                    return context.range_error("Temporal start of day exceeds recorded offsets");
                }
            },
        };
        Instant::checked(context, epoch).map(|instant| instant.0)
    }

    fn candidates(self, local: i128) -> Candidates {
        let Self::Named(zone) = self else {
            return Candidates::Single(local - self.offset(local));
        };
        let Some(local_time) = chrono_datetime(local) else {
            return Candidates::Single(local - self.offset(local));
        };
        match zone.from_local_datetime(&local_time.naive_utc()) {
            LocalResult::Single(epoch) => Candidates::Single(epoch_ns(epoch)),
            LocalResult::Ambiguous(first, last) => {
                let first = epoch_ns(first);
                let last = epoch_ns(last);
                Candidates::Overlap(first.min(last), first.max(last))
            }
            LocalResult::None => Candidates::Gap,
        }
    }

    fn gap(self, local: i128) -> Option<GapInfo> {
        let Self::Named(zone) = self else {
            return None;
        };
        let time: NaiveDateTime = chrono_datetime(local)?.naive_utc();
        GapInfo::new(&time, &zone)
    }
}

fn named_zone_primary_identifier(zone: Tz) -> &'static str {
    let identifier = IanaParserExtended::new().parse(zone.name());
    if identifier.time_zone.is_unknown() {
        zone.name()
    } else {
        primary_zone_identifier(identifier.canonical)
    }
}

fn chrono_datetime(epoch: i128) -> Option<DateTime<Utc>> {
    let seconds = i64::try_from(epoch.div_euclid(NS_PER_SECOND)).ok()?;
    DateTime::from_timestamp(seconds, epoch.rem_euclid(NS_PER_SECOND) as u32)
}

fn epoch_ns<T: TimeZone>(epoch: DateTime<T>) -> i128 {
    i128::from(epoch.timestamp()) * NS_PER_SECOND + i128::from(epoch.timestamp_subsec_nanos())
}

fn offset_ns(offset: impl Offset) -> i128 {
    i128::from(offset.fix().local_minus_utc()) * NS_PER_SECOND
}

pub(super) fn format_offset(offset: i128) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let seconds = offset.abs() / NS_PER_SECOND;
    let mut text = format!("{sign}{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
    if seconds % 60 != 0 {
        use std::fmt::Write;
        let _ = write!(text, ":{:02}", seconds % 60);
    }
    text
}

enum Candidates {
    Single(i128),
    Overlap(i128, i128),
    Gap,
}

impl Candidates {
    fn iter(&self) -> impl Iterator<Item = i128> {
        match *self {
            Self::Single(epoch) => [Some(epoch), None],
            Self::Overlap(first, last) => [Some(first), Some(last)],
            Self::Gap => [None, None],
        }
        .into_iter()
        .flatten()
    }
}
