use std::collections::HashSet;

use icu_collator::{
    preferences::CollationType,
    provider::{Baked, CollationMetadataV1},
};
use icu_locale::{DataLocale, LanguageIdentifier, Locale, LocaleCanonicalizer, LocaleExpander};
use icu_provider::{
    DataIdentifierBorrowed, DataMarkerAttributes, DataProvider, DataRequest, DataResponse,
};

use crate::Vm;

use crate::runtime::{builtins::array::array_like, is_object, is_string};
use super::{Context, Result, Value};

const CANONICALIZER: LocaleCanonicalizer = LocaleCanonicalizer::new_extended();
const LANGUAGES: LocaleExpander = LocaleExpander::new_common();

pub(in crate::runtime) fn canonicalize_list(context: &mut Context, locales: Value) -> Result<Vec<Locale>> {
    if matches!(locales, Value::Undefined) {
        return Ok(Vec::new());
    }
    if is_string(&locales) {
        return Ok(vec![canonicalize(context, locales)?]);
    }
    let (locales, length) = array_like(context, locales)?;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for index in 0..length {
        context.tick()?;
        let key = index.to_string();
        if !context.has_string_property(&locales, &key)? {
            continue;
        }
        let value = context.get(&locales, &key)?;
        if !is_string(&value) && !is_object(&value) {
            return context.type_error("locale must be a string or object");
        }
        let locale = canonicalize(context, value)?;
        if seen.insert(locale.clone()) {
            result.push(locale);
        }
    }
    Ok(result)
}

fn canonicalize(context: &mut Context, value: Value) -> Result<Locale> {
    let value = context.coerce_string_value(value)?;
    let Some(text) = string_text(&value) else {
        return context.range_error("invalid locale identifier");
    };
    let Ok(mut locale) = text.parse::<Locale>() else {
        return context.range_error("invalid locale identifier");
    };
    if !well_formed(&text) {
        return context.range_error("invalid locale identifier");
    }
    CANONICALIZER.canonicalize(&mut locale);
    Ok(locale)
}

pub(in crate::runtime) fn string_text(value: &Value) -> Option<std::borrow::Cow<'_, str>> {
    match value {
        Value::String(text) => Some(std::borrow::Cow::Borrowed(text)),
        Value::Utf16String(units) => String::from_utf16(units).ok().map(std::borrow::Cow::Owned),
        _ => None,
    }
}

fn well_formed(text: &str) -> bool {
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    let mut subtags = lower.split('-');
    let language = subtags.next().unwrap_or_default();
    if !matches!(language.len(), 2 | 3 | 5..=8) {
        return false;
    }
    let mut extensions = HashSet::new();
    let mut variants = HashSet::new();
    for subtag in subtags {
        if subtag == "x" {
            break;
        }
        if subtag.len() == 1 {
            if !extensions.insert(subtag) {
                return false;
            }
        } else if extensions.is_empty()
            && (subtag.len() >= 5 || (subtag.len() == 4 && subtag.as_bytes()[0].is_ascii_digit()))
            && !variants.insert(subtag)
        {
            return false;
        }
    }
    true
}

pub(in crate::runtime) fn match_locale(requested: &LanguageIdentifier) -> Option<LanguageIdentifier> {
    let language = requested.language;
    if language.is_unknown() {
        return None;
    }
    let data_locale = DataLocale::from(requested);
    let metadata = collation_metadata(&data_locale, "")?;
    match metadata.metadata.locale {
        None => return Some(requested.clone()),
        Some(locale) if !locale.is_unknown() => return Some(locale.into_locale().id),
        _ => {}
    }

    // Some languages use root collation weights without their own tailoring.
    // Recognize them through the common likely-subtags data.
    let base = LanguageIdentifier {
        language,
        ..LanguageIdentifier::UNKNOWN
    };
    let mut maximized = base.clone();
    LANGUAGES.maximize(&mut maximized);
    if maximized == base {
        return None;
    }
    let mut matched = base;
    matched.script = requested
        .script
        .filter(|script| Some(*script) == maximized.script);
    matched.region = requested
        .region
        .filter(|region| Some(*region) == maximized.region);
    Some(matched)
}

pub(in crate::runtime) fn supports_collation(locale: &LanguageIdentifier, value: &str) -> bool {
    !matches!(value, "" | "standard" | "search")
        && collation_metadata(&DataLocale::from(locale), value).is_some()
}

pub(super) fn search_collation(locale: &LanguageIdentifier) -> CollationType {
    let data_locale = DataLocale::from(locale);
    let has_local_search = collation_metadata(&data_locale, "search").is_some_and(|data| {
        data.metadata
            .locale
            .is_none_or(|fallback| fallback.language == locale.language)
    });
    if locale.language.as_str() == "de" && !has_local_search {
        // The compact ICU data omits German search tailoring. German phonebook
        // weights retain the umlaut expansions needed for search equivalence.
        CollationType::Phonebk
    } else {
        CollationType::Search
    }
}

fn collation_metadata(
    locale: &DataLocale,
    collation: &str,
) -> Option<DataResponse<CollationMetadataV1>> {
    let marker = DataMarkerAttributes::try_from_str(collation).ok()?;
    let mut request = DataRequest::default();
    request.id = DataIdentifierBorrowed::for_marker_attributes_and_locale(marker, locale);
    request.metadata.silent = true;
    DataProvider::<CollationMetadataV1>::load(&Baked, request).ok()
}
