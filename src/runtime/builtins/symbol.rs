use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
};

use crate::runtime::{Context, Result, Value, primitive::PrimitiveHint};

thread_local! {
    static HAS_INSTANCE: Symbol = Symbol::new(Some("Symbol.hasInstance".into()), false);
    static IS_CONCAT_SPREADABLE: Symbol =
        Symbol::new(Some("Symbol.isConcatSpreadable".into()), false);
    static SPECIES: Symbol = Symbol::new(Some("Symbol.species".into()), false);
    static MATCH: Symbol = Symbol::new(Some("Symbol.match".into()), false);
    static MATCH_ALL: Symbol = Symbol::new(Some("Symbol.matchAll".into()), false);
    static REPLACE: Symbol = Symbol::new(Some("Symbol.replace".into()), false);
    static SEARCH: Symbol = Symbol::new(Some("Symbol.search".into()), false);
    static SPLIT: Symbol = Symbol::new(Some("Symbol.split".into()), false);
    // BabyJS contexts on this thread share their global symbol registry.
    static REGISTRY: RefCell<HashMap<Rc<str>, Symbol>> = RefCell::default();
    static ITERATOR: Symbol = Symbol::new(Some("Symbol.iterator".into()), false);
    static ASYNC_ITERATOR: Symbol = Symbol::new(Some("Symbol.asyncIterator".into()), false);
    static ASYNC_DISPOSE: Symbol = Symbol::new(Some("Symbol.asyncDispose".into()), false);
    static DISPOSE: Symbol = Symbol::new(Some("Symbol.dispose".into()), false);
    static TO_STRING_TAG: Symbol = Symbol::new(Some("Symbol.toStringTag".into()), false);
    static TO_PRIMITIVE: Symbol = Symbol::new(Some("Symbol.toPrimitive".into()), false);
    static UNSCOPABLES: Symbol = Symbol::new(Some("Symbol.unscopables".into()), false);
}

/// An identity-bearing JavaScript Symbol. A description does not determine identity.
#[derive(Clone, Debug)]
pub struct Symbol(Rc<SymbolData>);

#[derive(Debug)]
struct SymbolData {
    description: Option<Rc<str>>,
    registered: bool,
}

#[derive(Clone)]
pub(in crate::runtime) struct WeakSymbol(Weak<SymbolData>);

impl WeakSymbol {
    pub(in crate::runtime) fn identity(&self) -> *const () {
        self.0.as_ptr().cast()
    }

    pub(in crate::runtime) fn upgrade(&self) -> Option<Symbol> {
        self.0.upgrade().map(Symbol)
    }

    pub(in crate::runtime) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }
}

impl PartialEq for WeakSymbol {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WeakSymbol {}

impl Hash for WeakSymbol {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.as_ptr().hash(state);
    }
}

impl Symbol {
    pub(in crate::runtime) fn identity(&self) -> *const () {
        Rc::as_ptr(&self.0).cast()
    }

    pub(in crate::runtime) fn strong_count(&self) -> usize {
        Rc::strong_count(&self.0)
    }

    pub(in crate::runtime) fn has_instance() -> Self {
        HAS_INSTANCE.with(Clone::clone)
    }

    pub(in crate::runtime) fn is_concat_spreadable() -> Self {
        IS_CONCAT_SPREADABLE.with(Clone::clone)
    }

    pub(in crate::runtime) fn species() -> Self {
        SPECIES.with(Clone::clone)
    }

    pub(in crate::runtime) fn regexp_match() -> Self {
        MATCH.with(Clone::clone)
    }

    pub(in crate::runtime) fn regexp_match_all() -> Self {
        MATCH_ALL.with(Clone::clone)
    }

    pub(in crate::runtime) fn regexp_replace() -> Self {
        REPLACE.with(Clone::clone)
    }

    pub(in crate::runtime) fn regexp_search() -> Self {
        SEARCH.with(Clone::clone)
    }

    pub(in crate::runtime) fn regexp_split() -> Self {
        SPLIT.with(Clone::clone)
    }

    pub(in crate::runtime) fn new(description: Option<Rc<str>>, registered: bool) -> Self {
        Self(Rc::new(SymbolData {
            description,
            registered,
        }))
    }

    /// The optional description exposed by `Symbol.prototype.description`.
    pub fn description(&self) -> Option<&str> {
        self.0.description.as_deref()
    }

    fn intern(key: Rc<str>) -> Self {
        REGISTRY.with(|registry| {
            let mut registry = registry.borrow_mut();
            registry
                .entry(key.clone())
                .or_insert_with(|| Self::new(Some(key), true))
                .clone()
        })
    }

    pub(in crate::runtime) fn iterator() -> Self {
        ITERATOR.with(Clone::clone)
    }

    pub(in crate::runtime) fn async_iterator() -> Self {
        ASYNC_ITERATOR.with(Clone::clone)
    }

    pub(in crate::runtime) fn async_dispose() -> Self {
        ASYNC_DISPOSE.with(Clone::clone)
    }

    pub(in crate::runtime) fn dispose() -> Self {
        DISPOSE.with(Clone::clone)
    }

    pub(in crate::runtime) fn to_string_tag() -> Self {
        TO_STRING_TAG.with(Clone::clone)
    }

    pub(in crate::runtime) fn to_primitive() -> Self {
        TO_PRIMITIVE.with(Clone::clone)
    }

    pub(in crate::runtime) fn unscopables() -> Self {
        UNSCOPABLES.with(Clone::clone)
    }

    pub(in crate::runtime) fn downgrade_unregistered(&self) -> Option<WeakSymbol> {
        (!self.0.registered).then(|| WeakSymbol(Rc::downgrade(&self.0)))
    }

    fn registry_key(&self) -> Option<Rc<str>> {
        if self.0.registered {
            self.0.description.clone()
        } else {
            None
        }
    }
}

impl PartialEq for Symbol {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Symbol {}

impl Hash for Symbol {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::ptr::hash(Rc::as_ptr(&self.0), state);
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Symbol({})",
            self.description().unwrap_or_default()
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::runtime) enum PropertyKey {
    String(Rc<str>),
    Utf16(Rc<[u16]>),
    Symbol(Symbol),
}

impl PropertyKey {
    pub(in crate::runtime) fn from_value(value: &Value) -> Self {
        match value {
            Value::String(name) => Self::String(name.clone()),
            Value::Utf16String(name) => String::from_utf16(name).map_or_else(
                |_| Self::Utf16(name.clone()),
                |name| Self::String(name.into()),
            ),
            Value::Symbol(symbol) => Self::Symbol(symbol.clone()),
            value => Self::String(value.to_string().into()),
        }
    }

    pub(in crate::runtime) fn into_value(self) -> Value {
        match self {
            Self::String(name) => Value::String(name),
            Self::Utf16(name) => Value::Utf16String(name),
            Self::Symbol(symbol) => Value::Symbol(symbol),
        }
    }

    pub(in crate::runtime) fn function_name(&self, prefix: &str) -> Value {
        match self {
            Self::String(name) if prefix.is_empty() => Value::String(name.clone()),
            Self::String(name) => Value::String(format!("{prefix}{name}").into()),
            Self::Utf16(name) if prefix.is_empty() => Value::Utf16String(name.clone()),
            Self::Utf16(name) => {
                let mut units: Vec<_> = prefix.encode_utf16().collect();
                units.extend_from_slice(name);
                Value::Utf16String(units.into())
            }
            Self::Symbol(symbol) => Value::String(
                symbol
                    .description()
                    .map_or_else(|| prefix.into(), |name| format!("{prefix}[{name}]").into()),
            ),
        }
    }
}

impl fmt::Display for PropertyKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(name) => name.fmt(formatter),
            Self::Utf16(name) => String::from_utf16_lossy(name).fmt(formatter),
            Self::Symbol(symbol) => symbol.fmt(formatter),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum SymbolBuiltin {
    Constructor,
    For,
    KeyFor,
    Description,
    ToPrimitive,
}

impl SymbolBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("Symbol", 0),
            Self::For => ("for", 1),
            Self::KeyFor => ("keyFor", 1),
            Self::Description => ("get description", 0),
            Self::ToPrimitive => ("[Symbol.toPrimitive]", 1),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        input: Value,
    ) -> Result<Value> {
        match self {
            Self::Constructor => {
                let description = if matches!(input, Value::Undefined) {
                    None
                } else {
                    Some(context.coerce_string(input)?)
                };
                Ok(Value::Symbol(Symbol::new(description, false)))
            }
            Self::For => Ok(Value::Symbol(Symbol::intern(context.coerce_string(input)?))),
            Self::KeyFor => match input {
                Value::Symbol(symbol) => Ok(symbol
                    .registry_key()
                    .map_or(Value::Undefined, Value::String)),
                _ => context.type_error("Symbol.keyFor requires a symbol"),
            },
            Self::Description => Ok(this_symbol(context, receiver)?
                .0
                .description
                .clone()
                .map_or(Value::Undefined, Value::String)),
            Self::ToPrimitive => this_symbol(context, receiver).map(Value::Symbol),
        }
    }
}

fn this_symbol(context: &Context, value: Value) -> Result<Symbol> {
    match value {
        Value::Symbol(symbol) => Ok(symbol),
        Value::Object(object) => {
            if let Some(Value::Symbol(symbol)) = object.boxed_value() {
                return Ok(symbol.clone());
            }
            context.type_error("Symbol method requires a symbol receiver")
        }
        _ => context.type_error("Symbol method requires a symbol receiver"),
    }
}

pub(in crate::runtime) fn to_property_key(context: &mut Context, value: Value) -> Result<PropertyKey> {
    Ok(PropertyKey::from_value(
        &context.to_primitive(value, Some(PrimitiveHint::String))?,
    ))
}
