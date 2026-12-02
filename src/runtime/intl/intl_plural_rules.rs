use std::rc::Rc;

use fixed_decimal::Decimal;
use icu_decimal::CompactDecimalFormatter;
use icu_locale::{DataLocale, LanguageIdentifier, Locale, locale};
use icu_plurals::{
    PluralCategory, PluralOperands, PluralRuleType, PluralRules, PluralRulesOptions,
    PluralRulesWithRanges,
    provider::{
        Baked, PluralRulesData, PluralsCardinalV1, PluralsOrdinalV1, PluralsRangesV1,
        rules::{reference::ast, runtime::ast::Rule},
    },
};
use icu_provider::{
    DataError, DataIdentifierBorrowed, DataMarker, DataPayload, DataProvider, DataRequest,
    DataResponse,
};

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value,
    intl::intl_collator::{
        arguments, coerce_options, define_tag, locale_matcher, locales::canonicalize_list,
        string_option,
    },
    intl::number_format::{Digits, MathematicalValue, mathematical_value},
    object::Prototype,
    unsupported,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum PluralRulesBuiltin {
    Constructor,
    SupportedLocalesOf,
    Select,
    SelectRange,
    ResolvedOptions,
}

pub(in crate::runtime) struct PluralRulesState {
    locale: LanguageIdentifier,
    rule_type: PluralRuleType,
    rules: PluralRulesWithRanges<PluralRules>,
    has_range_data: bool,
    digits: Digits,
    notation: Notation,
}

enum Notation {
    Standard,
    Scientific,
    Engineering,
    Compact {
        long: bool,
        formatter: CompactDecimalFormatter,
    },
}

impl Notation {
    fn name(&self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Scientific => "scientific",
            Self::Engineering => "engineering",
            Self::Compact { .. } => "compact",
        }
    }

    fn exponent(&self, magnitude: i16) -> i16 {
        match self {
            Self::Standard => 0,
            Self::Scientific => magnitude,
            Self::Engineering => magnitude.div_euclid(3) * 3,
            Self::Compact { formatter, .. } => {
                i16::from(formatter.compact_exponent_for_magnitude(magnitude))
            }
        }
    }
}

#[derive(PartialEq)]
enum Rounded {
    Decimal(Decimal, i16),
    Infinity(bool),
    NaN,
}

fn string_value(text: &str) -> Value {
    Value::String(text.into())
}

fn category_name(category: PluralCategory) -> &'static str {
    match category {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

fn supported_by<M: DataMarker>(id: &LanguageIdentifier) -> Option<LanguageIdentifier>
where
    Baked: DataProvider<M>,
{
    let locale = DataLocale::from(id);
    let mut request = DataRequest::default();
    request.id = DataIdentifierBorrowed::for_locale(&locale);
    request.metadata.silent = true;
    match DataProvider::<M>::load(&Baked, request)
        .ok()?
        .metadata
        .locale
    {
        None => Some(id.clone()),
        Some(parent) if !parent.is_unknown() => Some(parent.into_locale().id),
        _ => None,
    }
}

fn supported_locale(id: &LanguageIdentifier) -> Option<LanguageIdentifier> {
    if id.language.is_unknown() {
        return None;
    }
    supported_by::<PluralsCardinalV1>(id)
        .or_else(|| supported_by::<PluralsOrdinalV1>(id))
        .or_else(|| {
            // The compact baked data omits some CLDR locales whose rules are
            // empty or supplied by SupplementalPluralData.
            matches!(
                id.language.as_str(),
                "bo" | "dz"
                    | "gv"
                    | "id"
                    | "ja"
                    | "jv"
                    | "km"
                    | "ko"
                    | "lo"
                    | "ms"
                    | "my"
                    | "nqo"
                    | "sah"
                    | "shi"
                    | "th"
                    | "to"
                    | "vi"
                    | "yue"
                    | "zh"
            )
            .then_some(LanguageIdentifier {
                language: id.language,
                ..LanguageIdentifier::UNKNOWN
            })
        })
}

struct SupplementalPluralData;

fn relation(
    operand: ast::Operand,
    modulus: Option<u64>,
    operator: ast::Operator,
    values: impl IntoIterator<Item = ast::RangeListItem>,
) -> ast::Relation {
    ast::Relation {
        expression: ast::Expression {
            operand,
            modulus: modulus.map(ast::Value),
        },
        operator,
        range_list: ast::RangeList(values.into_iter().collect()),
    }
}

fn rule(conditions: impl IntoIterator<Item = Vec<ast::Relation>>) -> Option<Rule<'static>> {
    Some(
        Rule::try_from(&ast::Rule {
            condition: ast::Condition(conditions.into_iter().map(ast::AndCondition).collect()),
            samples: None,
        })
        .expect("CLDR plural rule operands fit ICU's runtime format"),
    )
}

impl DataProvider<PluralsCardinalV1> for SupplementalPluralData {
    fn load(
        &self,
        request: DataRequest,
    ) -> std::result::Result<DataResponse<PluralsCardinalV1>, DataError> {
        use ast::{
            Operand::{I, N, V},
            Operator::{Eq, NotEq},
            RangeListItem::{Range, Value as Scalar},
        };
        let scalar = |n| Scalar(ast::Value(n));
        let integer = || relation(V, None, Eq, [scalar(0)]);
        // These CLDR rules are omitted from the compact compiled ICU data.
        let data = match request.id.locale.language.as_str() {
            "gv" => PluralRulesData {
                one: rule([vec![integer(), relation(I, Some(10), Eq, [scalar(1)])]]),
                two: rule([vec![integer(), relation(I, Some(10), Eq, [scalar(2)])]]),
                few: rule([vec![
                    integer(),
                    relation(I, Some(100), Eq, [0, 20, 40, 60, 80].map(scalar)),
                ]]),
                many: rule([vec![relation(V, None, NotEq, [scalar(0)])]]),
                ..Default::default()
            },
            "shi" => PluralRulesData {
                one: rule([
                    vec![relation(I, None, Eq, [scalar(0)])],
                    vec![relation(N, None, Eq, [scalar(1)])],
                ]),
                few: rule([vec![relation(
                    N,
                    None,
                    Eq,
                    [Range(ast::Value(2)..=ast::Value(10))],
                )]]),
                ..Default::default()
            },
            _ => return DataProvider::<PluralsCardinalV1>::load(&Baked, request),
        };
        Ok(DataResponse {
            metadata: Default::default(),
            payload: DataPayload::from_owned(data),
        })
    }
}

impl DataProvider<PluralsOrdinalV1> for SupplementalPluralData {
    fn load(
        &self,
        request: DataRequest,
    ) -> std::result::Result<DataResponse<PluralsOrdinalV1>, DataError> {
        DataProvider::<PluralsOrdinalV1>::load(&Baked, request)
    }
}

impl PluralRulesBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("PluralRules", 0),
            Self::SupportedLocalesOf => ("supportedLocalesOf", 1),
            Self::Select => ("select", 1),
            Self::SelectRange => ("selectRange", 2),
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
                return context.type_error("Intl.PluralRules must be called with new");
            }
            Self::SupportedLocalesOf => {
                let (locales, options) = arguments(args);
                let locales = canonicalize_list(context, locales)?;
                let options = coerce_options(context, options)?;
                locale_matcher(context, &options)?;
                let supported = locales
                    .into_iter()
                    .filter(|locale| supported_locale(&locale.id).is_some())
                    .map(|locale| string_value(&locale.to_string()))
                    .collect();
                return Ok(context.create_array(supported));
            }
            _ => {}
        }
        let Value::Object(object) = &receiver else {
            return context.type_error("Intl.PluralRules requires a PluralRules receiver");
        };
        let Some(state) = object.plural_rules_state() else {
            return context.type_error("Intl.PluralRules requires a PluralRules receiver");
        };
        let category = match self {
            Self::Select => {
                let value = args.into_iter().next().unwrap_or(Value::Undefined);
                let value = mathematical_value(context, value)?;
                state.category(&state.rounded(value))
            }
            Self::SelectRange => {
                let (start, end) = arguments(args);
                if matches!(start, Value::Undefined) || matches!(end, Value::Undefined) {
                    return context.type_error("Intl.PluralRules.selectRange requires two values");
                }
                let start = mathematical_value(context, start)?;
                let end = mathematical_value(context, end)?;
                if matches!(start, MathematicalValue::NaN) || matches!(end, MathematicalValue::NaN)
                {
                    return context
                        .range_error("Intl.PluralRules.selectRange requires numeric values");
                }
                let start = state.rounded(start);
                let end = state.rounded(end);
                let start_category = state.category(&start);
                if start == end {
                    start_category
                } else if state.has_range_data && state.rule_type == PluralRuleType::Cardinal {
                    state
                        .rules
                        .resolve_range(start_category, state.category(&end))
                } else {
                    PluralCategory::Other
                }
            }
            Self::ResolvedOptions => return Ok(state.resolved_options(context)),
            _ => unreachable!(),
        };
        Ok(string_value(category_name(category)))
    }
}

impl PluralRulesState {
    fn rounded(&self, value: MathematicalValue) -> Rounded {
        let decimal = match value {
            MathematicalValue::Decimal(decimal) => decimal,
            MathematicalValue::Infinity(negative) => return Rounded::Infinity(negative),
            MathematicalValue::NaN => return Rounded::NaN,
        };
        let round_scaled = |exponent: i16| {
            let mut rounded = decimal.clone();
            rounded.multiply_pow10(-exponent);
            self.digits.round(&mut rounded);
            rounded
        };
        let exponent = self.notation.exponent(decimal.nonzero_magnitude_start());
        let rounded = round_scaled(exponent);
        let after_rounding = self
            .notation
            .exponent(rounded.nonzero_magnitude_start().saturating_add(exponent));
        if !rounded.is_zero() && exponent != after_rounding {
            Rounded::Decimal(round_scaled(after_rounding), after_rounding)
        } else {
            Rounded::Decimal(rounded, exponent)
        }
    }

    fn category(&self, value: &Rounded) -> PluralCategory {
        let Rounded::Decimal(decimal, exponent) = value else {
            return PluralCategory::Other;
        };
        let operands = if let Ok(exponent) = u8::try_from(*exponent) {
            PluralOperands::from_significand_and_exponent(&decimal.absolute, exponent)
        } else {
            // ICU accepts only unsigned exponents. The CLDR exponent rules
            // distinguish zero, 0..5, and everything outside that range.
            // Rescale the significand to preserve the numeric operands.
            let mut absolute = decimal.absolute.clone();
            absolute.multiply_pow10(exponent.saturating_sub(6));
            PluralOperands::from_significand_and_exponent(&absolute, 6)
        };
        let category = self.rules.rules().category_for(operands);
        if *exponent < 0
            && category == PluralCategory::One
            && self.rule_type == PluralRuleType::Cardinal
            && matches!(self.locale.language.as_str(), "fr" | "pt")
        {
            // In scientific notation, the exponent-specific rule takes
            // precedence where these cardinal rules also match i = 0.
            PluralCategory::Many
        } else {
            category
        }
    }

    fn resolved_options(&self, context: &Context) -> Value {
        let digits = &self.digits;
        let mut properties = vec![
            ("locale", string_value(&self.locale.to_string())),
            (
                "type",
                string_value(if self.rule_type == PluralRuleType::Ordinal {
                    "ordinal"
                } else {
                    "cardinal"
                }),
            ),
            ("notation", string_value(self.notation.name())),
        ];
        if let Notation::Compact { long, .. } = self.notation {
            properties.push((
                "compactDisplay",
                string_value(if long { "long" } else { "short" }),
            ));
        }
        let number = |n| Value::Number(f64::from(n));
        properties.push(("minimumIntegerDigits", number(digits.integer)));
        if let Some((min, max)) = digits.fraction {
            properties.extend([
                ("minimumFractionDigits", number(min)),
                ("maximumFractionDigits", number(max)),
            ]);
        }
        if let Some((min, max)) = digits.significant {
            properties.extend([
                ("minimumSignificantDigits", number(min)),
                ("maximumSignificantDigits", number(max)),
            ]);
        }
        let categories = self
            .rules
            .rules()
            .categories()
            .map(|category| string_value(category_name(category)));
        properties.extend([
            (
                "pluralCategories",
                context.create_array(categories.collect()),
            ),
            ("roundingIncrement", number(digits.increment)),
            ("roundingMode", string_value(&digits.mode)),
            ("roundingPriority", string_value(&digits.priority)),
            ("trailingZeroDisplay", string_value(&digits.trailing)),
        ]);
        context.host_object(properties)
    }
}

impl Context {
    pub(in crate::runtime) fn plural_rules_prototype(&self) -> &Rc<Object> {
        self.plural_rules_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for (name, method) in [
                ("constructor", PluralRulesBuiltin::Constructor),
                ("select", PluralRulesBuiltin::Select),
                ("selectRange", PluralRulesBuiltin::SelectRange),
                ("resolvedOptions", PluralRulesBuiltin::ResolvedOptions),
            ] {
                prototype.define(
                    name.into(),
                    NativeFunction::plural_rules_builtin(method),
                    false,
                );
            }
            define_tag(&prototype, "Intl.PluralRules");
            prototype
        })
    }

    pub(in crate::runtime) fn construct_plural_rules(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.plural_rules_prototype().clone())
        })?;
        let (locales, options) = arguments(args);
        let requested = canonicalize_list(self, locales)?;
        let options = coerce_options(self, options)?;
        locale_matcher(self, &options)?;
        let requested = requested
            .iter()
            .find_map(|locale| supported_locale(&locale.id));
        let locale = requested.unwrap_or_else(|| locale!("en-US").id);
        let rule_type =
            match string_option(self, &options, "type", &["cardinal", "ordinal"])?.as_deref() {
                Some("ordinal") => PluralRuleType::Ordinal,
                _ => PluralRuleType::Cardinal,
            };
        let notation = string_option(
            self,
            &options,
            "notation",
            &["standard", "scientific", "engineering", "compact"],
        )?;
        let long = string_option(self, &options, "compactDisplay", &["short", "long"])?.as_deref()
            == Some("long");
        let digits = Digits::read(
            self,
            &options,
            (0, 3),
            notation.as_deref() == Some("compact"),
        )?;
        let data_locale = Locale::from(locale.clone());
        let notation = match notation.as_deref() {
            Some("scientific") => Notation::Scientific,
            Some("engineering") => Notation::Engineering,
            Some("compact") => {
                let prefs = data_locale.clone().into();
                let formatter = if long {
                    CompactDecimalFormatter::try_new_long(prefs, Default::default())
                } else {
                    CompactDecimalFormatter::try_new_short(prefs, Default::default())
                };
                let Ok(formatter) = formatter else {
                    return unsupported("Intl.PluralRules compact notation data");
                };
                Notation::Compact { long, formatter }
            }
            _ => Notation::Standard,
        };
        let has_range_data = supported_by::<PluralsRangesV1>(&locale).is_some();
        let Ok(rules) = PluralRules::try_new_unstable(
            &SupplementalPluralData,
            data_locale.clone().into(),
            PluralRulesOptions::default().with_type(rule_type),
        ) else {
            return unsupported("Intl.PluralRules locale data");
        };
        let Ok(rules) = PluralRulesWithRanges::try_new_with_rules(data_locale.into(), rules) else {
            return unsupported("Intl.PluralRules range data");
        };
        let state = PluralRulesState {
            locale,
            rule_type,
            rules,
            has_range_data,
            digits,
            notation,
        };
        Ok(Value::Object(Object::plural_rules(prototype, state)))
    }
}
