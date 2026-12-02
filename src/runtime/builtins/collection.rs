mod set_methods;

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    hash::{Hash, Hasher},
    rc::Rc,
};

use crate::runtime::builtins::iterator::iterator_result;
use crate::runtime::object::{PropertyDescriptor, Prototype};
use crate::runtime::{Context, NativeFunction, Object, Result, Symbol, Value, is_object};
use crate::Vm;
use set_methods::SetMethod;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum CollectionKind {
    Map,
    Set,
}

impl CollectionKind {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Map => "Map",
            Self::Set => "Set",
        }
    }

    pub(in crate::runtime) fn construct(
        self,
        context: &mut Context,
        input: Value,
        prototype: Option<Prototype>,
    ) -> Result<Value> {
        let result = context.new_collection(self, prototype);
        initialize_collection(context, input, result, self == Self::Map)
    }
}

pub(in crate::runtime) fn initialize_collection(
    context: &mut Context,
    input: Value,
    result: Value,
    keyed: bool,
) -> Result<Value> {
    if Context::nullish(&input) {
        return Ok(result);
    }
    let adder = context.get(&result, if keyed { "set" } else { "add" })?;
    if !callable(&adder) {
        return context.type_error("collection adder must be callable");
    }
    let mut iterator = context.synchronous_iterator(&input)?;
    while let Some(entry) = context.next_loop_item(&mut iterator)? {
        let completion = (|| {
            context.tick()?;
            let arguments = if keyed {
                if !is_object(&entry) {
                    return context.type_error("Map iterable entries must be objects");
                }
                vec![context.get(&entry, "0")?, context.get(&entry, "1")?]
            } else {
                vec![entry]
            };
            Vm::call(context, &adder, result.clone(), arguments).map(|_| ())
        })();
        if completion.is_err() {
            return context
                .finish_iteration(&mut iterator, completion)
                .map(|()| result);
        }
    }
    Ok(result)
}

#[derive(Clone)]
struct Key(Value);

impl Key {
    fn new(value: Value) -> Self {
        Self(canonical_key(value))
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        Context::same_value_zero(&self.0, &other.0)
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, hash: &mut H) {
        std::mem::discriminant(&self.0).hash(hash);
        match &self.0 {
            Value::Undefined | Value::Null => {}
            Value::Bool(value) => value.hash(hash),
            Value::Number(value) => {
                if value.is_nan() {
                    f64::NAN.to_bits().hash(hash);
                } else if *value == 0.0 {
                    0_u64.hash(hash);
                } else {
                    value.to_bits().hash(hash);
                }
            }
            Value::BigInt(value) => value.hash(hash),
            Value::String(value) => value.hash(hash),
            Value::Utf16String(value) => value.hash(hash),
            Value::Symbol(value) => value.hash(hash),
            Value::Array(value) => Rc::as_ptr(value).hash(hash),
            Value::Object(value) => Rc::as_ptr(value).hash(hash),
            Value::Function(value) => Rc::as_ptr(value).hash(hash),
            Value::Promise(value) => Rc::as_ptr(value).hash(hash),
            Value::Native(value) => value.key().hash(hash),
        }
    }
}

fn canonical_key(value: Value) -> Value {
    match value {
        Value::Number(number) if number == 0.0 => Value::Number(0.0),
        Value::Utf16String(units) => crate::runtime::utf16_value(units),
        value => value,
    }
}

pub(in crate::runtime) struct Collection {
    kind: CollectionKind,
    data: RefCell<Entries>,
}

#[derive(Clone, Default)]
struct Entries {
    indices: HashMap<Key, u64>,
    ordered: BTreeMap<u64, (Value, Value)>,
    next_id: u64,
}

impl Collection {
    fn new(kind: CollectionKind) -> Self {
        Self {
            kind,
            data: RefCell::default(),
        }
    }

    fn size(&self) -> usize {
        self.data.borrow().indices.len()
    }

    fn get(&self, key: &Value) -> Option<Value> {
        let data = self.data.borrow();
        data.indices
            .get(&Key::new(key.clone()))
            .and_then(|id| data.ordered.get(id))
            .map(|(_, value)| value.clone())
    }

    fn has(&self, key: &Value) -> bool {
        self.data
            .borrow()
            .indices
            .contains_key(&Key::new(key.clone()))
    }

    fn insert(&self, key: Value, value: Value) {
        let mut data = self.data.borrow_mut();
        let key = canonical_key(key);
        if let Some(id) = data.indices.get(&Key(key.clone())).copied() {
            data.ordered
                .get_mut(&id)
                .expect("indexed collection entry")
                .1 = value;
        } else {
            let id = data.next_id;
            data.next_id += 1;
            data.indices.insert(Key(key.clone()), id);
            data.ordered.insert(id, (key, value));
        }
    }

    fn delete(&self, key: Value) -> bool {
        let mut data = self.data.borrow_mut();
        let Some(id) = data.indices.remove(&Key::new(key)) else {
            return false;
        };
        data.ordered.remove(&id);
        true
    }

    pub(in crate::runtime) fn clear(&self) {
        let mut data = self.data.borrow_mut();
        data.indices.clear();
        data.ordered.clear();
        // Keep the insertion sequence as live iterators can observe later insertions.
    }

    fn next(&self, cursor: &mut u64) -> Option<(Value, Value)> {
        let data = self.data.borrow();
        let (id, entry) = data.ordered.range(*cursor..).next()?;
        *cursor = id + 1;
        Some(entry.clone())
    }

    pub(in crate::runtime) fn visit_values(&self, mut visit: impl FnMut(&Value)) {
        let data = self.data.borrow();
        for key in data.indices.keys() {
            visit(&key.0);
        }
        for (key, value) in data.ordered.values() {
            visit(key);
            visit(value);
        }
    }
}

pub(in crate::runtime) struct CollectionCursor {
    kind: CollectionKind,
    mode: CollectionMethod,
    pub(in crate::runtime) target: Option<Value>,
    position: u64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum CollectionMethod {
    Constructor,
    Species,
    GroupBy,
    Size,
    Clear,
    Delete,
    Has,
    Get,
    Set,
    Add,
    GetOrInsert,
    GetOrInsertComputed,
    ForEach,
    Keys,
    Values,
    Entries,
    IteratorNext,
    SetOperation(SetMethod),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) struct CollectionBuiltin(pub(in crate::runtime) CollectionKind, pub(in crate::runtime) CollectionMethod);

impl CollectionBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        use CollectionMethod::*;
        match self.1 {
            Constructor => (self.0.name(), 0),
            Species => ("get [Symbol.species]", 0),
            GroupBy => ("groupBy", 2),
            Size => ("get size", 0),
            Clear => ("clear", 0),
            Delete => ("delete", 1),
            Has => ("has", 1),
            Get => ("get", 1),
            Set => ("set", 2),
            Add => ("add", 1),
            GetOrInsert => ("getOrInsert", 2),
            GetOrInsertComputed => ("getOrInsertComputed", 2),
            ForEach => ("forEach", 1),
            Keys => ("keys", 0),
            Values => ("values", 0),
            Entries => ("entries", 0),
            IteratorNext => ("next", 0),
            SetOperation(method) => (method.name(), 1),
        }
    }

    fn value(self) -> Value {
        NativeFunction::collection_method(self)
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        use CollectionMethod::*;
        let Self(kind, method) = self;
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let second = args.next().unwrap_or(Value::Undefined);
        match method {
            Constructor => {
                return context.type_error(format!("{} constructor requires new", kind.name()));
            }
            Species => return Ok(receiver),
            GroupBy => return group_by(context, first, second),
            IteratorNext => return iterator_next(context, kind, receiver),
            _ => {}
        }
        let Value::Object(object) = &receiver else {
            return context.type_error("collection method called on an incompatible receiver");
        };
        let Some(collection) = object.collection_state().filter(|state| state.kind == kind) else {
            return context.type_error("collection method called on an incompatible receiver");
        };
        Ok(match method {
            Size => Value::Number(collection.size() as f64),
            Clear => {
                collection.clear();
                Value::Undefined
            }
            Delete => Value::Bool(collection.delete(first)),
            Has => Value::Bool(collection.has(&first)),
            Get => collection.get(&first).unwrap_or(Value::Undefined),
            Add | Set => {
                let value = if method == Set {
                    second
                } else {
                    Value::Undefined
                };
                insert(context, &receiver, collection, first, value);
                receiver
            }
            GetOrInsert | GetOrInsertComputed => {
                if method == GetOrInsertComputed && !callable(&second) {
                    return context.type_error("Map getOrInsertComputed callback must be callable");
                }
                if let Some(value) = collection.get(&first) {
                    return Ok(value);
                }
                let value = if method == GetOrInsertComputed {
                    Vm::call(
                        context,
                        &second,
                        Value::Undefined,
                        vec![canonical_key(first.clone())],
                    )?
                } else {
                    second
                };
                insert(context, &receiver, collection, first, value.clone());
                value
            }
            ForEach => {
                if !callable(&first) {
                    return context.type_error("collection forEach callback must be callable");
                }
                let mut position = 0;
                while let Some((key, value)) = collection.next(&mut position) {
                    context.tick()?;
                    let value = if kind == CollectionKind::Map {
                        value
                    } else {
                        key.clone()
                    };
                    Vm::call(
                        context,
                        &first,
                        second.clone(),
                        vec![value, key, receiver.clone()],
                    )?;
                }
                Value::Undefined
            }
            Entries | Keys | Values => Value::Object(Object::collection_iterator(
                Prototype::Object(context.collection_iterator_prototype(kind).clone()),
                CollectionCursor {
                    kind,
                    mode: method,
                    target: Some(receiver),
                    position: 0,
                },
            )),
            SetOperation(operation) => return operation.call(context, collection, first),
            Constructor | Species | GroupBy | IteratorNext => unreachable!(),
        })
    }
}

fn callable(value: &Value) -> bool {
    value.is_callable()
}

fn insert(context: &Context, receiver: &Value, collection: &Collection, key: Value, value: Value) {
    if matches!(key, Value::Object(_) | Value::Array(_))
        || matches!(value, Value::Object(_) | Value::Array(_))
    {
        context.heap.record_mutation(receiver);
    }
    collection.insert(key, value);
}

fn iterator_next(context: &Context, kind: CollectionKind, receiver: Value) -> Result<Value> {
    let Value::Object(object) = &receiver else {
        return context.type_error("collection iterator next called on an incompatible receiver");
    };
    let Some(iterator) = object.collection_cursor() else {
        return context.type_error("collection iterator next called on an incompatible receiver");
    };
    let mut cursor = iterator.borrow_mut();
    if cursor.kind != kind {
        return context.type_error("collection iterator next called on an incompatible receiver");
    }
    let target = cursor.target.clone();
    let entry = match target {
        Some(Value::Object(object)) => object
            .collection_state()
            .expect("collection iterator target")
            .next(&mut cursor.position),
        _ => None,
    };
    let Some((key, value)) = entry else {
        cursor.target = None;
        return Ok(iterator_result(context, Value::Undefined, true));
    };
    let value = if kind == CollectionKind::Set {
        key.clone()
    } else {
        value
    };
    let result = match cursor.mode {
        CollectionMethod::Keys => key,
        CollectionMethod::Values => value,
        CollectionMethod::Entries => context.create_array(vec![key, value]),
        _ => unreachable!(),
    };
    Ok(iterator_result(context, result, false))
}

fn group_by(context: &mut Context, input: Value, callback: Value) -> Result<Value> {
    let result = context.new_collection(CollectionKind::Map, None);
    let Value::Object(object) = &result else {
        unreachable!()
    };
    let collection = object.collection_state().unwrap();
    collect_groups(context, input, callback, |context, key, value| {
        if let Some(Value::Array(group)) = collection.get(&key) {
            append_group(context, group, value)
        } else {
            let group = context.create_array(vec![value]);
            insert(context, &result, collection, key, group);
            Ok(())
        }
    })?;
    Ok(result)
}

pub(in crate::runtime) fn group_by_object(
    context: &mut Context,
    input: Value,
    callback: Value,
) -> Result<Value> {
    let result = Object::new(None);
    collect_groups(context, input, callback, |context, key, value| {
        let key = crate::runtime::builtins::symbol::to_property_key(context, key)?;
        if let Some(Value::Array(group)) = result
            .own_property_key(&key)
            .map(|property| property.value.inspect())
        {
            append_group(context, group, value)
        } else {
            let group = context.create_array(vec![value]);
            context.heap.record_mutation(&Value::Object(result.clone()));
            result.define_key(key, group, true);
            Ok(())
        }
    })?;
    Ok(Value::Object(result))
}

fn append_group(context: &mut Context, group: Rc<crate::runtime::Array>, value: Value) -> Result<()> {
    let index = group.len();
    if index == u32::MAX {
        return context.range_error("group exceeds the Array length limit");
    }
    if matches!(&value, Value::Object(_) | Value::Array(_)) {
        context.heap.record_mutation(&Value::Array(group.clone()));
    }
    group.set_index(index, value);
    Ok(())
}

fn collect_groups(
    context: &mut Context,
    input: Value,
    callback: Value,
    mut add: impl FnMut(&mut Context, Value, Value) -> Result<()>,
) -> Result<()> {
    if Context::nullish(&input) {
        return context.type_error("groupBy requires an iterable value");
    }
    if !callable(&callback) {
        return context.type_error("groupBy callback must be callable");
    }
    let mut iterator = context.synchronous_iterator(&input)?;
    for index in 0..(1_u64 << 53) - 1 {
        let Some(value) = context.next_loop_item(&mut iterator)? else {
            return Ok(());
        };
        context.tick()?;
        let added = Vm::call(
            context,
            &callback,
            Value::Undefined,
            vec![value.clone(), Value::Number(index as f64)],
        )
        .and_then(|key| add(context, key, value));
        if added.is_err() {
            return context.finish_iteration(&mut iterator, added);
        }
    }
    let error = context.type_error("groupBy exceeds the maximum iteration count");
    context.finish_iteration(&mut iterator, error)
}

impl Context {
    fn new_collection(&self, kind: CollectionKind, prototype: Option<Prototype>) -> Value {
        let prototype =
            prototype.unwrap_or_else(|| Prototype::Object(self.collection_prototype(kind).clone()));
        Value::Object(Object::collection(prototype, Collection::new(kind)))
    }

    pub(in crate::runtime) fn collection_prototype(&self, kind: CollectionKind) -> &Rc<Object> {
        use CollectionMethod::*;
        self.collection_prototypes[kind as usize].get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [Constructor, Clear, Delete, Has, ForEach, Entries, Values] {
                let name = if method == Constructor {
                    "constructor"
                } else {
                    CollectionBuiltin(kind, method).name_length().0
                };
                prototype.define(name.into(), CollectionBuiltin(kind, method).value(), false);
            }
            prototype.define_accessor(
                "size".into(),
                CollectionBuiltin(kind, Size).value(),
                true,
                false,
            );
            match kind {
                CollectionKind::Map => {
                    for method in [Get, Set, GetOrInsert, GetOrInsertComputed, Keys] {
                        let builtin = CollectionBuiltin(kind, method);
                        prototype.define(builtin.name_length().0.into(), builtin.value(), false);
                    }
                    prototype.define_symbol(
                        Symbol::iterator(),
                        CollectionBuiltin(kind, Entries).value(),
                        false,
                    );
                }
                CollectionKind::Set => {
                    for operation in SetMethod::METHODS {
                        let builtin = CollectionBuiltin(kind, SetOperation(operation));
                        prototype.define(operation.name().into(), builtin.value(), false);
                    }
                    prototype.define("add".into(), CollectionBuiltin(kind, Add).value(), false);
                    let values = CollectionBuiltin(kind, Values).value();
                    prototype.define("keys".into(), values.clone(), false);
                    prototype.define_symbol(Symbol::iterator(), values, false);
                }
            }
            define_tag(&prototype, kind.name());
            prototype
        })
    }

    fn collection_iterator_prototype(&self, kind: CollectionKind) -> &Rc<Object> {
        self.collection_iterator_prototypes[kind as usize].get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            prototype.define(
                "next".into(),
                CollectionBuiltin(kind, CollectionMethod::IteratorNext).value(),
                false,
            );
            define_tag(
                &prototype,
                match kind {
                    CollectionKind::Map => "Map Iterator",
                    CollectionKind::Set => "Set Iterator",
                },
            );
            prototype
        })
    }
}

pub(in crate::runtime) fn define_tag(prototype: &Object, tag: &str) {
    prototype.apply_symbol_descriptor(
        Symbol::to_string_tag(),
        PropertyDescriptor {
            value: Some(Value::String(tag.into())),
            configurable: Some(true),
            ..Default::default()
        },
        true,
    );
}
