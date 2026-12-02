use std::{borrow::Cow, fmt, rc::Rc, slice};

use icu_list::{
    ListFormatter,
    options::{ListFormatterOptions, ListLength},
    parts,
};
use icu_locale::{Locale, locale};
use writeable::{Part, PartsWrite, Writeable};

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value,
    intl::intl_collator::{
        arguments, coerce_options, define_tag, locale_matcher, locales::canonicalize_list,
        string_option,
    },
    intl::number_format::render::supported_locale,
    is_object, is_string,
    object::Prototype,
    string_units, utf16_value,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ListFormatBuiltin {
    Constructor,
    SupportedLocalesOf,
    Format,
    FormatToParts,
    ResolvedOptions,
}

pub(in crate::runtime) struct ListFormatState {
    formatter: ListFormatter,
    locale: String,
    kind: &'static str,
    style: &'static str,
}

impl ListFormatBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("ListFormat", 0),
            Self::SupportedLocalesOf => ("supportedLocalesOf", 1),
            Self::Format => ("format", 1),
            Self::FormatToParts => ("formatToParts", 1),
            Self::ResolvedOptions => ("resolvedOptions", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Constructor => {
                return context.type_error("Intl.ListFormat must be called with new");
            }
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let locales = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let values = locales
                    .into_iter()
                    .filter(|locale| supported_locale(&locale.id).is_some())
                    .map(|locale| Value::String(locale.to_string().into()))
                    .collect();
                return Ok(context.create_array(values));
            }
            _ => {}
        }
        let Value::Object(object) = &receiver else {
            return context.type_error("Intl.ListFormat requires a ListFormat receiver");
        };
        let Some(state) = object.list_format_state() else {
            return context.type_error("Intl.ListFormat requires a ListFormat receiver");
        };
        if self == Self::ResolvedOptions {
            return Ok(context.host_object([
                ("locale", Value::String(state.locale.as_str().into())),
                ("type", Value::String(state.kind.into())),
                ("style", Value::String(state.style.into())),
            ]));
        }

        let input = args.into_iter().next().unwrap_or(Value::Undefined);
        let values = string_list(context, input)?;
        let display = values.iter().map(|value| match value {
            Value::String(text) => Cow::Borrowed(text.as_ref()),
            // ICU uses this view to select contextual conjunctions. The
            // original code units are emitted from the element parts.
            Value::Utf16String(units) => Cow::Owned(String::from_utf16_lossy(units)),
            _ => unreachable!("list element must be a string"),
        });
        let mut formatted = ListParts {
            elements: values.iter(),
            parts: Vec::new(),
            literal: String::new(),
        };
        state
            .formatter
            .format(display)
            .write_to_parts(&mut formatted)
            .expect("list part collection is infallible");
        if self == Self::FormatToParts {
            let parts = formatted
                .parts
                .into_iter()
                .map(|(kind, value)| {
                    context.host_object([("type", Value::String(kind.into())), ("value", value)])
                })
                .collect();
            return Ok(context.create_array(parts));
        }
        let parts = formatted.parts;
        if parts
            .iter()
            .any(|(_, value)| matches!(value, Value::Utf16String(_)))
        {
            let units: Vec<u16> = parts
                .iter()
                .flat_map(|(_, value)| string_units(value).expect("list part must be a string"))
                .collect();
            return Ok(utf16_value(units.into()));
        }
        let text: String = parts
            .iter()
            .map(|(_, value)| match value {
                Value::String(text) => text.as_ref(),
                _ => unreachable!("list part must be a UTF-8 string"),
            })
            .collect();
        Ok(Value::String(text.into()))
    }
}

fn string_list(context: &mut Context, input: Value) -> Result<Vec<Value>> {
    let mut list = Vec::new();
    if matches!(input, Value::Undefined) {
        return Ok(list);
    }
    let mut iterator = context.synchronous_iterator(&input)?;
    loop {
        context.tick()?;
        let Some(value) = context.next_loop_item(&mut iterator)? else {
            break;
        };
        if !is_string(&value) {
            let error = context.type_error("Intl.ListFormat iterable must yield strings");
            let _ = context.close_synchronous_iterator(&mut iterator);
            return error;
        }
        list.push(value);
    }
    Ok(list)
}

struct ListParts<'a> {
    elements: slice::Iter<'a, Value>,
    parts: Vec<(&'static str, Value)>,
    literal: String,
}

impl fmt::Write for ListParts<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.literal.push_str(text);
        Ok(())
    }
}

impl PartsWrite for ListParts<'_> {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut write: impl FnMut(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        if part == parts::ELEMENT {
            let value = self.elements.next().expect("one value per element part");
            self.parts.push(("element", value.clone()));
        } else {
            write(self)?;
            if !self.literal.is_empty() {
                let text = std::mem::take(&mut self.literal);
                self.parts.push(("literal", Value::String(text.into())));
            }
        }
        Ok(())
    }
}

impl Context {
    pub(in crate::runtime) fn list_format_prototype(&self) -> &Rc<Object> {
        self.list_format_prototype.get_or_init(|| {
            use ListFormatBuiltin::*;
            let prototype = self.ordinary_object();
            for (name, method) in [
                ("constructor", Constructor),
                ("format", Format),
                ("formatToParts", FormatToParts),
                ("resolvedOptions", ResolvedOptions),
            ] {
                prototype.define(
                    name.into(),
                    NativeFunction::list_format_builtin(method),
                    false,
                );
            }
            define_tag(&prototype, "Intl.ListFormat");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_list_format(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.list_format_prototype().clone())
        })?;
        let (locales, options) = arguments(args);
        let requested = canonicalize_list(self, locales)?;
        if !matches!(options, Value::Undefined) && !is_object(&options) {
            return self.type_error("Intl.ListFormat options must be an object");
        }
        let options = coerce_options(self, options)?;
        locale_matcher(self, &options)?;
        let locale = requested
            .iter()
            .find_map(|locale| supported_locale(&locale.id))
            .map(Locale::from)
            .unwrap_or_else(|| locale!("en-US"));
        let kind = match string_option(
            self,
            &options,
            "type",
            &["conjunction", "disjunction", "unit"],
        )?
        .as_deref()
        {
            Some("disjunction") => "disjunction",
            Some("unit") => "unit",
            _ => "conjunction",
        };
        let (style, length) = match string_option(
            self,
            &options,
            "style",
            &["long", "short", "narrow"],
        )?
        .as_deref()
        {
            Some("narrow") => ("narrow", ListLength::Narrow),
            Some("short") => ("short", ListLength::Short),
            _ => ("long", ListLength::Wide),
        };
        let formatter_options = ListFormatterOptions::default().with_length(length);
        let formatter = match kind {
            "unit" => ListFormatter::try_new_unit((&locale).into(), formatter_options),
            "disjunction" => ListFormatter::try_new_or((&locale).into(), formatter_options),
            _ => ListFormatter::try_new_and((&locale).into(), formatter_options),
        };
        let Ok(formatter) = formatter else {
            return self.range_error("Intl.ListFormat locale data unavailable");
        };
        let state = ListFormatState {
            formatter,
            locale: locale.to_string(),
            kind,
            style,
        };
        Ok(Value::Object(Object::list_format(prototype, state)))
    }
}
