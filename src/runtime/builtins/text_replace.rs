use std::rc::Rc;

use crate::Vm;

use crate::runtime::{
    Context, PropertyKey, Result, Symbol, Value, append_utf16,
    builtins::reflection::to_object,
    is_object,
    primitive::{advance_search, search_prefixes},
    string_length, string_units, utf16_value,
};

pub(in crate::runtime) struct ReplacementOutput(Vec<u16>);

impl ReplacementOutput {
    pub(in crate::runtime) fn new() -> Self {
        Self(Vec::new())
    }

    fn reserve(&mut self, context: &Context, count: usize) -> Result<()> {
        const MAX_CODE_UNITS: usize = 128 * 1024 * 1024;
        if count > MAX_CODE_UNITS - self.0.len() || self.0.try_reserve(count).is_err() {
            return context.range_error("replacement string is too large");
        }
        Ok(())
    }

    pub(in crate::runtime) fn append(&mut self, context: &Context, units: &[u16]) -> Result<()> {
        self.reserve(context, units.len())?;
        self.0.extend_from_slice(units);
        Ok(())
    }

    fn append_string(&mut self, context: &Context, value: &Value) -> Result<()> {
        self.reserve(
            context,
            string_length(value).expect("replacement is a string"),
        )?;
        append_utf16(&mut self.0, value);
        Ok(())
    }

    pub(in crate::runtime) fn finish(self) -> Value {
        utf16_value(self.0.into())
    }
}

pub(in crate::runtime) fn string_replace(
    context: &mut Context,
    receiver: Value,
    arguments: Vec<Value>,
    all: bool,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String replacement requires a receiver");
    }
    let mut arguments = arguments.into_iter();
    let search = arguments.next().unwrap_or(Value::Undefined);
    let replacement = arguments.next().unwrap_or(Value::Undefined);
    if is_object(&search) {
        if all {
            crate::runtime::builtins::regexp::require_global_if_regexp(context, &search)?;
        }
        let replacer = context.get_symbol(&search, &Symbol::regexp_replace())?;
        if !Context::nullish(&replacer) {
            return Vm::call(context, &replacer, search, vec![receiver, replacement]);
        }
    }
    let source = context.coerce_string_value(receiver)?;
    let search = context.coerce_string_value(search)?;
    let replacement = Replacement::new(context, replacement)?;
    let source_units: Vec<_> = string_units(&source).unwrap().collect();
    let search_units: Vec<_> = string_units(&search).unwrap().collect();
    let positions = literal_matches(&source_units, &search_units, all);
    if positions.is_empty() {
        return Ok(source);
    }

    let mut out = ReplacementOutput::new();
    let mut next = 0;
    for position in positions {
        context.tick()?;
        out.append(context, &source_units[next..position])?;
        replacement.apply(
            context,
            &mut out,
            &source,
            &source_units,
            ReplacementMatch {
                value: search.clone(),
                position,
                captures: Vec::new(),
                groups: Value::Undefined,
            },
        )?;
        next = position + search_units.len();
    }
    out.append(context, &source_units[next..])?;
    Ok(out.finish())
}

fn literal_matches(source: &[u16], needle: &[u16], all: bool) -> Vec<usize> {
    if needle.is_empty() {
        let end = if all { source.len() } else { 0 };
        return (0..=end).collect();
    }
    let mut matches = Vec::new();
    if needle.len() > source.len() {
        return matches;
    }
    let prefixes = search_prefixes(needle);
    let mut matched = 0;
    for (index, &unit) in source.iter().enumerate() {
        matched = advance_search(needle, &prefixes, matched, unit);
        if matched == needle.len() {
            matches.push(index + 1 - needle.len());
            if !all {
                break;
            }
            matched = 0;
        }
    }
    matches
}

pub(in crate::runtime) struct ReplacementMatch {
    pub value: Value,
    pub position: usize,
    pub captures: Vec<Value>,
    pub groups: Value,
}

pub(in crate::runtime) enum Replacement {
    Function(Value),
    Template(Vec<u16>),
}

impl Replacement {
    pub(in crate::runtime) fn new(context: &mut Context, value: Value) -> Result<Self> {
        if value.is_callable() {
            return Ok(Self::Function(value));
        }
        let template = context.coerce_string_value(value)?;
        Ok(Self::Template(string_units(&template).unwrap().collect()))
    }

    pub(in crate::runtime) fn apply(
        &self,
        context: &mut Context,
        out: &mut ReplacementOutput,
        source: &Value,
        source_units: &[u16],
        matched: ReplacementMatch,
    ) -> Result<()> {
        match self {
            Self::Function(replacer) => {
                let mut arguments = Vec::with_capacity(matched.captures.len() + 4);
                arguments.push(matched.value);
                arguments.extend(matched.captures);
                arguments.push(Value::Number(matched.position as f64));
                arguments.push(source.clone());
                if !matches!(matched.groups, Value::Undefined) {
                    arguments.push(matched.groups);
                }
                let value = Vm::call(context, replacer, Value::Undefined, arguments)?;
                let value = context.coerce_string_value(value)?;
                out.append_string(context, &value)
            }
            Self::Template(template) => substitute(context, out, source_units, matched, template),
        }
    }
}

fn digit(unit: u16) -> Option<usize> {
    (0x30..=0x39)
        .contains(&unit)
        .then(|| usize::from(unit - 0x30))
}

fn substitute(
    context: &mut Context,
    out: &mut ReplacementOutput,
    source: &[u16],
    matched: ReplacementMatch,
    template: &[u16],
) -> Result<()> {
    let groups = if matches!(matched.groups, Value::Undefined) {
        None
    } else {
        Some(to_object(context, matched.groups)?)
    };
    let end = matched.position + string_length(&matched.value).unwrap();
    let last_angle = groups
        .as_ref()
        .and_then(|_| template.iter().rposition(|&unit| unit == 0x3e));
    let mut index = 0;
    while index < template.len() {
        let [0x24, next, remainder @ ..] = &template[index..] else {
            out.append(context, &template[index..index + 1])?;
            index += 1;
            continue;
        };
        match *next {
            0x24 => out.append(context, &[0x24])?,
            0x60 => out.append(context, &source[..matched.position])?,
            0x26 => out.append_string(context, &matched.value)?,
            0x27 => out.append(context, &source[end.min(source.len())..])?,
            0x30..=0x39 => {
                let first = digit(*next).unwrap();
                let second = remainder.first().and_then(|&unit| digit(unit));
                let (capture, count) = match second {
                    Some(second) if first * 10 + second <= matched.captures.len() => {
                        (first * 10 + second, 2)
                    }
                    _ => (first, 1),
                };
                match capture
                    .checked_sub(1)
                    .and_then(|index| matched.captures.get(index))
                {
                    Some(Value::Undefined) => {}
                    Some(value) => out.append_string(context, value)?,
                    None => out.append(context, &template[index..index + count + 1])?,
                }
                index += count + 1;
                continue;
            }
            0x3c => {
                if let Some(groups) = &groups
                    && last_angle.is_some_and(|last| last >= index + 2)
                {
                    let end = remainder.iter().position(|&unit| unit == 0x3e).unwrap();
                    let name = PropertyKey::from_value(&utf16_value(Rc::from(&remainder[..end])));
                    let value = context.get_key(groups, &name)?;
                    if !matches!(value, Value::Undefined) {
                        let value = context.coerce_string_value(value)?;
                        out.append_string(context, &value)?;
                    }
                    index += end + 3;
                    continue;
                }
                out.append(context, &template[index..index + 2])?;
            }
            _ => {
                out.append(context, &[0x24])?;
                index += 1;
                continue;
            }
        }
        index += 2;
    }
    Ok(())
}
