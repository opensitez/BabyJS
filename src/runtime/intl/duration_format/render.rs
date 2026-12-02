use std::fmt::{self, Write};

use fixed_decimal::{Decimal, Sign};
use icu_experimental::{
    duration::{DurationFormatterPreferences, provider::DigitalDurationDataV1},
    provider::Baked,
};
use icu_list::{
    ListFormatter,
    options::{ListFormatterOptions, ListLength},
    parts,
};
use icu_locale::Locale;
use icu_provider::{DataIdentifierBorrowed, DataProvider, DataRequest, marker::DataMarkerExt};
use writeable::{Part, PartsWrite, Writeable};

use crate::runtime::intl::number_format::{
    MathematicalValue,
    options::{Digits, FormatOptions, Grouping},
    render::DecimalLocale,
};

use super::{
    Context, Duration, Result,
    options::{HOURS, MINUTES, Options, SECONDS, Style, UNITS},
};

pub(super) struct DigitalPattern {
    separator: String,
    pub(super) two_digit_hours: bool,
}

impl DigitalPattern {
    pub(super) fn load(context: &Context, locale: &Locale) -> Result<Self> {
        let preferences = DurationFormatterPreferences::from(locale);
        let locale = DigitalDurationDataV1::make_locale(preferences.locale_preferences);
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_locale(&locale),
            ..Default::default()
        };
        let Ok(data) = DataProvider::<DigitalDurationDataV1>::load(&Baked, request) else {
            return context.range_error("Intl.DurationFormat digital time pattern is unavailable");
        };
        let data = data.payload.get();
        Ok(Self {
            separator: data.separator.to_string(),
            two_digit_hours: data.hms_padding.h == 2,
        })
    }
}

pub(super) struct Renderer {
    digital: DigitalPattern,
    list: ListFormatter,
    numbers: [FormatOptions; 10],
}

pub(super) struct DurationPart {
    pub(super) kind: &'static str,
    pub(super) text: String,
    pub(super) unit: Option<&'static str>,
}

impl DurationPart {
    fn literal(text: &str) -> Self {
        Self {
            kind: "literal",
            text: text.into(),
            unit: None,
        }
    }
}

impl Renderer {
    pub(super) fn new(
        context: &Context,
        locale: &Locale,
        digital: DigitalPattern,
        options: &Options,
    ) -> Result<Self> {
        let length = match options.style {
            Style::Long => ListLength::Wide,
            Style::Narrow => ListLength::Narrow,
            _ => ListLength::Short,
        };
        let Ok(list) = ListFormatter::try_new_unit(
            locale.into(),
            ListFormatterOptions::default().with_length(length),
        ) else {
            return context.range_error("Intl.DurationFormat unit list patterns are unavailable");
        };
        let numbers = std::array::from_fn(|index| {
            let style = options.units[index].style;
            let numeric = style.numeric();
            let fractional = style == Style::Fractional
                || numeric && index == SECONDS
                || next_unit_fractional(options, index);
            let fraction = if fractional {
                (
                    options.fractional_digits.unwrap_or(0),
                    options.fractional_digits.unwrap_or(9),
                )
            } else {
                (0, 0)
            };
            FormatOptions {
                style: if numeric { "decimal" } else { "unit" }.into(),
                currency: None,
                currency_display: "symbol".into(),
                currency_sign: "standard".into(),
                unit: (!numeric).then(|| UNITS[index].into()),
                unit_display: style.name().into(),
                notation: "standard".into(),
                compact_display: "short".into(),
                grouping: if numeric {
                    Grouping::Never
                } else {
                    Grouping::Auto
                },
                sign: "auto".into(),
                digits: Digits {
                    integer: if style == Style::TwoDigit { 2 } else { 1 },
                    fraction: Some(fraction),
                    significant: None,
                    increment: 1,
                    mode: "trunc".into(),
                    priority: "auto".into(),
                    trailing: "auto".into(),
                },
            }
        });
        Ok(Self {
            digital,
            list,
            numbers,
        })
    }

    pub(super) fn parts(
        &self,
        locale: &DecimalLocale,
        options: &Options,
        duration: Duration,
    ) -> Result<Vec<DurationPart>> {
        let fields = duration.fields();
        let mut show_minus = fields.iter().any(|&value| value < 0.0);
        let fields = fields.map(|value| value.abs() as i128);
        let mut groups = Vec::new();
        for (index, unit) in options.units.iter().enumerate() {
            if unit.style.numeric() {
                let parts = self.digital_parts(locale, options, fields, index, &mut show_minus)?;
                if !parts.is_empty() {
                    groups.push(parts);
                }
                break;
            }
            let fractional = next_unit_fractional(options, index);
            let value = if fractional {
                combined_fraction(fields, index)
            } else {
                Decimal::from(fields[index])
            };
            if !value.is_zero() || unit.always {
                groups.push(self.number_parts(locale, index, value, &mut show_minus)?);
            }
            if fractional {
                break;
            }
        }
        let strings: Vec<String> = groups
            .iter()
            .map(|parts| parts.iter().map(|part| part.text.as_str()).collect())
            .collect();
        let mut formatted = ListParts::default();
        self.list
            .format(strings.iter().map(String::as_str))
            .write_to_parts(&mut formatted)
            .expect("writing duration text into a String");
        let mut groups = groups.into_iter();
        let mut result = Vec::new();
        for (part, start, end) in formatted.spans {
            if part == parts::ELEMENT {
                result.extend(groups.next().expect("one part group per list element"));
            } else {
                result.push(DurationPart::literal(&formatted.text[start..end]));
            }
        }
        Ok(result)
    }

    fn digital_parts(
        &self,
        locale: &DecimalLocale,
        options: &Options,
        fields: [i128; 10],
        first: usize,
        show_minus: &mut bool,
    ) -> Result<Vec<DurationPart>> {
        let seconds = combined_fraction(fields, SECONDS);
        let show_hours = first == HOURS && (fields[HOURS] != 0 || options.units[HOURS].always);
        let show_seconds = !seconds.is_zero() || options.units[SECONDS].always;
        let show_minutes = first <= MINUTES
            && (fields[MINUTES] != 0
                || options.units[MINUTES].always
                || show_hours && show_seconds);
        let mut parts = Vec::new();
        for (index, show, amount) in [
            (HOURS, show_hours, Decimal::from(fields[HOURS])),
            (MINUTES, show_minutes, Decimal::from(fields[MINUTES])),
            (SECONDS, show_seconds, seconds),
        ] {
            if show {
                if !parts.is_empty() {
                    parts.push(DurationPart::literal(&self.digital.separator));
                }
                parts.extend(self.number_parts(locale, index, amount, show_minus)?);
            }
        }
        Ok(parts)
    }

    fn number_parts(
        &self,
        locale: &DecimalLocale,
        index: usize,
        mut amount: Decimal,
        show_minus: &mut bool,
    ) -> Result<Vec<DurationPart>> {
        if std::mem::take(show_minus) {
            amount.set_sign(Sign::Negative);
        }
        let parts =
            locale.render_mathematical(&self.numbers[index], MathematicalValue::Decimal(amount))?;
        Ok(parts
            .0
            .into_iter()
            .map(|(kind, text)| DurationPart {
                kind,
                text,
                unit: Some(UNITS[index]),
            })
            .collect())
    }
}

fn next_unit_fractional(options: &Options, index: usize) -> bool {
    options
        .units
        .get(index + 1)
        .is_some_and(|unit| unit.style == Style::Fractional)
}

fn combined_fraction(fields: [i128; 10], index: usize) -> Decimal {
    // Validated Temporal fields and their combined nanoseconds fit exactly in i128.
    let nanos = fields[index..]
        .iter()
        .fold(0, |amount, value| amount * 1_000 + value);
    let mut amount = Decimal::from(nanos);
    amount.multiply_pow10(-3 * (fields.len() - index - 1) as i16);
    amount
}

#[derive(Default)]
struct ListParts {
    text: String,
    spans: Vec<(Part, usize, usize)>,
}

impl Write for ListParts {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        self.text.write_str(value)
    }
}

impl PartsWrite for ListParts {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        write: impl FnOnce(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        let start = self.text.len();
        write(self)?;
        let end = self.text.len();
        if start != end || part == parts::ELEMENT {
            self.spans.push((part, start, end));
        }
        Ok(())
    }
}
