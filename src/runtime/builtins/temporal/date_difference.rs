use crate::runtime::{Context, Result, Value, intl::iso_calendar::IsoDate};
use super::{
    duration::{Duration, Field, NS_PER_DAY, new_balanced_duration},
    plain_date::{Overflow, PlainDate, add_date},
    plain_date_time::PlainDateTime,
    rounding::{DifferenceUnits, RoundSettings},
    time_zone::Disambiguation,
    zoned_date_time::ZonedDateTime,
};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct DateDuration {
    years: i64,
    months: i64,
    weeks: i64,
    days: i64,
}

impl DateDuration {
    fn between(context: &Context, plain: PlainDate, end: IsoDate, largest: Field) -> Result<Self> {
        use icu_calendar::options::{DateDifferenceOptions, DateDurationUnit};
        if largest <= Field::Months
            && let (Some(start), Some(end)) = (
                plain.calendar.icu_date(plain.date),
                plain.calendar.icu_date(end),
            )
        {
            let mut options = DateDifferenceOptions::default();
            options.largest_unit = Some(if largest == Field::Years {
                DateDurationUnit::Years
            } else {
                DateDurationUnit::Months
            });
            let Ok(duration) = start.try_until_with_options(&end, options) else {
                return context.range_error("invalid Temporal calendar difference");
            };
            let sign = if duration.is_negative { -1 } else { 1 };
            return Ok(Self {
                years: sign * i64::from(duration.years),
                months: sign * i64::from(duration.months),
                weeks: sign * i64::from(duration.weeks),
                days: sign * i64::from(duration.days),
            });
        }
        let start = plain.date;
        let sign = (end.cmp(&start) as i8) as i64;
        let mut years = 0;
        if largest == Field::Years {
            years = end.year - start.year;
            if start.surpasses(end, sign, years, 0) {
                years -= sign;
            }
        }
        let mut months = 0;
        if largest <= Field::Months {
            months = (end.year - start.year - years) * 12 + end.month - start.month;
            if start.surpasses(end, sign, years, months) {
                months -= sign;
            }
        }

        let anchor = start.shift_months_constrained(years, months);
        let mut days = end.epoch_days() - anchor.epoch_days();
        let mut weeks = 0;
        if largest == Field::Weeks {
            weeks = days / 7;
            days %= 7;
        }
        Ok(Self {
            years,
            months,
            weeks,
            days,
        })
    }

    fn apply(self, context: &Context, date: PlainDate) -> Result<IsoDate> {
        add_date(
            context,
            date,
            self.years,
            self.months,
            self.weeks * 7 + self.days,
            Overflow::Constrain,
        )
    }

    fn units(self, unit: Field) -> i64 {
        match unit {
            Field::Years => self.years,
            Field::Months => self.months,
            Field::Weeks => self.weeks,
            Field::Days => self.days,
            _ => unreachable!("date difference uses only date units"),
        }
    }

    fn replace_unit(self, unit: Field, amount: i64) -> Self {
        match unit {
            Field::Years => Self {
                years: amount,
                ..Self::default()
            },
            Field::Months => Self {
                years: self.years,
                months: amount,
                ..Self::default()
            },
            Field::Weeks => Self {
                weeks: amount,
                days: 0,
                ..self
            },
            Field::Days => Self {
                days: amount,
                ..self
            },
            _ => unreachable!("date difference uses only date units"),
        }
    }

    fn values(self) -> [i64; 4] {
        [self.years, self.months, self.weeks, self.days]
    }

    fn round_calendar(
        self,
        context: &Context,
        span: RelativeSpan,
        sign: i64,
        settings: RoundSettings,
    ) -> Result<Self> {
        let RoundSettings {
            smallest,
            largest,
            increment,
            mode,
        } = settings;
        let window = self.calendar_window(context, span, smallest, increment, sign)?;
        let (numerator, denominator) = window.ratio(smallest, increment, span.end_ns);
        let lower_count = i128::from(window.lower.units(smallest) / increment);
        let expand = mode.round(numerator, denominator) / denominator != lower_count;
        let (result, rounded) = if expand {
            (window.upper, window.upper_ns)
        } else {
            (window.lower, window.lower_ns)
        };
        if (window.shifted || expand) && smallest != Field::Weeks {
            result.bubble(context, span, rounded, smallest, largest, sign)
        } else {
            Ok(result)
        }
    }

    fn calendar_window(
        self,
        context: &Context,
        span: RelativeSpan,
        unit: Field,
        increment: i64,
        sign: i64,
    ) -> Result<CalendarWindow> {
        let units = if unit == Field::Weeks {
            self.weeks + self.days / 7
        } else {
            self.units(unit)
        };
        let toward = units / increment * increment;
        let mut lower = self.replace_unit(unit, toward);
        let mut upper = self.replace_unit(unit, toward + sign * increment);
        let mut lower_date = lower.apply(context, span.start)?;
        let mut upper_date = upper.apply(context, span.start)?;
        // The date used to count months and years can be later than its
        // constrained calendar date. Shift the window when needed.
        let shifted = (span.end_ns - span.at_start_time(upper_date)) * i128::from(sign) > 0;
        if shifted {
            lower = upper;
            lower_date = upper_date;
            upper = self.replace_unit(unit, toward + 2 * sign * increment);
            upper_date = upper.apply(context, span.start)?;
        }
        if !lower_date.within_temporal_limits() || !upper_date.within_temporal_limits() {
            return context.range_error("calendar rounding window exceeds the Temporal date limit");
        }
        Ok(CalendarWindow {
            lower,
            upper,
            lower_ns: span.at_start_time(lower_date),
            upper_ns: span.at_start_time(upper_date),
            shifted,
        })
    }

    fn bubble(
        mut self,
        context: &Context,
        span: RelativeSpan,
        rounded_ns: i128,
        smallest: Field,
        largest: Field,
        sign: i64,
    ) -> Result<Self> {
        for unit in [Field::Weeks, Field::Months, Field::Years] {
            if unit >= smallest || unit < largest || (unit == Field::Weeks && largest != unit) {
                continue;
            }
            let next = self.replace_unit(unit, self.units(unit) + sign);
            let next_date = next.apply(context, span.start)?;
            if (rounded_ns - span.at_start_time(next_date)) * i128::from(sign) < 0 {
                break;
            }
            self = next;
        }
        Ok(self)
    }
}

struct CalendarWindow {
    lower: DateDuration,
    upper: DateDuration,
    lower_ns: i128,
    upper_ns: i128,
    shifted: bool,
}

impl CalendarWindow {
    fn ratio(&self, unit: Field, increment: i64, end_ns: i128) -> (i128, i128) {
        let span = (self.upper_ns - self.lower_ns).abs();
        let offset = end_ns - self.lower_ns;
        let lower_count = i128::from(self.lower.units(unit) / increment);
        (lower_count * span + offset, span)
    }
}

pub(super) fn epoch_ns(date: IsoDate, time: i128) -> i128 {
    i128::from(date.epoch_days()) * NS_PER_DAY + time
}

#[derive(Clone, Copy)]
struct RelativeSpan {
    start: PlainDate,
    start_time: i128,
    end_ns: i128,
}

impl RelativeSpan {
    fn at_start_time(self, date: IsoDate) -> i128 {
        epoch_ns(date, self.start_time)
    }

    fn start_ns(self) -> i128 {
        self.at_start_time(self.start.date)
    }

    fn whole_end_date(self, sign: i64) -> IsoDate {
        // Keep every calendar anchor at the original wall time, even when
        // a difference crosses midnight before completing a whole day.
        let aligned = self.end_ns - self.start_time;
        let days = aligned.div_euclid(NS_PER_DAY) as i64;
        let back_fraction = sign < 0 && aligned.rem_euclid(NS_PER_DAY) != 0;
        IsoDate::from_epoch_days(days + i64::from(back_fraction))
    }
}

pub(super) fn calendar_total(
    context: &Context,
    start: PlainDate,
    end_ns: i128,
    unit: Field,
) -> Result<(i128, i128)> {
    let span = RelativeSpan {
        start,
        start_time: 0,
        end_ns,
    };
    let sign = i64::from(end_ns.cmp(&span.start_ns()) as i8);
    let difference = DateDuration::between(context, start, span.whole_end_date(sign), unit)?;
    let window = difference.calendar_window(context, span, unit, 1, sign)?;
    Ok(window.ratio(unit, 1, end_ns))
}

#[derive(Clone, Copy)]
struct ZonedSpan {
    start: ZonedDateTime,
    local: PlainDateTime,
    end_ns: i128,
}

impl ZonedSpan {
    fn new(start: ZonedDateTime, end: ZonedDateTime) -> Self {
        Self {
            start,
            local: start.local(),
            end_ns: end.instant.0,
        }
    }

    fn sign(self) -> i64 {
        if self.end_ns < self.start.instant.0 {
            -1
        } else {
            1
        }
    }

    fn anchor_epoch(self, context: &Context, date: IsoDate) -> Result<i128> {
        let date = super::plain_date::PlainDate {
            date,
            ..self.local.date
        };
        ZonedDateTime::from_wall_time(
            context,
            date,
            Some(self.local.time),
            self.start.zone,
            Disambiguation::Compatible,
        )
        .map(|value| value.instant.0)
    }

    fn difference(self, context: &Context, largest: Field) -> Result<(DateDuration, i128)> {
        let end = ZonedDateTime {
            instant: super::instant::Instant(self.end_ns),
            ..self.start
        }
        .local();
        if self.local.date.date == end.date.date {
            return Ok((DateDuration::default(), self.end_ns - self.start.instant.0));
        }

        // Preserve the receiver's wall time on each candidate date. A gap or
        // overlap can require backing off one further calendar day.
        let sign = self.sign();
        let wall_delta = (end.time.0 - self.local.time.0).signum();
        let initial = i64::from(wall_delta == -i128::from(sign));
        let maximum = if sign > 0 { 2 } else { 1 };
        for correction in initial..=maximum {
            let candidate = end.date.date.add_days(-sign * correction);
            let time = self.end_ns - self.anchor_epoch(context, candidate)?;
            if time * i128::from(sign) >= 0 {
                let date = DateDuration::between(context, self.local.date, candidate, largest)?;
                return Ok((date, time));
            }
        }
        context.range_error("unable to balance Temporal zoned calendar days")
    }

    fn calendar_window(
        self,
        context: &Context,
        date: DateDuration,
        smallest: Field,
        increment: i64,
    ) -> Result<CalendarWindow> {
        let units = if smallest == Field::Weeks {
            date.weeks + date.days / 7
        } else {
            date.units(smallest)
        };
        let count = units / increment * increment;
        let amount = self.sign() * increment;
        let mut lower = date.replace_unit(smallest, count);
        let mut upper = date.replace_unit(smallest, count + amount);
        let mut lower_ns = if lower == DateDuration::default() {
            // Keep the original instant when an overlap repeats its wall time.
            self.start.instant.0
        } else {
            self.anchor_epoch(context, lower.apply(context, self.local.date)?)?
        };
        let mut upper_ns = self.anchor_epoch(context, upper.apply(context, self.local.date)?)?;
        let shifted = (self.end_ns - upper_ns) * i128::from(self.sign()) > 0;
        if shifted {
            lower = upper;
            lower_ns = upper_ns;
            upper = date.replace_unit(smallest, count + 2 * amount);
            upper_ns = self.anchor_epoch(context, upper.apply(context, self.local.date)?)?;
        }
        if lower_ns == upper_ns {
            return context.range_error("Temporal calendar window has coincident endpoints");
        }
        Ok(CalendarWindow {
            lower,
            upper,
            lower_ns,
            upper_ns,
            shifted,
        })
    }

    fn bubble(
        self,
        context: &Context,
        mut date: DateDuration,
        mut time: i128,
        rounded_ns: i128,
        smallest: Field,
        largest: Field,
    ) -> Result<(DateDuration, i128)> {
        let sign = self.sign();
        for unit in [Field::Weeks, Field::Months, Field::Years] {
            if unit >= smallest || unit < largest || (unit == Field::Weeks && largest != unit) {
                continue;
            }
            let next = date.replace_unit(unit, date.units(unit) + sign);
            let epoch = self.anchor_epoch(context, next.apply(context, self.local.date)?)?;
            if (rounded_ns - epoch) * i128::from(sign) < 0 {
                break;
            }
            date = next;
            time = 0;
        }
        Ok((date, time))
    }

    fn round(self, context: &Context, settings: RoundSettings) -> Result<(DateDuration, i128)> {
        let RoundSettings {
            smallest,
            largest,
            increment,
            mode,
        } = settings;
        if largest > Field::Days {
            let time = settings.round_time(self.end_ns - self.start.instant.0);
            return Ok((DateDuration::default(), time));
        }
        let (date, time) = self.difference(context, largest)?;
        if smallest == Field::Nanoseconds && increment == 1 {
            return Ok((date, time));
        }
        if smallest <= Field::Days {
            let window = self.calendar_window(context, date, smallest, increment)?;
            let (numerator, denominator) = window.ratio(smallest, increment, self.end_ns);
            let lower_count = i128::from(window.lower.units(smallest) / increment);
            let expand = mode.round(numerator, denominator) / denominator != lower_count;
            let (result, rounded) = if expand {
                (window.upper, window.upper_ns)
            } else {
                (window.lower, window.lower_ns)
            };
            if (window.shifted || expand) && smallest != Field::Weeks {
                return self.bubble(context, result, 0, rounded, smallest, largest);
            }
            return Ok((result, 0));
        }

        let sign = self.sign();
        let day = date.apply(context, self.local.date)?;
        let day_start = self.anchor_epoch(context, day)?;
        let day_end = self.anchor_epoch(context, day.add_days(sign))?;
        let rounded = settings.round_time(time);
        let beyond = rounded - (day_end - day_start);
        if beyond * i128::from(sign) < 0 {
            return Ok((date, rounded));
        }
        let remainder = settings.round_time(beyond);
        let date = date.replace_unit(Field::Days, date.days + sign);
        self.bubble(
            context,
            date,
            remainder,
            day_end + remainder,
            Field::Days,
            largest,
        )
    }
}

pub(super) fn zoned_calendar_total(
    context: &Context,
    start: ZonedDateTime,
    end: ZonedDateTime,
    unit: Field,
) -> Result<(i128, i128)> {
    let span = ZonedSpan::new(start, end);
    let (date, _) = span.difference(context, unit)?;
    let window = span.calendar_window(context, date, unit, 1)?;
    Ok(window.ratio(unit, 1, span.end_ns))
}

pub(super) fn zoned_difference(
    context: &mut Context,
    start: ZonedDateTime,
    end: ZonedDateTime,
    settings: RoundSettings,
    since: bool,
) -> Result<Value> {
    let (date, time) = ZonedSpan::new(start, end).round(context, settings)?;
    let sign = if since { -1 } else { 1 };
    new_balanced_duration(
        context,
        date.values().map(|part| part * sign),
        time * i128::from(sign),
        settings.largest.max(Field::Hours),
    )
}

pub(super) fn duration_endpoint(
    context: &Context,
    start: PlainDate,
    duration: Duration,
) -> Result<i128> {
    let normalized = duration.normalized_time();
    let days = normalized.div_euclid(NS_PER_DAY) as i64;
    let time = normalized.rem_euclid(NS_PER_DAY);
    let end = duration.calendar_date(context, start, days)?;
    if !end.within_temporal_limits() {
        return context.range_error("duration target exceeds the Temporal date limit");
    }
    let start_ns = epoch_ns(start.date, 0);
    let end_ns = epoch_ns(end, time);
    let limit = 100_000_001 * NS_PER_DAY;
    if start_ns != end_ns && (start_ns.abs() >= limit || end_ns.abs() >= limit) {
        return context.range_error("relative date-time exceeds the Temporal.PlainDateTime limit");
    }
    Ok(end_ns)
}

pub(super) fn relative_duration_round(
    context: &mut Context,
    start: PlainDate,
    end_ns: i128,
    settings: RoundSettings,
) -> Result<Value> {
    let span = RelativeSpan {
        start,
        start_time: 0,
        end_ns,
    };
    let (date, time) = round_relative(context, span, settings)?;
    new_balanced_duration(context, date.values(), time, settings.largest)
}

fn round_relative(
    context: &Context,
    span: RelativeSpan,
    settings: RoundSettings,
) -> Result<(DateDuration, i128)> {
    let start_ns = span.start_ns();
    let sign = i64::from(span.end_ns.cmp(&start_ns) as i8);
    if sign == 0 {
        return Ok((DateDuration::default(), 0));
    }
    if settings.largest > Field::Days {
        return Ok((
            DateDuration::default(),
            settings.round_time(span.end_ns - start_ns),
        ));
    }
    let end = span.whole_end_date(sign);
    let date = DateDuration::between(context, span.start, end, settings.largest)?;
    if settings.smallest < Field::Days {
        let rounded = date.round_calendar(context, span, sign, settings)?;
        return Ok((rounded, 0));
    }
    let time = span.end_ns - span.at_start_time(end) + i128::from(date.days) * NS_PER_DAY;
    let rounded = settings.round_time(time);
    let days = (rounded / NS_PER_DAY) as i64;
    let result = date.replace_unit(Field::Days, days);
    let mut remainder = rounded % NS_PER_DAY;
    if days.abs() > date.days.abs() {
        let rounded_ns = span.end_ns + rounded - time;
        let bubbled = result.bubble(
            context,
            span,
            rounded_ns,
            Field::Days,
            settings.largest,
            sign,
        )?;
        if bubbled != result {
            remainder = 0;
        }
        return Ok((bubbled, remainder));
    }
    Ok((result, remainder))
}

pub(super) fn difference(
    context: &mut Context,
    start: PlainDate,
    end: IsoDate,
    options: Value,
    since: bool,
) -> Result<Value> {
    let span = RelativeSpan {
        start,
        start_time: 0,
        end_ns: epoch_ns(end, 0),
    };
    difference_duration(context, span, options, since, DifferenceUnits::Date)
}

pub(super) fn difference_date_time(
    context: &mut Context,
    start: PlainDateTime,
    end: PlainDateTime,
    options: Value,
    since: bool,
) -> Result<Value> {
    let span = RelativeSpan {
        start: start.date,
        start_time: start.time.0,
        end_ns: epoch_ns(end.date.date, end.time.0),
    };
    difference_duration(context, span, options, since, DifferenceUnits::DateTime)
}

pub(super) fn difference_year_month(
    context: &mut Context,
    start: PlainDate,
    end: PlainDate,
    options: Value,
    since: bool,
) -> Result<Value> {
    let settings =
        RoundSettings::for_difference(context, options, since, DifferenceUnits::YearMonth)?;
    if start.date == end.date {
        return new_balanced_duration(context, [0; 4], 0, Field::Days);
    }
    if !start.date.within_temporal_limits() || !end.date.within_temporal_limits() {
        return context.range_error("month start exceeds the Temporal.PlainDate limit");
    }
    let date = if settings.smallest == Field::Months && settings.increment == 1 {
        // Exact whole-month differences need no rounding window beyond the range.
        DateDuration::between(context, start, end.date, settings.largest)?
    } else {
        let span = RelativeSpan {
            start,
            start_time: 0,
            end_ns: epoch_ns(end.date, 0),
        };
        round_relative(context, span, settings)?.0
    };
    let sign = if since { -1 } else { 1 };
    new_balanced_duration(
        context,
        date.values().map(|part| part * sign),
        0,
        Field::Days,
    )
}

fn difference_duration(
    context: &mut Context,
    span: RelativeSpan,
    options: Value,
    since: bool,
    units: DifferenceUnits,
) -> Result<Value> {
    let settings = RoundSettings::for_difference(context, options, since, units)?;
    let (date, time) = round_relative(context, span, settings)?;
    let sign = if since { -1 } else { 1 };
    new_balanced_duration(
        context,
        date.values().map(|part| part * sign),
        time * i128::from(sign),
        settings.largest,
    )
}
