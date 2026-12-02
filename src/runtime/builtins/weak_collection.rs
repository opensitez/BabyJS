use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
};

use crate::runtime::{
    Array, Context, Function, NativeFunction, Object, Promise, Result, Value,
    builtins::collection::{
        CollectionBuiltin, CollectionKind, CollectionMethod, define_tag, initialize_collection,
    },
    builtins::symbol::WeakSymbol,
    native::WeakNative,
    object::Prototype,
};
use crate::Vm;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum WeakCollectionKind {
    Map,
    Set,
}

impl WeakCollectionKind {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Map => "WeakMap",
            Self::Set => "WeakSet",
        }
    }

    pub(in crate::runtime) fn construct(
        self,
        context: &mut Context,
        input: Value,
        prototype: Option<Prototype>,
    ) -> Result<Value> {
        let prototype = prototype
            .unwrap_or_else(|| Prototype::Object(context.weak_collection_prototype(self).clone()));
        let result = Value::Object(Object::weak_collection(
            prototype,
            WeakCollection::new(self),
        ));
        initialize_collection(context, input, result, self == Self::Map)
    }
}

#[derive(Clone)]
pub(in crate::runtime) enum WeakKey {
    Object(Weak<Object>),
    Array(Weak<Array>),
    Function(Weak<Function>),
    Promise(Weak<Promise>),
    Symbol(WeakSymbol),
    Native(WeakNative),
}

impl WeakKey {
    pub(in crate::runtime) fn from_value(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Object(value) => Self::Object(Rc::downgrade(value)),
            Value::Array(value) => Self::Array(Rc::downgrade(value)),
            Value::Function(value) => Self::Function(Rc::downgrade(value)),
            Value::Promise(value) => Self::Promise(Rc::downgrade(value)),
            Value::Symbol(value) => Self::Symbol(value.downgrade_unregistered()?),
            Value::Native(value) => Self::Native(value.downgrade()),
            _ => return None,
        })
    }

    pub(in crate::runtime) fn upgrade(&self) -> Option<Value> {
        match self {
            Self::Object(value) => value.upgrade().map(Value::Object),
            Self::Array(value) => value.upgrade().map(Value::Array),
            Self::Function(value) => value.upgrade().map(Value::Function),
            Self::Promise(value) => value.upgrade().map(Value::Promise),
            Self::Symbol(value) => value.upgrade().map(Value::Symbol),
            Self::Native(value) => value.upgrade().map(Value::Native),
        }
    }

    pub(in crate::runtime) fn alive(&self) -> bool {
        match self {
            Self::Object(value) => value.strong_count() != 0,
            Self::Array(value) => value.strong_count() != 0,
            Self::Function(value) => value.strong_count() != 0,
            Self::Promise(value) => value.strong_count() != 0,
            Self::Symbol(value) => value.alive(),
            Self::Native(value) => value.alive(),
        }
    }
}

impl PartialEq for WeakKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Object(a), Self::Object(b)) => Weak::ptr_eq(a, b),
            (Self::Array(a), Self::Array(b)) => Weak::ptr_eq(a, b),
            (Self::Function(a), Self::Function(b)) => Weak::ptr_eq(a, b),
            (Self::Promise(a), Self::Promise(b)) => Weak::ptr_eq(a, b),
            (Self::Symbol(a), Self::Symbol(b)) => a == b,
            (Self::Native(a), Self::Native(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for WeakKey {}

impl Hash for WeakKey {
    fn hash<H: Hasher>(&self, hash: &mut H) {
        std::mem::discriminant(self).hash(hash);
        match self {
            Self::Object(value) => value.as_ptr().hash(hash),
            Self::Array(value) => value.as_ptr().hash(hash),
            Self::Function(value) => value.as_ptr().hash(hash),
            Self::Promise(value) => value.as_ptr().hash(hash),
            Self::Symbol(value) => value.hash(hash),
            Self::Native(value) => value.hash(hash),
        }
    }
}

enum Entry {
    Key,
    Value(Value),
}

pub(in crate::runtime) struct WeakCollection {
    kind: WeakCollectionKind,
    entries: RefCell<HashMap<WeakKey, Entry>>,
    prune_at: Cell<usize>,
}

impl WeakCollection {
    fn new(kind: WeakCollectionKind) -> Self {
        Self {
            kind,
            entries: RefCell::default(),
            prune_at: Cell::new(32),
        }
    }

    fn get(&self, key: &WeakKey, original_key: &Value) -> Option<Value> {
        match self.entries.borrow().get(key)? {
            Entry::Key => Some(original_key.clone()),
            Entry::Value(value) => Some(value.clone()),
        }
    }

    fn insert(&self, key: WeakKey, original_key: &Value, value: Value) {
        if self.entries.borrow().len() >= self.prune_at.get() {
            self.retain(WeakKey::alive);
        }
        let entry = if Context::strict_eq(original_key, &value) {
            Entry::Key
        } else {
            Entry::Value(value)
        };
        self.entries.borrow_mut().insert(key, entry);
    }

    pub(in crate::runtime) fn visit_entries(&self, mut visitor: impl FnMut(&WeakKey, Option<&Value>)) {
        for (key, entry) in self.entries.borrow().iter() {
            let value = match entry {
                Entry::Key => None,
                Entry::Value(value) => Some(value),
            };
            visitor(key, value);
        }
    }

    pub(in crate::runtime) fn retain(&self, keep: impl FnMut(&WeakKey) -> bool) {
        let mut keep = keep;
        let mut entries = self.entries.borrow_mut();
        entries.retain(|key, _| keep(key));
        self.prune_at.set(entries.len().saturating_mul(2).max(32));
    }

    pub(in crate::runtime) fn clear(&self) {
        self.entries.borrow_mut().clear();
        self.prune_at.set(32);
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) struct WeakCollectionBuiltin(pub(in crate::runtime) WeakCollectionKind, pub(in crate::runtime) CollectionMethod);

impl WeakCollectionBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self.1 {
            CollectionMethod::Constructor => (self.0.name(), 0),
            method => CollectionBuiltin(CollectionKind::Map, method).name_length(),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        use CollectionMethod::*;
        let Self(kind, method) = self;
        if method == Constructor {
            return context.type_error(format!("{} constructor requires new", kind.name()));
        }
        let Value::Object(object) = &receiver else {
            return context.type_error("weak collection method called on an incompatible receiver");
        };
        let Some(collection) = object
            .weak_collection_state()
            .filter(|state| state.kind == kind)
        else {
            return context.type_error("weak collection method called on an incompatible receiver");
        };
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let second = args.next().unwrap_or(Value::Undefined);
        if method == GetOrInsertComputed && !second.is_callable() {
            return context.type_error("WeakMap getOrInsertComputed callback must be callable");
        }
        let Some(key) = WeakKey::from_value(&first) else {
            return match method {
                Has | Delete => Ok(Value::Bool(false)),
                Get => Ok(Value::Undefined),
                _ => context
                    .type_error("weak collection key must be an object or unregistered Symbol"),
            };
        };
        Ok(match method {
            Has => Value::Bool(collection.entries.borrow().contains_key(&key)),
            Delete => Value::Bool(collection.entries.borrow_mut().remove(&key).is_some()),
            Get => collection.get(&key, &first).unwrap_or(Value::Undefined),
            Add | Set => {
                context.heap.record_internal_mutation(&receiver);
                let value = if method == Add { first.clone() } else { second };
                collection.insert(key, &first, value);
                receiver
            }
            GetOrInsert | GetOrInsertComputed => {
                if let Some(existing) = collection.get(&key, &first) {
                    return Ok(existing);
                }
                let value = if method == GetOrInsertComputed {
                    Vm::call(context, &second, Value::Undefined, vec![first.clone()])?
                } else {
                    second
                };
                context.heap.record_internal_mutation(&receiver);
                collection.insert(key, &first, value.clone());
                value
            }
            _ => unreachable!("only weak collection methods are installed"),
        })
    }
}

impl Context {
    pub(in crate::runtime) fn weak_collection_prototype(&self, kind: WeakCollectionKind) -> &Rc<Object> {
        use CollectionMethod::*;
        self.weak_collection_prototypes[kind as usize].get_or_init(|| {
            let prototype = self.ordinary_object();
            let methods: &[_] = match kind {
                WeakCollectionKind::Map => &[Get, Set, GetOrInsert, GetOrInsertComputed],
                WeakCollectionKind::Set => &[Add],
            };
            for method in [Constructor, Delete, Has]
                .into_iter()
                .chain(methods.iter().copied())
            {
                let builtin = WeakCollectionBuiltin(kind, method);
                let name = if method == Constructor {
                    "constructor"
                } else {
                    builtin.name_length().0
                };
                prototype.define(
                    name.into(),
                    NativeFunction::weak_collection_method(builtin),
                    false,
                );
            }
            define_tag(&prototype, kind.name());
            prototype
        })
    }
}
