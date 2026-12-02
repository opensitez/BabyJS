use std::fmt;

const DAYS_PER_ERA: i64 = 146_097;
const EPOCH_ADJUSTMENT: i64 = 719_468;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::runtime) struct IsoDate {
    pub(in crate::runtime) year: i64,
    pub(in crate::runtime) month: i64,
    pub(in crate::runtime) day: i64,
}

impl IsoDate {
    pub(in crate::runtime) fn new(year: i64, month: i64, day: i64) -> Option<Self> {
        if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub(in crate::runtime) fn epoch_days(self) -> i64 {
        let year = self.year - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let year_of_era = year.rem_euclid(400);
        let march_month = if self.month <= 2 {
            self.month + 9
        } else {
            self.month - 3
        };
        let day_of_year = (153 * march_month + 2) / 5 + self.day - 1;
        let day_of_era = 365 * year_of_era + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * DAYS_PER_ERA + day_of_era - EPOCH_ADJUSTMENT
    }

    pub(in crate::runtime) fn from_epoch_days(days: i64) -> Self {
        let days = days + EPOCH_ADJUSTMENT;
        let era = days.div_euclid(DAYS_PER_ERA);
        let day_of_era = days.rem_euclid(DAYS_PER_ERA);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let march_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * march_month + 2) / 5 + 1;
        let month = if march_month < 10 {
            march_month + 3
        } else {
            march_month - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        Self { year, month, day }
    }

    fn shifted_month(self, years: i64, months: i64) -> (i64, i64) {
        let month_index = self.month - 1 + months;
        let year = self.year + years + month_index.div_euclid(12);
        (year, month_index.rem_euclid(12) + 1)
    }

    pub(in crate::runtime) fn shift_months_constrained(self, years: i64, months: i64) -> Self {
        let (year, month) = self.shifted_month(years, months);
        Self {
            year,
            month,
            day: self.day.min(days_in_month(year, month)),
        }
    }

    pub(in crate::runtime) fn add_days(self, days: i64) -> Self {
        Self::from_epoch_days(self.epoch_days() + days)
    }

    pub(in crate::runtime) fn surpasses(self, other: Self, sign: i64, years: i64, months: i64) -> bool {
        let (year, month) = self.shifted_month(years, months);
        // Use the original day for counting whole months and years, including
        // when the nominal date cannot exist in the shifted month.
        let nominal = (year, month, self.day);
        let target = (other.year, other.month, other.day);
        i64::from(nominal.cmp(&target) as i8) * sign > 0
    }

    pub(in crate::runtime) fn within_temporal_limits(self) -> bool {
        (-100_000_001..=100_000_000).contains(&self.epoch_days())
    }

    pub(in crate::runtime) fn day_of_week(self) -> i64 {
        (self.epoch_days() + 3).rem_euclid(7) + 1
    }

    pub(in crate::runtime) fn day_of_year(self) -> i64 {
        self.epoch_days()
            - Self {
                month: 1,
                day: 1,
                ..self
            }
            .epoch_days()
            + 1
    }

    pub(in crate::runtime) fn iso_week(self) -> (i64, i64) {
        let thursday = Self::from_epoch_days(self.epoch_days() + 4 - self.day_of_week());
        ((thursday.day_of_year() - 1) / 7 + 1, thursday.year)
    }
}

impl fmt::Display for IsoDate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if (0..=9999).contains(&self.year) {
            write!(
                formatter,
                "{:04}-{:02}-{:02}",
                self.year, self.month, self.day
            )
        } else {
            write!(
                formatter,
                "{:+07}-{:02}-{:02}",
                self.year, self.month, self.day
            )
        }
    }
}

pub(in crate::runtime) fn leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub(in crate::runtime) fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 => 28 + i64::from(leap_year(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::IsoDate;

    #[test]
    fn epoch_round_trips_include_centuries_and_temporal_boundaries() {
        for (year, month, day, epoch) in [
            (-271_821, 4, 19, -100_000_001),
            (-271_821, 4, 20, -100_000_000),
            (0, 2, 29, -719_469),
            (1969, 12, 31, -1),
            (1970, 1, 1, 0),
            (2000, 2, 29, 11_016),
            (275_760, 9, 13, 100_000_000),
        ] {
            let date = IsoDate::new(year, month, day).unwrap();
            assert_eq!(date.epoch_days(), epoch);
            assert_eq!(IsoDate::from_epoch_days(epoch), date);
        }
    }

    #[test]
    fn iso_weeks_cross_calendar_years() {
        assert_eq!(IsoDate::new(2021, 1, 1).unwrap().iso_week(), (53, 2020));
        assert_eq!(IsoDate::new(2018, 12, 31).unwrap().iso_week(), (1, 2019));
    }
}
