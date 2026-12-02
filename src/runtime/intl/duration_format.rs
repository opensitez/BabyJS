mod options;
mod render;

use std::rc::Rc;

use icu_locale::Locale;

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value,
    builtins::temporal::{Duration, to_duration},
    intl::date_time_format::unicode_option,
    intl::intl_collator::{
        arguments, coerce_options, define_tag, locale_matcher, locales::canonicalize_list,
    },
    intl::number_format::render::{DecimalLocale, supported_locale},
    object::Prototype,
};
use options::{Options, UNITS};
use render::{DigitalPattern, DurationPart, Renderer};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DurationFormatBuiltin {
    Constructor,
    SupportedLocalesOf,
    Format,
    FormatToParts,
    ResolvedOptions,
}

pub(in crate::runtime) struct DurationFormatState {
    locale: DecimalLocale,
    options: Options,
    renderer: Renderer,
}

impl DurationFormatBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("DurationFormat", 0),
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
            Self::Constructor => return context.type_error("Intl.DurationFormat requires new"),
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let requested = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let supported = requested
                    .into_iter()
                    .filter(|locale| supported_locale(&locale.id).is_some())
                    .map(|locale| string(&locale.to_string()))
                    .collect();
                return Ok(context.create_array(supported));
            }
            _ => {}
        }
        let Value::Object(object) = receiver else {
            return context.type_error("Intl.DurationFormat requires a DurationFormat receiver");
        };
        let Some(state) = object.duration_format_state() else {
            return context.type_error("Intl.DurationFormat requires a DurationFormat receiver");
        };
        match self {
            Self::ResolvedOptions => Ok(state.resolved_options(context)),
            Self::Format | Self::FormatToParts => {
                let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                let duration = to_duration(context, arg)?;
                let parts = state
                    .renderer
                    .parts(&state.locale, &state.options, duration)?;
                Ok(if self == Self::Format {
                    format_text(parts)
                } else {
                    format_parts(context, parts)
                })
            }
            _ => unreachable!(),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn duration_format_prototype(&self) -> &Rc<Object> {
        self.duration_format_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            let native = NativeFunction::duration_format_builtin;
            use DurationFormatBuiltin::*;
            prototype.define("constructor".into(), native(Constructor), false);
            for method in [Format, FormatToParts, ResolvedOptions] {
                prototype.define(method.name_length().0.into(), native(method), false);
            }
            define_tag(&prototype, "Intl.DurationFormat");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_duration_format(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.duration_format_prototype().clone())
        })?;
        let state = DurationFormatState::read(self, args)?;
        Ok(Value::Object(Object::duration_format(prototype, state)))
    }

    pub(in crate::runtime) fn format_duration_locale(
        &mut self,
        duration: Duration,
        locales: Value,
        options: Value,
    ) -> Result<Value> {
        let state = DurationFormatState::read(self, vec![locales, options])?;
        Ok(format_text(state.renderer.parts(
            &state.locale,
            &state.options,
            duration,
        )?))
    }
}

impl DurationFormatState {
    fn read(context: &mut Context, args: Vec<Value>) -> Result<Self> {
        let (locales, options) = arguments(args);
        let requested = canonicalize_list(context, locales)?;
        let options = coerce_options(context, options)?;
        locale_matcher(context, &options)?;
        let numbering = unicode_option(context, &options, "numberingSystem")?;
        let locale = DecimalLocale::resolve(context, &requested, numbering)?;
        let resolved: Locale = locale.locale.parse().expect("resolved Intl locale");
        let digital = DigitalPattern::load(context, &resolved)?;
        let options = Options::read(context, options, digital.two_digit_hours)?;
        let renderer = Renderer::new(context, &resolved, digital, &options)?;
        Ok(Self {
            locale,
            options,
            renderer,
        })
    }

    fn resolved_options(&self, context: &Context) -> Value {
        let result = context.ordinary_object();
        result.define("locale".into(), string(&self.locale.locale), true);
        result.define(
            "numberingSystem".into(),
            string(&self.locale.numbering),
            true,
        );
        result.define("style".into(), string(self.options.style.name()), true);
        for (unit, options) in UNITS.into_iter().zip(self.options.units) {
            result.define(
                format!("{unit}s").into(),
                string(options.style.name()),
                true,
            );
            result.define(
                format!("{unit}sDisplay").into(),
                string(if options.always { "always" } else { "auto" }),
                true,
            );
        }
        if let Some(digits) = self.options.fractional_digits {
            result.define(
                "fractionalDigits".into(),
                Value::Number(digits.into()),
                true,
            );
        }
        Value::Object(result)
    }
}

fn format_text(parts: Vec<DurationPart>) -> Value {
    let text: String = parts.into_iter().map(|part| part.text).collect();
    Value::String(text.into())
}

fn format_parts(context: &Context, parts: Vec<DurationPart>) -> Value {
    let parts = parts.into_iter().map(|part| {
        let properties = [
            ("type", string(part.kind)),
            ("value", Value::String(part.text.into())),
        ]
        .into_iter()
        .chain(part.unit.map(|unit| ("unit", string(unit))));
        context.host_object(properties)
    });
    context.create_array(parts.collect())
}

fn string(text: &str) -> Value {
    Value::String(text.into())
}
