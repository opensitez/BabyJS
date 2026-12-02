use crate::Vm;

use super::{
    Context, MathematicalValue, NumberFormatState, Result, Value, mathematical_value,
    options::string_value, range_patterns, render::Parts,
};

type Part = (&'static str, String);

struct RangePart {
    kind: &'static str,
    value: String,
    source: &'static str,
}

impl RangePart {
    fn new(kind: &'static str, value: impl Into<String>, source: &'static str) -> Self {
        Self {
            kind,
            value: value.into(),
            source,
        }
    }
}

pub(super) fn format(
    context: &mut Context,
    state: &NumberFormatState,
    start: Value,
    end: Value,
    to_parts: bool,
) -> Result<Value> {
    if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
        return context.type_error("Intl.NumberFormat range requires two values");
    }
    let start = mathematical_value(context, start)?;
    let end = mathematical_value(context, end)?;
    if matches!(start, MathematicalValue::NaN) || matches!(end, MathematicalValue::NaN) {
        return context.range_error("Intl.NumberFormat range requires numeric values");
    }
    let start = state.data.render_mathematical(&state.options, start)?;
    let end = state.data.render_mathematical(&state.options, end)?;
    let (separator, approximately) =
        range_patterns::lookup(&state.data.locale, &state.data.numbering);
    let parts = if text(&start).eq(text(&end)) {
        approximate(start, approximately)
    } else {
        compose(start, end, separator, &state.options.style)
    };
    if to_parts {
        let parts = parts.into_iter().map(|part| {
            context.host_object([
                ("type", string_value(part.kind)),
                ("value", Value::String(part.value.into())),
                ("source", string_value(part.source)),
            ])
        });
        Ok(context.create_array(parts.collect()))
    } else {
        let text: String = parts.into_iter().map(|part| part.value).collect();
        Ok(Value::String(text.into()))
    }
}

fn text(parts: &Parts) -> impl Iterator<Item = u8> + '_ {
    parts.0.iter().flat_map(|(_, text)| text.bytes())
}

fn approximate(mut parts: Parts, sign: &str) -> Vec<RangePart> {
    let mut result = Vec::with_capacity(parts.0.len() + 2);
    if let Some(("literal", text)) = parts.0.first_mut()
        && text.starts_with('\u{200f}')
    {
        text.remove(0);
        result.push(RangePart::new("literal", "\u{200f}", "shared"));
    }
    result.push(RangePart::new("approximatelySign", sign, "shared"));
    result.extend(parts.0.into_iter().filter_map(|(kind, value)| {
        (!value.is_empty()).then(|| RangePart::new(kind, value, "shared"))
    }));
    result
}

fn number_span(parts: &[Part]) -> (usize, usize) {
    let number = |part: &Part| {
        matches!(
            part.0,
            "integer" | "fraction" | "infinity" | "nan" | "exponentInteger"
        )
    };
    let start = parts.iter().position(number).unwrap_or(0);
    let end = parts
        .iter()
        .rposition(number)
        .map_or(parts.len(), |end| end + 1);
    (start, end)
}

fn compose(start: Parts, end: Parts, separator: &str, style: &str) -> Vec<RangePart> {
    let (start_core, start_tail) = number_span(&start.0);
    let (end_core, end_tail) = number_span(&end.0);
    let start_prefix = &start.0[..start_core];
    let start_suffix = &start.0[start_tail..];
    let end_prefix = &end.0[..end_core];
    let prefixes_match = start_prefix == end_prefix;
    let suffixes_match = *start_suffix == end.0[end_tail..];
    let sign = |parts: &[Part]| {
        parts
            .iter()
            .find_map(|(kind, _)| matches!(*kind, "plusSign" | "minusSign").then_some(*kind))
    };
    let sign_matches = sign(start_prefix) == sign(end_prefix);
    let signed = sign(start_prefix).is_some();
    let decorated = matches!(style, "currency" | "percent");
    let accounting = start_prefix.iter().any(|(_, text)| text.contains('('));
    let collapse_prefix = prefixes_match
        && !accounting
        && (decorated && signed
            || start_prefix
                .iter()
                .any(|(kind, value)| *kind == "currency" && value.chars().count() > 1));
    let padded_suffix = start_suffix
        .iter()
        .any(|(kind, value)| *kind == "literal" && value.chars().any(char::is_whitespace));
    let collapse_suffix = suffixes_match
        && start_suffix.iter().any(|(kind, value)| match *kind {
            "unit" => true,
            "currency" => sign_matches,
            "percentSign" => sign_matches && (collapse_prefix || padded_suffix),
            "compact" => sign_matches && (padded_suffix || value.chars().count() > 1),
            _ => false,
        });
    let scientific = start
        .0
        .iter()
        .chain(&end.0)
        .any(|(kind, _)| *kind == "exponentSeparator");
    let spaced = !collapse_suffix && !start_suffix.is_empty()
        || !collapse_prefix && start_core != 0
        || scientific;
    let separator = if spaced
        && !separator.starts_with(char::is_whitespace)
        && !separator.ends_with(char::is_whitespace)
    {
        format!(" {separator} ")
    } else {
        separator.into()
    };

    let mut result = Vec::with_capacity(start.0.len() + end.0.len() + 1);
    for (index, (kind, value)) in start.0.into_iter().enumerate() {
        if !collapse_suffix || index < start_tail {
            let source = if collapse_prefix && index < start_core {
                "shared"
            } else {
                "startRange"
            };
            result.push(RangePart::new(kind, value, source));
        }
    }
    result.push(RangePart::new("literal", separator, "shared"));
    for (index, (kind, value)) in end.0.into_iter().enumerate() {
        if !collapse_prefix || index >= end_core {
            let source = if collapse_suffix && index >= end_tail {
                "shared"
            } else {
                "endRange"
            };
            result.push(RangePart::new(kind, value, source));
        }
    }
    result
}
