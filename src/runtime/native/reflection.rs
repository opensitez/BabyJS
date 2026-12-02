//! Defines the JavaScript-visible properties, prototypes, and arity of native functions.

use super::{
    ArrayBuiltin, BufferBuiltin, BufferElement, BufferKind, CollatorBuiltin, CollectionBuiltin,
    CollectionKind, CollectionMethod, Combinator, Context, DataViewBuiltin, DateBuiltin,
    DateTimeFormatBuiltin, DurationBuiltin, DurationFormatBuiltin, ErrorKind, FinalizationBuiltin,
    FinallyAction, InstantBuiltin, IteratorBuiltin, ListFormatBuiltin, Native, NativeFunction,
    NumberBuiltin, NumberFormatBuiltin, Object, ObjectBuiltin, PlainDateBuiltin,
    PlainDateTimeBuiltin, PlainMonthDayBuiltin, PlainTimeBuiltin, PlainYearMonthBuiltin,
    PluralRulesBuiltin, PrimitiveKind, ProxyBuiltin, RegExpBuiltin, ShadowBuiltin, StackBuiltin,
    StackMethod, StringBuiltin, SymbolBuiltin, TypedBuiltin, Value, WeakCollectionBuiltin,
    WeakRefBuiltin, ZonedDateTimeBuiltin,
};

impl NativeFunction {
    pub(in crate::runtime) fn name_length(&self) -> (&'static str, u8) {
        match self.0 {
            Native::RealmBuiltin(ref binding) => binding.callable.name_length(),
            Native::ShadowRealm(method) => method.name_length(),
            Native::Proxy(method) => (method.name(), 2),
            Native::Stack(method) => method.name_length(),
            Native::HostFunction(ref function) => (function.name, function.length),
            Native::Atomics(method) => method.name_length(),
            Native::Buffer(method) => method.name_length(),
            Native::Date(method) => method.name_length(),
            Native::PlainDate(method) => method.name_length(),
            Native::ZonedDateTime(method) => method.name_length(),
            Native::PlainMonthDay(method) => method.name_length(),
            Native::PlainYearMonth(method) => method.name_length(),
            Native::PlainDateTime(method) => method.name_length(),
            Native::PlainTime(method) => method.name_length(),
            Native::Instant(method) => method.name_length(),
            Native::Duration(method) => method.name_length(),
            Native::DataView(method) => method.name_length(),
            Native::Typed(method) => method.name_length(),
            Native::Collection(method) => method.name_length(),
            Native::WeakCollection(method) => method.name_length(),
            Native::WeakRef(method) => method.name_length(),
            Native::FinalizationRegistry(method) => method.name_length(),
            Native::Array(kind) => match kind {
                ArrayBuiltin::Constructor => ("Array", 1),
                ArrayBuiltin::Callback(method) => (method.name(), 1),
                ArrayBuiltin::IsArray => ("isArray", 1),
                ArrayBuiltin::From => ("from", 1),
                ArrayBuiltin::FromAsync => ("fromAsync", 1),
                ArrayBuiltin::Of => ("of", 0),
                ArrayBuiltin::Push => ("push", 1),
                ArrayBuiltin::Pop => ("pop", 0),
                ArrayBuiltin::At => ("at", 1),
                ArrayBuiltin::Fill => ("fill", 1),
                ArrayBuiltin::Flat => ("flat", 0),
                ArrayBuiltin::FlatMap => ("flatMap", 1),
                ArrayBuiltin::Join => ("join", 1),
                ArrayBuiltin::Concat => ("concat", 1),
                ArrayBuiltin::CopyWithin => ("copyWithin", 2),
                ArrayBuiltin::Slice => ("slice", 2),
                ArrayBuiltin::Splice => ("splice", 2),
                ArrayBuiltin::Reverse => ("reverse", 0),
                ArrayBuiltin::Shift => ("shift", 0),
                ArrayBuiltin::Unshift => ("unshift", 1),
                ArrayBuiltin::Sort => ("sort", 1),
                ArrayBuiltin::ToSorted => ("toSorted", 1),
                ArrayBuiltin::ToReversed => ("toReversed", 0),
                ArrayBuiltin::ToSpliced => ("toSpliced", 2),
                ArrayBuiltin::With => ("with", 2),
                ArrayBuiltin::Includes => ("includes", 1),
                ArrayBuiltin::IndexOf => ("indexOf", 1),
                ArrayBuiltin::LastIndexOf => ("lastIndexOf", 1),
                ArrayBuiltin::Species => ("get [Symbol.species]", 0),
                ArrayBuiltin::ToLocaleString => ("toLocaleString", 0),
                ArrayBuiltin::ToString => ("toString", 0),
            },
            Native::Object(kind) => kind.name_length(),
            Native::Error(kind) => (kind.name(), kind.length()),
            Native::ErrorToString => ("toString", 0),
            Native::ErrorStack(false) => ("get stack", 0),
            Native::ErrorStack(true) => ("set stack", 1),
            Native::ErrorIsError => ("isError", 1),
            Native::Eval => ("eval", 1),
            Native::AbstractModuleSource => ("AbstractModuleSource", 0),
            Native::ModuleSourceTag => ("get [Symbol.toStringTag]", 0),
            Native::HostEvalScript => ("evalScript", 1),
            Native::HostDetachArrayBuffer => ("detachArrayBuffer", 1),
            Native::JsonParse => ("parse", 2),
            Native::JsonStringify => ("stringify", 3),
            Native::JsonRaw => ("rawJSON", 1),
            Native::JsonIsRaw => ("isRawJSON", 1),
            Native::Math(method) => method.name_length(),
            Native::Uri(method) => (method.name(), 1),
            Native::String => ("String", 1),
            Native::StringBuiltin(method) => (method.name(), method.length()),
            Native::RegExp(method) => method.name_length(),
            Native::IntlSupportedValuesOf => ("supportedValuesOf", 1),
            Native::Collator(method) => method.name_length(),
            Native::PluralRules(method) => method.name_length(),
            Native::ListFormat(method) => method.name_length(),
            Native::NumberFormat(method) => method.name_length(),
            Native::DateTimeFormat(method) => method.name_length(),
            Native::DurationFormat(method) => method.name_length(),
            Native::Boolean => ("Boolean", 1),
            Native::BigInt => ("BigInt", 1),
            Native::Symbol(builtin) => builtin.name_length(),
            Native::Iterator(method) => (method.name(), method.length()),
            Native::Generator(method, _) => (method.name(), 1),
            Native::BigIntNarrow(true) => ("asIntN", 2),
            Native::BigIntNarrow(false) => ("asUintN", 2),
            Native::Number(kind) => match kind {
                NumberBuiltin::Constructor => ("Number", 1),
                NumberBuiltin::GlobalIsFinite | NumberBuiltin::IsFinite => ("isFinite", 1),
                NumberBuiltin::IsInteger => ("isInteger", 1),
                NumberBuiltin::GlobalIsNaN | NumberBuiltin::IsNaN => ("isNaN", 1),
                NumberBuiltin::IsSafeInteger => ("isSafeInteger", 1),
                NumberBuiltin::Decimal(method) => (method.name(), 1),
                NumberBuiltin::ParseFloat => ("parseFloat", 1),
                NumberBuiltin::ParseInt => ("parseInt", 2),
            },
            Native::PrimitiveMethod(kind, true) => {
                ("toString", u8::from(kind == PrimitiveKind::Number))
            }
            Native::PrimitiveMethod(_, false) => ("valueOf", 0),
            Native::PrimitiveLocaleString(_) => ("toLocaleString", 0),
            Native::Function => ("Function", 1),
            Native::SpecialFunction(flavor) => (flavor.name(), 1),
            Native::Promise => ("Promise", 1),
            Native::Resolve => ("resolve", 1),
            Native::Reject => ("reject", 1),
            Native::Combinator(method) => (method.name(), 1),
            Native::WithResolvers => ("withResolvers", 0),
            Native::PromiseTry => ("try", 1),
            Native::PromiseSpecies => ("get [Symbol.species]", 0),
            Native::CapabilityExecutor(_) => ("", 2),
            Native::CombinatorElement(..) => ("", 1),
            Native::Then => ("then", 2),
            Native::Catch => ("catch", 1),
            Native::Finally => ("finally", 1),
            Native::QueueMicrotask => ("queueMicrotask", 1),
            Native::ThrowTypeError => ("", 0),
            Native::Settle { .. } => ("", 1),
            Native::FinallyHandler(ref handler) => (
                "",
                u8::from(matches!(handler.action, FinallyAction::Cleanup { .. })),
            ),
        }
    }

    pub(in crate::runtime) fn default_prototype_property(&self, ctx: &Context) -> Option<Value> {
        Some(match self.0 {
            Native::ShadowRealm(ShadowBuiltin::Constructor) => {
                Value::Object(ctx.shadow_realm_prototype().clone())
            }
            Native::AbstractModuleSource => Value::Object(ctx.module_source_prototype().clone()),
            Native::Iterator(IteratorBuiltin::Constructor) => {
                Value::Object(ctx.iterator_prototype().clone())
            }
            Native::Object(ObjectBuiltin::Constructor) => {
                Value::Object(ctx.object_prototype().clone())
            }
            Native::Array(ArrayBuiltin::Constructor) => Value::Array(ctx.array_prototype().clone()),
            Native::Typed(TypedBuiltin::Constructor(kind)) => {
                Value::Object(ctx.typed_array_prototype(kind).clone())
            }
            Native::DataView(DataViewBuiltin::Constructor) => {
                Value::Object(ctx.data_view_prototype().clone())
            }
            Native::Buffer(BufferBuiltin::Constructor(kind)) => {
                Value::Object(ctx.array_buffer_prototype(kind).clone())
            }
            Native::Date(DateBuiltin::Constructor) => Value::Object(ctx.date_prototype().clone()),
            Native::PlainDate(PlainDateBuiltin::Constructor) => {
                Value::Object(ctx.plain_date_prototype().clone())
            }
            Native::ZonedDateTime(ZonedDateTimeBuiltin::Constructor) => {
                Value::Object(ctx.zoned_date_time_prototype().clone())
            }
            Native::PlainMonthDay(PlainMonthDayBuiltin::Constructor) => {
                Value::Object(ctx.plain_month_day_prototype().clone())
            }
            Native::PlainYearMonth(PlainYearMonthBuiltin::Constructor) => {
                Value::Object(ctx.plain_year_month_prototype().clone())
            }
            Native::PlainDateTime(PlainDateTimeBuiltin::Constructor) => {
                Value::Object(ctx.plain_date_time_prototype().clone())
            }
            Native::PlainTime(PlainTimeBuiltin::Constructor) => {
                Value::Object(ctx.plain_time_prototype().clone())
            }
            Native::Instant(InstantBuiltin::Constructor) => {
                Value::Object(ctx.instant_prototype().clone())
            }
            Native::Duration(DurationBuiltin::Constructor) => {
                Value::Object(ctx.duration_prototype().clone())
            }
            Native::Error(kind) => Value::Object(ctx.error_prototype(kind).clone()),
            Native::Stack(StackBuiltin(kind, StackMethod::Constructor)) => {
                Value::Object(ctx.disposable_stack_prototype(kind).clone())
            }
            Native::Collection(CollectionBuiltin(kind, CollectionMethod::Constructor)) => {
                Value::Object(ctx.collection_prototype(kind).clone())
            }
            Native::FinalizationRegistry(FinalizationBuiltin::Constructor) => {
                Value::Object(ctx.finalization_registry_prototype().clone())
            }
            Native::WeakRef(WeakRefBuiltin::Constructor) => {
                Value::Object(ctx.weak_ref_prototype().clone())
            }
            Native::WeakCollection(WeakCollectionBuiltin(kind, CollectionMethod::Constructor)) => {
                Value::Object(ctx.weak_collection_prototype(kind).clone())
            }
            Native::Function => Value::Function(ctx.function_prototype().clone()),
            Native::SpecialFunction(flavor) => {
                Value::Object(ctx.special_function_prototype(flavor).clone())
            }
            Native::Promise => Value::Object(ctx.promise_prototype().clone()),
            Native::Boolean => {
                Value::Object(ctx.primitive_prototype(PrimitiveKind::Boolean).clone())
            }
            Native::Number(NumberBuiltin::Constructor) => {
                Value::Object(ctx.primitive_prototype(PrimitiveKind::Number).clone())
            }
            Native::String => Value::Object(ctx.primitive_prototype(PrimitiveKind::String).clone()),
            Native::RegExp(RegExpBuiltin::Constructor) => {
                Value::Object(ctx.regexp_prototype().clone())
            }
            Native::Collator(CollatorBuiltin::Constructor) => {
                Value::Object(ctx.collator_prototype().clone())
            }
            Native::PluralRules(PluralRulesBuiltin::Constructor) => {
                Value::Object(ctx.plural_rules_prototype().clone())
            }
            Native::ListFormat(ListFormatBuiltin::Constructor) => {
                Value::Object(ctx.list_format_prototype().clone())
            }
            Native::NumberFormat(NumberFormatBuiltin::Constructor) => {
                Value::Object(ctx.number_format_prototype().clone())
            }
            Native::DateTimeFormat(DateTimeFormatBuiltin::Constructor) => {
                Value::Object(ctx.date_time_format_prototype().clone())
            }
            Native::DurationFormat(DurationFormatBuiltin::Constructor) => {
                Value::Object(ctx.duration_format_prototype().clone())
            }
            Native::BigInt => Value::Object(ctx.primitive_prototype(PrimitiveKind::BigInt).clone()),
            Native::Symbol(SymbolBuiltin::Constructor) => {
                Value::Object(ctx.primitive_prototype(PrimitiveKind::Symbol).clone())
            }
            _ => return None,
        })
    }

    pub(in crate::runtime) fn define_properties(&self, ctx: &Context, backing: &Object) {
        let (name, length) = self.name_length();
        if matches!(self.0, Native::ThrowTypeError) {
            backing.define_frozen("length".into(), Value::Number(length.into()), false);
            backing.define_frozen("name".into(), Value::String(name.into()), false);
            backing.prevent_extensions();
            return;
        }
        backing.define_read_only("length".into(), Value::Number(length.into()));
        backing.define_read_only("name".into(), Value::String(name.into()));
        if let Some(prototype) = self.default_prototype_property(ctx) {
            backing.define_function_prototype(prototype, false);
        }
        if matches!(self.0, Native::Array(ArrayBuiltin::Constructor)) {
            backing.define_accessor_key(
                crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                Native::Array(ArrayBuiltin::Species).value(),
                true,
                false,
            );
        }
        if let Native::Typed(TypedBuiltin::Constructor(kind)) = self.0 {
            if let Some(kind) = kind {
                backing.define_frozen(
                    "BYTES_PER_ELEMENT".into(),
                    Value::Number(kind.size() as f64),
                    false,
                );
            } else {
                backing.define_accessor_key(
                    crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                    Self::typed_builtin(TypedBuiltin::Species),
                    true,
                    false,
                );
            }
        }
        if let Native::Buffer(BufferBuiltin::Constructor(kind)) = self.0 {
            backing.define_accessor_key(
                crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                Self::buffer_builtin(BufferBuiltin::Species(kind)),
                true,
                false,
            );
        }
        if matches!(self.0, Native::Promise) {
            backing.define_accessor_key(
                crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                Native::PromiseSpecies.value(),
                true,
                false,
            );
        }
        if matches!(self.0, Native::RegExp(RegExpBuiltin::Constructor)) {
            backing.define_accessor_key(
                crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                Self::regexp_builtin(RegExpBuiltin::Species),
                true,
                false,
            );
            RegExpBuiltin::define_legacy_properties(backing);
        }
        if let Native::Collection(CollectionBuiltin(kind, CollectionMethod::Constructor)) = self.0 {
            backing.define_accessor_key(
                crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::species()),
                Native::Collection(CollectionBuiltin(kind, CollectionMethod::Species)).value(),
                true,
                false,
            );
        }
        let static_names = match self.0 {
            Native::Proxy(ProxyBuiltin::Constructor) => &["revocable"][..],
            Native::Iterator(IteratorBuiltin::Constructor) => {
                &["concat", "from", "zip", "zipKeyed"][..]
            }
            Native::String => &["fromCharCode", "fromCodePoint", "raw"][..],
            Native::Array(ArrayBuiltin::Constructor) => &["isArray", "from", "fromAsync", "of"][..],
            Native::Typed(TypedBuiltin::Constructor(None)) => &["from", "of"][..],
            Native::Typed(TypedBuiltin::Constructor(Some(BufferElement::Uint8))) => {
                &["fromBase64", "fromHex"][..]
            }
            Native::Buffer(BufferBuiltin::Constructor(BufferKind::Ordinary)) => &["isView"][..],
            Native::Date(DateBuiltin::Constructor) => &["now", "parse", "UTC"][..],
            Native::PlainDate(PlainDateBuiltin::Constructor) => &["from", "compare"][..],
            Native::ZonedDateTime(ZonedDateTimeBuiltin::Constructor) => &["from", "compare"][..],
            Native::PlainMonthDay(PlainMonthDayBuiltin::Constructor) => &["from"][..],
            Native::PlainYearMonth(PlainYearMonthBuiltin::Constructor) => &["from", "compare"][..],
            Native::PlainDateTime(PlainDateTimeBuiltin::Constructor) => &["from", "compare"][..],
            Native::PlainTime(PlainTimeBuiltin::Constructor) => &["from", "compare"][..],
            Native::Instant(InstantBuiltin::Constructor) => &[
                "from",
                "fromEpochMilliseconds",
                "fromEpochNanoseconds",
                "compare",
            ][..],
            Native::Duration(DurationBuiltin::Constructor) => &["from", "compare"][..],
            Native::RegExp(RegExpBuiltin::Constructor) => &["escape"][..],
            Native::Collator(CollatorBuiltin::Constructor)
            | Native::PluralRules(PluralRulesBuiltin::Constructor)
            | Native::ListFormat(ListFormatBuiltin::Constructor)
            | Native::NumberFormat(NumberFormatBuiltin::Constructor)
            | Native::DateTimeFormat(DateTimeFormatBuiltin::Constructor)
            | Native::DurationFormat(DurationFormatBuiltin::Constructor) => {
                &["supportedLocalesOf"][..]
            }
            Native::Object(ObjectBuiltin::Constructor) => ObjectBuiltin::STATIC_NAMES,
            Native::Error(ErrorKind::Error) => &["isError"][..],
            Native::Collection(CollectionBuiltin(
                CollectionKind::Map,
                CollectionMethod::Constructor,
            )) => &["groupBy"][..],
            Native::Number(NumberBuiltin::Constructor) => &[
                "isFinite",
                "isInteger",
                "isNaN",
                "isSafeInteger",
                "parseFloat",
                "parseInt",
                "EPSILON",
                "MAX_SAFE_INTEGER",
                "MIN_SAFE_INTEGER",
                "MAX_VALUE",
                "MIN_VALUE",
                "POSITIVE_INFINITY",
                "NEGATIVE_INFINITY",
                "NaN",
            ][..],
            Native::BigInt => &["asIntN", "asUintN"][..],
            Native::Symbol(SymbolBuiltin::Constructor) => &[
                "for",
                "keyFor",
                "iterator",
                "asyncIterator",
                "toPrimitive",
                "toStringTag",
                "hasInstance",
                "isConcatSpreadable",
                "match",
                "matchAll",
                "replace",
                "search",
                "split",
                "species",
                "unscopables",
                "dispose",
                "asyncDispose",
            ][..],
            Native::Promise => &[
                "resolve",
                "reject",
                "all",
                "allSettled",
                "allKeyed",
                "allSettledKeyed",
                "any",
                "race",
                "withResolvers",
                "try",
            ][..],
            _ => return,
        };
        let receiver = Value::Native(self.clone());
        for &name in static_names {
            let value = Self::property(&receiver, name);
            let value = if matches!(
                &value,
                Value::Native(Self(
                    Native::Array(ArrayBuiltin::From | ArrayBuiltin::FromAsync | ArrayBuiltin::Of)
                        | Native::Typed(TypedBuiltin::From | TypedBuiltin::Of)
                ))
            ) {
                ctx.bind_array_intrinsic(value)
            } else {
                value
            };
            if matches!(value, Value::Number(_) | Value::Symbol(_)) {
                backing.define_frozen(name.into(), value, false);
            } else {
                backing.define(name.into(), value, false);
            }
        }
    }

    pub(in crate::runtime) fn property(receiver: &Value, name: &str) -> Value {
        if let Value::Native(native) = receiver {
            match name {
                "name" => return Value::String(native.name_length().0.into()),
                "length" => return Value::Number(native.name_length().1.into()),
                _ => {}
            }
        }
        match (receiver, name) {
            (Value::Native(Self(Native::Proxy(ProxyBuiltin::Constructor))), "revocable") => {
                Native::Proxy(ProxyBuiltin::Revocable).value()
            }
            (Value::Native(Self(Native::Iterator(IteratorBuiltin::Constructor))), "concat") => {
                Self::iterator_method(IteratorBuiltin::Concat)
            }
            (Value::Native(Self(Native::Iterator(IteratorBuiltin::Constructor))), "from") => {
                Self::iterator_method(IteratorBuiltin::From)
            }
            (Value::Native(Self(Native::Iterator(IteratorBuiltin::Constructor))), "zip") => {
                Self::iterator_method(IteratorBuiltin::Zip)
            }
            (Value::Native(Self(Native::Iterator(IteratorBuiltin::Constructor))), "zipKeyed") => {
                Self::iterator_method(IteratorBuiltin::ZipKeyed)
            }
            (Value::Native(Self(Native::String)), "fromCharCode") => {
                Self::string_builtin(StringBuiltin::FromCharCode)
            }
            (Value::Native(Self(Native::String)), "fromCodePoint") => {
                Self::string_builtin(StringBuiltin::FromCodePoint)
            }
            (Value::Native(Self(Native::String)), "raw") => {
                Self::string_builtin(StringBuiltin::Raw)
            }
            (Value::Native(Self(Native::Error(ErrorKind::Error))), "isError") => {
                Native::ErrorIsError.value()
            }
            (
                Value::Native(Self(Native::Typed(TypedBuiltin::Constructor(Some(element))))),
                "BYTES_PER_ELEMENT",
            ) => Value::Number(element.size() as f64),
            (
                Value::Native(Self(Native::Typed(TypedBuiltin::Constructor(Some(
                    BufferElement::Uint8,
                ))))),
                name @ ("fromBase64" | "fromHex"),
            ) => Self::typed_builtin(if name == "fromBase64" {
                TypedBuiltin::FromBase64
            } else {
                TypedBuiltin::FromHex
            }),
            (Value::Native(Self(Native::Typed(TypedBuiltin::Constructor(None)))), "from") => {
                Self::typed_builtin(TypedBuiltin::From)
            }
            (Value::Native(Self(Native::Typed(TypedBuiltin::Constructor(None)))), "of") => {
                Self::typed_builtin(TypedBuiltin::Of)
            }
            (
                Value::Native(Self(Native::Buffer(BufferBuiltin::Constructor(
                    BufferKind::Ordinary,
                )))),
                "isView",
            ) => Self::buffer_builtin(BufferBuiltin::IsView),
            (Value::Native(Self(Native::Duration(DurationBuiltin::Constructor))), name) => {
                match name {
                    "from" => Self::duration_builtin(DurationBuiltin::From),
                    "compare" => Self::duration_builtin(DurationBuiltin::Compare),
                    _ => Value::Undefined,
                }
            }
            (Value::Native(Self(Native::Instant(InstantBuiltin::Constructor))), name) => match name
            {
                "from" => Self::instant_builtin(InstantBuiltin::From),
                "fromEpochMilliseconds" => {
                    Self::instant_builtin(InstantBuiltin::FromEpochMilliseconds)
                }
                "fromEpochNanoseconds" => {
                    Self::instant_builtin(InstantBuiltin::FromEpochNanoseconds)
                }
                "compare" => Self::instant_builtin(InstantBuiltin::Compare),
                _ => Value::Undefined,
            },
            (
                Value::Native(Self(Native::PlainMonthDay(PlainMonthDayBuiltin::Constructor))),
                "from",
            ) => Self::plain_month_day_builtin(PlainMonthDayBuiltin::From),
            (Value::Native(Self(Native::PlainDate(PlainDateBuiltin::Constructor))), name) => {
                match name {
                    "from" => Self::plain_date_builtin(PlainDateBuiltin::From),
                    "compare" => Self::plain_date_builtin(PlainDateBuiltin::Compare),
                    _ => Value::Undefined,
                }
            }
            (
                Value::Native(Self(Native::PlainYearMonth(PlainYearMonthBuiltin::Constructor))),
                name,
            ) => match name {
                "from" => Self::plain_year_month_builtin(PlainYearMonthBuiltin::From),
                "compare" => Self::plain_year_month_builtin(PlainYearMonthBuiltin::Compare),
                _ => Value::Undefined,
            },
            (
                Value::Native(Self(Native::PlainDateTime(PlainDateTimeBuiltin::Constructor))),
                name,
            ) => match name {
                "from" => Self::plain_date_time_builtin(PlainDateTimeBuiltin::From),
                "compare" => Self::plain_date_time_builtin(PlainDateTimeBuiltin::Compare),
                _ => Value::Undefined,
            },
            (
                Value::Native(Self(Native::ZonedDateTime(ZonedDateTimeBuiltin::Constructor))),
                name,
            ) => match name {
                "from" => Self::zoned_date_time_builtin(ZonedDateTimeBuiltin::From),
                "compare" => Self::zoned_date_time_builtin(ZonedDateTimeBuiltin::Compare),
                _ => Value::Undefined,
            },
            (Value::Native(Self(Native::PlainTime(PlainTimeBuiltin::Constructor))), name) => {
                match name {
                    "from" => Self::plain_time_builtin(PlainTimeBuiltin::From),
                    "compare" => Self::plain_time_builtin(PlainTimeBuiltin::Compare),
                    _ => Value::Undefined,
                }
            }
            (Value::Native(Self(Native::Date(DateBuiltin::Constructor))), "now") => {
                Self::date_builtin(DateBuiltin::Now)
            }
            (Value::Native(Self(Native::Date(DateBuiltin::Constructor))), "parse") => {
                Self::date_builtin(DateBuiltin::Parse)
            }
            (Value::Native(Self(Native::Date(DateBuiltin::Constructor))), "UTC") => {
                Self::date_builtin(DateBuiltin::Utc)
            }
            (
                Value::Native(Self(Native::Collator(CollatorBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::collator_builtin(CollatorBuiltin::SupportedLocalesOf),
            (
                Value::Native(Self(Native::PluralRules(PluralRulesBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::plural_rules_builtin(PluralRulesBuiltin::SupportedLocalesOf),
            (
                Value::Native(Self(Native::ListFormat(ListFormatBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::list_format_builtin(ListFormatBuiltin::SupportedLocalesOf),
            (
                Value::Native(Self(Native::NumberFormat(NumberFormatBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::number_format_builtin(NumberFormatBuiltin::SupportedLocalesOf),
            (
                Value::Native(Self(Native::DateTimeFormat(DateTimeFormatBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::date_time_format_builtin(DateTimeFormatBuiltin::SupportedLocalesOf),
            (
                Value::Native(Self(Native::DurationFormat(DurationFormatBuiltin::Constructor))),
                "supportedLocalesOf",
            ) => Self::duration_format_builtin(DurationFormatBuiltin::SupportedLocalesOf),
            (Value::Native(Self(Native::RegExp(RegExpBuiltin::Constructor))), "escape") => {
                Self::regexp_builtin(RegExpBuiltin::Escape)
            }
            (Value::Native(Self(Native::Array(ArrayBuiltin::Constructor))), "isArray") => {
                Native::Array(ArrayBuiltin::IsArray).value()
            }
            (Value::Native(Self(Native::Array(ArrayBuiltin::Constructor))), "from") => {
                Native::Array(ArrayBuiltin::From).value()
            }
            (Value::Native(Self(Native::Array(ArrayBuiltin::Constructor))), "fromAsync") => {
                Native::Array(ArrayBuiltin::FromAsync).value()
            }
            (Value::Native(Self(Native::Array(ArrayBuiltin::Constructor))), "of") => {
                Native::Array(ArrayBuiltin::Of).value()
            }
            (Value::Native(Self(Native::Object(ObjectBuiltin::Constructor))), name) => {
                ObjectBuiltin::member(name)
                    .map_or(Value::Undefined, |member| Native::Object(member).value())
            }
            (Value::Native(Self(Native::Number(NumberBuiltin::Constructor))), name) => {
                NumberBuiltin::property(name)
            }
            (Value::Native(Self(Native::BigInt)), "asIntN") => Native::BigIntNarrow(true).value(),
            (Value::Native(Self(Native::BigInt)), "asUintN") => Native::BigIntNarrow(false).value(),
            (Value::Native(Self(Native::Symbol(SymbolBuiltin::Constructor))), name) => match name {
                "for" => Native::Symbol(SymbolBuiltin::For).value(),
                "keyFor" => Native::Symbol(SymbolBuiltin::KeyFor).value(),
                "iterator" => Value::Symbol(crate::runtime::Symbol::iterator()),
                "asyncIterator" => Value::Symbol(crate::runtime::Symbol::async_iterator()),
                "toPrimitive" => Value::Symbol(crate::runtime::Symbol::to_primitive()),
                "toStringTag" => Value::Symbol(crate::runtime::Symbol::to_string_tag()),
                "hasInstance" => Value::Symbol(crate::runtime::Symbol::has_instance()),
                "isConcatSpreadable" => {
                    Value::Symbol(crate::runtime::Symbol::is_concat_spreadable())
                }
                "match" => Value::Symbol(crate::runtime::Symbol::regexp_match()),
                "matchAll" => Value::Symbol(crate::runtime::Symbol::regexp_match_all()),
                "replace" => Value::Symbol(crate::runtime::Symbol::regexp_replace()),
                "search" => Value::Symbol(crate::runtime::Symbol::regexp_search()),
                "split" => Value::Symbol(crate::runtime::Symbol::regexp_split()),
                "species" => Value::Symbol(crate::runtime::Symbol::species()),
                "unscopables" => Value::Symbol(crate::runtime::Symbol::unscopables()),
                "dispose" => Value::Symbol(crate::runtime::Symbol::dispose()),
                "asyncDispose" => Value::Symbol(crate::runtime::Symbol::async_dispose()),
                _ => Value::Undefined,
            },
            (Value::Native(Self(Native::Promise)), name) => match name {
                "resolve" => Native::Resolve.value(),
                "withResolvers" => Native::WithResolvers.value(),
                "try" => Native::PromiseTry.value(),
                "reject" => Native::Reject.value(),
                _ => Combinator::from_name(name).map_or(Value::Undefined, |method| {
                    Native::Combinator(method).value()
                }),
            },
            (
                Value::Native(Self(Native::Collection(CollectionBuiltin(
                    CollectionKind::Map,
                    CollectionMethod::Constructor,
                )))),
                "groupBy",
            ) => Native::Collection(CollectionBuiltin(
                CollectionKind::Map,
                CollectionMethod::GroupBy,
            ))
            .value(),
            _ => Value::Undefined,
        }
    }
}
