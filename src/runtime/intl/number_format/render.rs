mod locale_data;
mod styles;

use fixed_decimal::{Decimal, Sign};
use icu_decimal::provider::{Baked, DecimalDigitsV1, DecimalSymbolsV1, GroupingSizes};
use icu_locale::{
    DataLocale, LanguageIdentifier, Locale,
    extensions::unicode::{Value as UnicodeValue, key},
    locale,
};
use icu_provider::{
    DataIdentifierBorrowed, DataMarker, DataMarkerAttributes, DataPayload, DataProvider,
    DataRequest, DataResponse,
};
use num_bigint::BigUint;

use super::options::{FormatOptions, Grouping};
use super::{Context, Result, Value};
use crate::runtime::{
    intl::intl_collator::locales::string_text, js_whitespace, primitive::PrimitiveHint,
    string_to_number,
};

pub(in crate::runtime) struct DecimalLocale {
    pub locale: String,
    style_locale: Locale,
    pub numbering: String,
    symbols: DataPayload<DecimalSymbolsV1>,
    pub(in crate::runtime) digits: [char; 10],
    grouping: GroupingSizes,
    nan: &'static str,
}

fn load<M: DataMarker>(locale: &DataLocale, name: &str) -> Option<DataResponse<M>>
where
    Baked: DataProvider<M>,
{
    let attribute = DataMarkerAttributes::try_from_str(name).ok()?;
    let mut request = DataRequest::default();
    request.id = DataIdentifierBorrowed::for_marker_attributes_and_locale(attribute, locale);
    request.metadata.silent = true;
    DataProvider::<M>::load(&Baked, request).ok()
}

pub(in crate::runtime) fn supported_locale(id: &LanguageIdentifier) -> Option<LanguageIdentifier> {
    locale_data::available_locale(id)
}

fn digits(name: &str) -> Option<[char; 10]> {
    load::<DecimalDigitsV1>(&DataLocale::default(), name)
        .map(|data| *data.payload.get())
        .or_else(|| super::numbering_digits::simple_digits(name))
}

impl DecimalLocale {
    pub(in crate::runtime) fn resolve(
        context: &Context,
        requested: &[Locale],
        numbering: Option<String>,
    ) -> Result<Self> {
        let matched = requested
            .iter()
            .find_map(|locale| supported_locale(&locale.id).map(|id| (locale, id)));
        let (requested, mut matched) = match matched {
            Some((requested, id)) => (Some(requested), Locale::from(id)),
            None => (None, locale!("en-US")),
        };
        let language_id = &requested.unwrap_or(&matched).id;
        let traditional_chinese = language_id.language.as_str() == "zh"
            && match language_id.script {
                Some(script) => script.as_str() == "Hant",
                None => language_id
                    .region
                    .is_some_and(|region| matches!(region.as_str(), "TW" | "HK" | "MO")),
            };
        let requested =
            requested.and_then(|value| value.extensions.unicode.keywords.get(&key!("nu")));
        let requested = requested.map(ToString::to_string);
        let requested_digits = requested
            .as_deref()
            .and_then(|name| digits(name).map(|digits| (name, digits)));
        let option_digits = numbering
            .as_deref()
            .and_then(|name| digits(name).map(|digits| (name, digits)));
        let matched_digits = match (option_digits, requested_digits) {
            (None, Some((name, digits))) => {
                matched
                    .extensions
                    .unicode
                    .keywords
                    .set(key!("nu"), UnicodeValue::try_from_str(name).unwrap());
                Some((name, digits))
            }
            (Some((option, digits)), Some((requested, _))) if option == requested => {
                matched
                    .extensions
                    .unicode
                    .keywords
                    .set(key!("nu"), UnicodeValue::try_from_str(option).unwrap());
                Some((option, digits))
            }
            (option, _) => option,
        };
        let data_locale = DataLocale::from(&matched.id);
        let Some(default_symbols) =
            load::<DecimalSymbolsV1>(&data_locale, "").map(|data| data.payload)
        else {
            return context.range_error("decimal symbols unavailable for locale");
        };
        let Some((numbering, digits)) = matched_digits.or_else(|| {
            let name = default_symbols.get().numsys();
            digits(name).map(|digits| (name, digits))
        }) else {
            return context.range_error("decimal digits unavailable for locale");
        };
        let numbering = numbering.to_owned();
        let symbols = load::<DecimalSymbolsV1>(&data_locale, &numbering).map(|data| data.payload);
        let grouping = symbols
            .as_ref()
            .unwrap_or(&default_symbols)
            .get()
            .grouping_sizes;
        let symbols = symbols
            .or_else(|| {
                let reference = match numbering.as_str() {
                    "arab" => locale!("ar-EG"),
                    "arabext" => locale!("fa"),
                    _ => return None,
                };
                load::<DecimalSymbolsV1>(&DataLocale::from(&reference), &numbering)
                    .map(|data| data.payload)
            })
            .unwrap_or(default_symbols);
        let locale = matched.to_string();
        let nan = if traditional_chinese {
            "非數值"
        } else {
            "NaN"
        };
        Ok(Self {
            locale,
            style_locale: matched,
            numbering,
            digits,
            symbols,
            grouping,
            nan,
        })
    }

    pub(super) fn render(
        &self,
        context: &mut Context,
        options: &FormatOptions,
        value: Value,
    ) -> Result<Parts> {
        let number = mathematical_value(context, value)?;
        self.render_mathematical(options, number)
    }

    pub(in crate::runtime) fn render_mathematical(
        &self,
        options: &FormatOptions,
        number: MathematicalValue,
    ) -> Result<Parts> {
        let mut parts = Parts::default();
        let mut operand = None;
        let sign = match number {
            MathematicalValue::Decimal(mut decimal) => {
                if options.style == "percent" {
                    decimal.multiply_pow10(2);
                }
                let compact = if options.notation == "compact" {
                    Some(self.compact_patterns(options)?)
                } else {
                    None
                };
                let exponent_for = |magnitude: i16| match (&compact, options.notation.as_str()) {
                    (Some(data), _) => styles::compact_exponent(data, magnitude),
                    (_, "scientific") => magnitude,
                    (_, "engineering") => magnitude.div_euclid(3) * 3,
                    _ => 0,
                };
                let magnitude = decimal.nonzero_magnitude_start();
                let mut exponent = exponent_for(magnitude);
                let unrounded = decimal.clone();
                decimal.multiply_pow10(-exponent);
                options.digits.round(&mut decimal);
                if !decimal.is_zero() {
                    let new_exponent =
                        exponent_for(decimal.nonzero_magnitude_start().saturating_add(exponent));
                    if new_exponent != exponent {
                        exponent = new_exponent;
                        decimal = unrounded;
                        decimal.multiply_pow10(-exponent);
                        options.digits.round(&mut decimal);
                    }
                }
                decimal.apply_sign_display(options.sign_display());
                self.write_decimal(&mut parts, &decimal, options.grouping);
                if let Some(data) = compact {
                    parts = self.wrap_compact(parts, &decimal, exponent, &data)?;
                } else if matches!(options.notation.as_str(), "scientific" | "engineering") {
                    parts.push("exponentSeparator", "E");
                    if exponent < 0 {
                        parts.push("exponentMinusSign", self.symbols.get().minus_sign_prefix());
                    }
                    let exp = Decimal::from(exponent.unsigned_abs());
                    parts.push(
                        "exponentInteger",
                        &self.digit_range(&exp, 0, exp.nonzero_magnitude_start()),
                    );
                }
                let sign = decimal.sign();
                operand = Some(decimal);
                sign
            }
            MathematicalValue::NaN => {
                parts.push("nan", self.nan);
                Decimal::from(0)
                    .with_sign_display(options.sign_display())
                    .sign()
            }
            MathematicalValue::Infinity(negative) => {
                parts.push("infinity", "∞");
                Decimal::from(if negative { -1 } else { 1 })
                    .with_sign_display(options.sign_display())
                    .sign()
            }
        };
        self.apply_style(options, parts, sign, operand.as_ref())
    }

    fn signed(&self, parts: &mut Parts, sign: Sign, write: impl FnOnce(&mut Parts)) {
        let symbols = self.symbols.get();
        let (kind, prefix, suffix) = match sign {
            Sign::Negative => (
                "minusSign",
                symbols.minus_sign_prefix(),
                symbols.minus_sign_suffix(),
            ),
            Sign::Positive => (
                "plusSign",
                symbols.plus_sign_prefix(),
                symbols.plus_sign_suffix(),
            ),
            Sign::None => ("literal", "", ""),
        };
        sign_parts(parts, kind, prefix);
        write(parts);
        sign_parts(parts, kind, suffix);
    }

    fn write_decimal(&self, parts: &mut Parts, decimal: &Decimal, grouping: Grouping) {
        let magnitude = decimal.magnitude_range();
        let mut high = *magnitude.end();
        let symbols = self.symbols.get();
        let group = self.grouping;
        let primary = i16::from(group.primary);
        let secondary = if group.secondary == 0 {
            primary
        } else {
            i16::from(group.secondary)
        };
        let min = match grouping {
            Grouping::Always => 1,
            Grouping::Min2 => group.min_grouping.max(2),
            _ => group.min_grouping.max(1),
        };
        if !matches!(grouping, Grouping::Never)
            && primary > 0
            && high >= primary + i16::from(min) - 1
        {
            let leading = primary + ((high - primary) / secondary) * secondary;
            for cut in (primary..=leading).rev().step_by(secondary as usize) {
                parts.push("integer", &self.digit_range(decimal, cut, high));
                parts.push("group", symbols.grouping_separator());
                high = cut - 1;
            }
        }
        parts.push("integer", &self.digit_range(decimal, 0, high));
        if *magnitude.start() < 0 {
            parts.push("decimal", symbols.decimal_separator());
            parts.push(
                "fraction",
                &self.digit_range(decimal, *magnitude.start(), -1),
            );
        }
    }

    fn digit_range(&self, decimal: &Decimal, lo: i16, hi: i16) -> String {
        let digits = &self.digits;
        (lo..=hi)
            .rev()
            .map(|magnitude| digits[decimal.digit_at(magnitude) as usize])
            .collect()
    }
}

#[derive(Default)]
pub(in crate::runtime) struct Parts(pub Vec<(&'static str, String)>);

impl Parts {
    fn push(&mut self, kind: &'static str, content: &str) {
        if content.is_empty() {
            return;
        }
        if let Some((previous, text)) = self.0.last_mut()
            && *previous == kind
        {
            text.push_str(content);
        } else {
            self.0.push((kind, content.into()));
        }
    }
}

fn sign_parts(parts: &mut Parts, kind: &'static str, text: &str) {
    for character in text.chars() {
        let kind = if matches!(
            character,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{00a0}' | ' '
        ) {
            "literal"
        } else {
            kind
        };
        parts.push(kind, character.encode_utf8(&mut [0; 4]));
    }
}

pub(in crate::runtime) enum MathematicalValue {
    Decimal(Decimal),
    Infinity(bool),
    NaN,
}

pub(in crate::runtime) fn mathematical_value(
    context: &mut Context,
    value: Value,
) -> Result<MathematicalValue> {
    let value = context.to_primitive(value, Some(PrimitiveHint::Number))?;
    if let Value::BigInt(value) = value {
        return exact_decimal(&value.to_str_radix(10));
    }
    if let Some(text) = string_text(&value) {
        let text = text.trim_matches(js_whitespace);
        let approximate = string_to_number(text);
        if !approximate.is_finite() || approximate == 0.0 {
            return double_decimal(approximate);
        }
        let prefix = match text.as_bytes() {
            [b'0', b'x' | b'X', ..] => Some(16),
            [b'0', b'o' | b'O', ..] => Some(8),
            [b'0', b'b' | b'B', ..] => Some(2),
            _ => None,
        };
        if let Some(radix) = prefix {
            let integer = BigUint::parse_bytes(&text.as_bytes()[2..], radix)
                .expect("validated numeric string");
            return exact_decimal(&integer.to_str_radix(10));
        }
        return exact_decimal(text);
    }
    double_decimal(context.coerce_number(value)?)
}

fn double_decimal(number: f64) -> Result<MathematicalValue> {
    if number.is_nan() {
        return Ok(MathematicalValue::NaN);
    }
    if number.is_infinite() {
        return Ok(MathematicalValue::Infinity(number.is_sign_negative()));
    }
    if number == 0.0 && number.is_sign_negative() {
        return exact_decimal("-0");
    }
    exact_decimal(&crate::num_to_str(number))
}

fn exact_decimal(value: &str) -> Result<MathematicalValue> {
    // The caller has already validated ECMAScript's numeric grammar. The
    // fixed-decimal parser requires digits after a trailing dot and no plus
    // sign on a positive exponent.
    let value = value.trim_end_matches('.');
    let normalized;
    let value = if let Some(index) = value
        .find(['e', 'E'])
        .filter(|index| value.as_bytes().get(index + 1) == Some(&b'+'))
    {
        normalized = format!("{}{}", &value[..=index], &value[index + 2..]);
        normalized.as_str()
    } else {
        value
    };
    let Ok(mut decimal) = Decimal::try_from_str(value) else {
        return crate::runtime::unsupported("NumberFormat decimal exceeds supported precision");
    };
    if decimal.sign() == Sign::Positive {
        decimal.set_sign(Sign::None);
    }
    decimal.trim_start();
    decimal.trim_end();
    Ok(MathematicalValue::Decimal(decimal))
}
