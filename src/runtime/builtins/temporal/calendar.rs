use icu_calendar::{
    AnyCalendar, AnyCalendarKind, Date,
    options::{DateFromFieldsOptions, MissingFieldsStrategy, Overflow as IcuOverflow},
    types::{DateFields as IcuFields, Month, RataDie},
};

use crate::runtime::{Context, Result, intl::iso_calendar::IsoDate};
use super::{
    plain_date::{DateFields, Overflow},
};

// Rata Die counts Gregorian 0001-01-01 as day 1.
const UNIX_EPOCH_RATA_DIE: i64 = 719_163;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::runtime) enum Calendar {
    Iso8601,
    Icu(&'static str, AnyCalendarKind),
}

const CALENDARS: [(&str, AnyCalendarKind); 15] = [
    ("buddhist", AnyCalendarKind::Buddhist),
    ("chinese", AnyCalendarKind::Chinese),
    ("coptic", AnyCalendarKind::Coptic),
    ("dangi", AnyCalendarKind::Dangi),
    ("ethioaa", AnyCalendarKind::EthiopianAmeteAlem),
    ("ethiopic", AnyCalendarKind::Ethiopian),
    ("gregory", AnyCalendarKind::Gregorian),
    ("hebrew", AnyCalendarKind::Hebrew),
    ("indian", AnyCalendarKind::Indian),
    ("islamic-civil", AnyCalendarKind::HijriTabularTypeIIFriday),
    ("islamic-tbla", AnyCalendarKind::HijriTabularTypeIIThursday),
    ("islamic-umalqura", AnyCalendarKind::HijriUmmAlQura),
    ("japanese", AnyCalendarKind::Japanese),
    ("persian", AnyCalendarKind::Persian),
    ("roc", AnyCalendarKind::Roc),
];

impl Calendar {
    pub(in crate::runtime) fn names() -> impl Iterator<Item = &'static str> {
        CALENDARS.iter().map(|(name, _)| *name).chain(["iso8601"])
    }

    pub(super) fn canonicalize(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("iso8601") {
            return Some(Self::Iso8601);
        }
        let value = if value.eq_ignore_ascii_case("islamicc") {
            "islamic-civil"
        } else if value.eq_ignore_ascii_case("ethiopic-amete-alem") {
            "ethioaa"
        } else {
            value
        };
        CALENDARS
            .into_iter()
            .find(|(name, _)| value.eq_ignore_ascii_case(name))
            .map(|(name, kind)| Self::Icu(name, kind))
    }

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Iso8601 => "iso8601",
            Self::Icu(name, _) => name,
        }
    }

    pub(super) fn uses_eras(self) -> bool {
        !matches!(
            self,
            Self::Iso8601 | Self::Icu(_, AnyCalendarKind::Chinese | AnyCalendarKind::Dangi)
        )
    }

    pub(super) fn icu_date(self, date: IsoDate) -> Option<Date<AnyCalendar>> {
        let Self::Icu(_, kind) = self else {
            return None;
        };
        let day = RataDie::new(date.epoch_days() + UNIX_EPOCH_RATA_DIE);
        Some(Date::from_rata_die(day, AnyCalendar::new(kind)))
    }

    pub(super) fn resolve_icu(
        self,
        context: &Context,
        fields: DateFields,
        overflow: Overflow,
        month_day: bool,
    ) -> Result<IsoDate> {
        let Self::Icu(_, kind) = self else {
            unreachable!("ISO uses its own field resolver");
        };
        if fields.era.is_some() != fields.era_year.is_some() {
            return context.type_error("Temporal date fields require both era and eraYear");
        }
        if (!month_day && fields.year.is_none() && fields.era.is_none())
            || fields.day.is_none()
            || (fields.month.is_none() && fields.month_code.is_none())
        {
            return context.type_error("missing required Temporal date fields");
        }

        // The largest supported calendar year at a Temporal endpoint is
        // 283583 in the Hijri calendars. Check the exact ISO limits after
        // conversion, allowing space here for era and epoch offsets.
        for value in [fields.year, fields.era_year].into_iter().flatten() {
            if !(-300_000.0..=300_000.0).contains(&value) {
                return context.range_error("year exceeds the Temporal date limit");
            }
        }
        if overflow == Overflow::Reject
            && [fields.day, fields.month]
                .into_iter()
                .flatten()
                .any(|value| value > f64::from(u8::MAX))
        {
            return context.range_error("invalid Temporal calendar fields");
        }

        let mut input = IcuFields::default();
        input.extended_year = fields.year.map(|year| year as i32);
        input.era = fields.era.as_deref().map(|era| {
            match (kind, era) {
                (AnyCalendarKind::Gregorian | AnyCalendarKind::Japanese, "ad") => "ce",
                (AnyCalendarKind::Gregorian | AnyCalendarKind::Japanese, "bc") => "bce",
                _ => era,
            }
            .as_bytes()
        });
        input.era_year = fields.era_year.map(|year| year as i32);
        input.ordinal_month = fields.month.map(|month| month as u8);
        input.month = fields.month_code.map(|code| code.to_icu());
        input.day = fields.day.map(|day| day as u8);
        let mut options = DateFromFieldsOptions::default();
        options.overflow = Some(icu_overflow(overflow));
        if month_day {
            options.missing_fields_strategy = Some(MissingFieldsStrategy::Ecma);
        }
        match Date::try_from_fields(input, options, AnyCalendar::new(kind)) {
            Ok(date) => Ok(iso_date(&date)),
            Err(_) => context.range_error("invalid or conflicting Temporal calendar fields"),
        }
    }
}

pub(super) fn icu_overflow(overflow: Overflow) -> IcuOverflow {
    match overflow {
        Overflow::Constrain => IcuOverflow::Constrain,
        Overflow::Reject => IcuOverflow::Reject,
    }
}

pub(super) fn iso_date(date: &Date<AnyCalendar>) -> IsoDate {
    IsoDate::from_epoch_days(date.to_rata_die().to_i64_date() - UNIX_EPOCH_RATA_DIE)
}

pub(super) fn month_code(month: Month) -> String {
    format!(
        "M{:02}{}",
        month.number(),
        if month.is_leap() { "L" } else { "" }
    )
}
