pub(in crate::runtime) mod numbering_digits;
pub(in crate::runtime) mod options;
mod range;
mod range_patterns;
pub(in crate::runtime) mod render;

use std::{cell::RefCell, rc::Rc};

use crate::Vm;

use crate::runtime::intl::intl_collator::{
    arguments, coerce_options, define_tag, locale_matcher, locales::canonicalize_list,
    string_option,
};
use crate::runtime::{
    Context, NativeFunction, Object, PropertyKey, Result, Value,
    builtins::reflection::define_property,
    intl::date_time_format::legacy_symbol,
    object::{PropertyDescriptor, Prototype},
};
use options::{FormatOptions, string_value};
use render::{DecimalLocale, supported_locale};
pub(in crate::runtime) use options::Digits;
pub(in crate::runtime) use render::{MathematicalValue, mathematical_value};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum NumberFormatBuiltin {
    Constructor,
    SupportedLocalesOf,
    GetFormat,
    Format,
    FormatToParts,
    FormatRange,
    FormatRangeToParts,
    ResolvedOptions,
}

pub(in crate::runtime) struct NumberFormatState {
    data: DecimalLocale,
    options: FormatOptions,
    pub(in crate::runtime) bound_format: RefCell<Option<Value>>,
}

impl NumberFormatBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("NumberFormat", 0),
            Self::SupportedLocalesOf => ("supportedLocalesOf", 1),
            Self::GetFormat => ("get format", 0),
            Self::Format => ("", 1),
            Self::FormatToParts => ("formatToParts", 1),
            Self::FormatRange => ("formatRange", 2),
            Self::FormatRangeToParts => ("formatRangeToParts", 2),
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
                let formatted = context.construct_number_format(args, None)?;
                let constructor = NativeFunction::number_format_builtin(Self::Constructor);
                if Context::truthy(&context.ordinary_has_instance(&constructor, &receiver)?) {
                    let key = PropertyKey::Symbol(legacy_symbol(context));
                    let descriptor = PropertyDescriptor {
                        value: Some(formatted),
                        writable: Some(false),
                        enumerable: Some(false),
                        configurable: Some(false),
                        ..Default::default()
                    };
                    if !define_property(context, &receiver, key, descriptor)? {
                        return context.type_error("cannot initialize the Intl.NumberFormat receiver");
                    }
                    return Ok(receiver);
                }
                return Ok(formatted);
            }
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let locales = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let locales = locales
                    .into_iter()
                    .filter(|locale| supported_locale(&locale.id).is_some());
                return Ok(context.create_array(
                    locales
                        .map(|locale| Value::String(locale.to_string().into()))
                        .collect(),
                ));
            }
            _ => {}
        }
        let receiver = if matches!(self, Self::GetFormat | Self::ResolvedOptions)
            && !matches!(&receiver, Value::Object(object) if object.number_format_state().is_some())
        {
            let constructor = NativeFunction::number_format_builtin(Self::Constructor);
            if Context::truthy(&context.ordinary_has_instance(&constructor, &receiver)?) {
                let symbol = legacy_symbol(context);
                context.get_symbol(&receiver, &symbol)?
            } else {
                receiver
            }
        } else {
            receiver
        };
        let Value::Object(object) = &receiver else {
            return context.type_error("Intl.NumberFormat requires a NumberFormat receiver");
        };
        let Some(state) = object.number_format_state() else {
            return context.type_error("Intl.NumberFormat requires a NumberFormat receiver");
        };
        match self {
            Self::GetFormat => {
                if let Some(format) = state.bound_format.borrow().as_ref() {
                    return Ok(format.clone());
                }
                let format = context.allocate_anonymous_bound_function(
                    NativeFunction::number_format_builtin(Self::Format),
                    receiver.clone(),
                    1,
                );
                *state.bound_format.borrow_mut() = Some(format.clone());
                context.heap.record_internal_mutation(&receiver);
                Ok(format)
            }
            Self::Format | Self::FormatToParts => {
                let value = args.into_iter().next().unwrap_or(Value::Undefined);
                let parts = state.data.render(context, &state.options, value)?;
                if self == Self::Format {
                    let text: String = parts.0.into_iter().map(|(_, value)| value).collect();
                    return Ok(Value::String(text.into()));
                }
                let parts = parts.0.into_iter().map(|(kind, value)| {
                    context.host_object([
                        ("type", string_value(kind)),
                        ("value", Value::String(value.into())),
                    ])
                });
                Ok(context.create_array(parts.collect()))
            }
            Self::ResolvedOptions => Ok(state.resolved_options(context)),
            Self::FormatRange | Self::FormatRangeToParts => {
                let (start, end) = arguments(args);
                range::format(context, state, start, end, self == Self::FormatRangeToParts)
            }
            _ => unreachable!(),
        }
    }
}

impl NumberFormatState {
    fn resolved_options(&self, context: &Context) -> Value {
        let options = &self.options;
        let digits = &options.digits;
        let mut properties = vec![
            ("locale", string_value(&self.data.locale)),
            ("numberingSystem", string_value(&self.data.numbering)),
            ("style", string_value(&options.style)),
        ];
        if options.style == "currency" {
            properties.extend([
                (
                    "currency",
                    string_value(options.currency.as_deref().unwrap()),
                ),
                ("currencyDisplay", string_value(&options.currency_display)),
                ("currencySign", string_value(&options.currency_sign)),
            ]);
        }
        if options.style == "unit" {
            properties.extend([
                ("unit", string_value(options.unit.as_deref().unwrap())),
                ("unitDisplay", string_value(&options.unit_display)),
            ]);
        }
        properties.push((
            "minimumIntegerDigits",
            Value::Number(f64::from(digits.integer)),
        ));
        if let Some((min, max)) = digits.fraction {
            properties.extend([
                ("minimumFractionDigits", Value::Number(f64::from(min))),
                ("maximumFractionDigits", Value::Number(f64::from(max))),
            ]);
        }
        if let Some((min, max)) = digits.significant {
            properties.extend([
                ("minimumSignificantDigits", Value::Number(f64::from(min))),
                ("maximumSignificantDigits", Value::Number(f64::from(max))),
            ]);
        }
        properties.extend([
            ("useGrouping", options.grouping.value()),
            ("notation", string_value(&options.notation)),
        ]);
        if options.notation == "compact" {
            properties.push(("compactDisplay", string_value(&options.compact_display)));
        }
        properties.extend([
            ("signDisplay", string_value(&options.sign)),
            (
                "roundingIncrement",
                Value::Number(f64::from(digits.increment)),
            ),
            ("roundingMode", string_value(&digits.mode)),
            ("roundingPriority", string_value(&digits.priority)),
            ("trailingZeroDisplay", string_value(&digits.trailing)),
        ]);
        context.host_object(properties)
    }
}

impl Context {
    pub(in crate::runtime) fn number_format_prototype(&self) -> &Rc<Object> {
        self.number_format_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            let native = NativeFunction::number_format_builtin;
            prototype.define(
                "constructor".into(),
                native(NumberFormatBuiltin::Constructor),
                false,
            );
            prototype.define_accessor(
                "format".into(),
                native(NumberFormatBuiltin::GetFormat),
                true,
                false,
            );
            prototype.define(
                "formatToParts".into(),
                native(NumberFormatBuiltin::FormatToParts),
                false,
            );
            prototype.define(
                "formatRange".into(),
                native(NumberFormatBuiltin::FormatRange),
                false,
            );
            prototype.define(
                "formatRangeToParts".into(),
                native(NumberFormatBuiltin::FormatRangeToParts),
                false,
            );
            prototype.define(
                "resolvedOptions".into(),
                native(NumberFormatBuiltin::ResolvedOptions),
                false,
            );
            define_tag(&prototype, "Intl.NumberFormat");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_number_format(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.number_format_prototype().clone())
        })?;
        let (locales, options) = arguments(args);
        let requested = canonicalize_list(self, locales)?;
        let options = coerce_options(self, options)?;
        locale_matcher(self, &options)?;
        let numbering = string_option(self, &options, "numberingSystem", &[])?;
        if numbering.as_deref().is_some_and(|value| {
            !value.split('-').all(|subtag| {
                (3..=8).contains(&subtag.len())
                    && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        }) {
            return self.range_error("invalid numberingSystem option");
        }
        let data = DecimalLocale::resolve(
            self,
            &requested,
            numbering.map(|value| value.to_ascii_lowercase()),
        )?;
        let options = FormatOptions::read(self, &options)?;
        let state = NumberFormatState {
            data,
            options,
            bound_format: RefCell::new(None),
        };
        Ok(Value::Object(Object::number_format(prototype, state)))
    }
}
