use super::*;
use crate::runtime::unsupported;
use icu_decimal::provider::{DecimalCompactLongV1, DecimalCompactShortV1};
use icu_experimental::dimension::provider::{
    currency::{
        essentials::CurrencyEssentialsV1, extended::CurrencyExtendedDataV1,
        patterns::CurrencyPatternsDataV1, symbols::CurrencySymbolsV1,
    },
    percent::PercentEssentialsV1,
};
use icu_experimental::provider::Baked as Dimensions;
use icu_pattern::{
    DoublePlaceholderKey, DoublePlaceholderPattern, PatternItem, SinglePlaceholderPattern,
};
use icu_plurals::PluralRules;

type CompactData = DataPayload<DecimalCompactShortV1>;

fn dimension<M: DataMarker>(locale: &DataLocale, attributes: &str) -> Option<DataPayload<M>>
where
    Dimensions: DataProvider<M>,
{
    let mut request = DataRequest::default();
    request.id = DataIdentifierBorrowed::for_marker_attributes_and_locale(
        DataMarkerAttributes::try_from_str(attributes).ok()?,
        locale,
    );
    request.metadata.silent = true;
    DataProvider::<M>::load(&Dimensions, request)
        .ok()
        .map(|r| r.payload)
}

pub(super) fn append(out: &mut Parts, parts: &Parts) {
    for (kind, text) in &parts.0 {
        out.push(kind, text);
    }
}

// CLDR stores the whitespace next to a unit or compact suffix in the pattern.
// ECMA-402 exposes that whitespace as a separate literal.
pub(super) fn affix(out: &mut Parts, kind: &'static str, text: &str) {
    let space = |c: char| c.is_whitespace() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}');
    let body = text.trim_matches(space);
    if body.is_empty() {
        out.push("literal", text);
        return;
    }
    let start = text.len() - text.trim_start_matches(space).len();
    out.push("literal", &text[..start]);
    out.push(kind, body);
    out.push("literal", &text[start + body.len()..]);
}

fn single(pattern: &SinglePlaceholderPattern, parts: &Parts, kind: &'static str) -> Parts {
    let mut out = Parts::default();
    for item in pattern.iter() {
        match item {
            PatternItem::Literal(text) => affix(&mut out, kind, text),
            PatternItem::Placeholder(_) => append(&mut out, parts),
        }
    }
    out
}

fn double(
    pattern: &DoublePlaceholderPattern,
    parts: &Parts,
    second: &Parts,
    literal_kind: &'static str,
) -> Parts {
    let mut out = Parts::default();
    for item in pattern.iter() {
        match item {
            PatternItem::Literal(text) => affix(&mut out, literal_kind, text),
            PatternItem::Placeholder(DoublePlaceholderKey::Place0) => append(&mut out, parts),
            PatternItem::Placeholder(DoublePlaceholderKey::Place1) => append(&mut out, second),
        }
    }
    out
}

pub(super) fn compact_exponent(data: &CompactData, magnitude: i16) -> i16 {
    data.get()
        .0
        .iter()
        .take_while(|row| i16::from(row.sized) <= magnitude)
        .last()
        .map_or(0, |row| {
            i16::from(row.sized - row.variable.get_default().0.get())
        })
}

impl DecimalLocale {
    fn plural_rules(&self) -> Result<PluralRules> {
        PluralRules::try_new_cardinal((&self.style_locale).into())
            .map_err(|_| crate::vm::Control::Bail("Intl plural data unavailable".into()))
    }
    fn data_locale(&self) -> DataLocale {
        DataLocale::from(&self.style_locale.id)
    }
    pub(super) fn compact_patterns(&self, options: &FormatOptions) -> Result<CompactData> {
        let locale = self.data_locale();
        let get = |attr: &str| {
            if options.compact_display == "long" {
                load::<DecimalCompactLongV1>(&locale, attr).map(|r| r.payload.cast())
            } else {
                load::<DecimalCompactShortV1>(&locale, attr).map(|r| r.payload)
            }
        };
        get(&self.numbering)
            .or_else(|| get(""))
            .ok_or_else(|| crate::vm::Control::Bail("Intl compact number data unavailable".into()))
    }
    pub(super) fn wrap_compact(
        &self,
        parts: Parts,
        number: &Decimal,
        exponent: i16,
        data: &CompactData,
    ) -> Result<Parts> {
        let magnitude = number.nonzero_magnitude_start().saturating_add(exponent);
        let Some(row) = data
            .get()
            .0
            .iter()
            .take_while(|r| i16::from(r.sized) <= magnitude)
            .last()
        else {
            return Ok(parts);
        };
        let rules = self.plural_rules()?;
        let (_, pattern) = row.variable.get((&number.absolute).into(), &rules);
        Ok(single(pattern, &parts, "compact"))
    }
    pub(super) fn apply_style(
        &self,
        options: &FormatOptions,
        parts: Parts,
        sign: Sign,
        operand: Option<&Decimal>,
    ) -> Result<Parts> {
        match options.style.as_str() {
            "percent" => self.percent(parts, sign),
            "currency" => self.currency(parts, sign, operand, options),
            "unit" => self.unit(&self.sign_amount(&parts, sign), operand, options),
            _ => Ok(self.sign_amount(&parts, sign)),
        }
    }
    fn sign_amount(&self, amount: &Parts, sign: Sign) -> Parts {
        let mut out = Parts::default();
        self.signed(&mut out, sign, |out| append(out, amount));
        out
    }
    fn percent(&self, parts: Parts, sign: Sign) -> Result<Parts> {
        let locale = self.data_locale();
        let Some(data) = dimension::<PercentEssentialsV1>(&locale, &self.numbering)
            .or_else(|| dimension::<PercentEssentialsV1>(&locale, ""))
        else {
            return unsupported("Intl percent data unavailable");
        };
        let data = data.get();
        let mut sign_part = Parts::default();
        match sign {
            Sign::None => return Ok(single(&data.unsigned_pattern, &parts, "percentSign")),
            Sign::Positive => sign_parts(&mut sign_part, "plusSign", &data.plus_sign),
            Sign::Negative => sign_parts(&mut sign_part, "minusSign", &data.minus_sign),
        }
        Ok(double(
            &data.signed_pattern,
            &parts,
            &sign_part,
            "percentSign",
        ))
    }
    fn currency(
        &self,
        parts: Parts,
        sign: Sign,
        operand: Option<&Decimal>,
        options: &FormatOptions,
    ) -> Result<Parts> {
        let code = options
            .currency
            .as_deref()
            .expect("currency style requires a code");
        let locale = self.data_locale();
        if options.currency_display == "name" {
            let Some(patterns) = dimension::<CurrencyPatternsDataV1>(&locale, "") else {
                return unsupported("Intl currency name patterns unavailable");
            };
            let names = dimension::<CurrencyExtendedDataV1>(&locale, code);
            let rules = self.plural_rules()?;
            let value = operand.map(Into::into).unwrap_or_else(|| 0u8.into());
            let name = names.as_ref().map_or(code, |n| n.get().get(value, &rules));
            let tag = Parts(vec![("currency", name.to_owned())]);
            let result = double(patterns.get().get(value, &rules), &parts, &tag, "literal");
            return Ok(self.sign_amount(&result, sign));
        }
        let Some(essentials) = dimension::<CurrencyEssentialsV1>(&locale, &self.numbering)
            .or_else(|| dimension::<CurrencyEssentialsV1>(&locale, ""))
        else {
            return unsupported("Intl currency data unavailable");
        };
        let symbol = match options.currency_display.as_str() {
            "code" => None,
            width => dimension::<CurrencySymbolsV1>(
                &locale,
                &format!("{}/{code}", if width == "narrowSymbol" { "n" } else { "s" }),
            ),
        };
        let (label, first, last) = symbol.as_ref().map_or((code, true, true), |s| {
            let s = s.get();
            (s.as_str(), s.starts_with_letter(), s.ends_with_letter())
        });
        let style = essentials.get();
        let accounting = options.currency_sign == "accounting";
        let negative = if sign != Sign::Negative {
            None
        } else if accounting {
            style.get_negative_accounting(first, last)
        } else {
            style.get_negative(first, last)
        };
        let pattern = negative.unwrap_or_else(|| {
            if accounting {
                style.get_positive_accounting(first, last)
            } else {
                style.get_positive(first, last)
            }
        });
        let mut result = double(
            pattern,
            &parts,
            &Parts(vec![("currency", label.to_owned())]),
            "literal",
        );
        if negative.is_none() {
            return Ok(self.sign_amount(&result, sign));
        }
        // The negative pattern may contain parentheses or an explicit minus sign.
        let mut tagged = Parts::default();
        for (kind, text) in result.0.drain(..) {
            if kind == "literal" {
                for c in text.chars() {
                    tagged.push(
                        if matches!(c, '-' | '−') {
                            "minusSign"
                        } else {
                            "literal"
                        },
                        c.encode_utf8(&mut [0; 4]),
                    );
                }
            } else {
                tagged.push(kind, &text);
            }
        }
        Ok(tagged)
    }
    fn unit(
        &self,
        parts: &Parts,
        operand: Option<&Decimal>,
        options: &FormatOptions,
    ) -> Result<Parts> {
        let unit = options.unit.as_deref().expect("unit style requires a unit");
        let category = match operand {
            Some(value) => self.plural_rules()?.category_for(value),
            None => icu_plurals::PluralCategory::Other,
        };
        super::locale_data::format(
            &self.style_locale.id,
            &options.unit_display,
            unit,
            category,
            parts,
        )
        .ok_or_else(|| crate::vm::Control::Bail(format!("Intl unit data unavailable for {unit}")))
    }
}
