use std::{collections::BTreeSet, sync::OnceLock};

use chrono_tz::Tz;
use icu_experimental::{
    dimension::provider::currency::extended::CurrencyExtendedDataV1, provider::Baked,
};
use icu_locale::{DataLocale, locale};
use icu_provider::{DataIdentifierBorrowed, DataMarkerAttributes, DataProvider, DataRequest};
use icu_time::zone::iana::IanaParserExtended;

use crate::Vm;

use crate::runtime::{
    Context, Result, Value,
    builtins::temporal::Calendar,
    intl::intl_collator::locales::{string_text, supports_collation},
    intl::number_format::{numbering_digits, options::SIMPLE_UNITS},
};

pub(in crate::runtime) fn supported_values_of(context: &mut Context, key: Value) -> Result<Value> {
    let key = context.coerce_string_value(key)?;
    let mut values: Vec<&str> = match string_text(&key).as_deref() {
        Some("calendar") => Calendar::names().collect(),
        Some("collation") => collations().to_vec(),
        Some("currency") => currencies().iter().map(String::as_str).collect(),
        Some("numberingSystem") => numbering_digits::names().collect(),
        Some("timeZone") => time_zones().to_vec(),
        Some("unit") => SIMPLE_UNITS.to_vec(),
        _ => return context.range_error("invalid Intl.supportedValuesOf key"),
    };
    values.sort_unstable();
    Ok(context.create_array(
        values
            .into_iter()
            .map(|name| Value::String(name.into()))
            .collect(),
    ))
}

fn collations() -> &'static [&'static str] {
    static COLLATIONS: OnceLock<Vec<&'static str>> = OnceLock::new();
    COLLATIONS.get_or_init(|| {
        // Query the same ICU metadata used by Intl.Collator for the CLDR
        // locales that provide each tailoring.
        [
            ("big5han", locale!("zh")),
            ("compat", locale!("ar")),
            ("dict", locale!("si")),
            ("direct", locale!("hi")),
            ("ducet", locale!("en")),
            ("emoji", locale!("en")),
            ("eor", locale!("en")),
            ("gb2312", locale!("zh")),
            ("phonebk", locale!("de")),
            ("phonetic", locale!("ln")),
            ("pinyin", locale!("zh")),
            ("reformed", locale!("sv")),
            ("searchjl", locale!("ko")),
            ("stroke", locale!("zh")),
            ("trad", locale!("es")),
            ("unihan", locale!("zh")),
            ("zhuyin", locale!("zh")),
        ]
        .into_iter()
        .filter_map(|(name, locale)| supports_collation(&locale.id, name).then_some(name))
        .collect()
    })
}

fn currencies() -> &'static [String] {
    static CURRENCIES: OnceLock<Vec<String>> = OnceLock::new();
    CURRENCIES.get_or_init(|| {
        let locale = DataLocale::from(&locale!("en").id);
        let mut values = Vec::new();
        // The formatter's baked provider does not expose the keys of this
        // data. Enumerate the bounded ISO 4217 code space once per process.
        for first in b'A'..=b'Z' {
            for second in b'A'..=b'Z' {
                for third in b'A'..=b'Z' {
                    let bytes = [first, second, third];
                    let code = str::from_utf8(&bytes).expect("ASCII currency code");
                    let marker =
                        DataMarkerAttributes::try_from_str(code).expect("ISO currency code");
                    let mut request = DataRequest::default();
                    request.id =
                        DataIdentifierBorrowed::for_marker_attributes_and_locale(marker, &locale);
                    request.metadata.silent = true;
                    if DataProvider::<CurrencyExtendedDataV1>::load(&Baked, request).is_ok() {
                        values.push(code.to_owned());
                    }
                }
            }
        }
        values
    })
}

fn time_zones() -> &'static [&'static str] {
    static TIME_ZONES: OnceLock<Vec<&'static str>> = OnceLock::new();
    TIME_ZONES.get_or_init(|| {
        IanaParserExtended::new()
            .iter()
            .filter_map(|zone| {
                let name = primary_zone_identifier(zone.canonical);
                (!zone.time_zone.is_unknown() && name.parse::<Tz>().is_ok()).then_some(name)
            })
            .chain(["UTC"])
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    })
}

pub(in crate::runtime) fn primary_zone_identifier(canonical: &str) -> &str {
    match canonical {
        "Etc/UTC" | "Etc/GMT" => "UTC",
        // IANA now defines these POSIX identifiers as links. ICU4X still
        // reports them as canonical, so resolve them through their targets.
        "CST6CDT" => "America/Chicago",
        "EST5EDT" => "America/New_York",
        "MST7MDT" => "America/Denver",
        "PST8PDT" => "America/Los_Angeles",
        name => name,
    }
}
