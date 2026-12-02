//! Native function identity, reflection, construction, and call dispatch.

mod dispatch;
mod reflection;

use std::{
    cell::OnceCell,
    rc::{Rc, Weak},
};

use super::Promise;
use super::promise::{
    FinallyAction, FinallyHandler, Resolver,
    combinators::{Capability, CapabilityExecutor, Combinator, Element},
};
use crate::runtime::{
    Context, Object, Result, Value,
    builtins::array::ArrayBuiltin,
    builtins::array_buffer::{BufferBuiltin, BufferKind},
    builtins::bigint,
    builtins::collection::{CollectionBuiltin, CollectionKind, CollectionMethod},
    builtins::data_view::{DataViewBuiltin, Element as BufferElement},
    builtins::date::DateBuiltin,
    builtins::disposable_stack::{StackBuiltin, StackKind, StackMethod},
    builtins::error::ErrorKind,
    builtins::finalization::FinalizationBuiltin,
    builtins::iterator::IteratorBuiltin,
    builtins::math::MathBuiltin,
    builtins::number_decimal::DecimalFormat,
    builtins::proxy::ProxyBuiltin,
    builtins::reflection::ObjectBuiltin,
    builtins::regexp::{RegExpBuiltin, RegExpInvocation},
    builtins::symbol::SymbolBuiltin,
    builtins::temporal::{
        DurationBuiltin, InstantBuiltin, PlainDateBuiltin, PlainDateTimeBuiltin,
        PlainMonthDayBuiltin, PlainTimeBuiltin, PlainYearMonthBuiltin, ZonedDateTimeBuiltin,
    },
    builtins::typed_array::{self, AtomicsBuiltin, TypedBuiltin},
    builtins::uri::UriBuiltin,
    builtins::weak_collection::{WeakCollectionBuiltin, WeakCollectionKind},
    builtins::weak_reference::WeakRefBuiltin,
    collector::Edge,
    execution::function_realm::FunctionFlavor,
    execution::generator::GeneratorMethod,
    execution::shadow_realm::ShadowBuiltin,
    host::host_function::HostFunction,
    host::host_realm::RealmBuiltin,
    intl::date_time_format::DateTimeFormatBuiltin,
    intl::duration_format::DurationFormatBuiltin,
    intl::intl_collator::CollatorBuiltin,
    intl::intl_list_format::ListFormatBuiltin,
    intl::intl_plural_rules::PluralRulesBuiltin,
    intl::number_format::NumberFormatBuiltin,
    object::Prototype,
    primitive::{PrimitiveHint, PrimitiveKind, StringBuiltin},
    to_number,
};
use crate::{Control, Vm};

#[derive(Clone, Debug)]
pub struct NativeFunction(pub(super) Native);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum NativeKey {
    ShadowRealm(ShadowBuiltin),
    Proxy(ProxyBuiltin),
    HostFunction(u64),
    Array(ArrayBuiltin),
    Object(ObjectBuiltin),
    Error(ErrorKind),
    Stack(StackBuiltin),
    Atomics(AtomicsBuiltin),
    Buffer(BufferBuiltin),
    Date(DateBuiltin),
    PlainDate(PlainDateBuiltin),
    ZonedDateTime(ZonedDateTimeBuiltin),
    PlainMonthDay(PlainMonthDayBuiltin),
    PlainYearMonth(PlainYearMonthBuiltin),
    PlainDateTime(PlainDateTimeBuiltin),
    PlainTime(PlainTimeBuiltin),
    Instant(InstantBuiltin),
    Duration(DurationBuiltin),
    DataView(DataViewBuiltin),
    Typed(TypedBuiltin),
    Collection(CollectionBuiltin),
    WeakCollection(WeakCollectionBuiltin),
    WeakRef(WeakRefBuiltin),
    FinalizationRegistry(FinalizationBuiltin),
    ErrorToString,
    ErrorStack(bool),
    ErrorIsError,
    Eval,
    AbstractModuleSource,
    ModuleSourceTag,
    HostEvalScript,
    HostDetachArrayBuffer,
    JsonParse,
    JsonStringify,
    JsonRaw,
    JsonIsRaw,
    Math(MathBuiltin),
    Uri(UriBuiltin),
    String,
    StringBuiltin(StringBuiltin),
    RegExp(RegExpBuiltin),
    IntlSupportedValuesOf,
    Collator(CollatorBuiltin),
    PluralRules(PluralRulesBuiltin),
    ListFormat(ListFormatBuiltin),
    NumberFormat(NumberFormatBuiltin),
    DateTimeFormat(DateTimeFormatBuiltin),
    DurationFormat(DurationFormatBuiltin),
    Boolean,
    Number(NumberBuiltin),
    BigInt,
    Symbol(SymbolBuiltin),
    Iterator(IteratorBuiltin),
    Generator(GeneratorMethod, bool),
    BigIntNarrow(bool),
    PrimitiveMethod(PrimitiveKind, bool),
    PrimitiveLocaleString(PrimitiveKind),
    Function,
    SpecialFunction(FunctionFlavor),
    Promise,
    Resolve,
    Reject,
    Combinator(Combinator),
    WithResolvers,
    PromiseTry,
    PromiseSpecies,
    Then,
    Catch,
    Finally,
    QueueMicrotask,
    ThrowTypeError,
}

#[derive(Clone, Debug)]
pub(super) enum Native {
    RealmBuiltin(Rc<RealmBuiltin>),
    ShadowRealm(ShadowBuiltin),
    Proxy(ProxyBuiltin),
    HostFunction(Rc<HostFunction>),
    Array(ArrayBuiltin),
    Object(ObjectBuiltin),
    Error(ErrorKind),
    Stack(StackBuiltin),
    Atomics(AtomicsBuiltin),
    Buffer(BufferBuiltin),
    Date(DateBuiltin),
    PlainDate(PlainDateBuiltin),
    ZonedDateTime(ZonedDateTimeBuiltin),
    PlainMonthDay(PlainMonthDayBuiltin),
    PlainYearMonth(PlainYearMonthBuiltin),
    PlainDateTime(PlainDateTimeBuiltin),
    PlainTime(PlainTimeBuiltin),
    Instant(InstantBuiltin),
    Duration(DurationBuiltin),
    DataView(DataViewBuiltin),
    Typed(TypedBuiltin),
    Collection(CollectionBuiltin),
    WeakCollection(WeakCollectionBuiltin),
    WeakRef(WeakRefBuiltin),
    FinalizationRegistry(FinalizationBuiltin),
    ErrorToString,
    ErrorStack(bool),
    ErrorIsError,
    Eval,
    AbstractModuleSource,
    ModuleSourceTag,
    HostEvalScript,
    HostDetachArrayBuffer,
    JsonParse,
    JsonStringify,
    JsonRaw,
    JsonIsRaw,
    Math(MathBuiltin),
    Uri(UriBuiltin),
    Function,
    SpecialFunction(FunctionFlavor),
    Boolean,
    PrimitiveMethod(PrimitiveKind, bool),
    PrimitiveLocaleString(PrimitiveKind),
    String,
    StringBuiltin(StringBuiltin),
    RegExp(RegExpBuiltin),
    IntlSupportedValuesOf,
    Collator(CollatorBuiltin),
    PluralRules(PluralRulesBuiltin),
    ListFormat(ListFormatBuiltin),
    NumberFormat(NumberFormatBuiltin),
    DateTimeFormat(DateTimeFormatBuiltin),
    DurationFormat(DurationFormatBuiltin),
    Number(NumberBuiltin),
    BigInt,
    Symbol(SymbolBuiltin),
    Iterator(IteratorBuiltin),
    Generator(GeneratorMethod, bool),
    BigIntNarrow(bool),
    Promise,
    Resolve,
    Reject,
    Combinator(Combinator),
    WithResolvers,
    PromiseTry,
    PromiseSpecies,
    Then,
    Catch,
    Finally,
    FinallyHandler(Rc<FinallyHandler>),
    CapabilityExecutor(Rc<CapabilityExecutor>),
    CombinatorElement(Rc<Element>, bool),
    QueueMicrotask,
    ThrowTypeError,
    Settle {
        resolver: Rc<Resolver>,
        reject: bool,
    },
}

#[derive(Clone)]
pub(super) struct WeakNative(WeakNativeData);

#[derive(Clone)]
enum WeakNativeData {
    Intrinsic(NativeFunction),
    Realm(Weak<RealmBuiltin>),
    Host(Weak<HostFunction>),
    Finally(Weak<FinallyHandler>),
    Capability(Weak<CapabilityExecutor>),
    Combinator(Weak<Element>, bool),
    Settle(Weak<Resolver>, bool),
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum WeakNativeId {
    Intrinsic(NativeKey),
    Realm(*const RealmBuiltin),
    Host(*const HostFunction),
    Finally(*const FinallyHandler),
    Capability(*const CapabilityExecutor),
    Combinator(*const Element, bool),
    Settle(*const Resolver, bool),
}

impl WeakNative {
    pub(super) fn weak_resolver(&self) -> Option<&Weak<Resolver>> {
        match &self.0 {
            WeakNativeData::Settle(resolver, _) => Some(resolver),
            _ => None,
        }
    }

    pub(super) fn upgrade(&self) -> Option<NativeFunction> {
        Some(NativeFunction(match &self.0 {
            WeakNativeData::Intrinsic(value) => return Some(value.clone()),
            WeakNativeData::Realm(value) => Native::RealmBuiltin(value.upgrade()?),
            WeakNativeData::Host(value) => Native::HostFunction(value.upgrade()?),
            WeakNativeData::Finally(value) => Native::FinallyHandler(value.upgrade()?),
            WeakNativeData::Capability(value) => Native::CapabilityExecutor(value.upgrade()?),
            WeakNativeData::Combinator(value, reject) => {
                Native::CombinatorElement(value.upgrade()?, *reject)
            }
            WeakNativeData::Settle(value, reject) => Native::Settle {
                resolver: value.upgrade()?,
                reject: *reject,
            },
        }))
    }

    pub(super) fn alive(&self) -> bool {
        match &self.0 {
            WeakNativeData::Intrinsic(_) => true,
            WeakNativeData::Realm(value) => value.strong_count() != 0,
            WeakNativeData::Host(value) => value.strong_count() != 0,
            WeakNativeData::Finally(value) => value.strong_count() != 0,
            WeakNativeData::Capability(value) => value.strong_count() != 0,
            WeakNativeData::Combinator(value, _) => value.strong_count() != 0,
            WeakNativeData::Settle(value, _) => value.strong_count() != 0,
        }
    }

    fn id(&self) -> WeakNativeId {
        match &self.0 {
            WeakNativeData::Intrinsic(value) => {
                WeakNativeId::Intrinsic(value.key().expect("intrinsic identity"))
            }
            WeakNativeData::Realm(value) => WeakNativeId::Realm(value.as_ptr()),
            WeakNativeData::Host(value) => WeakNativeId::Host(value.as_ptr()),
            WeakNativeData::Finally(value) => WeakNativeId::Finally(value.as_ptr()),
            WeakNativeData::Capability(value) => WeakNativeId::Capability(value.as_ptr()),
            WeakNativeData::Combinator(value, reject) => {
                WeakNativeId::Combinator(value.as_ptr(), *reject)
            }
            WeakNativeData::Settle(value, reject) => WeakNativeId::Settle(value.as_ptr(), *reject),
        }
    }
}

impl PartialEq for WeakNative {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for WeakNative {}

impl std::hash::Hash for WeakNative {
    fn hash<H: std::hash::Hasher>(&self, hasher: &mut H) {
        std::hash::Hash::hash(&self.id(), hasher);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum NumberBuiltin {
    Constructor,
    Decimal(DecimalFormat),
    GlobalIsFinite,
    GlobalIsNaN,
    IsFinite,
    IsInteger,
    IsNaN,
    IsSafeInteger,
    ParseFloat,
    ParseInt,
}

impl NumberBuiltin {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

    fn property(name: &str) -> Value {
        let method = match name {
            "isFinite" => Self::IsFinite,
            "isInteger" => Self::IsInteger,
            "isNaN" => Self::IsNaN,
            "isSafeInteger" => Self::IsSafeInteger,
            "parseFloat" => Self::ParseFloat,
            "parseInt" => Self::ParseInt,
            "EPSILON" => return Value::Number(f64::EPSILON),
            "MAX_SAFE_INTEGER" => return Value::Number(Self::MAX_SAFE),
            "MIN_SAFE_INTEGER" => return Value::Number(-Self::MAX_SAFE),
            "MAX_VALUE" => return Value::Number(f64::MAX),
            "MIN_VALUE" => return Value::Number(f64::from_bits(1)),
            "POSITIVE_INFINITY" => return Value::Number(f64::INFINITY),
            "NEGATIVE_INFINITY" => return Value::Number(f64::NEG_INFINITY),
            "NaN" => return Value::Number(f64::NAN),
            _ => return Value::Undefined,
        };
        Native::Number(method).value()
    }

    fn call(
        self,
        context: &mut Context,
        receiver: Value,
        argument: Option<Value>,
        next: Option<Value>,
    ) -> Result<Value> {
        match self {
            Self::Decimal(format) => {
                return format.call(context, receiver, argument.unwrap_or(Value::Undefined));
            }
            Self::ParseFloat => {
                return crate::runtime::builtins::numeric_global::parse_float(
                    context,
                    argument.unwrap_or(Value::Undefined),
                );
            }
            Self::ParseInt => {
                return crate::runtime::builtins::numeric_global::parse_int(
                    context,
                    argument.unwrap_or(Value::Undefined),
                    next.unwrap_or(Value::Undefined),
                );
            }
            _ => {}
        }
        if matches!(self, Self::GlobalIsFinite | Self::GlobalIsNaN) {
            let number = context.coerce_number(argument.unwrap_or(Value::Undefined))?;
            return Ok(Value::Bool(if self == Self::GlobalIsFinite {
                number.is_finite()
            } else {
                number.is_nan()
            }));
        }
        if self == Self::Constructor {
            let Some(argument) = argument else {
                return Ok(Value::Number(0.0));
            };
            return match context.to_primitive(argument, Some(PrimitiveHint::Number))? {
                Value::BigInt(integer) => Ok(Value::Number(bigint::number(&integer))),
                Value::Symbol(_) => context.type_error("cannot convert Symbol to Number"),
                value => Ok(Value::Number(to_number(&value))),
            };
        }
        let Some(Value::Number(number)) = argument else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(match self {
            Self::IsFinite => number.is_finite(),
            Self::IsInteger => number.fract() == 0.0,
            Self::IsNaN => number.is_nan(),
            Self::IsSafeInteger => number.abs() <= Self::MAX_SAFE && number.fract() == 0.0,
            _ => unreachable!("coercing built-ins dispatch before Number predicates"),
        }))
    }
}

impl Native {
    pub(super) fn value(self) -> Value {
        Value::Native(NativeFunction(self))
    }
}

impl NativeFunction {
    pub(super) fn regexp_builtin(method: RegExpBuiltin) -> Value {
        Native::RegExp(method).value()
    }

    pub(super) fn is_proxy_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Proxy(ProxyBuiltin::Constructor)))
        )
    }

    pub(super) fn shadow_builtin(method: ShadowBuiltin) -> Value {
        Native::ShadowRealm(method).value()
    }

    pub(super) fn realm_builtin(function: Rc<RealmBuiltin>) -> Value {
        Native::RealmBuiltin(function).value()
    }

    pub(super) fn realm_builtin_binding(&self) -> Option<&RealmBuiltin> {
        match &self.0 {
            Native::RealmBuiltin(binding) => Some(binding),
            _ => None,
        }
    }

    pub(super) fn is_shadow_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::ShadowRealm(ShadowBuiltin::Constructor)))
        )
    }

    pub(super) fn intl_supported_values_of() -> Value {
        Native::IntlSupportedValuesOf.value()
    }

    pub(super) fn collator_builtin(method: CollatorBuiltin) -> Value {
        Native::Collator(method).value()
    }

    pub(super) fn plural_rules_builtin(method: PluralRulesBuiltin) -> Value {
        Native::PluralRules(method).value()
    }

    pub(super) fn list_format_builtin(method: ListFormatBuiltin) -> Value {
        Native::ListFormat(method).value()
    }

    pub(super) fn is_list_format_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::ListFormat(ListFormatBuiltin::Constructor)))
        )
    }

    pub(super) fn is_plural_rules_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PluralRules(PluralRulesBuiltin::Constructor)))
        )
    }

    pub(super) fn number_format_builtin(method: NumberFormatBuiltin) -> Value {
        Native::NumberFormat(method).value()
    }

    pub(super) fn date_time_format_builtin(method: DateTimeFormatBuiltin) -> Value {
        Native::DateTimeFormat(method).value()
    }

    pub(super) fn is_date_time_format_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::DateTimeFormat(
                DateTimeFormatBuiltin::Constructor
            )))
        )
    }

    pub(super) fn duration_format_builtin(method: DurationFormatBuiltin) -> Value {
        Native::DurationFormat(method).value()
    }

    pub(super) fn is_duration_format_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::DurationFormat(
                DurationFormatBuiltin::Constructor
            )))
        )
    }

    pub(super) fn is_number_format_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::NumberFormat(NumberFormatBuiltin::Constructor)))
        )
    }

    pub(super) fn is_collator_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Collator(CollatorBuiltin::Constructor)))
        )
    }

    pub(super) fn is_regexp_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::RegExp(RegExpBuiltin::Constructor)))
        )
    }

    pub(super) fn is_regexp_builtin(&self, method: RegExpBuiltin) -> bool {
        matches!(self.0, Native::RegExp(wanted) if wanted == method)
    }

    pub(super) fn string_builtin(method: StringBuiltin) -> Value {
        Native::StringBuiltin(method).value()
    }

    pub(super) fn object_builtin(method: ObjectBuiltin) -> Value {
        Native::Object(method).value()
    }
    pub(super) fn function_constructor() -> Value {
        Native::Function.value()
    }
    pub(super) fn special_function_constructor(flavor: FunctionFlavor) -> Self {
        Self(Native::SpecialFunction(flavor))
    }

    pub(super) fn is_function_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Function | Native::SpecialFunction(_)))
        )
    }

    pub(super) fn construct_dynamic(
        &self,
        context: &mut Context,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let flavor = match self.0 {
            Native::Function => None,
            Native::SpecialFunction(flavor) => Some(flavor),
            _ => unreachable!("dynamic function constructor"),
        };
        context.create_dynamic_function(flavor, args, new_target)
    }

    pub(super) fn stack_builtin(builtin: StackBuiltin) -> Value {
        Native::Stack(builtin).value()
    }

    pub(super) fn stack_constructor(value: &Value) -> Option<StackKind> {
        match value {
            Value::Native(Self(Native::Stack(StackBuiltin(kind, StackMethod::Constructor)))) => {
                Some(*kind)
            }
            _ => None,
        }
    }

    pub(super) fn typed_builtin(builtin: TypedBuiltin) -> Value {
        Native::Typed(builtin).value()
    }

    pub(super) fn typed_constructor(value: &Value) -> Option<Option<BufferElement>> {
        match value {
            Value::Native(Self(Native::Typed(TypedBuiltin::Constructor(kind)))) => Some(*kind),
            _ => None,
        }
    }

    pub(super) fn data_view_builtin(builtin: DataViewBuiltin) -> Value {
        Native::DataView(builtin).value()
    }

    pub(super) fn is_data_view_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::DataView(DataViewBuiltin::Constructor)))
        )
    }

    pub(super) fn host_function(function: Rc<HostFunction>) -> Value {
        Native::HostFunction(function).value()
    }

    pub(super) fn is_html_dda(value: &Value) -> bool {
        matches!(value, Value::Native(Self(Native::HostFunction(host))) if host.is_html_dda)
    }

    pub(super) fn atomics_builtin(builtin: AtomicsBuiltin) -> Value {
        Native::Atomics(builtin).value()
    }

    pub(super) fn buffer_builtin(builtin: BufferBuiltin) -> Value {
        Native::Buffer(builtin).value()
    }

    pub(super) fn duration_builtin(builtin: DurationBuiltin) -> Value {
        Native::Duration(builtin).value()
    }

    pub(super) fn is_duration_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Duration(DurationBuiltin::Constructor)))
        )
    }

    pub(super) fn instant_builtin(builtin: InstantBuiltin) -> Value {
        Native::Instant(builtin).value()
    }

    pub(super) fn is_instant_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Instant(InstantBuiltin::Constructor)))
        )
    }

    pub(super) fn plain_date_builtin(builtin: PlainDateBuiltin) -> Value {
        Native::PlainDate(builtin).value()
    }

    pub(super) fn is_plain_date_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PlainDate(PlainDateBuiltin::Constructor)))
        )
    }

    pub(super) fn zoned_date_time_builtin(builtin: ZonedDateTimeBuiltin) -> Value {
        Native::ZonedDateTime(builtin).value()
    }

    pub(super) fn is_zoned_date_time_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::ZonedDateTime(
                ZonedDateTimeBuiltin::Constructor
            )))
        )
    }

    pub(super) fn plain_month_day_builtin(builtin: PlainMonthDayBuiltin) -> Value {
        Native::PlainMonthDay(builtin).value()
    }

    pub(super) fn is_plain_month_day_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PlainMonthDay(
                PlainMonthDayBuiltin::Constructor
            )))
        )
    }

    pub(super) fn plain_year_month_builtin(builtin: PlainYearMonthBuiltin) -> Value {
        Native::PlainYearMonth(builtin).value()
    }

    pub(super) fn is_plain_year_month_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PlainYearMonth(
                PlainYearMonthBuiltin::Constructor
            )))
        )
    }

    pub(super) fn plain_date_time_builtin(builtin: PlainDateTimeBuiltin) -> Value {
        Native::PlainDateTime(builtin).value()
    }

    pub(super) fn is_plain_date_time_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PlainDateTime(
                PlainDateTimeBuiltin::Constructor
            )))
        )
    }

    pub(super) fn plain_time_builtin(builtin: PlainTimeBuiltin) -> Value {
        Native::PlainTime(builtin).value()
    }

    pub(super) fn is_plain_time_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::PlainTime(PlainTimeBuiltin::Constructor)))
        )
    }

    pub(super) fn date_builtin(builtin: DateBuiltin) -> Value {
        Native::Date(builtin).value()
    }

    pub(super) fn is_date_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Date(DateBuiltin::Constructor)))
        )
    }

    pub(super) fn array_buffer_constructor(value: &Value) -> Option<BufferKind> {
        match value {
            Value::Native(Self(Native::Buffer(BufferBuiltin::Constructor(kind)))) => Some(*kind),
            _ => None,
        }
    }

    pub(super) fn finalization_registry(builtin: FinalizationBuiltin) -> Value {
        Native::FinalizationRegistry(builtin).value()
    }

    pub(super) fn is_finalization_registry_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::FinalizationRegistry(
                FinalizationBuiltin::Constructor
            )))
        )
    }

    pub(super) fn weak_ref(builtin: WeakRefBuiltin) -> Value {
        Native::WeakRef(builtin).value()
    }

    pub(super) fn is_weak_ref_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::WeakRef(WeakRefBuiltin::Constructor)))
        )
    }

    pub(super) fn weak_collection_method(method: WeakCollectionBuiltin) -> Value {
        Native::WeakCollection(method).value()
    }

    pub(super) fn weak_collection_constructor(value: &Value) -> Option<WeakCollectionKind> {
        match value {
            Value::Native(Self(Native::WeakCollection(WeakCollectionBuiltin(
                kind,
                CollectionMethod::Constructor,
            )))) => Some(*kind),
            _ => None,
        }
    }

    pub(super) fn collection_method(method: CollectionBuiltin) -> Value {
        Native::Collection(method).value()
    }

    pub(super) fn collection_constructor(value: &Value) -> Option<CollectionKind> {
        match value {
            Value::Native(Self(Native::Collection(CollectionBuiltin(
                kind,
                CollectionMethod::Constructor,
            )))) => Some(*kind),
            _ => None,
        }
    }

    pub(super) fn error_constructor(kind: ErrorKind) -> Value {
        Native::Error(kind).value()
    }

    pub(super) fn math(method: MathBuiltin) -> Value {
        Native::Math(method).value()
    }

    pub(super) fn number_format(method: DecimalFormat) -> Value {
        Native::Number(NumberBuiltin::Decimal(method)).value()
    }

    pub(super) fn abstract_module_source() -> Value {
        Native::AbstractModuleSource.value()
    }

    pub(super) fn module_source_tag() -> Value {
        Native::ModuleSourceTag.value()
    }

    pub(super) fn host_eval_script() -> Value {
        Native::HostEvalScript.value()
    }

    pub(super) fn host_detach_array_buffer() -> Value {
        Native::HostDetachArrayBuffer.value()
    }

    pub(super) fn is_abstract_module_source(value: &Value) -> bool {
        matches!(value, Value::Native(Self(Native::AbstractModuleSource)))
    }

    pub(super) fn json_parse() -> Value {
        Native::JsonParse.value()
    }

    pub(super) fn json_stringify() -> Value {
        Native::JsonStringify.value()
    }

    pub(super) fn json_raw() -> Value {
        Native::JsonRaw.value()
    }

    pub(super) fn json_is_raw() -> Value {
        Native::JsonIsRaw.value()
    }

    pub(super) fn error_to_string() -> Value {
        Native::ErrorToString.value()
    }

    pub(super) fn error_stack_accessor(context: &Context, setter: bool) -> Value {
        let callable = Self(Native::ErrorStack(setter));
        let backing = context
            .native_backing(&Value::Native(callable.clone()))
            .expect("Error stack accessor backing");
        Self::realm_builtin(Rc::new(RealmBuiltin {
            callable,
            backing: OnceCell::from(backing),
            realm: Rc::downgrade(&context.realm_anchor),
        }))
    }

    pub(super) fn error_kind(value: &Value) -> Option<ErrorKind> {
        match value {
            Value::Native(Self(Native::Error(kind))) => Some(*kind),
            _ => None,
        }
    }

    pub(super) fn default_parent(&self, context: &Context) -> Prototype {
        if matches!(self.0, Native::Error(kind) if kind != ErrorKind::Error) {
            let constructor = Self::error_constructor(ErrorKind::Error);
            return Prototype::Native(
                Self(Native::Error(ErrorKind::Error)),
                context.native_backing(&constructor).expect("Error backing"),
            );
        }
        if matches!(self.0, Native::SpecialFunction(_)) {
            let constructor = Self::function_constructor();
            return Prototype::Native(
                Self(Native::Function),
                context
                    .native_backing(&constructor)
                    .expect("Function backing"),
            );
        }
        if matches!(self.0, Native::Typed(TypedBuiltin::Constructor(Some(_)))) {
            let intrinsic = context
                .bind_array_intrinsic(Native::Typed(TypedBuiltin::Constructor(None)).value());
            let Value::Native(constructor) = &intrinsic else {
                unreachable!("TypedArray constructor intrinsic")
            };
            return Prototype::Native(
                constructor.clone(),
                context
                    .native_backing(&intrinsic)
                    .expect("TypedArray backing"),
            );
        }
        Prototype::Function(context.function_prototype().clone())
    }
    pub(super) fn global(name: &str) -> Option<Value> {
        Some(match name {
            "ShadowRealm" => Self::shadow_builtin(ShadowBuiltin::Constructor),
            "Proxy" => Native::Proxy(ProxyBuiltin::Constructor).value(),
            "Array" => Native::Array(ArrayBuiltin::Constructor).value(),
            "ArrayBuffer" => Self::buffer_builtin(BufferBuiltin::Constructor(BufferKind::Ordinary)),
            "SharedArrayBuffer" => {
                Self::buffer_builtin(BufferBuiltin::Constructor(BufferKind::Shared))
            }
            "Date" => Self::date_builtin(DateBuiltin::Constructor),
            "DataView" => Self::data_view_builtin(DataViewBuiltin::Constructor),
            "Iterator" => Self::iterator_method(IteratorBuiltin::Constructor),
            "Object" => Native::Object(ObjectBuiltin::Constructor).value(),
            "Function" => Self::function_constructor(),
            "FinalizationRegistry" => Self::finalization_registry(FinalizationBuiltin::Constructor),
            "WeakRef" => Self::weak_ref(WeakRefBuiltin::Constructor),
            "WeakMap" => Self::weak_collection_method(WeakCollectionBuiltin(
                WeakCollectionKind::Map,
                CollectionMethod::Constructor,
            )),
            "WeakSet" => Self::weak_collection_method(WeakCollectionBuiltin(
                WeakCollectionKind::Set,
                CollectionMethod::Constructor,
            )),
            "Map" => Native::Collection(CollectionBuiltin(
                CollectionKind::Map,
                CollectionMethod::Constructor,
            ))
            .value(),
            "Set" => Native::Collection(CollectionBuiltin(
                CollectionKind::Set,
                CollectionMethod::Constructor,
            ))
            .value(),
            "String" => Native::String.value(),
            "RegExp" => Self::regexp_builtin(RegExpBuiltin::Constructor),
            "Boolean" => Native::Boolean.value(),
            "Number" => Native::Number(NumberBuiltin::Constructor).value(),
            "isFinite" => Native::Number(NumberBuiltin::GlobalIsFinite).value(),
            "isNaN" => Native::Number(NumberBuiltin::GlobalIsNaN).value(),
            "parseFloat" | "parseInt" => NumberBuiltin::property(name),
            "decodeURI" => Native::Uri(UriBuiltin::Decode).value(),
            "decodeURIComponent" => Native::Uri(UriBuiltin::DecodeComponent).value(),
            "encodeURI" => Native::Uri(UriBuiltin::Encode).value(),
            "encodeURIComponent" => Native::Uri(UriBuiltin::EncodeComponent).value(),
            "escape" => Native::Uri(UriBuiltin::Escape).value(),
            "unescape" => Native::Uri(UriBuiltin::Unescape).value(),
            "BigInt" => Native::BigInt.value(),
            "Symbol" => Native::Symbol(SymbolBuiltin::Constructor).value(),
            "Promise" => Native::Promise.value(),
            "DisposableStack" => {
                Self::stack_builtin(StackBuiltin(StackKind::Sync, StackMethod::Constructor))
            }
            "AsyncDisposableStack" => {
                Self::stack_builtin(StackBuiltin(StackKind::Async, StackMethod::Constructor))
            }
            "queueMicrotask" => Native::QueueMicrotask.value(),
            "eval" => Native::Eval.value(),
            _ => {
                if let Some((element, _)) = typed_array::CONCRETE_TYPES
                    .iter()
                    .find(|kind| kind.1 == name)
                {
                    return Some(Self::typed_builtin(TypedBuiltin::Constructor(Some(
                        *element,
                    ))));
                }
                return ErrorKind::named(name).map(Self::error_constructor);
            }
        })
    }

    pub(super) fn is_eval(value: &Value) -> bool {
        matches!(value, Value::Native(Self(Native::Eval)))
    }

    pub(super) fn is_array_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Array(ArrayBuiltin::Constructor)))
        )
    }

    pub(super) fn is_object_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Object(ObjectBuiltin::Constructor)))
        )
    }

    pub(super) fn array_member(name: &str) -> Option<Value> {
        Some(
            Native::Array(match name {
                "constructor" => ArrayBuiltin::Constructor,
                "push" => ArrayBuiltin::Push,
                "pop" => ArrayBuiltin::Pop,
                "at" => ArrayBuiltin::At,
                "fill" => ArrayBuiltin::Fill,
                "flat" => ArrayBuiltin::Flat,
                "flatMap" => ArrayBuiltin::FlatMap,
                "join" => ArrayBuiltin::Join,
                "concat" => ArrayBuiltin::Concat,
                "copyWithin" => ArrayBuiltin::CopyWithin,
                "slice" => ArrayBuiltin::Slice,
                "splice" => ArrayBuiltin::Splice,
                "reverse" => ArrayBuiltin::Reverse,
                "shift" => ArrayBuiltin::Shift,
                "unshift" => ArrayBuiltin::Unshift,
                "sort" => ArrayBuiltin::Sort,
                "toSorted" => ArrayBuiltin::ToSorted,
                "toReversed" => ArrayBuiltin::ToReversed,
                "toSpliced" => ArrayBuiltin::ToSpliced,
                "with" => ArrayBuiltin::With,
                "includes" => ArrayBuiltin::Includes,
                "indexOf" => ArrayBuiltin::IndexOf,
                "lastIndexOf" => ArrayBuiltin::LastIndexOf,
                "toLocaleString" => ArrayBuiltin::ToLocaleString,
                "toString" => ArrayBuiltin::ToString,
                _ => ArrayBuiltin::Callback(
                    ArrayBuiltin::callback_methods().find(|method| method.name() == name)?,
                ),
            })
            .value(),
        )
    }

    pub(super) fn is_promise_constructor(value: &Value) -> bool {
        matches!(value, Value::Native(Self(Native::Promise)))
    }

    pub(super) fn is_symbol_or_bigint_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(
                Native::Symbol(SymbolBuiltin::Constructor) | Native::BigInt
            ))
        )
    }

    pub(super) fn wrapper_kind(value: &Value) -> Option<PrimitiveKind> {
        Some(match value {
            Value::Native(Self(Native::String)) => PrimitiveKind::String,
            Value::Native(Self(Native::Boolean)) => PrimitiveKind::Boolean,
            Value::Native(Self(Native::Number(NumberBuiltin::Constructor))) => {
                PrimitiveKind::Number
            }
            _ => return None,
        })
    }

    pub(super) fn primitive_locale_string(kind: PrimitiveKind) -> Value {
        Native::PrimitiveLocaleString(kind).value()
    }

    pub(super) fn primitive_method(kind: PrimitiveKind, stringify: bool) -> Value {
        Native::PrimitiveMethod(kind, stringify).value()
    }

    pub(super) fn generator_method(method: GeneratorMethod, asynchronous: bool) -> Value {
        Native::Generator(method, asynchronous).value()
    }

    pub(super) fn iterator_method(method: IteratorBuiltin) -> Value {
        Native::Iterator(method).value()
    }

    pub(super) fn is_iterator_constructor(value: &Value) -> bool {
        matches!(
            value,
            Value::Native(Self(Native::Iterator(IteratorBuiltin::Constructor)))
        )
    }

    pub(super) fn iterator_next(&self) -> Option<IteratorBuiltin> {
        match self.0 {
            Native::Iterator(
                method @ (IteratorBuiltin::ArrayNext | IteratorBuiltin::StringNext),
            ) => Some(method),
            _ => None,
        }
    }

    pub(super) fn throw_type_error(context: &Context, prototype: &Rc<super::Function>) -> Value {
        let callable = Self(Native::ThrowTypeError);
        let backing = Object::with_prototype(Some(Prototype::Function(prototype.clone())));
        callable.define_properties(context, &backing);
        Self::realm_builtin(Rc::new(RealmBuiltin {
            callable,
            backing: OnceCell::from(backing),
            realm: Rc::downgrade(&context.realm_anchor),
        }))
    }

    pub(super) fn restricted_function_property_realm(
        &self,
    ) -> Option<&Weak<crate::runtime::execution::shadow_realm::RealmAnchor>> {
        let binding = self.realm_builtin_binding()?;
        matches!(binding.callable.0, Native::ThrowTypeError).then_some(&binding.realm)
    }

    pub(super) fn symbol_to_primitive() -> Value {
        Native::Symbol(SymbolBuiltin::ToPrimitive).value()
    }

    pub(super) fn symbol_description() -> Value {
        Native::Symbol(SymbolBuiltin::Description).value()
    }

    pub(super) fn resolver_edge(&self) -> Option<Edge<'_>> {
        match &self.0 {
            Native::Settle { resolver, .. } => Some(Edge::Resolver(resolver)),
            _ => None,
        }
    }

    pub(super) fn downgrade(&self) -> WeakNative {
        WeakNative(match &self.0 {
            Native::RealmBuiltin(value) => WeakNativeData::Realm(Rc::downgrade(value)),
            Native::HostFunction(value) => WeakNativeData::Host(Rc::downgrade(value)),
            Native::FinallyHandler(value) => WeakNativeData::Finally(Rc::downgrade(value)),
            Native::CapabilityExecutor(value) => WeakNativeData::Capability(Rc::downgrade(value)),
            Native::CombinatorElement(value, reject) => {
                WeakNativeData::Combinator(Rc::downgrade(value), *reject)
            }
            Native::Settle { resolver, reject } => {
                WeakNativeData::Settle(Rc::downgrade(resolver), *reject)
            }
            _ => WeakNativeData::Intrinsic(self.clone()),
        })
    }

    pub(super) fn key(&self) -> Option<NativeKey> {
        Some(match self.0 {
            Native::RealmBuiltin(_) => return None,
            Native::ShadowRealm(method) => NativeKey::ShadowRealm(method),
            Native::Proxy(method) => NativeKey::Proxy(method),
            Native::HostFunction(ref function) => NativeKey::HostFunction(function.id),
            Native::Array(kind) => NativeKey::Array(kind),
            Native::Object(kind) => NativeKey::Object(kind),
            Native::Error(kind) => NativeKey::Error(kind),
            Native::Stack(method) => NativeKey::Stack(method),
            Native::Atomics(method) => NativeKey::Atomics(method),
            Native::Buffer(method) => NativeKey::Buffer(method),
            Native::Date(method) => NativeKey::Date(method),
            Native::PlainDate(method) => NativeKey::PlainDate(method),
            Native::ZonedDateTime(method) => NativeKey::ZonedDateTime(method),
            Native::PlainMonthDay(method) => NativeKey::PlainMonthDay(method),
            Native::PlainYearMonth(method) => NativeKey::PlainYearMonth(method),
            Native::PlainDateTime(method) => NativeKey::PlainDateTime(method),
            Native::PlainTime(method) => NativeKey::PlainTime(method),
            Native::Instant(method) => NativeKey::Instant(method),
            Native::Duration(method) => NativeKey::Duration(method),
            Native::DataView(method) => NativeKey::DataView(method),
            Native::Typed(method) => NativeKey::Typed(method),
            Native::Collection(method) => NativeKey::Collection(method),
            Native::WeakCollection(method) => NativeKey::WeakCollection(method),
            Native::WeakRef(method) => NativeKey::WeakRef(method),
            Native::FinalizationRegistry(method) => NativeKey::FinalizationRegistry(method),
            Native::ErrorToString => NativeKey::ErrorToString,
            Native::ErrorStack(setter) => NativeKey::ErrorStack(setter),
            Native::ErrorIsError => NativeKey::ErrorIsError,
            Native::Eval => NativeKey::Eval,
            Native::AbstractModuleSource => NativeKey::AbstractModuleSource,
            Native::ModuleSourceTag => NativeKey::ModuleSourceTag,
            Native::HostEvalScript => NativeKey::HostEvalScript,
            Native::HostDetachArrayBuffer => NativeKey::HostDetachArrayBuffer,
            Native::JsonParse => NativeKey::JsonParse,
            Native::JsonStringify => NativeKey::JsonStringify,
            Native::JsonRaw => NativeKey::JsonRaw,
            Native::JsonIsRaw => NativeKey::JsonIsRaw,
            Native::Math(method) => NativeKey::Math(method),
            Native::Uri(method) => NativeKey::Uri(method),
            Native::String => NativeKey::String,
            Native::StringBuiltin(method) => NativeKey::StringBuiltin(method),
            Native::RegExp(method) => NativeKey::RegExp(method),
            Native::IntlSupportedValuesOf => NativeKey::IntlSupportedValuesOf,
            Native::Collator(method) => NativeKey::Collator(method),
            Native::PluralRules(method) => NativeKey::PluralRules(method),
            Native::ListFormat(method) => NativeKey::ListFormat(method),
            Native::NumberFormat(method) => NativeKey::NumberFormat(method),
            Native::DateTimeFormat(method) => NativeKey::DateTimeFormat(method),
            Native::DurationFormat(method) => NativeKey::DurationFormat(method),
            Native::Boolean => NativeKey::Boolean,
            Native::Number(kind) => NativeKey::Number(kind),
            Native::BigInt => NativeKey::BigInt,
            Native::Symbol(builtin) => NativeKey::Symbol(builtin),
            Native::Iterator(method) => NativeKey::Iterator(method),
            Native::Generator(method, asynchronous) => NativeKey::Generator(method, asynchronous),
            Native::BigIntNarrow(signed) => NativeKey::BigIntNarrow(signed),
            Native::PrimitiveMethod(kind, stringify) => NativeKey::PrimitiveMethod(kind, stringify),
            Native::PrimitiveLocaleString(kind) => NativeKey::PrimitiveLocaleString(kind),
            Native::Function => NativeKey::Function,
            Native::SpecialFunction(flavor) => NativeKey::SpecialFunction(flavor),
            Native::Promise => NativeKey::Promise,
            Native::Resolve => NativeKey::Resolve,
            Native::Reject => NativeKey::Reject,
            Native::Combinator(method) => NativeKey::Combinator(method),
            Native::WithResolvers => NativeKey::WithResolvers,
            Native::PromiseTry => NativeKey::PromiseTry,
            Native::PromiseSpecies => NativeKey::PromiseSpecies,
            Native::Then => NativeKey::Then,
            Native::Catch => NativeKey::Catch,
            Native::Finally => NativeKey::Finally,
            Native::QueueMicrotask => NativeKey::QueueMicrotask,
            Native::ThrowTypeError => NativeKey::ThrowTypeError,
            Native::Settle { .. }
            | Native::FinallyHandler(_)
            | Native::CapabilityExecutor(_)
            | Native::CombinatorElement(..) => return None,
        })
    }

    pub(super) fn dynamic_backing_slot(&self) -> Option<&OnceCell<Rc<Object>>> {
        match &self.0 {
            Native::RealmBuiltin(function) => Some(&function.backing),
            Native::HostFunction(function) => Some(&function.backing),
            Native::CapabilityExecutor(executor) => Some(&executor.backing),
            Native::FinallyHandler(handler) => Some(&handler.backing),
            Native::Settle { resolver, reject } => Some(&resolver.backings[usize::from(*reject)]),
            Native::CombinatorElement(element, reject) => Some(element.backing(*reject)),
            _ => None,
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Native::RealmBuiltin(a), Native::RealmBuiltin(b)) => Rc::ptr_eq(a, b),
            (Native::ShadowRealm(a), Native::ShadowRealm(b)) => a == b,
            (Native::Proxy(a), Native::Proxy(b)) => a == b,
            (Native::HostFunction(a), Native::HostFunction(b)) => Rc::ptr_eq(a, b),
            (Native::Array(a), Native::Array(b)) => a == b,
            (Native::Object(a), Native::Object(b)) => a == b,
            (Native::Error(a), Native::Error(b)) => a == b,
            (Native::ErrorStack(a), Native::ErrorStack(b)) => a == b,
            (Native::Stack(a), Native::Stack(b)) => a == b,
            (Native::Atomics(a), Native::Atomics(b)) => a == b,
            (Native::Buffer(a), Native::Buffer(b)) => a == b,
            (Native::Date(a), Native::Date(b)) => a == b,
            (Native::PlainDate(a), Native::PlainDate(b)) => a == b,
            (Native::ZonedDateTime(a), Native::ZonedDateTime(b)) => a == b,
            (Native::PlainMonthDay(a), Native::PlainMonthDay(b)) => a == b,
            (Native::PlainYearMonth(a), Native::PlainYearMonth(b)) => a == b,
            (Native::PlainDateTime(a), Native::PlainDateTime(b)) => a == b,
            (Native::PlainTime(a), Native::PlainTime(b)) => a == b,
            (Native::Instant(a), Native::Instant(b)) => a == b,
            (Native::Duration(a), Native::Duration(b)) => a == b,
            (Native::DataView(a), Native::DataView(b)) => a == b,
            (Native::Typed(a), Native::Typed(b)) => a == b,
            (Native::Collection(a), Native::Collection(b)) => a == b,
            (Native::WeakCollection(a), Native::WeakCollection(b)) => a == b,
            (Native::WeakRef(a), Native::WeakRef(b)) => a == b,
            (Native::FinalizationRegistry(a), Native::FinalizationRegistry(b)) => a == b,
            (Native::Number(a), Native::Number(b)) => a == b,
            (Native::Math(a), Native::Math(b)) => a == b,
            (Native::Uri(a), Native::Uri(b)) => a == b,
            (Native::StringBuiltin(a), Native::StringBuiltin(b)) => a == b,
            (Native::RegExp(a), Native::RegExp(b)) => a == b,
            (Native::Collator(a), Native::Collator(b)) => a == b,
            (Native::IntlSupportedValuesOf, Native::IntlSupportedValuesOf) => true,
            (Native::PluralRules(a), Native::PluralRules(b)) => a == b,
            (Native::ListFormat(a), Native::ListFormat(b)) => a == b,
            (Native::NumberFormat(a), Native::NumberFormat(b)) => a == b,
            (Native::DateTimeFormat(a), Native::DateTimeFormat(b)) => a == b,
            (Native::DurationFormat(a), Native::DurationFormat(b)) => a == b,
            (Native::Symbol(a), Native::Symbol(b)) => a == b,
            (Native::Iterator(a), Native::Iterator(b)) => a == b,
            (Native::Generator(a, x), Native::Generator(b, y)) => a == b && x == y,
            (Native::BigIntNarrow(a), Native::BigIntNarrow(b)) => a == b,
            (Native::SpecialFunction(a), Native::SpecialFunction(b)) => a == b,
            (Native::PrimitiveMethod(a, x), Native::PrimitiveMethod(b, y)) => a == b && x == y,
            (Native::PrimitiveLocaleString(a), Native::PrimitiveLocaleString(b)) => a == b,
            (Native::FinallyHandler(a), Native::FinallyHandler(b)) => Rc::ptr_eq(a, b),
            (Native::Combinator(a), Native::Combinator(b)) => a == b,
            (Native::CapabilityExecutor(a), Native::CapabilityExecutor(b)) => Rc::ptr_eq(a, b),
            (Native::CombinatorElement(a, x), Native::CombinatorElement(b, y)) => {
                x == y && Rc::ptr_eq(a, b)
            }
            (
                Native::Settle {
                    resolver: a,
                    reject: x,
                },
                Native::Settle {
                    resolver: b,
                    reject: y,
                },
            ) => x == y && Rc::ptr_eq(a, b),
            (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
        }
    }
}
