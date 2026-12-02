mod callback;
mod change_by_copy;
pub(in crate::runtime) mod from_async;
pub(in crate::runtime) mod sort;

pub(in crate::runtime) use callback::ArrayCallback;

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
    fmt,
    rc::Rc,
};

use crate::Vm;

use crate::runtime::object::{Assignment, Property, PropertyDescriptor, PropertyValue};
use crate::runtime::{
    Context, NativeFunction, Object, PropertyKey, Result, Symbol, Value, collector::Edge,
    is_object, object::Prototype, ordinary_object, unsupported, utf16_value,
};

const ARRAY_LENGTH_LIMIT: u64 = u32::MAX as u64;
const JOIN_LENGTH_LIMIT: u32 = 1_000_000;
const JOIN_BYTE_LIMIT: usize = 8 * 1024 * 1024;

/// A mutable JavaScript array. Its length includes holes. Distant holes
/// allocate no indexed storage. All clones refer to the same array.
pub struct Array {
    indexed: RefCell<Indexed>,
    properties: OnceCell<Rc<Object>>,
    prototype: RefCell<Option<Option<Prototype>>>,
    extensible: Cell<bool>,
}

struct Indexed {
    length: u32,
    length_writable: bool,
    descriptors: Option<Box<BTreeMap<u32, Property>>>,
    dense: Vec<Option<Value>>,
    sparse: BTreeMap<u32, Value>,
}

impl Indexed {
    fn get(&self, index: u32) -> Option<&Value> {
        if let Some(slot) = self.dense.get(index as usize) {
            slot.as_ref()
        } else {
            self.sparse.get(&index)
        }
    }

    fn set(&mut self, index: u32, value: Value) {
        let position = index as usize;
        if let Some(slot) = self.dense.get_mut(position) {
            *slot = Some(value);
        } else if position - self.dense.len() <= 1 {
            // A single gap permits a leading hole and common strided writes
            // without allocating storage for distant sparse indexes.
            if position > self.dense.len() {
                self.dense.push(self.sparse.remove(&(index - 1)));
            }
            if !self.sparse.is_empty() {
                self.sparse.remove(&index);
            }
            self.dense.push(Some(value));
        } else {
            self.sparse.insert(index, value);
        }
        self.length = self.length.max(index + 1);
    }

    fn descriptor(&self, index: u32) -> Option<&Property> {
        self.descriptors.as_ref()?.get(&index)
    }

    fn property(&self, index: u32) -> Option<Property> {
        self.descriptor(index).cloned().or_else(|| {
            self.get(index).cloned().map(|value| Property {
                value: PropertyValue::Data(value),
                enumerable: true,
                writable: true,
                configurable: true,
            })
        })
    }

    fn remove_value(&mut self, index: u32) {
        if let Some(slot) = self.dense.get_mut(index as usize) {
            *slot = None;
        } else {
            self.sparse.remove(&index);
        }
    }

    fn store_property(&mut self, index: u32, property: Property) {
        if property.writable
            && property.enumerable
            && property.configurable
            && let PropertyValue::Data(value) = property.value
        {
            if let Some(descriptors) = &mut self.descriptors {
                descriptors.remove(&index);
            }
            self.set(index, value);
        } else {
            self.remove_value(index);
            self.descriptors
                .get_or_insert_with(Box::default)
                .insert(index, property);
            self.length = self.length.max(index + 1);
        }
    }

    fn truncate(&mut self, length: u32) {
        self.dense.truncate(length as usize);
        if self.dense.capacity() > 1024 && self.dense.len() < self.dense.capacity() / 4 {
            self.dense.shrink_to_fit();
        }
        if !self.sparse.is_empty() {
            self.sparse.split_off(&length);
        }
        if let Some(descriptors) = &mut self.descriptors {
            descriptors.split_off(&length);
        }
    }

    fn keys(&self) -> impl Iterator<Item = u32> + '_ {
        self.dense
            .iter()
            .enumerate()
            .filter_map(|(index, value)| value.as_ref().map(|_| index as u32))
            .chain(self.sparse.keys().copied())
    }
}

impl Array {
    pub(in crate::runtime) fn delete_property(&self, key: &crate::runtime::PropertyKey) -> bool {
        if let crate::runtime::PropertyKey::String(name) = key {
            if name.as_ref() == "length" {
                return false;
            }
            if let Some(index) = array_index(name) {
                let mut indexed = self.indexed.borrow_mut();
                if indexed
                    .descriptor(index)
                    .is_some_and(|property| !property.configurable)
                {
                    return false;
                }
                if let Some(descriptors) = &mut indexed.descriptors {
                    descriptors.remove(&index);
                }
                indexed.remove_value(index);
                return true;
            }
        }
        self.properties
            .get()
            .is_none_or(|properties| properties.delete_own_property(key))
    }

    pub(in crate::runtime) fn named_properties(&self) -> &Object {
        self.properties.get_or_init(|| Object::new(None))
    }
    pub(in crate::runtime) fn empty(length: u32) -> Rc<Self> {
        let array = Rc::new(Self {
            indexed: RefCell::new(Indexed {
                length,
                length_writable: true,
                descriptors: None,
                dense: Vec::new(),
                sparse: BTreeMap::new(),
            }),
            properties: OnceCell::new(),
            prototype: RefCell::new(None),
            extensible: Cell::new(true),
        });
        #[cfg(feature = "heap-allocation-counts")]
        crate::memory::record_array();
        array
    }

    /// Create a dense array from host values.
    ///
    /// Panics if the vector contains more elements than a JavaScript array
    /// can hold.
    pub fn from_values(values: Vec<Value>) -> Rc<Self> {
        Self::from_slots(values.into_iter().map(Some))
    }

    pub(in crate::runtime) fn from_slots(slots: impl ExactSizeIterator<Item = Option<Value>>) -> Rc<Self> {
        let length = u32::try_from(slots.len()).expect("JavaScript array length overflow");
        let array = Rc::new(Self {
            indexed: RefCell::new(Indexed {
                length,
                length_writable: true,
                descriptors: None,
                dense: slots.collect(),
                sparse: BTreeMap::new(),
            }),
            properties: OnceCell::new(),
            prototype: RefCell::new(None),
            extensible: Cell::new(true),
        });
        #[cfg(feature = "heap-allocation-counts")]
        crate::memory::record_array();
        array
    }

    /// The JavaScript length, including holes.
    pub fn len(&self) -> u32 {
        self.indexed.borrow().length
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Return an indexed value. A hole returns `None`, while a slot explicitly
    /// set to `undefined` returns `Some(Value::Undefined)`.
    pub fn get(&self, index: u32) -> Option<Value> {
        let indexed = self.indexed.borrow();
        indexed.get(index).cloned().or_else(|| {
            indexed
                .descriptor(index)
                .map(|property| property.value.inspect())
        })
    }

    pub(in crate::runtime) fn regular_index(&self, index: u32) -> Option<Value> {
        self.indexed.borrow().get(index).cloned()
    }

    pub(in crate::runtime) fn set_index(&self, index: u32, value: Value) {
        debug_assert!(index < u32::MAX);
        self.indexed.borrow_mut().set(index, value);
    }

    pub(in crate::runtime) fn prototype(&self) -> Option<Prototype> {
        self.prototype.borrow().as_ref().cloned().flatten()
    }

    pub(in crate::runtime) fn has_initialized_prototype(&self) -> bool {
        self.prototype.borrow().is_some()
    }

    pub(in crate::runtime) fn initialize_prototype(&self, prototype: Prototype) {
        debug_assert!(self.prototype.borrow().is_none());
        *self.prototype.borrow_mut() = Some(Some(prototype));
    }

    pub(in crate::runtime) fn set_prototype(&self, prototype: Option<Prototype>) -> bool {
        if !self.is_extensible() {
            return match (self.prototype(), &prototype) {
                (None, None) => true,
                (Some(current), Some(proposed)) => current.same(proposed),
                _ => false,
            };
        }
        if std::iter::successors(prototype.clone(), Prototype::prototype)
            .any(|parent| matches!(parent, Prototype::Array(array) if std::ptr::eq(self, array.as_ref())))
        {
            return false;
        }
        *self.prototype.borrow_mut() = Some(prototype);
        true
    }

    pub(in crate::runtime) fn is_extensible(&self) -> bool {
        self.extensible.get()
    }

    pub(in crate::runtime) fn prevent_extensions(&self) {
        self.extensible.set(false);
    }

    pub(in crate::runtime) fn own_symbol_property(&self, symbol: &crate::runtime::builtins::symbol::Symbol) -> Option<Property> {
        self.properties.get()?.own_symbol_property(symbol)
    }

    pub(in crate::runtime) fn own_named_property(&self, key: &PropertyKey) -> Option<Property> {
        self.properties.get()?.own_property_key(key)
    }

    pub(in crate::runtime) fn own_symbol_keys(&self, enumerable: bool) -> Vec<Value> {
        self.properties.get().map_or_else(Vec::new, |properties| {
            properties.own_symbol_keys(enumerable)
        })
    }

    pub(in crate::runtime) fn symbol_property(&self, symbol: &crate::runtime::builtins::symbol::Symbol) -> Option<Property> {
        self.own_symbol_property(symbol)
            .or_else(|| self.prototype()?.symbol_property(symbol))
    }

    pub(in crate::runtime) fn property(&self, name: &str) -> Option<Property> {
        self.own_property(name)
            .or_else(|| self.prototype()?.property(name))
    }

    /// Inspect a property through the prototype chain without executing code.
    pub fn get_property(&self, name: &str) -> Option<Value> {
        self.property(name)
            .map(|property| property.value.inspect())
            .or_else(|| {
                (!self.has_initialized_prototype())
                    .then(|| NativeFunction::array_member(name))
                    .flatten()
            })
    }

    pub(in crate::runtime) fn apply_descriptor(
        &self,
        context: &mut Context,
        key: PropertyKey,
        mut descriptor: PropertyDescriptor,
    ) -> Result<bool> {
        match key {
            PropertyKey::Symbol(symbol) => Ok(self.named_properties().apply_symbol_descriptor(
                symbol,
                descriptor,
                self.is_extensible(),
            )),
            PropertyKey::Utf16(name) => Ok(self.named_properties().apply_utf16_descriptor(
                name,
                descriptor,
                self.is_extensible(),
            )),
            PropertyKey::String(name) if &*name == "length" => {
                if let Some(value) = descriptor.value.take() {
                    let length = crate::runtime::to_uint32(context.coerce_number(value.clone())?);
                    let number = context.coerce_number(value)?;
                    if f64::from(length) != number {
                        return context.range_error("invalid array length");
                    }
                    descriptor.value = Some(Value::Number(number.max(0.0)));
                }
                let existing = self
                    .own_property("length")
                    .expect("array length descriptor");
                let Some(property) = Object::updated_property(Some(&existing), descriptor, true)
                else {
                    return Ok(false);
                };
                let Value::Number(length) = property.value.inspect() else {
                    unreachable!("the array length is numeric");
                };
                let length = length as u32;
                let mut indexed = self.indexed.borrow_mut();
                let blocked = indexed.descriptors.as_ref().and_then(|descriptors| {
                    descriptors
                        .range(length..)
                        .rev()
                        .find_map(|(index, property)| (!property.configurable).then_some(index + 1))
                });
                if length < indexed.length {
                    indexed.truncate(blocked.unwrap_or(length));
                }
                indexed.length = blocked.unwrap_or(length);
                indexed.length_writable = property.writable;
                Ok(blocked.is_none())
            }
            PropertyKey::String(name) => {
                let Some(index) = array_index(&name) else {
                    return Ok(self.named_properties().apply_string_descriptor(
                        name,
                        descriptor,
                        self.is_extensible(),
                    ));
                };
                let mut indexed = self.indexed.borrow_mut();
                if index >= indexed.length && !indexed.length_writable {
                    return Ok(false);
                }
                let current = indexed.property(index);
                let Some(property) =
                    Object::updated_property(current.as_ref(), descriptor, self.is_extensible())
                else {
                    return Ok(false);
                };
                indexed.store_property(index, property);
                Ok(true)
            }
        }
    }

    pub(in crate::runtime) fn set_property(
        &self,
        context: &mut Context,
        name: Rc<str>,
        value: Value,
    ) -> Result<()> {
        if !self.set_own_data(context, name, value)? {
            return context.type_error("cannot write an array property");
        }
        Ok(())
    }

    pub(in crate::runtime) fn assign_property(
        self: &Rc<Self>,
        context: &mut Context,
        name: Rc<str>,
        value: Value,
    ) -> Result<bool> {
        if self.own_property(&name).is_none()
            && let Some(success) = self
                .prototype()
                .and_then(|parent| parent.inherited_numeric_assignment(&name))
        {
            return Ok(success);
        }
        if let Some(property) = self.property(&name)
            && !property.writable
        {
            if let PropertyValue::Accessor { set: Some(set), .. } = property.value {
                Vm::call(context, &set, Value::Array(self.clone()), vec![value])?;
                return Ok(true);
            }
            return Ok(false);
        }
        self.set_own_data(context, name, value)
    }

    pub(in crate::runtime) fn set_own_data(
        &self,
        context: &mut Context,
        name: Rc<str>,
        value: Value,
    ) -> Result<bool> {
        let property = self.own_property(&name);
        if property.as_ref().is_some_and(|property| !property.writable) {
            return Ok(false);
        }
        let mut descriptor = PropertyDescriptor {
            value: Some(value),
            ..Default::default()
        };
        if property.is_none() {
            descriptor.writable = Some(true);
            descriptor.enumerable = Some(true);
            descriptor.configurable = Some(true);
        }
        self.apply_descriptor(context, PropertyKey::String(name), descriptor)
    }

    pub(in crate::runtime) fn visit_edges(&self, internal: bool, mut visitor: impl FnMut(Edge<'_>)) {
        {
            let indexed = self.indexed.borrow();
            for value in indexed
                .dense
                .iter()
                .flatten()
                .chain(indexed.sparse.values())
            {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            }
            if let Some(descriptors) = &indexed.descriptors {
                for property in descriptors.values() {
                    property.visit_heap_edges(internal, &mut visitor);
                }
            }
        }
        if let Some(edge) = self
            .prototype
            .borrow()
            .as_ref()
            .and_then(Option::as_ref)
            .and_then(Prototype::trace_edge)
        {
            visitor(edge);
        }
        if let Some(properties) = self.properties.get() {
            properties.visit_edges(internal, visitor);
        }
    }

    pub(in crate::runtime) fn clear_properties(&self) {
        {
            let mut indexed = self.indexed.borrow_mut();
            indexed.dense.clear();
            indexed.sparse.clear();
            indexed.descriptors = None;
        }
        if let Some(properties) = self.properties.get() {
            properties.clear_properties();
        }
    }

    pub(in crate::runtime) fn enumerable_keys(&self) -> Vec<Value> {
        let mut keys = self.own_keys(true);
        if let Some(prototype) = self.prototype() {
            let mut seen: std::collections::HashSet<_> = self
                .own_keys(false)
                .into_iter()
                .map(|key| PropertyKey::from_value(&key))
                .collect();
            for parent in std::iter::successors(Some(prototype), Prototype::prototype) {
                for key in parent.own_keys(false) {
                    let name = PropertyKey::from_value(&key);
                    if seen.insert(name.clone())
                        && parent
                            .own_property_key(&name)
                            .is_some_and(|property| property.enumerable)
                    {
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }

    pub(in crate::runtime) fn own_keys(&self, enumerable: bool) -> Vec<Value> {
        let indexed = self.indexed.borrow();
        let mut indices: Vec<_> = indexed.keys().collect();
        if let Some(descriptors) = &indexed.descriptors {
            indices.extend(descriptors.iter().filter_map(|(&index, descriptor)| {
                (!enumerable || descriptor.enumerable).then_some(index)
            }));
            indices.sort_unstable();
        }
        let mut keys: Vec<_> = indices
            .into_iter()
            .map(|index| Value::String(index.to_string().into()))
            .collect();
        drop(indexed);
        if !enumerable {
            keys.push(Value::String("length".into()));
        }
        if let Some(properties) = self.properties.get() {
            keys.extend(properties.own_keys(enumerable));
        }
        keys
    }

    pub(in crate::runtime) fn own_property(&self, name: &str) -> Option<Property> {
        if name == "length" {
            let indexed = self.indexed.borrow();
            return Some(Property {
                value: PropertyValue::Data(Value::Number(f64::from(indexed.length))),
                enumerable: false,
                writable: indexed.length_writable,
                configurable: false,
            });
        }
        if let Some(index) = array_index(name) {
            return self.indexed.borrow().property(index);
        }
        self.properties.get()?.own_property(name)
    }

    fn push_dense(&self, items: &mut Vec<Value>) -> Option<Value> {
        let length = u64::from(self.len()).checked_add(items.len() as u64)?;
        if length > ARRAY_LENGTH_LIMIT
            || !self.is_extensible()
            || !self.indexed.borrow().length_writable
            || std::iter::successors(self.prototype(), Prototype::prototype).any(|parent| {
                match parent {
                    Prototype::Array(array) => array.len() != 0,
                    Prototype::Object(object) => object.may_intercept_array_index(),
                    _ => true,
                }
            })
        {
            return None;
        }
        let mut indexed = self.indexed.borrow_mut();
        for value in items.drain(..) {
            let index = indexed.length;
            indexed.set(index, value);
        }
        Some(Value::Number(length as f64))
    }

    fn pop(&self, context: &mut Context, receiver: &Value) -> Result<Value> {
        let length = self.len();
        if length == 0 {
            self.set_property(context, "length".into(), Value::Number(0.0))?;
            return Ok(Value::Undefined);
        }
        let index = length - 1;
        let name: Rc<str> = index.to_string().into();
        let value = context.get(receiver, &name)?;
        if !self.delete_property(&PropertyKey::String(name)) {
            return context.type_error("cannot delete an array element");
        }
        self.set_property(context, "length".into(), Value::Number(f64::from(index)))?;
        Ok(value)
    }

    fn join(&self, separator: &str) -> JoinResult<String> {
        let mut output = String::new();
        self.append_join(separator, &mut Vec::new(), &mut output)?;
        Ok(output)
    }

    fn append_join(
        &self,
        separator: &str,
        stack: &mut Vec<*const Array>,
        output: &mut String,
    ) -> JoinResult<()> {
        let identity = std::ptr::from_ref(self);
        if stack.contains(&identity) {
            return Ok(());
        }
        let indexed = self.indexed.borrow();
        if indexed.length > JOIN_LENGTH_LIMIT || stack.len() >= 128 {
            return Err(JoinError::Limit);
        }
        stack.push(identity);
        if indexed.descriptors.is_some() {
            for index in 0..indexed.length {
                if index != 0 {
                    append(output, separator)?;
                }
                if let Some(value) =
                    indexed
                        .get(index)
                        .or_else(|| match &indexed.descriptor(index)?.value {
                            PropertyValue::Data(value) => Some(value),
                            _ => None,
                        })
                {
                    append_join_value(value, stack, output)?;
                }
            }
            stack.pop();
            return Ok(());
        }
        for (index, value) in indexed.dense.iter().enumerate() {
            if index != 0 {
                append(output, separator)?;
            }
            if let Some(value) = value {
                append_join_value(value, stack, output)?;
            }
        }
        if indexed.dense.len() != indexed.length as usize {
            append_sparse_tail(&indexed, separator, stack, output)?;
        }
        stack.pop();
        Ok(())
    }
}

enum JoinError {
    Symbol,
    Limit,
}

type JoinResult<T> = std::result::Result<T, JoinError>;

#[inline(never)]
fn append_sparse_tail(
    indexed: &Indexed,
    separator: &str,
    stack: &mut Vec<*const Array>,
    output: &mut String,
) -> JoinResult<()> {
    let mut previous = indexed.dense.len().saturating_sub(1) as u32;
    for (&index, value) in &indexed.sparse {
        append_separators(output, separator, index - previous)?;
        previous = index;
        append_join_value(value, stack, output)?;
    }
    append_separators(output, separator, indexed.length - 1 - previous)
}

#[inline(always)]
fn append_join_value(
    value: &Value,
    stack: &mut Vec<*const Array>,
    output: &mut String,
) -> JoinResult<()> {
    match value {
        Value::Array(array) => array.append_join(",", stack, output),
        Value::String(value) => append(output, value),
        Value::Undefined | Value::Null => Ok(()),
        Value::Symbol(_) => Err(JoinError::Symbol),
        value => {
            if fmt::write(&mut JoinOutput(output), format_args!("{value}")).is_err() {
                return Err(JoinError::Limit);
            }
            Ok(())
        }
    }
}

struct JoinOutput<'a>(&'a mut String);

impl fmt::Write for JoinOutput<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > JOIN_BYTE_LIMIT - self.0.len() {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

impl fmt::Debug for Array {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let indexed = self.indexed.borrow();
        f.debug_struct("Array")
            .field("length", &indexed.length)
            .field("indexed_values", &indexed.keys().count())
            .finish_non_exhaustive()
    }
}

impl fmt::Display for Array {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.join(",") {
            Ok(text) => f.write_str(&text),
            Err(_) => write!(f, "[Array({})]", self.len()),
        }
    }
}

fn append(output: &mut String, text: &str) -> JoinResult<()> {
    if text.len() > JOIN_BYTE_LIMIT - output.len() {
        return Err(JoinError::Limit);
    }
    output.push_str(text);
    Ok(())
}

fn append_separators(output: &mut String, separator: &str, count: u32) -> JoinResult<()> {
    match count {
        0 => return Ok(()),
        1 => return append(output, separator),
        _ if separator.is_empty() => return Ok(()),
        _ => {}
    }
    let Some(bytes) = separator
        .len()
        .checked_mul(count as usize)
        .filter(|&bytes| bytes <= JOIN_BYTE_LIMIT - output.len())
    else {
        return Err(JoinError::Limit);
    };
    let start = output.len();
    output.reserve(bytes);
    output.push_str(separator);
    let mut written = separator.len();
    while written < bytes {
        let copy = written.min(bytes - written);
        output.extend_from_within(start..start + copy);
        written += copy;
    }
    Ok(())
}

pub(in crate::runtime) fn array_index(name: &str) -> Option<u32> {
    if !name.as_bytes().first()?.is_ascii_digit() || (name.len() > 1 && name.starts_with('0')) {
        return None;
    }
    name.parse::<u32>().ok().filter(|&index| index < u32::MAX)
}

pub(in crate::runtime) fn numeric_index(value: &Value) -> Option<u32> {
    let Value::Number(number) = *value else {
        return None;
    };
    let index = number as u32;
    (index < u32::MAX && f64::from(index) == number).then_some(index)
}

fn array_length(context: &Context, value: f64) -> Result<u32> {
    if (0.0..=f64::from(u32::MAX)).contains(&value) && value.fract() == 0.0 {
        Ok(value as u32)
    } else {
        context.range_error("invalid array length")
    }
}

pub(in crate::runtime) fn construct(context: &Context, args: Vec<Value>) -> Result<Rc<Array>> {
    let array = match args.as_slice() {
        [Value::Number(length)] => Array::empty(array_length(context, *length)?),
        _ => Array::from_values(args),
    };
    Ok(array)
}

const MAX_ARRAY_LIKE_LENGTH: f64 = 9_007_199_254_740_991.0;

pub(in crate::runtime) fn array_like(context: &mut Context, value: Value) -> Result<(Value, u64)> {
    let object = if is_object(&value) {
        value
    } else {
        context.box_primitive(value)?
    };
    let length = context.get(&object, "length")?;
    let length = context
        .coerce_number(length)?
        .max(0.0)
        .min(MAX_ARRAY_LIKE_LENGTH) as u64;
    Ok((object, length))
}

fn at(context: &mut Context, receiver: Value, index: Value) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    let relative = context.coerce_number(index)?.trunc();
    let index = if relative.is_nan() {
        0.0
    } else if relative < 0.0 {
        length as f64 + relative
    } else {
        relative
    };
    if index < 0.0 || index >= length as f64 {
        return Ok(Value::Undefined);
    }
    context.get_index(&receiver, &Value::Number(index))
}

fn fill(context: &mut Context, receiver: Value, args: Vec<Value>) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    let mut args = args.into_iter();
    let value = args.next().unwrap_or(Value::Undefined);
    let start = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
    let end = args.next().unwrap_or(Value::Undefined);
    let end = if matches!(end, Value::Undefined) {
        length
    } else {
        relative_index(context, end, length)?
    };
    for index in start..end {
        context.tick()?;
        set_array_like_property(context, &receiver, index.to_string().into(), value.clone())?;
    }
    Ok(receiver)
}

pub(in crate::runtime) enum JoinMode {
    Separator(Value),
    Locale([Value; 2]),
}

impl JoinMode {
    pub(in crate::runtime) fn locale(args: Vec<Value>) -> Self {
        let mut args = args.into_iter();
        Self::Locale(std::array::from_fn(|_| {
            args.next().unwrap_or(Value::Undefined)
        }))
    }
}

fn runtime_join(context: &mut Context, receiver: Value, mode: JoinMode) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    join_indexed(context, &receiver, length, mode)
}

pub(in crate::runtime) fn join_indexed(
    context: &mut Context,
    receiver: &Value,
    length: u64,
    mode: JoinMode,
) -> Result<Value> {
    let (separator, arguments) = match mode {
        JoinMode::Locale(args) => (Value::String(",".into()), Some(args)),
        JoinMode::Separator(Value::Undefined) => (Value::String(",".into()), None),
        JoinMode::Separator(separator) => (context.coerce_string_value(separator)?, None),
    };
    if length > u64::from(JOIN_LENGTH_LIMIT) {
        return unsupported("array join length or nesting limit");
    }
    let mut units = Vec::new();
    if length > 1 {
        append_string_units(&mut units, separator)?;
    }
    if let Value::Array(array) = receiver {
        if context
            .joining_arrays
            .iter()
            .any(|active| Rc::ptr_eq(active, array))
        {
            return Ok(Value::String("".into()));
        }
        if context.joining_arrays.len() >= 128 {
            return unsupported("array join length or nesting limit");
        }
        context.joining_arrays.push(array.clone());
        let result = join_values(context, receiver, length, &units, arguments.as_ref());
        context.joining_arrays.pop();
        return result;
    }
    join_values(context, receiver, length, &units, arguments.as_ref())
}

fn join_values(
    context: &mut Context,
    receiver: &Value,
    length: u64,
    separator: &[u16],
    locale: Option<&[Value; 2]>,
) -> Result<Value> {
    let separator_units = (length.saturating_sub(1) as usize).saturating_mul(separator.len());
    if separator_units > JOIN_BYTE_LIMIT {
        return unsupported("array join output limit");
    }
    let mut output = Vec::with_capacity(separator_units);
    if matches!(receiver, Value::Array(_)) {
        let mut positions = 0..length;
        let mut previous = 0;
        while let Some((index, element)) = callback::next_element(
            context,
            receiver,
            &mut positions,
            false,
            callback::ElementAccess::Join,
        )? {
            append_join_separators(&mut output, separator, index - previous)?;
            append_runtime_join_value(context, &mut output, element, locale)?;
            previous = index;
        }
        append_join_separators(
            &mut output,
            separator,
            length.saturating_sub(1).saturating_sub(previous),
        )?;
    } else {
        for index in 0..length {
            context.tick()?;
            if index != 0 {
                append_join_separators(&mut output, separator, 1)?;
            }
            let element = context.get_index(receiver, &Value::Number(index as f64))?;
            append_runtime_join_value(context, &mut output, element, locale)?;
        }
    }
    let joined = utf16_value(output.into());
    if matches!(&joined, Value::String(text) if text.len() > JOIN_BYTE_LIMIT) {
        return unsupported("array join output limit");
    }
    Ok(joined)
}

fn append_runtime_join_value(
    context: &mut Context,
    output: &mut Vec<u16>,
    value: Value,
    locale: Option<&[Value; 2]>,
) -> Result<()> {
    if !matches!(value, Value::Undefined | Value::Null) {
        let value = if let Some(arguments) = locale {
            context.call_method(&value, "toLocaleString", arguments.to_vec())?
        } else {
            value
        };
        let text = context.coerce_string_value(value)?;
        append_string_units(output, text)?;
    }
    Ok(())
}

fn append_join_separators(output: &mut Vec<u16>, separator: &[u16], count: u64) -> Result<()> {
    let units = separator.len().saturating_mul(count as usize);
    if units > JOIN_BYTE_LIMIT - output.len() {
        return unsupported("array join output limit");
    }
    if units != 0 {
        let start = output.len();
        output.extend_from_slice(separator);
        let mut written = separator.len();
        while written < units {
            let copy = written.min(units - written);
            output.extend_from_within(start..start + copy);
            written += copy;
        }
    }
    Ok(())
}

fn append_string_units(output: &mut Vec<u16>, text: Value) -> Result<()> {
    let remaining = JOIN_BYTE_LIMIT - output.len();
    match text {
        Value::String(text) => {
            // A UTF-8 string can have fewer UTF-16 code units than bytes.
            if text.len() > remaining && text.encode_utf16().count() > remaining {
                return unsupported("array join output limit");
            }
            output.extend(text.encode_utf16());
        }
        Value::Utf16String(text) => {
            if text.len() > remaining {
                return unsupported("array join output limit");
            }
            output.extend_from_slice(&text);
        }
        _ => unreachable!("ToString returns a string"),
    }
    Ok(())
}

pub(in crate::runtime) fn relative_index(context: &mut Context, index: Value, length: u64) -> Result<u64> {
    let offset = context.coerce_number(index)?.trunc();
    Ok(if offset < 0.0 {
        (length as f64 + offset).max(0.0) as u64
    } else {
        offset.max(0.0).min(length as f64) as u64
    })
}

fn array_species_create(context: &mut Context, source: &Value, length: u64) -> Result<Value> {
    if context.is_array_value(source)? {
        let mut constructor = context.get(source, "constructor")?;
        if let Value::Native(native) = &constructor
            && let Some(binding) = native.realm_builtin_binding()
            && !std::ptr::eq(binding.realm.as_ptr(), Rc::as_ptr(&context.realm_anchor))
            && NativeFunction::is_array_constructor(&Value::Native(binding.callable.clone()))
        {
            constructor = Value::Undefined;
        }
        if is_object(&constructor) {
            constructor = context.get_symbol(&constructor, &Symbol::species())?;
            if matches!(constructor, Value::Null) {
                constructor = Value::Undefined;
            }
        }
        if !matches!(constructor, Value::Undefined) {
            if !crate::runtime::execution::class::is_superclass_constructor(&constructor) {
                return context.type_error("Array species must be a constructor");
            }
            return context.construct_value(
                &constructor,
                None,
                vec![Value::Number(length as f64)],
                0,
            );
        }
    }
    let length = array_length(context, length as f64)?;
    Ok(context.attach_array_prototype(Array::empty(length)))
}

fn define_array_element(
    context: &mut Context,
    target: &Value,
    index: u64,
    value: Value,
) -> Result<()> {
    let name: Rc<str> = index.to_string().into();
    if matches!(&value, Value::Array(_) | Value::Object(_)) {
        context.heap.record_mutation(target);
    }
    let backing = context.property_backing(target);
    if matches!(&value, Value::Array(_) | Value::Object(_))
        && let Some(backing) = &backing
    {
        context
            .heap
            .record_mutation(&Value::Object(backing.clone()));
    }
    let descriptor = PropertyDescriptor {
        value: Some(value),
        writable: Some(true),
        enumerable: Some(true),
        configurable: Some(true),
        ..Default::default()
    };
    let defined = if let Value::Array(array) = target {
        array.apply_descriptor(context, PropertyKey::String(name), descriptor)?
    } else if crate::runtime::builtins::proxy::ProxyState::of(target).is_some() {
        crate::runtime::builtins::reflection::define_property(context, target, PropertyKey::String(name), descriptor)?
    } else {
        let Some(object) = ordinary_object(target).or(backing.as_deref()) else {
            return unsupported("array element definition on this object kind");
        };
        if let Some(view) = object.typed_array_state() {
            view.define_element(context, index as f64, descriptor)?
        } else {
            object.apply_descriptor(name, descriptor)
        }
    };
    if !defined {
        return context.type_error("cannot create an Array result element");
    }
    Ok(())
}

struct FlattenFrame {
    source: Value,
    next: u64,
    length: u64,
    depth: u64,
}

fn flat(context: &mut Context, receiver: Value, args: Vec<Value>, map: bool) -> Result<Value> {
    let (source, length) = array_like(context, receiver)?;
    let mut args = args.into_iter();
    let first = args.next().unwrap_or(Value::Undefined);
    let (depth, mapper) = if map {
        if !first.is_callable() {
            return context.type_error("Array.prototype.flatMap requires a callable mapper");
        }
        (1, Some((first, args.next().unwrap_or(Value::Undefined))))
    } else if matches!(first, Value::Undefined) {
        (1, None)
    } else {
        (context.coerce_number(first)?.max(0.0) as u64, None)
    };
    let result = array_species_create(context, &source, 0)?;
    let mut target_index = 0;
    let mut frames = vec![FlattenFrame {
        source,
        next: 0,
        length,
        depth,
    }];
    while let Some(frame) = frames.last_mut() {
        if frame.next == frame.length {
            frames.pop();
            continue;
        }
        let source_index = frame.next;
        frame.next += 1;
        context.tick()?;
        let name = source_index.to_string();
        if !context.has_string_property(&frame.source, &name)? {
            continue;
        }
        let mut value = context.get(&frame.source, &name)?;
        if frame.depth == 1
            && let Some((mapper, this)) = &mapper
        {
            value = Vm::call(
                context,
                mapper,
                this.clone(),
                vec![
                    value,
                    Value::Number(source_index as f64),
                    frame.source.clone(),
                ],
            )?;
        }
        if frame.depth > 0 && context.is_array_value(&value)? {
            let (source, length) = array_like(context, value)?;
            let depth = frame.depth - 1;
            frames.push(FlattenFrame {
                source,
                next: 0,
                length,
                depth,
            });
        } else {
            if target_index == MAX_ARRAY_LIKE_LENGTH as u64 {
                return context.type_error("flattened Array result exceeds the maximum length");
            }
            define_array_element(context, &result, target_index, value)?;
            target_index += 1;
        }
    }
    Ok(result)
}

fn concat(context: &mut Context, this: Value, args: Vec<Value>) -> Result<Value> {
    let receiver = if is_object(&this) {
        this
    } else {
        context.box_primitive(this)?
    };
    let target = array_species_create(context, &receiver, 0)?;
    let spreadable_symbol = Symbol::is_concat_spreadable();
    let mut next_index = 0;
    for item in std::iter::once(receiver).chain(args) {
        let spreadable = if is_object(&item) {
            match context.get_symbol(&item, &spreadable_symbol)? {
                Value::Undefined => context.is_array_value(&item)?,
                value => Context::truthy(&value),
            }
        } else {
            false
        };
        if spreadable {
            let (item, length) = array_like(context, item)?;
            if length > MAX_ARRAY_LIKE_LENGTH as u64 - next_index {
                return context.type_error("Array concat result exceeds the maximum length");
            }
            for index in 0..length {
                context.tick()?;
                let name = index.to_string();
                if context.has_string_property(&item, &name)? {
                    let value = context.get(&item, &name)?;
                    define_array_element(context, &target, next_index, value)?;
                }
                next_index += 1;
            }
        } else {
            if next_index == MAX_ARRAY_LIKE_LENGTH as u64 {
                return context.type_error("Array concat result exceeds the maximum length");
            }
            define_array_element(context, &target, next_index, item)?;
            next_index += 1;
        }
    }
    set_result_length(context, &target, next_index)?;
    Ok(target)
}

fn set_result_length(context: &mut Context, target: &Value, length: u64) -> Result<()> {
    set_array_like_property(
        context,
        target,
        "length".into(),
        Value::Number(length as f64),
    )
}

fn set_array_like_property(
    context: &mut Context,
    target: &Value,
    name: Rc<str>,
    value: Value,
) -> Result<()> {
    let introduces_edge = matches!(&value, Value::Array(_) | Value::Object(_));
    if introduces_edge {
        context.heap.record_mutation(target);
    }
    if context.has_proxies {
        let key = PropertyKey::String(name.clone());
        if let Some(proxy) = context.proxy_on_property_path(target, &key)? {
            if context.proxy_set(&proxy, target.clone(), key, value)? {
                return Ok(());
            }
            return context.type_error(format!("cannot assign to {name}"));
        }
    }
    if let Value::Array(array) = target {
        if array.assign_property(context, name.clone(), value)? {
            return Ok(());
        }
        return context.type_error(format!("cannot assign to {name}"));
    }
    let backing = context.property_backing(target);
    let Some(object) = ordinary_object(target).or(backing.as_deref()) else {
        return unsupported("array-like assignment on this object kind");
    };
    if introduces_edge && let Some(backing) = &backing {
        context
            .heap
            .record_mutation(&Value::Object(backing.clone()));
    }
    if let Some(view) = object.typed_array_state()
        && let Some(index) = crate::runtime::builtins::typed_array::numeric_index(&name)
    {
        if view.immutable() {
            return context.type_error(format!("cannot assign to {name}"));
        }
        return view.set_element(context, index, value);
    }
    if let Some(success) = object.inherited_numeric_assignment(&name) {
        return if success {
            Ok(())
        } else {
            context.type_error(format!("cannot assign to {name}"))
        };
    }
    match object.assign(&name, value) {
        Assignment::Written => Ok(()),
        Assignment::Setter(set, value) => {
            Vm::call(context, &set, target.clone(), vec![value])?;
            Ok(())
        }
        Assignment::ReadOnly => context.type_error(format!("cannot assign to {name}")),
    }
}

fn delete_array_like_index(context: &mut Context, target: &Value, index: u64) -> Result<()> {
    let key = PropertyKey::String(index.to_string().into());
    if !context.delete_property(target, &key)? {
        return context.type_error(format!("cannot delete {key}"));
    }
    Ok(())
}

fn move_array_like_element(
    context: &mut Context,
    source: &Value,
    from: u64,
    to: u64,
) -> Result<()> {
    context.tick()?;
    let name = from.to_string();
    if context.has_string_property(source, &name)? {
        let value = context.get(source, &name)?;
        set_array_like_property(context, source, to.to_string().into(), value)
    } else {
        delete_array_like_index(context, source, to)
    }
}

fn copy_within(context: &mut Context, receiver: Value, args: Vec<Value>) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    let mut args = args.into_iter();
    let to = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
    let from = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
    let end = match args.next() {
        None | Some(Value::Undefined) => length,
        Some(end) => relative_index(context, end, length)?,
    };
    let count = end.saturating_sub(from).min(length - to);
    if from < to && to < from + count {
        for offset in (0..count).rev() {
            move_array_like_element(context, &receiver, from + offset, to + offset)?;
        }
    } else {
        for offset in 0..count {
            move_array_like_element(context, &receiver, from + offset, to + offset)?;
        }
    }
    Ok(receiver)
}

fn reverse(context: &mut Context, receiver: Value) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    for lower in 0..length / 2 {
        context.tick()?;
        let upper = length - lower - 1;
        let lower_name: Rc<str> = lower.to_string().into();
        let upper_name: Rc<str> = upper.to_string().into();
        let lower_value = if context.has_string_property(&receiver, &lower_name)? {
            Some(context.get(&receiver, &lower_name)?)
        } else {
            None
        };
        let upper_value = if context.has_string_property(&receiver, &upper_name)? {
            Some(context.get(&receiver, &upper_name)?)
        } else {
            None
        };
        match (lower_value, upper_value) {
            (Some(lower_value), Some(upper_value)) => {
                set_array_like_property(context, &receiver, lower_name, upper_value)?;
                set_array_like_property(context, &receiver, upper_name, lower_value)?;
            }
            (None, Some(upper_value)) => {
                set_array_like_property(context, &receiver, lower_name, upper_value)?;
                delete_array_like_index(context, &receiver, upper)?;
            }
            (Some(lower_value), None) => {
                delete_array_like_index(context, &receiver, lower)?;
                set_array_like_property(context, &receiver, upper_name, lower_value)?;
            }
            (None, None) => {}
        }
    }
    Ok(receiver)
}

fn shift(context: &mut Context, receiver: Value) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    if length == 0 {
        set_result_length(context, &receiver, 0)?;
        return Ok(Value::Undefined);
    }
    let first = context.get(&receiver, "0")?;
    for index in 1..length {
        move_array_like_element(context, &receiver, index, index - 1)?;
    }
    delete_array_like_index(context, &receiver, length - 1)?;
    set_result_length(context, &receiver, length - 1)?;
    Ok(first)
}

fn pop(context: &mut Context, receiver: Value) -> Result<Value> {
    if let Value::Array(array) = &receiver {
        return array.pop(context, &receiver);
    }
    let (receiver, length) = array_like(context, receiver)?;
    if length == 0 {
        set_result_length(context, &receiver, 0)?;
        return Ok(Value::Undefined);
    }
    let index = length - 1;
    let value = context.get(&receiver, &index.to_string())?;
    delete_array_like_index(context, &receiver, index)?;
    set_result_length(context, &receiver, index)?;
    Ok(value)
}

fn push(context: &mut Context, receiver: Value, mut items: Vec<Value>) -> Result<Value> {
    if let Value::Array(array) = &receiver {
        context.initialize_array_realm(array);
        if let Some(length) = array.push_dense(&mut items) {
            return Ok(length);
        }
    }
    let (receiver, length) = array_like(context, receiver)?;
    let count = items.len() as u64;
    if count > MAX_ARRAY_LIKE_LENGTH as u64 - length {
        return context.type_error("Array push exceeds the maximum length");
    }
    for (offset, value) in items.into_iter().enumerate() {
        context.tick()?;
        let name = (length + offset as u64).to_string().into();
        set_array_like_property(context, &receiver, name, value)?;
    }
    let length = length + count;
    set_result_length(context, &receiver, length)?;
    Ok(Value::Number(length as f64))
}

fn unshift(context: &mut Context, receiver: Value, items: Vec<Value>) -> Result<Value> {
    let (receiver, length) = array_like(context, receiver)?;
    let count = items.len() as u64;
    if count > MAX_ARRAY_LIKE_LENGTH as u64 - length {
        return context.type_error("Array unshift exceeds the maximum length");
    }
    if count != 0 {
        for index in (0..length).rev() {
            move_array_like_element(context, &receiver, index, index + count)?;
        }
        for (index, value) in items.into_iter().enumerate() {
            context.tick()?;
            set_array_like_property(context, &receiver, index.to_string().into(), value)?;
        }
    }
    let new_length = length + count;
    set_result_length(context, &receiver, new_length)?;
    Ok(Value::Number(new_length as f64))
}

struct SpliceArguments {
    start: u64,
    delete_count: u64,
    final_length: u64,
    items: std::vec::IntoIter<Value>,
}

impl SpliceArguments {
    fn new(context: &mut Context, args: Vec<Value>, length: u64) -> Result<Self> {
        let mut items = args.into_iter();
        let start_arg = items.next();
        let has_start = start_arg.is_some();
        let start = relative_index(context, start_arg.unwrap_or(Value::Undefined), length)?;
        let delete_count = if let Some(count) = items.next() {
            context
                .coerce_number(count)?
                .max(0.0)
                .min((length - start) as f64) as u64
        } else if has_start {
            length - start
        } else {
            0
        };
        let insert_count = items.len() as u64;
        let final_length = length - delete_count + insert_count;
        if final_length > MAX_ARRAY_LIKE_LENGTH as u64 {
            return context.type_error("array result exceeds the maximum array-like length");
        }
        Ok(Self {
            start,
            delete_count,
            final_length,
            items,
        })
    }
}

fn splice(context: &mut Context, source: Value, args: Vec<Value>) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let SpliceArguments {
        start,
        delete_count,
        final_length,
        items,
    } = SpliceArguments::new(context, args, length)?;
    let insert_count = items.len() as u64;
    let removed = array_species_create(context, &source, delete_count)?;
    for index in 0..delete_count {
        context.tick()?;
        let name = (start + index).to_string();
        if context.has_string_property(&source, &name)? {
            let value = context.get(&source, &name)?;
            define_array_element(context, &removed, index, value)?;
        }
    }
    set_result_length(context, &removed, delete_count)?;

    let trailing = start + delete_count..length;
    if insert_count < delete_count {
        let distance = delete_count - insert_count;
        for from in trailing {
            move_array_like_element(context, &source, from, from - distance)?;
        }
        for index in (final_length..length).rev() {
            context.tick()?;
            delete_array_like_index(context, &source, index)?;
        }
    } else if insert_count > delete_count {
        let distance = insert_count - delete_count;
        for from in trailing.rev() {
            move_array_like_element(context, &source, from, from + distance)?;
        }
    }
    for (index, value) in items.enumerate() {
        context.tick()?;
        let name = (start + index as u64).to_string().into();
        set_array_like_property(context, &source, name, value)?;
    }

    set_result_length(context, &source, final_length)?;
    Ok(removed)
}

fn slice(context: &mut Context, source: Value, args: Vec<Value>) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let mut arguments = args.into_iter();
    let first = relative_index(
        context,
        arguments.next().unwrap_or(Value::Undefined),
        length,
    )?;
    let last = match arguments.next() {
        None | Some(Value::Undefined) => length,
        Some(end) => relative_index(context, end, length)?,
    };
    let count = last.saturating_sub(first);
    let result = array_species_create(context, &source, count)?;
    for index in first..last {
        context.tick()?;
        let name = index.to_string();
        if context.has_string_property(&source, &name)? {
            let value = context.get(&source, &name)?;
            define_array_element(context, &result, index - first, value)?;
        }
    }
    set_result_length(context, &result, count)?;
    Ok(result)
}

fn array_from(context: &mut Context, constructor: Value, args: Vec<Value>) -> Result<Value> {
    let mut args = args.into_iter();
    let items = args.next().unwrap_or(Value::Undefined);
    let mapper = args
        .next()
        .filter(|value| !matches!(value, Value::Undefined));
    let this = args.next().unwrap_or(Value::Undefined);
    if mapper.as_ref().is_some_and(|value| !value.is_callable()) {
        return context.type_error("Array.from mapper must be callable");
    }
    let iterator_method = context.get_symbol(&items, &Symbol::iterator())?;
    let mapped_value = |context: &mut Context, value: Value, index: u64| {
        if let Some(mapper) = &mapper {
            Vm::call(
                context,
                mapper,
                this.clone(),
                vec![value, Value::Number(index as f64)],
            )
        } else {
            Ok(value)
        }
    };
    if !Context::nullish(&iterator_method) {
        if !iterator_method.is_callable() {
            return context.type_error("Array.from iterator must be callable");
        }
        let result = create_array_result(context, &constructor, None)?;
        let mut iterator = context.create_iterator_record(&items, iterator_method)?;
        let mut index = 0;
        while let Some(value) = context.next_loop_item(&mut iterator)? {
            context.tick()?;
            let operation = mapped_value(context, value, index)
                .and_then(|value| define_array_element(context, &result, index, value));
            if operation.is_err() {
                return context
                    .finish_iteration(&mut iterator, operation)
                    .map(|()| result);
            }
            index += 1;
        }
        set_result_length(context, &result, index)?;
        return Ok(result);
    }

    let (items, length) = array_like(context, items)?;
    let result = create_array_result(context, &constructor, Some(length))?;
    for index in 0..length {
        context.tick()?;
        let value = context.get(&items, &index.to_string())?;
        let value = mapped_value(context, value, index)?;
        define_array_element(context, &result, index, value)?;
    }
    set_result_length(context, &result, length)?;
    Ok(result)
}

fn array_of(context: &mut Context, constructor: Value, args: Vec<Value>) -> Result<Value> {
    let length = args.len() as u64;
    let result = create_array_result(context, &constructor, Some(length))?;
    for (index, value) in args.into_iter().enumerate() {
        context.tick()?;
        define_array_element(context, &result, index as u64, value)?;
    }
    set_result_length(context, &result, length)?;
    Ok(result)
}

fn create_array_result(
    context: &mut Context,
    constructor: &Value,
    length: Option<u64>,
) -> Result<Value> {
    if crate::runtime::execution::class::is_superclass_constructor(constructor) {
        let args = length
            .into_iter()
            .map(|length| Value::Number(length as f64))
            .collect();
        context.construct_value(constructor, None, args, 0)
    } else {
        let length = array_length(context, length.unwrap_or(0) as f64)?;
        Ok(context.attach_array_prototype(Array::empty(length)))
    }
}

fn search_array(
    context: &mut Context,
    source: Value,
    args: Vec<Value>,
    method: ArrayBuiltin,
) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let method = match method {
        ArrayBuiltin::Includes => SearchMethod::Includes,
        ArrayBuiltin::IndexOf => SearchMethod::IndexOf,
        ArrayBuiltin::LastIndexOf => SearchMethod::LastIndexOf,
        _ => unreachable!("only Array search methods dispatch here"),
    };
    let backwards = method == SearchMethod::LastIndexOf;
    let (needle, mut positions) = search_arguments(context, length, args, backwards)?;
    if method != SearchMethod::Includes && matches!(source, Value::Array(_)) {
        while !context.has_proxies {
            let Some((index, value)) = callback::next_element(
                context,
                &source,
                &mut positions,
                backwards,
                callback::ElementAccess::HasThenGet,
            )?
            else {
                return Ok(Value::Number(-1.0));
            };
            if Context::strict_eq(&needle, &value) {
                return Ok(Value::Number(index as f64));
            }
        }
    }
    search_positions(
        context,
        needle,
        positions,
        method,
        |context, index, includes| {
            let name = index.to_string();
            if includes || context.has_string_property(&source, &name)? {
                context.get(&source, &name).map(Some)
            } else {
                Ok(None)
            }
        },
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::runtime) enum SearchMethod {
    Includes,
    IndexOf,
    LastIndexOf,
}

impl SearchMethod {
    pub(in crate::runtime) const METHODS: [Self; 3] = [Self::Includes, Self::IndexOf, Self::LastIndexOf];

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Includes => "includes",
            Self::IndexOf => "indexOf",
            Self::LastIndexOf => "lastIndexOf",
        }
    }
}

pub(in crate::runtime) fn search_indexed(
    context: &mut Context,
    length: u64,
    args: Vec<Value>,
    method: SearchMethod,
    read: impl FnMut(&mut Context, u64, bool) -> Result<Option<Value>>,
) -> Result<Value> {
    let (needle, positions) =
        search_arguments(context, length, args, method == SearchMethod::LastIndexOf)?;
    search_positions(context, needle, positions, method, read)
}

fn search_arguments(
    context: &mut Context,
    length: u64,
    args: Vec<Value>,
    backwards: bool,
) -> Result<(Value, std::ops::Range<u64>)> {
    let length = length as i64;
    let mut args = args.into_iter();
    let needle = args.next().unwrap_or(Value::Undefined);
    if length == 0 {
        return Ok((needle, 0..0));
    }
    let offset = if let Some(value) = args.next() {
        let number = context.coerce_number(value)?;
        number.trunc() as i64
    } else if backwards {
        length - 1
    } else {
        0
    };
    let relative = if offset < 0 { length + offset } else { offset };
    let indices = if backwards {
        0..(relative.min(length - 1) + 1).max(0) as u64
    } else {
        relative.clamp(0, length) as u64..length as u64
    };
    Ok((needle, indices))
}

fn search_positions(
    context: &mut Context,
    search: Value,
    mut indices: std::ops::Range<u64>,
    method: SearchMethod,
    mut read: impl FnMut(&mut Context, u64, bool) -> Result<Option<Value>>,
) -> Result<Value> {
    let includes = method == SearchMethod::Includes;
    let backwards = method == SearchMethod::LastIndexOf;
    while let Some(index) = if backwards {
        indices.next_back()
    } else {
        indices.next()
    } {
        context.tick()?;
        let item = read(context, index, includes)?;
        let candidate = if includes {
            Some(item.unwrap_or(Value::Undefined))
        } else {
            item
        };
        if let Some(value) = candidate {
            let found = if includes {
                Context::same_value_zero(&search, &value)
            } else {
                Context::strict_eq(&search, &value)
            };
            if found {
                return Ok(if includes {
                    Value::Bool(true)
                } else {
                    Value::Number(index as f64)
                });
            }
        }
    }
    Ok(if includes {
        Value::Bool(false)
    } else {
        Value::Number(-1.0)
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(in crate::runtime) enum ArrayBuiltin {
    Constructor,
    Callback(ArrayCallback),
    IsArray,
    From,
    FromAsync,
    Of,
    Push,
    Pop,
    Join,
    At,
    Fill,
    Flat,
    FlatMap,
    Concat,
    CopyWithin,
    Slice,
    Splice,
    Reverse,
    Shift,
    Unshift,
    Sort,
    ToSorted,
    ToReversed,
    ToSpliced,
    With,
    Includes,
    IndexOf,
    LastIndexOf,
    Species,
    ToLocaleString,
    ToString,
}

impl ArrayBuiltin {
    pub(in crate::runtime) fn callback_methods() -> impl Iterator<Item = ArrayCallback> {
        ArrayCallback::METHODS.into_iter()
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Callback(method) => method.call(context, this, args),
            Self::Constructor => unreachable!("Array constructor dispatches in its realm"),
            Self::IsArray => context
                .is_array_value(args.first().unwrap_or(&Value::Undefined))
                .map(Value::Bool),
            Self::From => array_from(context, this, args),
            Self::FromAsync => from_async::start(context, this, args),
            Self::Of => array_of(context, this, args),
            Self::Join => runtime_join(
                context,
                this,
                JoinMode::Separator(args.into_iter().next().unwrap_or(Value::Undefined)),
            ),
            Self::ToLocaleString => runtime_join(context, this, JoinMode::locale(args)),
            Self::At => at(
                context,
                this,
                args.into_iter().next().unwrap_or(Value::Undefined),
            ),
            Self::Fill => fill(context, this, args),
            Self::Flat | Self::FlatMap => flat(context, this, args, self == Self::FlatMap),
            Self::Concat => concat(context, this, args),
            Self::CopyWithin => copy_within(context, this, args),
            Self::Slice => slice(context, this, args),
            Self::Splice => splice(context, this, args),
            Self::Reverse => reverse(context, this),
            Self::Shift => shift(context, this),
            Self::Unshift => unshift(context, this, args),
            Self::Sort | Self::ToSorted => sort::sort(
                context,
                this,
                args.into_iter().next().unwrap_or(Value::Undefined),
                self == Self::ToSorted,
            ),
            Self::ToReversed => change_by_copy::to_reversed(context, this),
            Self::ToSpliced => change_by_copy::to_spliced(context, this, args),
            Self::With => change_by_copy::with(context, this, args),
            Self::Includes | Self::IndexOf | Self::LastIndexOf => {
                search_array(context, this, args, self)
            }
            Self::Species => Ok(this),
            Self::Push => push(context, this, args),
            Self::Pop => pop(context, this),
            Self::ToString => unreachable!("Array toString dispatches through its join method"),
        }
    }
}

pub enum LoopItems {
    Snapshot(std::vec::IntoIter<Value>),
    Protocol {
        iterator: Value,
        next: Value,
        done: bool,
    },
    ArrayKeys {
        array: Rc<Array>,
        keys: std::vec::IntoIter<Value>,
    },
    ObjectKeys {
        object: Rc<Object>,
        keys: std::vec::IntoIter<Value>,
    },
    NamespaceKeys {
        namespace: Rc<Object>,
        keys: std::vec::IntoIter<Value>,
    },
}

impl Iterator for LoopItems {
    type Item = Value;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Snapshot(values) => values.next(),
            Self::NamespaceKeys { keys, .. } => keys.next(),
            Self::ObjectKeys { object, keys } => keys.find(|key| {
                let key = PropertyKey::from_value(key);
                object
                    .own_property_key(&key)
                    .or_else(|| object.prototype()?.property_key(&key))
                    .is_some_and(|property| property.enumerable)
            }),
            Self::ArrayKeys { array, keys } => keys.find(|key| match key {
                Value::String(name) => array.get_property(name).is_some(),
                Value::Utf16String(_) => {
                    let key = PropertyKey::from_value(key);
                    array.own_named_property(&key).is_some()
                        || array
                            .prototype()
                            .is_some_and(|parent| parent.property_key(&key).is_some())
                }
                _ => false,
            }),
            Self::Protocol {
                iterator: Value::Object(iterator),
                next: Value::Native(next),
                done,
            } if !*done => {
                let method = next.iterator_next()?;
                let result = iterator
                    .iterator_state()?
                    .borrow_mut()
                    .next_without_context(method);
                if result.is_none() {
                    *done = true;
                }
                result
            }
            // User code and generic array-like values require a live Context.
            Self::Protocol { .. } => None,
        }
    }
}
