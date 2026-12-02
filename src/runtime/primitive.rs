use std::{cmp::Ordering, rc::Rc};

use icu_collator::CollatorBorrowed;
use unicode_normalization::UnicodeNormalization;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value, is_object, is_string,
    object::PropertyDescriptor, string_code_unit, string_length, string_units, to_number,
    to_uint32, unsupported, utf16_value,
};
use crate::Vm;

const MAX_STRING_ALLOCATION_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum PrimitiveHint {
    Number,
    String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum PrimitiveKind {
    Boolean,
    Number,
    String,
    BigInt,
    Symbol,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum StringBuiltin {
    FromCharCode,
    FromCodePoint,
    At,
    CharAt,
    CharCodeAt,
    CodePointAt,
    Concat,
    IsWellFormed,
    Html(StringHtmlBuiltin),
    LocaleCompare,
    Match,
    MatchAll,
    Normalize,
    PadEnd,
    PadStart,
    Raw,
    Repeat,
    Replace,
    ReplaceAll,
    Search,
    Slice,
    Split,
    Substr,
    Substring,
    StartsWith,
    EndsWith,
    Includes,
    IndexOf,
    LastIndexOf,
    ToLowerCase,
    ToUpperCase,
    ToLocaleLowerCase,
    ToLocaleUpperCase,
    ToWellFormed,
    Trim,
    TrimEnd,
    TrimStart,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum StringHtmlBuiltin {
    Anchor,
    Big,
    Blink,
    Bold,
    Fixed,
    FontColor,
    FontSize,
    Italics,
    Link,
    Small,
    Strike,
    Sub,
    Sup,
}

impl StringHtmlBuiltin {
    const ALL: [Self; 13] = [
        Self::Anchor,
        Self::Big,
        Self::Blink,
        Self::Bold,
        Self::Fixed,
        Self::FontColor,
        Self::FontSize,
        Self::Italics,
        Self::Link,
        Self::Small,
        Self::Strike,
        Self::Sub,
        Self::Sup,
    ];

    fn name_tag_attribute(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Anchor => ("anchor", "a", "name"),
            Self::Big => ("big", "big", ""),
            Self::Blink => ("blink", "blink", ""),
            Self::Bold => ("bold", "b", ""),
            Self::Fixed => ("fixed", "tt", ""),
            Self::FontColor => ("fontcolor", "font", "color"),
            Self::FontSize => ("fontsize", "font", "size"),
            Self::Italics => ("italics", "i", ""),
            Self::Link => ("link", "a", "href"),
            Self::Small => ("small", "small", ""),
            Self::Strike => ("strike", "strike", ""),
            Self::Sub => ("sub", "sub", ""),
            Self::Sup => ("sup", "sup", ""),
        }
    }
}

impl StringBuiltin {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::FromCharCode => "fromCharCode",
            Self::FromCodePoint => "fromCodePoint",
            Self::At => "at",
            Self::CharCodeAt => "charCodeAt",
            Self::CharAt => "charAt",
            Self::CodePointAt => "codePointAt",
            Self::Concat => "concat",
            Self::IsWellFormed => "isWellFormed",
            Self::Html(method) => method.name_tag_attribute().0,
            Self::LocaleCompare => "localeCompare",
            Self::Match => "match",
            Self::MatchAll => "matchAll",
            Self::Normalize => "normalize",
            Self::PadEnd => "padEnd",
            Self::PadStart => "padStart",
            Self::Raw => "raw",
            Self::Repeat => "repeat",
            Self::Replace => "replace",
            Self::ReplaceAll => "replaceAll",
            Self::Search => "search",
            Self::Slice => "slice",
            Self::Split => "split",
            Self::Substr => "substr",
            Self::Substring => "substring",
            Self::StartsWith => "startsWith",
            Self::EndsWith => "endsWith",
            Self::Includes => "includes",
            Self::IndexOf => "indexOf",
            Self::LastIndexOf => "lastIndexOf",
            Self::ToLowerCase => "toLowerCase",
            Self::ToUpperCase => "toUpperCase",
            Self::ToLocaleLowerCase => "toLocaleLowerCase",
            Self::ToLocaleUpperCase => "toLocaleUpperCase",
            Self::ToWellFormed => "toWellFormed",
            Self::Trim => "trim",
            Self::TrimEnd => "trimEnd",
            Self::TrimStart => "trimStart",
        }
    }

    pub(super) fn length(self) -> u8 {
        match self {
            Self::Html(method) => u8::from(!method.name_tag_attribute().2.is_empty()),
            Self::Slice
            | Self::Split
            | Self::Substr
            | Self::Substring
            | Self::Replace
            | Self::ReplaceAll => 2,
            Self::IsWellFormed
            | Self::Normalize
            | Self::ToLowerCase
            | Self::ToUpperCase
            | Self::ToLocaleLowerCase
            | Self::ToLocaleUpperCase
            | Self::ToWellFormed
            | Self::Trim
            | Self::TrimEnd
            | Self::TrimStart => 0,
            _ => 1,
        }
    }

    pub(super) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::FromCharCode => {
                let mut units = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    units.push(to_uint32(context.coerce_number(argument)?) as u16);
                }
                Ok(utf16_value(units.into()))
            }
            Self::FromCodePoint => {
                let mut units = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    let code = context.coerce_number(argument)?;
                    if !(0.0..=0x10_ffff as f64).contains(&code) || code.fract() != 0.0 {
                        return context.range_error("invalid Unicode code point");
                    }
                    let code = code as u32;
                    if let Ok(unit) = u16::try_from(code) {
                        units.push(unit);
                    } else {
                        let character =
                            char::from_u32(code).expect("validated supplementary code point");
                        units.extend_from_slice(character.encode_utf16(&mut [0; 2]));
                    }
                }
                Ok(utf16_value(units.into()))
            }
            Self::Slice => slice(context, receiver, arguments),
            Self::Split => split(context, receiver, arguments),
            Self::Substr => substr(context, receiver, arguments),
            Self::Substring => substring(context, receiver, arguments),
            Self::Raw => raw_string(context, arguments),
            Self::Repeat => repeat_string(context, receiver, arguments),
            Self::Html(method) => {
                let (_, tag, attribute) = method.name_tag_attribute();
                create_html(context, receiver, arguments, tag, attribute)
            }
            Self::LocaleCompare => {
                crate::runtime::intl::intl_collator::locale_compare(context, receiver, arguments)
            }
            Self::Concat
            | Self::IsWellFormed
            | Self::Normalize
            | Self::ToLowerCase
            | Self::ToUpperCase
            | Self::ToLocaleLowerCase
            | Self::ToLocaleUpperCase
            | Self::ToWellFormed
            | Self::Trim
            | Self::TrimEnd
            | Self::TrimStart => {
                if Context::nullish(&receiver) {
                    return context.type_error("String method requires a receiver");
                }
                let string = context.coerce_string_value(receiver)?;
                match self {
                    Self::Concat => {
                        let mut result = crate::runtime::execution::template::TemplateText::default();
                        result.push(&string);
                        for argument in arguments {
                            result.push(&context.coerce_string_value(argument)?);
                        }
                        Ok(result.into_value())
                    }
                    Self::IsWellFormed => Ok(Value::Bool(!has_unpaired_surrogate(&string))),
                    Self::Normalize => {
                        let form = arguments.into_iter().next().unwrap_or(Value::Undefined);
                        let form = if matches!(form, Value::Undefined) {
                            Value::String("NFC".into())
                        } else {
                            context.coerce_string_value(form)?
                        };
                        let Value::String(form) = form else {
                            return context.range_error("invalid normalization form");
                        };
                        let normalize: fn(&str) -> String = match form.as_ref() {
                            "NFC" => |text| text.nfc().collect(),
                            "NFD" => |text| text.nfd().collect(),
                            "NFKC" => |text| text.nfkc().collect(),
                            "NFKD" => |text| text.nfkd().collect(),
                            _ => return context.range_error("invalid normalization form"),
                        };
                        Ok(transform_scalar_runs(string, normalize))
                    }
                    Self::ToLowerCase | Self::ToLocaleLowerCase => {
                        Ok(transform_scalar_runs(string, str::to_lowercase))
                    }
                    Self::ToUpperCase | Self::ToLocaleUpperCase => {
                        Ok(transform_scalar_runs(string, str::to_uppercase))
                    }
                    Self::ToWellFormed => Ok(match string {
                        Value::Utf16String(text) => {
                            Value::String(String::from_utf16_lossy(&text).into())
                        }
                        _ => string,
                    }),
                    _ => Ok(trim_string(
                        string,
                        self != Self::TrimEnd,
                        self != Self::TrimStart,
                    )),
                }
            }
            Self::PadEnd | Self::PadStart => {
                pad_string(context, receiver, arguments, self == Self::PadStart)
            }
            Self::StartsWith | Self::EndsWith | Self::Includes => {
                search_string(context, self, receiver, arguments)
            }
            Self::IndexOf | Self::LastIndexOf => {
                string_index(context, receiver, arguments, self == Self::LastIndexOf)
            }
            Self::Replace | Self::ReplaceAll => crate::runtime::builtins::text_replace::string_replace(
                context,
                receiver,
                arguments,
                self == Self::ReplaceAll,
            ),
            Self::Match | Self::MatchAll | Self::Search => {
                use crate::runtime::builtins::regexp::RegExpBuiltin;
                let method = match self {
                    Self::Match => RegExpBuiltin::Match,
                    Self::MatchAll => RegExpBuiltin::MatchAll,
                    _ => RegExpBuiltin::Search,
                };
                crate::runtime::builtins::regexp::string_pattern(
                    context,
                    receiver,
                    arguments.into_iter().next().unwrap_or(Value::Undefined),
                    method,
                )
            }
            Self::At | Self::CharAt | Self::CharCodeAt | Self::CodePointAt => {
                if Context::nullish(&receiver) {
                    return context.type_error("String method requires a receiver");
                }
                let string = context.coerce_string_value(receiver)?;
                let argument = arguments.into_iter().next().unwrap_or(Value::Undefined);
                let index = context.coerce_number(argument)?;
                let mut index = if index.is_nan() { 0.0 } else { index.trunc() };
                if self == Self::At && index < 0.0 {
                    index += string_length(&string).unwrap() as f64;
                }
                let mut units = string_units(&string).unwrap();
                let unit = (index >= 0.0 && index.is_finite())
                    .then(|| units.nth(index as usize))
                    .flatten();
                Ok(match (self, unit) {
                    (Self::CharCodeAt, unit) => Value::Number(unit.map_or(f64::NAN, f64::from)),
                    (Self::CharAt, None) => Value::String("".into()),
                    (_, None) => Value::Undefined,
                    (Self::CodePointAt, Some(first)) => {
                        let scalar = match (first, units.next()) {
                            (0xd800..=0xdbff, Some(second @ 0xdc00..=0xdfff)) => {
                                0x10000
                                    + (u32::from(first - 0xd800) << 10)
                                    + u32::from(second - 0xdc00)
                            }
                            _ => u32::from(first),
                        };
                        Value::Number(f64::from(scalar))
                    }
                    (_, Some(unit)) => string_code_unit(unit),
                })
            }
        }
    }
}

fn raw_string(context: &mut Context, arguments: Vec<Value>) -> Result<Value> {
    let mut arguments = arguments.into_iter();
    let template = arguments.next().unwrap_or(Value::Undefined);
    let template = if is_object(&template) {
        template
    } else {
        context.box_primitive(template)?
    };
    let raw = context.get(&template, "raw")?;
    let (raw, length) = crate::runtime::builtins::array::array_like(context, raw)?;
    let mut result = crate::runtime::execution::template::TemplateText::default();
    for index in 0..length {
        context.tick()?;
        let segment = context.get(&raw, &index.to_string())?;
        result.push(&context.coerce_string_value(segment)?);
        if index + 1 < length
            && let Some(substitution) = arguments.next()
        {
            result.push(&context.coerce_string_value(substitution)?);
        }
    }
    Ok(result.into_value())
}

pub(super) fn compare_strings(
    collator: &CollatorBorrowed<'_>,
    string: Value,
    other: Value,
) -> Value {
    let order = match (&string, &other) {
        (Value::String(left), Value::String(right)) => collator.compare(left, right),
        (Value::Utf16String(left), Value::Utf16String(right)) => {
            collator.compare_utf16(left, right)
        }
        (Value::Utf16String(left), Value::String(right)) => {
            collator.compare_utf16(left, &right.encode_utf16().collect::<Vec<_>>())
        }
        (Value::String(left), Value::Utf16String(right)) => {
            collator.compare_utf16(&left.encode_utf16().collect::<Vec<_>>(), right)
        }
        _ => unreachable!("string coercion returned a non-string"),
    };
    let order = if order == Ordering::Equal {
        // ICU gives lone surrogates the replacement character's weight.
        // Within a tie, order malformed strings by their canonical code units.
        match (
            has_unpaired_surrogate(&string),
            has_unpaired_surrogate(&other),
        ) {
            (true, true) => {
                let left = transform_scalar_runs(string, |text| text.nfd().collect());
                let right = transform_scalar_runs(other, |text| text.nfd().collect());
                string_units(&left)
                    .unwrap()
                    .cmp(string_units(&right).unwrap())
            }
            (left, right) => left.cmp(&right),
        }
    } else {
        order
    };
    Value::Number(match order {
        Ordering::Less => -1.0,
        Ordering::Equal => 0.0,
        Ordering::Greater => 1.0,
    })
}

fn has_unpaired_surrogate(string: &Value) -> bool {
    matches!(string, Value::Utf16String(text)
        if char::decode_utf16(text.iter().copied()).any(|unit| unit.is_err()))
}

fn transform_scalar_runs(string: Value, transform: fn(&str) -> String) -> Value {
    match string {
        Value::String(text) => Value::String(transform(&text).into()),
        Value::Utf16String(text) => {
            let mut result = Vec::with_capacity(text.len());
            let mut run = String::new();
            for item in char::decode_utf16(text.iter().copied()) {
                match item {
                    Ok(character) => run.push(character),
                    Err(error) => {
                        if !run.is_empty() {
                            result.extend(transform(&run).encode_utf16());
                            run.clear();
                        }
                        result.push(error.unpaired_surrogate());
                    }
                }
            }
            if !run.is_empty() {
                result.extend(transform(&run).encode_utf16());
            }
            utf16_value(result.into())
        }
        _ => unreachable!("expected a string"),
    }
}

fn trim_string(string: Value, trim_start: bool, trim_end: bool) -> Value {
    match string {
        Value::String(text) => {
            let mut trimmed = text.as_ref();
            if trim_start {
                trimmed = trimmed.trim_start_matches(super::js_whitespace);
            }
            if trim_end {
                trimmed = trimmed.trim_end_matches(super::js_whitespace);
            }
            if trimmed.len() == text.len() {
                Value::String(text)
            } else {
                Value::String(trimmed.into())
            }
        }
        Value::Utf16String(text) => {
            let whitespace =
                |&&unit: &&u16| char::from_u32(u32::from(unit)).is_some_and(super::js_whitespace);
            let start = if trim_start {
                text.iter().take_while(whitespace).count()
            } else {
                0
            };
            let end = if trim_end {
                text.len() - text[start..].iter().rev().take_while(whitespace).count()
            } else {
                text.len()
            };
            if end - start == text.len() {
                Value::Utf16String(text)
            } else {
                utf16_value(text[start..end].into())
            }
        }
        _ => unreachable!("ToString returns a string"),
    }
}

fn string_buffer<T>(context: &Context, length: usize) -> Result<Vec<T>> {
    let mut output = Vec::new();
    if length > MAX_STRING_ALLOCATION_BYTES / size_of::<T>()
        || output.try_reserve_exact(length).is_err()
    {
        return context.range_error("string allocation exceeds the available storage");
    }
    Ok(output)
}

fn create_html(
    context: &mut Context,
    receiver: Value,
    arguments: Vec<Value>,
    tag: &str,
    attribute: &str,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String HTML method requires a receiver");
    }
    let contents = context.coerce_string_value(receiver)?;
    let attribute_value = if attribute.is_empty() {
        None
    } else {
        let value = arguments.into_iter().next().unwrap_or(Value::Undefined);
        Some(context.coerce_string_value(value)?)
    };
    const QUOTE: u16 = b'"' as u16;
    const ESCAPED_QUOTE: &str = "&quot;";
    let attribute_units = attribute_value.as_ref().and_then(string_units);
    let attribute_length = attribute_units.clone().map_or(0, |units| {
        attribute.len()
            + 4
            + units
                .map(|unit| {
                    if unit == QUOTE {
                        ESCAPED_QUOTE.len()
                    } else {
                        1
                    }
                })
                .sum::<usize>()
    });
    let length = 2 * tag.len() + 5 + string_length(&contents).unwrap() + attribute_length;
    let mut result = string_buffer(context, length)?;
    result.push(b'<' as u16);
    result.extend(tag.encode_utf16());
    if let Some(units) = attribute_units {
        result.push(b' ' as u16);
        result.extend(attribute.encode_utf16());
        result.extend([b'=' as u16, QUOTE]);
        for unit in units {
            if unit == QUOTE {
                result.extend(ESCAPED_QUOTE.encode_utf16());
            } else {
                result.push(unit);
            }
        }
        result.push(QUOTE);
    }
    result.push(b'>' as u16);
    result.extend(string_units(&contents).expect("ToString returns a string"));
    result.extend("</".encode_utf16());
    result.extend(tag.encode_utf16());
    result.push(b'>' as u16);
    Ok(utf16_value(result.into()))
}

fn append_repeated<T: Copy>(output: &mut Vec<T>, pattern: &[T], length: usize) {
    let start = output.len();
    output.extend_from_slice(&pattern[..length.min(pattern.len())]);
    let mut written = output.len() - start;
    while written < length {
        let count = written.min(length - written);
        output.extend_from_within(start..start + count);
        written += count;
    }
}

fn repeat_string(context: &mut Context, receiver: Value, arguments: Vec<Value>) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String.repeat requires a receiver");
    }
    let string = context.coerce_string_value(receiver)?;
    let count = context
        .coerce_number(arguments.into_iter().next().unwrap_or(Value::Undefined))?
        .trunc();
    if count < 0.0 || count.is_infinite() {
        return context.range_error("invalid string repeat count");
    }
    let count = count as usize;
    if count == 0 {
        return Ok(Value::String("".into()));
    }
    match string {
        Value::String(text) if count == 1 || text.is_empty() => Ok(Value::String(text)),
        Value::String(text) => {
            let length = text.len().saturating_mul(count);
            let mut output = string_buffer(context, length)?;
            append_repeated(&mut output, text.as_bytes(), length);
            Ok(Value::String(
                String::from_utf8(output).expect("repeated UTF-8").into(),
            ))
        }
        Value::Utf16String(text) if count == 1 || text.is_empty() => Ok(Value::Utf16String(text)),
        Value::Utf16String(text) => {
            let length = text.len().saturating_mul(count);
            let mut output = string_buffer(context, length)?;
            append_repeated(&mut output, &text, length);
            Ok(Value::Utf16String(output.into()))
        }
        _ => unreachable!("ToString returns a string"),
    }
}

fn pad_string(
    context: &mut Context,
    receiver: Value,
    arguments: Vec<Value>,
    at_start: bool,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String padding requires a receiver");
    }
    let string = context.coerce_string_value(receiver)?;
    let mut arguments = arguments.into_iter();
    let length = context
        .coerce_number(arguments.next().unwrap_or(Value::Undefined))?
        .clamp(0.0, 9_007_199_254_740_991.0) as usize;
    let original_length = string_length(&string).expect("ToString returns a string");
    if length <= original_length {
        return Ok(string);
    }
    let filler = match arguments.next() {
        None | Some(Value::Undefined) => Value::String(" ".into()),
        Some(value) => context.coerce_string_value(value)?,
    };
    let filler_length = string_length(&filler).expect("ToString returns a string");
    if filler_length == 0 {
        return Ok(string);
    }
    let padding = length - original_length;
    let mut output = string_buffer(context, length)?;
    let pattern: Vec<_> = string_units(&filler)
        .expect("ToString returns a string")
        .take(padding)
        .collect();
    if at_start {
        append_repeated(&mut output, &pattern, padding);
    }
    output.extend(string_units(&string).expect("ToString returns a string"));
    if !at_start {
        append_repeated(&mut output, &pattern, padding);
    }
    Ok(utf16_value(output.into()))
}

fn search_string(
    context: &mut Context,
    method: StringBuiltin,
    receiver: Value,
    arguments: Vec<Value>,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String search requires a receiver");
    }
    let text = context.coerce_string_value(receiver)?;
    let mut arguments = arguments.into_iter();
    let needle = arguments.next().unwrap_or(Value::Undefined);
    if context.is_regexp(&needle)? {
        return context.type_error("String search does not accept a regular expression");
    }
    let needle = context.coerce_string_value(needle)?;
    let length = string_length(&text).expect("ToString returns a string");
    let argument = arguments.next().unwrap_or(Value::Undefined);
    let position = if method == StringBuiltin::EndsWith && matches!(argument, Value::Undefined) {
        length
    } else {
        context.coerce_number(argument)?.max(0.0).min(length as f64) as usize
    };
    let needle: Vec<u16> = string_units(&needle)
        .expect("ToString returns a string")
        .collect();
    let text: Vec<u16> = string_units(&text)
        .expect("ToString returns a string")
        .collect();
    let found = match method {
        StringBuiltin::StartsWith => text[position..].starts_with(&needle),
        StringBuiltin::EndsWith => text[..position].ends_with(&needle),
        StringBuiltin::Includes => includes_units(&text[position..], &needle),
        _ => unreachable!("only String search methods use this path"),
    };
    Ok(Value::Bool(found))
}

fn includes_units(text: &[u16], needle: &[u16]) -> bool {
    index_units(text.iter().copied(), text.len(), needle).is_some()
}

fn index_units(text: impl Iterator<Item = u16>, length: usize, needle: &[u16]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > length {
        return None;
    }
    let prefixes = search_prefixes(needle);
    let mut matched = 0;
    for (index, unit) in text.enumerate() {
        matched = advance_search(needle, &prefixes, matched, unit);
        if matched == needle.len() {
            return Some(index + 1 - needle.len());
        }
    }
    None
}

fn string_index(
    context: &mut Context,
    receiver: Value,
    arguments: Vec<Value>,
    reverse: bool,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String search requires a receiver");
    }
    let mut args = arguments.into_iter();
    let text = context.coerce_string_value(receiver)?;
    let needle = context.coerce_string_value(args.next().unwrap_or(Value::Undefined))?;
    let position = context.coerce_number(args.next().unwrap_or(Value::Undefined))?;
    let source: Vec<_> = string_units(&text).unwrap().collect();
    let position = if reverse && position.is_nan() {
        source.len()
    } else {
        position.clamp(0.0, source.len() as f64) as usize
    };
    let mut needle: Vec<_> = string_units(&needle).unwrap().collect();
    let found = if reverse {
        let end = position.saturating_add(needle.len()).min(source.len());
        needle.reverse();
        index_units(source[..end].iter().copied().rev(), end, &needle)
            .map(|offset| end - offset - needle.len())
    } else {
        let tail = &source[position..];
        index_units(tail.iter().copied(), tail.len(), &needle).map(|offset| position + offset)
    };
    Ok(Value::Number(found.map_or(-1.0, |index| index as f64)))
}

pub(super) fn search_prefixes(needle: &[u16]) -> Vec<usize> {
    let mut prefixes = vec![0; needle.len()];
    for index in 1..needle.len() {
        prefixes[index] = advance_search(needle, &prefixes, prefixes[index - 1], needle[index]);
    }
    prefixes
}

pub(super) fn advance_search(
    needle: &[u16],
    prefixes: &[usize],
    mut matched: usize,
    unit: u16,
) -> usize {
    while matched > 0 && needle[matched] != unit {
        matched = prefixes[matched - 1];
    }
    matched + usize::from(needle[matched] == unit)
}

fn split(context: &mut Context, receiver: Value, arguments: Vec<Value>) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String.prototype.split requires a receiver");
    }
    let mut arguments = arguments.into_iter();
    let separator = arguments.next().unwrap_or(Value::Undefined);
    let limit = arguments.next().unwrap_or(Value::Undefined);
    if is_object(&separator) {
        let splitter = context.get_symbol(&separator, &Symbol::regexp_split())?;
        if !Context::nullish(&splitter) {
            return Vm::call(context, &splitter, separator, vec![receiver, limit]);
        }
    }
    let text = context.coerce_string_value(receiver)?;
    let limit = split_limit(context, limit)?;
    if matches!(separator, Value::Undefined) {
        return Ok(context.create_array(if limit == 0 { Vec::new() } else { vec![text] }));
    }
    let separator = context.coerce_string_value(separator)?;
    if limit == 0 {
        return Ok(context.create_array(Vec::new()));
    }
    let needle: Vec<_> = string_units(&separator)
        .expect("separator is a string")
        .collect();
    let units = string_units(&text).expect("text is a string");
    if needle.is_empty() {
        let parts = units
            .take(limit)
            .map(|unit| utf16_value(Rc::from([unit])))
            .collect();
        return Ok(context.create_array(parts));
    }
    let units: Vec<_> = units.collect();
    let prefixes = search_prefixes(&needle);
    let mut parts = Vec::new();
    let (mut start, mut matched) = (0, 0);
    for (index, &unit) in units.iter().enumerate() {
        matched = advance_search(&needle, &prefixes, matched, unit);
        if matched == needle.len() {
            let end = index + 1 - needle.len();
            parts.push(utf16_value(Rc::from(&units[start..end])));
            if parts.len() == limit {
                return Ok(context.create_array(parts));
            }
            start = index + 1;
            matched = 0;
        }
    }
    parts.push(utf16_value(Rc::from(&units[start..])));
    Ok(context.create_array(parts))
}

pub(super) fn split_limit(context: &mut Context, limit: Value) -> Result<usize> {
    if matches!(limit, Value::Undefined) {
        Ok(u32::MAX as usize)
    } else {
        Ok(to_uint32(context.coerce_number(limit)?) as usize)
    }
}

fn substr(context: &mut Context, receiver: Value, arguments: Vec<Value>) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String.prototype.substr requires a receiver");
    }
    let string = context.coerce_string_value(receiver)?;
    let length = string_length(&string).expect("string coercion result");
    let mut arguments = arguments.into_iter();
    let start = crate::runtime::builtins::array::relative_index(
        context,
        arguments.next().unwrap_or(Value::Undefined),
        length as u64,
    )? as usize;
    let remaining = length - start;
    let count = match arguments.next() {
        None | Some(Value::Undefined) => remaining,
        Some(count) => context.coerce_number(count)?.max(0.0).min(remaining as f64) as usize,
    };
    Ok(slice_units(string, start, start + count, length))
}

fn substring(context: &mut Context, receiver: Value, arguments: Vec<Value>) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String.prototype.substring requires a receiver");
    }
    let value = context.coerce_string_value(receiver)?;
    let length = string_length(&value).expect("text is a string");
    let mut arguments = arguments.into_iter();
    let start = context.coerce_number(arguments.next().unwrap_or(Value::Undefined))?;
    let start = start.max(0.0).min(length as f64) as usize;
    let end = match arguments.next() {
        None | Some(Value::Undefined) => length,
        Some(end) => context.coerce_number(end)?.max(0.0).min(length as f64) as usize,
    };
    let units = string_units(&value).expect("text is a string");
    Ok(utf16_value(
        units
            .skip(start.min(end))
            .take(start.abs_diff(end))
            .collect(),
    ))
}

fn slice(context: &mut Context, receiver: Value, arguments: Vec<Value>) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String.prototype.slice requires a receiver");
    }
    let string = context.coerce_string_value(receiver)?;
    let length = string_length(&string).expect("string coercion result");
    let mut arguments = arguments.into_iter();
    let start = crate::runtime::builtins::array::relative_index(
        context,
        arguments.next().unwrap_or(Value::Undefined),
        length as u64,
    )? as usize;
    let end = match arguments.next() {
        None | Some(Value::Undefined) => length,
        Some(end) => crate::runtime::builtins::array::relative_index(context, end, length as u64)? as usize,
    };
    Ok(slice_units(string, start, end, length))
}

fn slice_units(string: Value, start: usize, end: usize, length: usize) -> Value {
    if start >= end {
        return Value::String("".into());
    }
    if start == 0 && end == length {
        return string;
    }
    if let Value::String(text) = &string
        && text.len() == length
    {
        return Value::String(text[start..end].into());
    }
    let units: Vec<_> = string_units(&string)
        .expect("string coercion result")
        .skip(start)
        .take(end - start)
        .collect();
    utf16_value(units.into())
}

impl PrimitiveKind {
    pub(super) fn of(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Bool(_) => Self::Boolean,
            Value::Number(_) => Self::Number,
            Value::String(_) | Value::Utf16String(_) => Self::String,
            Value::BigInt(_) => Self::BigInt,
            Value::Symbol(_) => Self::Symbol,
            _ => return None,
        })
    }

    fn default_value(self) -> Value {
        match self {
            Self::Boolean => Value::Bool(false),
            Self::Number => Value::Number(0.0),
            Self::String => Value::String("".into()),
            Self::BigInt | Self::Symbol => unreachable!("this prototype is not boxed"),
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Boolean => "Boolean",
            Self::Number => "Number",
            Self::String => "String",
            Self::BigInt => "BigInt",
            Self::Symbol => "Symbol",
        }
    }

    pub(super) fn method(
        self,
        context: &mut Context,
        receiver: Value,
        stringify: bool,
        argument: Value,
    ) -> Result<Value> {
        let value = if let Value::Object(object) = &receiver {
            object.boxed_value().cloned().unwrap_or(Value::Undefined)
        } else {
            receiver
        };
        if Self::of(&value) != Some(self) {
            return context.type_error("primitive method called on an incompatible receiver");
        }
        if !stringify || is_string(&value) {
            return Ok(value);
        }
        let text = match value {
            Value::BigInt(number) => number.to_str_radix(string_radix(context, argument)?),
            Value::Number(number) => {
                let radix = string_radix(context, argument)?;
                if radix != 10 && number.is_finite() && number != 0.0 {
                    crate::runtime::builtins::number_radix::format(number, radix)
                } else {
                    super::NumberDisplay(number).to_string()
                }
            }
            value => value.to_string(),
        };
        Ok(Value::String(text.into()))
    }
}

fn string_radix(context: &mut Context, argument: Value) -> Result<u32> {
    if matches!(argument, Value::Undefined) {
        return Ok(10);
    }
    let radix = context.coerce_number(argument)?.trunc();
    if !(2.0..=36.0).contains(&radix) {
        return context.range_error("radix must be between 2 and 36");
    }
    Ok(radix as u32)
}

impl Context {
    pub(super) fn to_primitive(
        &mut self,
        value: Value,
        hint: Option<PrimitiveHint>,
    ) -> Result<Value> {
        if !is_object(&value) {
            return Ok(value);
        }
        let exotic = self.get_symbol(&value, &Symbol::to_primitive())?;
        if !Self::nullish(&exotic) {
            if !exotic.is_callable() {
                return self.type_error("Symbol.toPrimitive is not callable");
            }
            let hint = match hint {
                Some(PrimitiveHint::Number) => "number",
                Some(PrimitiveHint::String) => "string",
                None => "default",
            };
            let result = Vm::call(self, &exotic, value, vec![Value::String(hint.into())])?;
            if is_object(&result) {
                return self.type_error("Symbol.toPrimitive must return a primitive");
            }
            return Ok(result);
        }

        self.ordinary_to_primitive(value, hint)
    }

    pub(super) fn ordinary_to_primitive(
        &mut self,
        value: Value,
        hint: Option<PrimitiveHint>,
    ) -> Result<Value> {
        let names = match hint {
            Some(PrimitiveHint::String) => ["toString", "valueOf"],
            _ => ["valueOf", "toString"],
        };
        for name in names {
            let method = self.get(&value, name)?;
            if method.is_callable() {
                let result = Vm::call(self, &method, value.clone(), Vec::new())?;
                if !is_object(&result) {
                    return Ok(result);
                }
            }
        }
        self.type_error("cannot convert object to a primitive")
    }

    pub(super) fn coerce_string(&mut self, value: Value) -> Result<Rc<str>> {
        match self.coerce_string_value(value)? {
            Value::String(text) => Ok(text),
            Value::Utf16String(text) => String::from_utf16(&text)
                .map(Rc::from)
                .or_else(|_| unsupported("operation requires a well-formed UTF-8 string")),
            _ => unreachable!("string coercion returns a string"),
        }
    }

    pub(super) fn coerce_string_value(&mut self, value: Value) -> Result<Value> {
        match self.to_primitive(value, Some(PrimitiveHint::String))? {
            Value::Symbol(_) => self.type_error("cannot convert Symbol to String"),
            value @ (Value::String(_) | Value::Utf16String(_)) => Ok(value),
            value => Ok(Value::String(value.to_string().into())),
        }
    }

    pub(super) fn coerce_number(&mut self, value: Value) -> Result<f64> {
        let primitive = self.to_primitive(value, Some(PrimitiveHint::Number))?;
        match primitive {
            Value::BigInt(_) => self.type_error("cannot convert BigInt to Number"),
            Value::Symbol(_) => self.type_error("cannot convert Symbol to Number"),
            value => Ok(to_number(&value)),
        }
    }

    pub(super) fn to_numeric(&mut self, value: Value) -> Result<Value> {
        let primitive = self.to_primitive(value, Some(PrimitiveHint::Number))?;
        match primitive {
            Value::Number(_) | Value::BigInt(_) => Ok(primitive),
            Value::Symbol(_) => self.type_error("cannot convert Symbol to a numeric value"),
            value => Ok(Value::Number(to_number(&value))),
        }
    }

    pub(super) fn primitive_prototype(&self, kind: PrimitiveKind) -> &Rc<Object> {
        self.primitive_prototypes[kind as usize].get_or_init(|| {
            let prototype = if matches!(kind, PrimitiveKind::BigInt | PrimitiveKind::Symbol) {
                self.ordinary_object()
            } else {
                Object::boxed(self.object_prototype().clone(), kind.default_value())
            };
            if kind == PrimitiveKind::Number {
                for method in crate::runtime::builtins::number_decimal::DecimalFormat::ALL {
                    prototype.define(
                        method.name().into(),
                        NativeFunction::number_format(method),
                        false,
                    );
                }
            }
            if kind == PrimitiveKind::String {
                prototype.define_frozen("length".into(), Value::Number(0.0), false);
                for method in [
                    StringBuiltin::At,
                    StringBuiltin::CharAt,
                    StringBuiltin::CharCodeAt,
                    StringBuiltin::CodePointAt,
                    StringBuiltin::Concat,
                    StringBuiltin::IsWellFormed,
                    StringBuiltin::LocaleCompare,
                    StringBuiltin::Match,
                    StringBuiltin::MatchAll,
                    StringBuiltin::Normalize,
                    StringBuiltin::PadEnd,
                    StringBuiltin::PadStart,
                    StringBuiltin::Repeat,
                    StringBuiltin::Replace,
                    StringBuiltin::ReplaceAll,
                    StringBuiltin::Search,
                    StringBuiltin::Slice,
                    StringBuiltin::Split,
                    StringBuiltin::Substr,
                    StringBuiltin::Substring,
                    StringBuiltin::StartsWith,
                    StringBuiltin::EndsWith,
                    StringBuiltin::Includes,
                    StringBuiltin::IndexOf,
                    StringBuiltin::LastIndexOf,
                    StringBuiltin::ToLowerCase,
                    StringBuiltin::ToUpperCase,
                    StringBuiltin::ToLocaleLowerCase,
                    StringBuiltin::ToLocaleUpperCase,
                    StringBuiltin::ToWellFormed,
                    StringBuiltin::Trim,
                    StringBuiltin::TrimEnd,
                    StringBuiltin::TrimStart,
                ]
                .into_iter()
                .chain(StringHtmlBuiltin::ALL.map(StringBuiltin::Html))
                {
                    prototype.define(
                        method.name().into(),
                        NativeFunction::string_builtin(method),
                        false,
                    );
                }
                for (alias, method) in [
                    ("trimLeft", StringBuiltin::TrimStart),
                    ("trimRight", StringBuiltin::TrimEnd),
                ] {
                    prototype.define(alias.into(), NativeFunction::string_builtin(method), false);
                }
                prototype.define_symbol(
                    super::Symbol::iterator(),
                    NativeFunction::iterator_method(
                        crate::runtime::builtins::iterator::IteratorBuiltin::StringIterator,
                    ),
                    false,
                );
            }
            prototype.define(
                "constructor".into(),
                NativeFunction::global(kind.name()).expect("primitive constructor"),
                false,
            );
            if matches!(kind, PrimitiveKind::BigInt | PrimitiveKind::Symbol) {
                crate::runtime::builtins::collection::define_tag(&prototype, kind.name());
            }
            if kind == PrimitiveKind::Symbol {
                prototype.define_accessor(
                    "description".into(),
                    NativeFunction::symbol_description(),
                    true,
                    false,
                );
                let installed = prototype.apply_symbol_descriptor(
                    Symbol::to_primitive(),
                    PropertyDescriptor {
                        value: Some(NativeFunction::symbol_to_primitive()),
                        configurable: Some(true),
                        ..PropertyDescriptor::default()
                    },
                    true,
                );
                debug_assert!(installed);
            }
            if matches!(kind, PrimitiveKind::Number | PrimitiveKind::BigInt) {
                prototype.define(
                    "toLocaleString".into(),
                    NativeFunction::primitive_locale_string(kind),
                    false,
                );
            }
            for (name, stringify) in [("valueOf", false), ("toString", true)] {
                prototype.define(
                    name.into(),
                    NativeFunction::primitive_method(kind, stringify),
                    false,
                );
            }
            prototype
        })
    }

    pub(super) fn box_primitive(&self, value: Value) -> Result<Value> {
        let Some(kind) = PrimitiveKind::of(&value) else {
            return self.type_error("cannot wrap this value");
        };
        let object = Object::boxed(self.primitive_prototype(kind).clone(), value);
        if let Some(units) = object.boxed_value().and_then(string_units) {
            let mut length = 0;
            for unit in units {
                object.define_frozen(length.to_string().into(), string_code_unit(unit), true);
                length += 1;
            }
            object.define_frozen("length".into(), Value::Number(f64::from(length)), false);
        }
        Ok(Value::Object(object))
    }

    pub(super) fn get_primitive(&mut self, value: &Value, name: &str) -> Result<Value> {
        if is_string(value) {
            if name == "length" {
                return Ok(Value::Number(string_length(value).unwrap() as f64));
            }
            if let Some(unit) = crate::runtime::builtins::array::array_index(name)
                .and_then(|index| string_units(value)?.nth(index as usize))
            {
                return Ok(string_code_unit(unit));
            }
        }
        let kind = PrimitiveKind::of(value).expect("primitive property receiver");
        let prototype = self.primitive_prototype(kind).clone();
        self.read_object_property(&prototype, value, name)
    }

    pub(super) fn construct_wrapper(
        &mut self,
        constructor: &Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let value = if NativeFunction::wrapper_kind(constructor) == Some(PrimitiveKind::String) {
            args.into_iter()
                .next()
                .map(|value| self.coerce_string_value(value))
                .transpose()?
                .unwrap_or_else(|| Value::String("".into()))
        } else {
            Vm::call(self, constructor, Value::Undefined, args)?
        };
        self.box_primitive(value)
    }
}
