use crate::runtime::{Context, NativeFunction, Object, Result, Value, string_units, utf16_value};
use super::{RegExpBuiltin, regex::Caps};

#[derive(Clone, Copy)]
enum Field {
    Input,
    LastMatch,
    LastParen,
    LeftContext,
    RightContext,
    Capture(usize),
}

struct Accessor {
    property: &'static str,
    getter: &'static str,
    field: Field,
}

macro_rules! accessor {
    ($name:literal, $field:expr) => {
        Accessor {
            property: $name,
            getter: concat!("get ", $name),
            field: $field,
        }
    };
}

const ACCESSORS: [Accessor; 19] = [
    accessor!("input", Field::Input),
    accessor!("$_", Field::Input),
    accessor!("lastMatch", Field::LastMatch),
    accessor!("$&", Field::LastMatch),
    accessor!("lastParen", Field::LastParen),
    accessor!("$+", Field::LastParen),
    accessor!("leftContext", Field::LeftContext),
    accessor!("$`", Field::LeftContext),
    accessor!("rightContext", Field::RightContext),
    accessor!("$'", Field::RightContext),
    accessor!("$1", Field::Capture(1)),
    accessor!("$2", Field::Capture(2)),
    accessor!("$3", Field::Capture(3)),
    accessor!("$4", Field::Capture(4)),
    accessor!("$5", Field::Capture(5)),
    accessor!("$6", Field::Capture(6)),
    accessor!("$7", Field::Capture(7)),
    accessor!("$8", Field::Capture(8)),
    accessor!("$9", Field::Capture(9)),
];

#[derive(Default)]
pub(in crate::runtime) struct LegacyRegExp {
    unavailable: bool,
    input_override: Option<Value>,
    last: Option<Box<Match>>,
}

struct Match {
    text: Value,
    captures: Caps,
}

impl LegacyRegExp {
    pub(super) fn update(&mut self, text: Value, captures: Caps) {
        let matched = Match { text, captures };
        if let Some(last) = self.last.as_mut() {
            **last = matched;
        } else {
            self.last = Some(Box::new(matched));
        }
        self.input_override = None;
        self.unavailable = false;
    }

    pub(super) fn invalidate(&mut self) {
        self.last = None;
        self.input_override = None;
        self.unavailable = true;
    }
}

impl Match {
    fn value(&self, field: Field) -> Value {
        let (start, end) = self.captures[0].expect("full match");
        let span = match field {
            Field::Input => return self.text.clone(),
            Field::LastMatch => Some((start, end)),
            Field::LastParen if self.captures.len() > 1 => self.captures.last().copied().flatten(),
            Field::LastParen => None,
            Field::LeftContext => Some((0, start)),
            Field::RightContext => Some((
                end,
                super::string_length(&self.text).expect("legacy match input is a string"),
            )),
            Field::Capture(index) => self.captures.get(index).copied().flatten(),
        };
        let Some((start, end)) = span else {
            return empty_string();
        };
        let units: Vec<_> = string_units(&self.text)
            .expect("legacy match input is a string")
            .skip(start)
            .take(end - start)
            .collect();
        utf16_value(units.into())
    }
}

fn empty_string() -> Value {
    Value::String("".into())
}

pub(super) fn define_properties(backing: &Object) {
    for (index, accessor) in ACCESSORS.iter().enumerate() {
        let name = accessor.property;
        backing.define_accessor(
            name.into(),
            NativeFunction::regexp_builtin(RegExpBuiltin::LegacyGet(index as u8)),
            true,
            false,
        );
        if matches!(accessor.field, Field::Input) {
            backing.define_accessor(
                name.into(),
                NativeFunction::regexp_builtin(RegExpBuiltin::LegacySetInput(name == "$_")),
                false,
                false,
            );
        }
    }
}

pub(super) fn getter_name(index: u8) -> &'static str {
    ACCESSORS[usize::from(index)].getter
}

pub(super) fn is_property(name: &str) -> bool {
    ACCESSORS.iter().any(|accessor| accessor.property == name)
}

pub(super) fn get(context: &Context, receiver: Value, index: u8) -> Result<Value> {
    if !context.is_current_regexp_constructor(&receiver) {
        return context.type_error("legacy RegExp getter requires the RegExp constructor");
    }
    let field = ACCESSORS[usize::from(index)].field;
    let state = &context.regexp_legacy;
    if matches!(field, Field::Input)
        && let Some(value) = &state.input_override
    {
        return Ok(value.clone());
    }
    if state.unavailable {
        return context.type_error("legacy RegExp match data is unavailable");
    }
    Ok(state
        .last
        .as_ref()
        .map_or_else(empty_string, |last| last.value(field)))
}

pub(super) fn set_input(context: &mut Context, receiver: Value, value: Value) -> Result<Value> {
    if !context.is_current_regexp_constructor(&receiver) {
        return context.type_error("legacy RegExp setter requires the RegExp constructor");
    }
    context.regexp_legacy.input_override = Some(context.coerce_string_value(value)?);
    Ok(Value::Undefined)
}
