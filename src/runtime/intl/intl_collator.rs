pub(in crate::runtime) mod locales;

use std::{cell::RefCell, rc::Rc, sync::OnceLock};

use icu_collator::{
    Collator, CollatorBorrowed, CollatorPreferences,
    options::{AlternateHandling, CaseLevel, CollatorOptions, MaxVariable, Strength},
    preferences::{CollationCaseFirst, CollationNumericOrdering, CollationType},
};
use icu_locale::{
    Locale,
    extensions::unicode::{Key, Value as UnicodeValue, key},
    locale,
};

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value,
    builtins::reflection::to_object,
    object::{PropertyDescriptor, Prototype},
    primitive::compare_strings,
};
use locales::{canonicalize_list, match_locale, search_collation, string_text, supports_collation};

const DEFAULT_LOCALE: Locale = locale!("en");

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum CollatorBuiltin {
    Constructor,
    SupportedLocalesOf,
    GetCompare,
    Compare,
    ResolvedOptions,
}

pub(in crate::runtime) struct CollatorState {
    resolved: ResolvedCollation,
    pub(in crate::runtime) bound_compare: RefCell<Option<Value>>,
}

struct ResolvedCollation {
    collator: CollatorBorrowed<'static>,
    locale: String,
    collation: Option<String>,
    search: bool,
    sensitivity: Sensitivity,
}

#[derive(Clone, Copy)]
enum Sensitivity {
    Base,
    Accent,
    Case,
    Variant,
}

impl Sensitivity {
    fn from_option(option: Option<&str>) -> Self {
        match option {
            Some("base") => Self::Base,
            Some("accent") => Self::Accent,
            Some("case") => Self::Case,
            _ => Self::Variant,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Accent => "accent",
            Self::Case => "case",
            Self::Variant => "variant",
        }
    }

    fn strength(self) -> Strength {
        match self {
            Self::Base | Self::Case => Strength::Primary,
            Self::Accent => Strength::Secondary,
            Self::Variant => Strength::Tertiary,
        }
    }
}

impl CollatorBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("Collator", 0),
            Self::SupportedLocalesOf => ("supportedLocalesOf", 1),
            Self::GetCompare => ("get compare", 0),
            Self::Compare => ("", 2),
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
            Self::Constructor => return context.construct_collator(args, None),
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let locales = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let supported = locales.into_iter().filter_map(|locale| {
                    match_locale(&locale.id).map(|_| Value::String(locale.to_string().into()))
                });
                return Ok(context.create_array(supported.collect()));
            }
            _ => {}
        }

        let Value::Object(object) = &receiver else {
            return context.type_error("Intl.Collator requires a Collator receiver");
        };
        let Some(state) = object.collator_state() else {
            return context.type_error("Intl.Collator requires a Collator receiver");
        };
        match self {
            Self::GetCompare => {
                if let Some(compare) = state.bound_compare.borrow().as_ref() {
                    return Ok(compare.clone());
                }
                let compare = context.allocate_anonymous_bound_function(
                    NativeFunction::collator_builtin(Self::Compare),
                    receiver.clone(),
                    2,
                );
                *state.bound_compare.borrow_mut() = Some(compare.clone());
                context.heap.record_internal_mutation(&receiver);
                Ok(compare)
            }
            Self::Compare => {
                let (left, right) = arguments(args);
                let left = context.coerce_string_value(left)?;
                let right = context.coerce_string_value(right)?;
                Ok(compare_strings(&state.resolved.collator, left, right))
            }
            Self::ResolvedOptions => Ok(state.resolved.as_object(context)),
            _ => unreachable!(),
        }
    }
}

impl ResolvedCollation {
    fn as_object(&self, context: &Context) -> Value {
        let options = self.collator.resolved_options();
        context.host_object([
            ("locale", Value::String(self.locale.as_str().into())),
            (
                "usage",
                Value::String(if self.search { "search" } else { "sort" }.into()),
            ),
            (
                "sensitivity",
                Value::String(self.sensitivity.as_str().into()),
            ),
            (
                "ignorePunctuation",
                Value::Bool(options.alternate_handling == AlternateHandling::Shifted),
            ),
            (
                "collation",
                Value::String(self.collation.as_deref().unwrap_or("default").into()),
            ),
            (
                "numeric",
                Value::Bool(options.numeric == CollationNumericOrdering::True),
            ),
            (
                "caseFirst",
                Value::String(options.case_first.as_str().into()),
            ),
        ])
    }
}

pub(in crate::runtime) fn locale_compare(
    context: &mut Context,
    receiver: Value,
    arguments: Vec<Value>,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String method requires a receiver");
    }
    let mut args = arguments.into_iter();
    let left = context.coerce_string_value(receiver)?;
    let right = context.coerce_string_value(args.next().unwrap_or(Value::Undefined))?;
    let locales = args.next().unwrap_or(Value::Undefined);
    let options = args.next().unwrap_or(Value::Undefined);
    if matches!((&locales, &options), (Value::Undefined, Value::Undefined)) {
        static COLLATOR: OnceLock<CollatorBorrowed<'static>> = OnceLock::new();
        let collator = COLLATOR.get_or_init(|| {
            Collator::try_new(Default::default(), CollatorOptions::default())
                .expect("compiled default collation data")
        });
        return Ok(compare_strings(collator, left, right));
    }
    let resolved = resolve(context, locales, options)?;
    Ok(compare_strings(&resolved.collator, left, right))
}

impl Context {
    pub(in crate::runtime) fn intl_object(&self) -> &Rc<Object> {
        self.intl.get_or_init(|| {
            let intl = self.ordinary_object();
            intl.define(
                "supportedValuesOf".into(),
                NativeFunction::intl_supported_values_of(),
                false,
            );
            intl.define(
                "Collator".into(),
                NativeFunction::collator_builtin(CollatorBuiltin::Constructor),
                false,
            );
            intl.define(
                "PluralRules".into(),
                NativeFunction::plural_rules_builtin(
                    crate::runtime::intl::intl_plural_rules::PluralRulesBuiltin::Constructor,
                ),
                false,
            );
            intl.define(
                "ListFormat".into(),
                NativeFunction::list_format_builtin(
                    crate::runtime::intl::intl_list_format::ListFormatBuiltin::Constructor,
                ),
                false,
            );
            intl.define(
                "NumberFormat".into(),
                NativeFunction::number_format_builtin(
                    crate::runtime::intl::number_format::NumberFormatBuiltin::Constructor,
                ),
                false,
            );
            intl.define(
                "DateTimeFormat".into(),
                NativeFunction::date_time_format_builtin(
                    crate::runtime::intl::date_time_format::DateTimeFormatBuiltin::Constructor,
                ),
                false,
            );
            intl.define(
                "DurationFormat".into(),
                NativeFunction::duration_format_builtin(
                    crate::runtime::intl::duration_format::DurationFormatBuiltin::Constructor,
                ),
                false,
            );
            define_tag(&intl, "Intl");
            intl
        })
    }

    pub(in crate::runtime) fn collator_prototype(&self) -> &Rc<Object> {
        self.collator_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            let native = NativeFunction::collator_builtin;
            prototype.define(
                "constructor".into(),
                native(CollatorBuiltin::Constructor),
                false,
            );
            prototype.define_accessor(
                "compare".into(),
                native(CollatorBuiltin::GetCompare),
                true,
                false,
            );
            prototype.define(
                "resolvedOptions".into(),
                native(CollatorBuiltin::ResolvedOptions),
                false,
            );
            define_tag(&prototype, "Intl.Collator");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_collator(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.collator_prototype().clone())
        })?;
        let (locales, options) = arguments(args);
        let resolved = resolve(self, locales, options)?;
        let state = CollatorState {
            resolved,
            bound_compare: RefCell::new(None),
        };
        Ok(Value::Object(Object::collator(prototype, state)))
    }
}

pub(in crate::runtime) fn define_tag(object: &Object, tag: &str) {
    object.apply_descriptor_key(
        crate::runtime::PropertyKey::Symbol(Symbol::to_string_tag()),
        PropertyDescriptor {
            value: Some(Value::String(tag.into())),
            writable: Some(false),
            enumerable: Some(false),
            configurable: Some(true),
            ..Default::default()
        },
    );
}

pub(in crate::runtime) fn arguments(args: Vec<Value>) -> (Value, Value) {
    let mut args = args.into_iter();
    (
        args.next().unwrap_or(Value::Undefined),
        args.next().unwrap_or(Value::Undefined),
    )
}

pub(in crate::runtime) fn coerce_options(context: &Context, options: Value) -> Result<Value> {
    if matches!(options, Value::Undefined) {
        return Ok(Value::Object(Object::with_prototype(None)));
    }
    to_object(context, options)
}

pub(in crate::runtime) fn locale_matcher(context: &mut Context, options: &Value) -> Result<()> {
    string_option(context, options, "localeMatcher", &["lookup", "best fit"])?;
    Ok(())
}

pub(in crate::runtime) fn string_option(
    context: &mut Context,
    options: &Value,
    name: &str,
    allowed: &[&str],
) -> Result<Option<String>> {
    let value = context.get(options, name)?;
    if matches!(value, Value::Undefined) {
        return Ok(None);
    }
    let value = context.coerce_string_value(value)?;
    let Some(text) = string_text(&value) else {
        return context.range_error(format!("invalid {name} option"));
    };
    if !allowed.is_empty() && !allowed.contains(&text.as_ref()) {
        return context.range_error(format!("invalid {name} option"));
    }
    Ok(Some(text.into_owned()))
}

fn boolean_option(context: &mut Context, options: &Value, name: &str) -> Result<Option<bool>> {
    let value = context.get(options, name)?;
    Ok((!matches!(value, Value::Undefined)).then(|| Context::truthy(&value)))
}

fn case_first(value: &str) -> Option<CollationCaseFirst> {
    match value {
        "upper" => Some(CollationCaseFirst::Upper),
        "lower" => Some(CollationCaseFirst::Lower),
        "false" => Some(CollationCaseFirst::False),
        _ => None,
    }
}

fn resolve(context: &mut Context, locales: Value, options: Value) -> Result<ResolvedCollation> {
    let requested = canonicalize_list(context, locales)?;
    let options = coerce_options(context, options)?;
    let usage = string_option(context, &options, "usage", &["sort", "search"])?;
    let search = usage.as_deref() == Some("search");
    locale_matcher(context, &options)?;
    let collation = string_option(context, &options, "collation", &[])?;
    if collation.as_deref().is_some_and(|value| {
        !value.split('-').all(|subtag| {
            (3..=8).contains(&subtag.len())
                && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    }) {
        return context.range_error("invalid collation option");
    }
    let collation = collation.map(|value| value.to_ascii_lowercase());
    let numeric = boolean_option(context, &options, "numeric")?;
    let first = string_option(context, &options, "caseFirst", &["upper", "lower", "false"])?;
    let first = first.as_deref().and_then(case_first);

    let matched = requested
        .iter()
        .find_map(|locale| match_locale(&locale.id).map(|id| (locale, id)));
    let (requested, mut locale) = match matched {
        Some((requested, id)) => (Some(requested), Locale::from(id)),
        None => (None, DEFAULT_LOCALE.clone()),
    };
    let data_locale = locale.id.clone();
    let supported = |value: &str| !search && supports_collation(&data_locale, value);
    let collation = resolve_keyword(
        &mut locale,
        requested,
        key!("co"),
        collation.filter(|value| supported(value)),
        |value| supported(value).then(|| value.to_owned()),
    );
    let numeric = resolve_keyword(
        &mut locale,
        requested,
        key!("kn"),
        numeric,
        |value| match value {
            "" | "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
    );
    let first = resolve_keyword(&mut locale, requested, key!("kf"), first, case_first);

    let sensitivity = string_option(
        context,
        &options,
        "sensitivity",
        &["base", "accent", "case", "variant"],
    )?;
    let sensitivity = Sensitivity::from_option(sensitivity.as_deref());
    let punctuation = boolean_option(context, &options, "ignorePunctuation")?;
    let mut icu_options = CollatorOptions::default();
    icu_options.strength = Some(sensitivity.strength());
    icu_options.case_level = Some(if matches!(sensitivity, Sensitivity::Case) {
        CaseLevel::On
    } else {
        CaseLevel::Off
    });
    if let Some(ignore) = punctuation {
        icu_options.alternate_handling = Some(if ignore {
            AlternateHandling::Shifted
        } else {
            AlternateHandling::NonIgnorable
        });
    }
    icu_options.max_variable = Some(MaxVariable::Punctuation);
    let collation_type = if search {
        Some(search_collation(&data_locale))
    } else {
        collation
            .as_deref()
            .and_then(|value| UnicodeValue::try_from_str(value).ok())
            .and_then(|value| CollationType::try_from(&value).ok())
    };
    let mut prefs = CollatorPreferences::from(&Locale::from(data_locale));
    prefs.collation_type = collation_type;
    prefs.numeric_ordering = numeric.map(|numeric| {
        if numeric {
            CollationNumericOrdering::True
        } else {
            CollationNumericOrdering::False
        }
    });
    prefs.case_first = first;
    let Ok(collator) = Collator::try_new(prefs, icu_options) else {
        return context.range_error("collation data unavailable for locale");
    };
    Ok(ResolvedCollation {
        collator,
        locale: locale.to_string(),
        collation,
        search,
        sensitivity,
    })
}

fn resolve_keyword<T: PartialEq>(
    locale: &mut Locale,
    requested: Option<&Locale>,
    key: Key,
    option: Option<T>,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Option<T> {
    let value = requested.and_then(|locale| locale.extensions.unicode.keywords.get(&key));
    let Some((value, requested)) =
        value.and_then(|value| parse(&value.to_string()).map(|requested| (value, requested)))
    else {
        return option;
    };
    if option.as_ref().is_some_and(|option| *option != requested) {
        return option;
    }
    locale.extensions.unicode.keywords.set(key, value.clone());
    Some(requested)
}
