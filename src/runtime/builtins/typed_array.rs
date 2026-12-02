mod atomics;
mod base64;
mod byte_ops;
mod callback;
mod factory;
mod fill;
mod hex;
mod sort;

use std::{cell::RefCell, rc::Rc};

use crate::Vm;

pub(in crate::runtime) use atomics::AtomicsBuiltin;

use crate::runtime::{
    Context, NativeFunction, NumberDisplay, Object, Result, Symbol, Value,
    builtins::array::{
        JoinMode, SearchMethod, array_like, join_indexed, relative_index, search_indexed,
    },
    builtins::array_buffer::{ArrayBuffer, to_index},
    builtins::data_view::Element,
    builtins::iterator::IteratorBuiltin,
    execution::class::species_constructor,
    is_object,
    object::{Property, PropertyDescriptor, PropertyValue, Prototype},
};

// Reflection materializes indexed property names. Bound the number of names a
// single view can create independently from the raw ArrayBuffer byte limit.
const MAX_ELEMENTS: u64 = 1_000_000;

pub(in crate::runtime) const CONCRETE_TYPES: [(Element, &str); 12] = {
    use Element::*;
    [
        (Int8, "Int8Array"),
        (Uint8, "Uint8Array"),
        (Uint8Clamped, "Uint8ClampedArray"),
        (Int16, "Int16Array"),
        (Uint16, "Uint16Array"),
        (Int32, "Int32Array"),
        (Uint32, "Uint32Array"),
        (Float16, "Float16Array"),
        (Float32, "Float32Array"),
        (Float64, "Float64Array"),
        (BigInt64, "BigInt64Array"),
        (BigUint64, "BigUint64Array"),
    ]
};

pub(in crate::runtime) struct TypedArray {
    pub(in crate::runtime) buffer: RefCell<Option<Rc<Object>>>,
    byte_offset: u64,
    fixed_length: Option<u64>,
    element: Element,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum TypedBuiltin {
    Constructor(Option<Element>),
    From,
    FromBase64,
    FromHex,
    Of,
    Buffer,
    ByteLength,
    ByteOffset,
    Length,
    Tag,
    Species,
    Keys,
    Entries,
    Values,
    Subarray,
    Set,
    SetFromBase64,
    SetFromHex,
    Slice,
    Fill,
    Join,
    ToBase64,
    ToHex,
    ToLocaleString,
    At,
    CopyWithin,
    Reverse,
    Sort,
    ToSorted,
    ToReversed,
    With,
    Callback(callback::Callback),
    Search(SearchMethod),
}

pub(in crate::runtime) fn element_name(element: Element) -> &'static str {
    CONCRETE_TYPES
        .iter()
        .find(|kind| kind.0 == element)
        .unwrap()
        .1
}

pub(in crate::runtime) fn numeric_index(name: &str) -> Option<f64> {
    if name == "-0" {
        return Some(-0.0);
    }
    let number: f64 = name.parse().ok()?;
    (NumberDisplay(number).to_string() == name).then_some(number)
}

impl TypedBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor(Some(element)) => (element_name(element), 3),
            Self::Constructor(None) => ("TypedArray", 0),
            Self::From => ("from", 1),
            Self::FromBase64 => ("fromBase64", 1),
            Self::FromHex => ("fromHex", 1),
            Self::Of => ("of", 0),
            Self::Buffer => ("get buffer", 0),
            Self::ByteLength => ("get byteLength", 0),
            Self::ByteOffset => ("get byteOffset", 0),
            Self::Length => ("get length", 0),
            Self::Tag => ("get [Symbol.toStringTag]", 0),
            Self::Species => ("get [Symbol.species]", 0),
            Self::Keys => ("keys", 0),
            Self::Entries => ("entries", 0),
            Self::Values => ("values", 0),
            Self::Subarray => ("subarray", 2),
            Self::Set => ("set", 1),
            Self::SetFromBase64 => ("setFromBase64", 1),
            Self::SetFromHex => ("setFromHex", 1),
            Self::Slice => ("slice", 2),
            Self::Fill => ("fill", 1),
            Self::Join => ("join", 1),
            Self::ToBase64 => ("toBase64", 0),
            Self::ToHex => ("toHex", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::At => ("at", 1),
            Self::CopyWithin => ("copyWithin", 2),
            Self::Reverse => ("reverse", 0),
            Self::Sort => ("sort", 1),
            Self::ToSorted => ("toSorted", 1),
            Self::ToReversed => ("toReversed", 0),
            Self::With => ("with", 2),
            Self::Callback(callback) => (callback.name(), 1),
            Self::Search(method) => (method.name(), 1),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Constructor(_) => {
                return context.type_error("typed array constructor requires new");
            }
            Self::From => return factory::from(context, this, args),
            Self::FromBase64 => return base64::from_base64(context, args),
            Self::FromHex => {
                return hex::from_hex(context, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            Self::Of => return factory::of(context, this, args),
            Self::Species => return Ok(this),
            _ => {}
        }
        let view = match &this {
            Value::Object(object) => object.typed_array_state(),
            _ => None,
        };
        if self == Self::Tag {
            return Ok(view.map_or(Value::Undefined, |view| {
                Value::String(element_name(view.element).into())
            }));
        }
        let Some(view) = view else {
            return context.type_error("typed array method called on an incompatible receiver");
        };
        if matches!(self, Self::Keys | Self::Values | Self::Entries) {
            view.valid_length(context)?;
            let method = match self {
                Self::Keys => IteratorBuiltin::ArrayKeys,
                Self::Values => IteratorBuiltin::ArrayValues,
                Self::Entries => IteratorBuiltin::ArrayEntries,
                _ => unreachable!(),
            };
            return Vm::call(
                context,
                &NativeFunction::iterator_method(method),
                this,
                Vec::new(),
            );
        }
        match self {
            Self::SetFromBase64 | Self::SetFromHex | Self::ToBase64 | Self::ToHex
                if view.element != Element::Uint8 =>
            {
                return context.type_error("byte conversion requires a Uint8Array");
            }
            Self::SetFromBase64 => return view.set_from_base64(context, args),
            Self::SetFromHex => {
                return view
                    .set_from_hex(context, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            Self::ToBase64 => {
                return view
                    .to_base64(context, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            Self::ToHex => return view.to_hex(context),
            Self::At => {
                return view.at(context, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            Self::CopyWithin => {
                view.copy_within(context, args)?;
                return Ok(this);
            }
            Self::Reverse => {
                view.reverse(context)?;
                return Ok(this);
            }
            Self::ToReversed => return view.to_reversed(context),
            Self::With => return view.with(context, args),
            Self::Sort | Self::ToSorted => {
                return view.sort(
                    context,
                    &this,
                    args.into_iter().next().unwrap_or(Value::Undefined),
                    self == Self::ToSorted,
                );
            }
            Self::Search(method) => {
                let length = view.valid_length(context)?;
                return search_indexed(context, length, args, method, |_, index, _| {
                    Ok(view.value(index as f64))
                });
            }
            Self::Callback(callback) => return callback.call(context, view, &this, args),
            Self::Subarray => return view.subarray(context, &this, args),
            Self::Set => return view.set(context, args),
            Self::Slice => return view.slice(context, &this, args),
            Self::Fill => {
                view.fill(context, args)?;
                return Ok(this);
            }
            Self::Join | Self::ToLocaleString => {
                let length = view.valid_length(context)?;
                let mode = if self == Self::ToLocaleString {
                    JoinMode::locale(args)
                } else {
                    JoinMode::Separator(args.into_iter().next().unwrap_or(Value::Undefined))
                };
                return join_indexed(context, &this, length, mode);
            }
            _ => {}
        }
        let length = view.length();
        Ok(match self {
            Self::Buffer => Value::Object(view.buffer_object()),
            Self::ByteLength => {
                Value::Number((length.unwrap_or(0) * view.element.size() as u64) as f64)
            }
            Self::ByteOffset => Value::Number(length.map_or(0, |_| view.byte_offset) as f64),
            Self::Length => Value::Number(length.unwrap_or(0) as f64),
            _ => unreachable!(),
        })
    }
}

impl TypedArray {
    fn new(
        buffer: Rc<Object>,
        byte_offset: u64,
        fixed_length: Option<u64>,
        element: Element,
    ) -> Self {
        Self {
            buffer: RefCell::new(Some(buffer)),
            byte_offset,
            fixed_length,
            element,
        }
    }

    fn buffer_object(&self) -> Rc<Object> {
        self.buffer
            .borrow()
            .as_ref()
            .expect("live typed array holds its buffer")
            .clone()
    }

    fn backing(object: &Object) -> &ArrayBuffer {
        object
            .array_buffer_state()
            .expect("typed array holds an ArrayBuffer")
    }

    fn length_with_bytes(&self, byte_length: usize) -> Option<u64> {
        let available =
            (byte_length as u64).checked_sub(self.byte_offset)? / self.element.size() as u64;
        let length = self.fixed_length.unwrap_or(available);
        (length <= available).then_some(length)
    }

    fn length(&self) -> Option<u64> {
        let buffer = self.buffer.borrow();
        self.length_with_bytes(Self::backing(buffer.as_ref()?).attached_byte_length()?)
    }

    pub(in crate::runtime) fn valid_length(&self, context: &Context) -> Result<u64> {
        match self.length() {
            Some(length) => Ok(length),
            None => context.type_error("typed array is detached or out of bounds"),
        }
    }

    pub(in crate::runtime) fn immutable(&self) -> bool {
        Self::backing(&self.buffer_object()).immutable()
    }

    fn require_writable(&self, context: &Context) -> Result<()> {
        Self::backing(&self.buffer_object()).ensure_mutable(context)
    }

    fn valid_writable_length(&self, context: &Context) -> Result<u64> {
        self.require_writable(context)?;
        self.valid_length(context)
    }

    pub(in crate::runtime) fn element_count(&self) -> u64 {
        self.length().unwrap_or(0)
    }

    pub(in crate::runtime) fn allow_prevent_extensions(&self) -> bool {
        let buffer = self.buffer_object();
        let backing = Self::backing(&buffer);
        self.fixed_length.is_some() && (!backing.variable_length() || backing.shared())
    }

    fn byte_index(&self, index: f64, length: u64) -> Option<usize> {
        if index.is_sign_negative() || index.fract() != 0.0 || index >= length as f64 {
            return None;
        }
        Some(self.byte_offset as usize + index as usize * self.element.size())
    }

    pub(in crate::runtime) fn has_index(&self, index: f64) -> bool {
        self.length()
            .and_then(|length| self.byte_index(index, length))
            .is_some()
    }

    fn element_bits(&self, bytes: &[u8], from: usize) -> u64 {
        let mut bits = [0; 8];
        bits[..self.element.size()].copy_from_slice(&bytes[from..from + self.element.size()]);
        u64::from_le_bytes(bits)
    }

    fn read_element(&self, bytes: &[u8], from: usize) -> Value {
        self.element.decode(self.element_bits(bytes, from))
    }

    fn write_element(&self, bytes: &mut [u8], from: usize, bits: u64) {
        let size = self.element.size();
        bytes[from..from + size].copy_from_slice(&bits.to_le_bytes()[..size]);
    }

    fn bits(&self, index: f64) -> Option<u64> {
        let object = self.buffer.borrow();
        let buffer = Self::backing(object.as_ref()?);
        let bytes = buffer.bytes()?;
        let from = self.byte_index(index, self.length_with_bytes(bytes.len())?)?;
        Some(self.element_bits(&bytes, from))
    }

    fn value(&self, index: f64) -> Option<Value> {
        self.bits(index).map(|bits| self.element.decode(bits))
    }

    pub(in crate::runtime) fn property(&self, index: f64) -> Option<Property> {
        let value = self.value(index)?;
        let writable = !self.immutable();
        Some(Property {
            value: PropertyValue::Data(value),
            writable,
            enumerable: true,
            configurable: writable,
        })
    }

    pub(in crate::runtime) fn set_element(
        &self,
        context: &mut Context,
        index: f64,
        value: Value,
    ) -> Result<()> {
        let bits = self.element.encode(context, value)?;
        self.set_bits(index, bits);
        Ok(())
    }

    fn set_bits(&self, index: f64, bits: u64) {
        let buffer = self.buffer_object();
        let buffer = Self::backing(&buffer);
        if let Some(mut bytes) = buffer.bytes_mut()
            && let Some(length) = self.length_with_bytes(bytes.len())
            && let Some(from) = self.byte_index(index, length)
        {
            self.write_element(&mut bytes, from, bits);
        }
    }

    pub(in crate::runtime) fn define_element(
        &self,
        context: &mut Context,
        index: f64,
        descriptor: PropertyDescriptor,
    ) -> Result<bool> {
        if self.immutable() {
            return Ok(self
                .property(index)
                .is_some_and(|current| current.allows_update(&descriptor)));
        }
        if !self.has_index(index)
            || descriptor.configurable == Some(false)
            || descriptor.enumerable == Some(false)
            || descriptor.writable == Some(false)
            || descriptor.is_accessor()
        {
            return Ok(false);
        }
        if let Some(value) = descriptor.value {
            self.set_element(context, index, value)?;
        }
        Ok(true)
    }

    fn subarray(&self, context: &mut Context, receiver: &Value, args: Vec<Value>) -> Result<Value> {
        let mut args = args.into_iter();
        let begin = args.next().unwrap_or(Value::Undefined);
        let end = args.next().unwrap_or(Value::Undefined);
        let source_length = self.element_count();
        let start = relative_index(context, begin, source_length)?;
        let offset = self.byte_offset + start * self.element.size() as u64;
        let mut ctor_args = vec![
            Value::Object(self.buffer_object()),
            Value::Number(offset as f64),
        ];
        if self.fixed_length.is_some() || !matches!(end, Value::Undefined) {
            let end = if matches!(end, Value::Undefined) {
                source_length
            } else {
                relative_index(context, end, source_length)?
            };
            ctor_args.push(Value::Number(end.saturating_sub(start) as f64));
        }
        self.create_species(context, receiver, ctor_args, Access::Read)
    }

    fn create_species(
        &self,
        context: &mut Context,
        receiver: &Value,
        args: Vec<Value>,
        access: Access,
    ) -> Result<Value> {
        let default = NativeFunction::typed_builtin(TypedBuiltin::Constructor(Some(self.element)));
        let ctor = species_constructor(context, receiver, default)?;
        let result = create_from_constructor(context, &ctor, args, access)?;
        let other = require_view(context, &result)?;
        if self.element.bigint() != other.element.bigint() {
            return context.type_error("typed array species cannot mix Number and BigInt");
        }
        Ok(result)
    }

    fn set(&self, context: &mut Context, args: Vec<Value>) -> Result<Value> {
        self.require_writable(context)?;
        let mut args = args.into_iter();
        let source = args.next().unwrap_or(Value::Undefined);
        let offset = context
            .coerce_number(args.next().unwrap_or(Value::Undefined))?
            .trunc();
        let offset = if offset.is_nan() { 0.0 } else { offset };
        if offset < 0.0 {
            return context.range_error("typed array set offset must be nonnegative");
        }
        let target_length = self.valid_length(context)?;
        if let Value::Object(object) = &source
            && let Some(view) = object.typed_array_state()
        {
            let count = view.valid_length(context)?;
            let offset = checked_copy_offset(context, offset, count, target_length)?;
            if self.element.bigint() != view.element.bigint() {
                return context
                    .type_error("typed array element types cannot mix Number and BigInt");
            }
            self.copy_elements(context, view, 0, offset, count, CopyOrder::Snapshot)?;
        } else {
            let (source, count) = array_like(context, source)?;
            let offset = checked_copy_offset(context, offset, count, target_length)?;
            for index in 0..count {
                context.tick()?;
                let value = context.get(&source, &index.to_string())?;
                self.set_element(context, (offset + index) as f64, value)?;
            }
        }
        Ok(Value::Undefined)
    }

    fn slice(&self, context: &mut Context, receiver: &Value, args: Vec<Value>) -> Result<Value> {
        let initial_length = self.valid_length(context)?;
        let mut args = args.into_iter();
        let start = relative_index(
            context,
            args.next().unwrap_or(Value::Undefined),
            initial_length,
        )?;
        let end = args.next().unwrap_or(Value::Undefined);
        let end = if matches!(end, Value::Undefined) {
            initial_length
        } else {
            relative_index(context, end, initial_length)?
        };
        let count = end.saturating_sub(start);
        let result = self.create_species(
            context,
            receiver,
            vec![Value::Number(count as f64)],
            Access::Write,
        )?;
        if count > 0 {
            let current_length = self.valid_length(context)?;
            let count = end.min(current_length).saturating_sub(start);
            let Value::Object(object) = &result else {
                unreachable!("species returns a typed array");
            };
            let target = object.typed_array_state().unwrap();
            target.copy_elements(context, self, start, 0, count, CopyOrder::Forward)?;
        }
        Ok(result)
    }

    fn copy_elements(
        &self,
        context: &mut Context,
        source: &Self,
        source_start: u64,
        target_start: u64,
        count: u64,
        order: CopyOrder,
    ) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let source_buffer = source.buffer_object();
        let target_buffer = self.buffer_object();
        let source_size = source.element.size();
        let target_size = self.element.size();
        let from = source.byte_offset as usize + source_start as usize * source_size;
        let to = self.byte_offset as usize + target_start as usize * target_size;
        let count = count as usize;
        let source_range = from..from + count * source_size;
        let target_range = to..to + count * target_size;
        let source_backing = Self::backing(&source_buffer);
        let target_backing = Self::backing(&target_buffer);
        if target_backing.same_data(source_backing) {
            let mut target_bytes = target_backing.borrow_bytes_mut(context)?;
            if self.element == source.element {
                if order == CopyOrder::Snapshot {
                    target_bytes.copy_within(source_range, to);
                } else {
                    for (source_index, target_index) in source_range.zip(target_range) {
                        target_bytes[target_index] = target_bytes[source_index];
                    }
                }
            } else if order == CopyOrder::Snapshot {
                let snapshot = target_bytes[source_range].to_vec();
                self.convert_elements(context, source, &snapshot, &mut target_bytes[target_range])?;
            } else {
                for index in 0..count {
                    context.tick()?;
                    let value = source.read_element(&target_bytes, from + index * source_size);
                    let bits = self.element.encode(context, value)?;
                    self.write_element(&mut target_bytes, to + index * target_size, bits);
                }
            }
        } else {
            let source_bytes = source_backing.borrow_bytes(context)?;
            let snapshot;
            let source_bytes = if source_backing.shared() && target_backing.shared() {
                snapshot = source_bytes[source_range].to_vec();
                drop(source_bytes);
                &snapshot
            } else {
                &source_bytes[source_range]
            };
            let mut target_bytes = target_backing.borrow_bytes_mut(context)?;
            let target_bytes = &mut target_bytes[target_range];
            if self.element == source.element {
                target_bytes.copy_from_slice(source_bytes);
            } else {
                self.convert_elements(context, source, source_bytes, target_bytes)?;
            }
        }
        Ok(())
    }

    fn convert_elements(
        &self,
        context: &mut Context,
        source: &Self,
        source_bytes: &[u8],
        target_bytes: &mut [u8],
    ) -> Result<()> {
        let source_size = source.element.size();
        for (index, offset) in (0..source_bytes.len()).step_by(source_size).enumerate() {
            context.tick()?;
            let bits = self
                .element
                .encode(context, source.read_element(source_bytes, offset))?;
            self.write_element(target_bytes, index * self.element.size(), bits);
        }
        Ok(())
    }

    fn create_same_type(&self, context: &mut Context, length: u64) -> Result<Value> {
        context.construct_typed_array(Some(self.element), vec![Value::Number(length as f64)], None)
    }

    fn with_length(context: &Context, count: u64, element: Element) -> Result<Self> {
        verify_element_count(context, count)?;
        let buffer = ArrayBuffer::allocate(context, count * element.size() as u64, None, None)?;
        let Value::Object(buffer) = buffer else {
            unreachable!("allocated an ArrayBuffer");
        };
        Ok(Self::new(buffer, 0, Some(count), element))
    }

    fn with_buffer(
        context: &mut Context,
        buffer: Rc<Object>,
        element: Element,
        offset: Value,
        length: Value,
    ) -> Result<Self> {
        let size = element.size() as u64;
        let offset = to_index(context, offset)?;
        if offset % size != 0 {
            return context.range_error("typed array byte offset is not aligned");
        }
        let requested = if matches!(length, Value::Undefined) {
            None
        } else {
            Some(to_index(context, length)?)
        };
        let state = Self::backing(&buffer);
        let data = state.borrow_bytes(context)?;
        let Some(available) = (data.len() as u64).checked_sub(offset) else {
            return context.range_error("typed array byte offset exceeds the buffer");
        };
        let fixed_length = match requested {
            Some(count) => {
                if count > available / size {
                    return context.range_error("typed array length exceeds the buffer");
                }
                Some(count)
            }
            None if state.variable_length() => None,
            None => {
                if available % size != 0 {
                    return context.range_error("typed array buffer length is not aligned");
                }
                Some(available / size)
            }
        };
        let max_length = state.maximum_byte_length();
        let max_count = fixed_length.unwrap_or_else(|| max_length.saturating_sub(offset) / size);
        verify_element_count(context, max_count)?;
        drop(data);
        Ok(Self::new(buffer, offset, fixed_length, element))
    }

    fn copy(context: &mut Context, source: &Self, element: Element) -> Result<Self> {
        let length = source.valid_length(context)?;
        let result = Self::with_length(context, length, element)?;
        if source.element.bigint() != element.bigint() {
            return context.type_error("typed array element types cannot mix Number and BigInt");
        }
        result.copy_elements(context, source, 0, 0, length, CopyOrder::Snapshot)?;
        Ok(result)
    }

    fn from_elements(context: &mut Context, source: &Value, element: Element) -> Result<Self> {
        let method = context.get_symbol(source, &Symbol::iterator())?;
        if Context::nullish(&method) {
            let length = context.get(source, "length")?;
            let length = context
                .coerce_number(length)?
                .max(0.0)
                .min(9_007_199_254_740_991.0) as u64;
            let result = Self::with_length(context, length, element)?;
            for index in 0..length {
                context.tick()?;
                let value = context.get(source, &index.to_string())?;
                result.set_element(context, index as f64, value)?;
            }
            return Ok(result);
        }
        let values = iterator_values(context, source, method)?;
        let result = Self::with_length(context, values.len() as u64, element)?;
        for (index, value) in values.into_iter().enumerate() {
            result.set_element(context, index as f64, value)?;
        }
        Ok(result)
    }
}

fn require_view<'a>(context: &Context, receiver: &'a Value) -> Result<&'a TypedArray> {
    if let Value::Object(object) = receiver
        && let Some(view) = object.typed_array_state()
    {
        return Ok(view);
    }
    context.type_error("typed array constructor must create a typed array")
}

fn uint8_array_from_bytes(context: &mut Context, bytes: &[u8]) -> Result<Value> {
    let result = context.construct_typed_array(
        Some(Element::Uint8),
        vec![Value::Number(bytes.len() as f64)],
        None,
    )?;
    let buffer = require_view(context, &result)?.buffer_object();
    TypedArray::backing(&buffer)
        .borrow_bytes_mut(context)?
        .copy_from_slice(bytes);
    Ok(result)
}

fn byte_write_result(context: &Context, read: usize, written: usize) -> Value {
    context.host_object([
        ("read", Value::Number(read as f64)),
        ("written", Value::Number(written as f64)),
    ])
}

#[derive(Clone, Copy)]
enum Access {
    Read,
    Write,
}

fn create_from_constructor(
    context: &mut Context,
    constructor: &Value,
    args: Vec<Value>,
    access: Access,
) -> Result<Value> {
    let minimum = match args.as_slice() {
        [Value::Number(length)] => *length as u64,
        _ => 0,
    };
    let result = context.construct_value(constructor, None, args, 0)?;
    let target = require_view(context, &result)?;
    let length = match access {
        Access::Read => target.valid_length(context)?,
        Access::Write => target.valid_writable_length(context)?,
    };
    if length < minimum {
        return context
            .type_error("typed array constructor created an array shorter than requested");
    }
    Ok(result)
}

fn iterator_values(context: &mut Context, source: &Value, method: Value) -> Result<Vec<Value>> {
    let mut iterator = context.create_iterator_record(source, method)?;
    let mut values = Vec::new();
    while let Some(value) = context.next_loop_item(&mut iterator)? {
        context.tick()?;
        if values.len() as u64 == MAX_ELEMENTS {
            return context.range_error("typed array source exceeds the element limit");
        }
        values.push(value);
    }
    Ok(values)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum CopyOrder {
    Snapshot,
    Forward,
}

fn checked_copy_offset(context: &Context, offset: f64, count: u64, length: u64) -> Result<u64> {
    if count > length || offset > (length - count) as f64 {
        return context.range_error("typed array source does not fit at the offset");
    }
    Ok(offset as u64)
}

fn verify_element_count(context: &Context, count: u64) -> Result<()> {
    if count > MAX_ELEMENTS {
        return context.range_error("typed array length exceeds the element limit");
    }
    Ok(())
}

impl Context {
    pub(in crate::runtime) fn construct_typed_array(
        &mut self,
        element: Option<Element>,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let Some(element) = element else {
            return self.type_error("TypedArray is an abstract constructor");
        };
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let count = if is_object(&first) {
            None
        } else {
            Some(to_index(self, first.clone())?)
        };
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.typed_array_prototype(Some(element)).clone())
        })?;
        let state = if let Some(count) = count {
            TypedArray::with_length(self, count, element)?
        } else if let Value::Object(object) = &first {
            if let Some(source) = object.typed_array_state() {
                TypedArray::copy(self, source, element)?
            } else if object.array_buffer_state().is_some() {
                let offset = args.next().unwrap_or(Value::Undefined);
                let length = args.next().unwrap_or(Value::Undefined);
                TypedArray::with_buffer(self, object.clone(), element, offset, length)?
            } else {
                TypedArray::from_elements(self, &first, element)?
            }
        } else {
            TypedArray::from_elements(self, &first, element)?
        };
        let object = Value::Object(Object::typed_array(prototype, state));
        self.heap.record_mutation(&object);
        Ok(object)
    }

    pub(in crate::runtime) fn typed_array_prototype(&self, element: Option<Element>) -> &Rc<Object> {
        let position = element.map_or(0, |element| {
            CONCRETE_TYPES
                .iter()
                .position(|kind| kind.0 == element)
                .unwrap()
                + 1
        });
        if let Some(prototype) = self.typed_array_prototypes[position].get() {
            return prototype;
        }
        let prototype = self.typed_array_prototypes[position].get_or_init(|| {
            let prototype = match element {
                Some(_) => Object::with_prototype(Some(Prototype::Object(
                    self.typed_array_prototype(None).clone(),
                ))),
                None => self.ordinary_object(),
            };
            let native = NativeFunction::typed_builtin;
            prototype.define(
                "constructor".into(),
                native(TypedBuiltin::Constructor(element)),
                false,
            );
            if let Some(element) = element {
                if element == Element::Uint8 {
                    for method in [
                        TypedBuiltin::SetFromBase64,
                        TypedBuiltin::SetFromHex,
                        TypedBuiltin::ToBase64,
                        TypedBuiltin::ToHex,
                    ] {
                        prototype.define(method.name_length().0.into(), native(method), false);
                    }
                }
                prototype.define_frozen(
                    "BYTES_PER_ELEMENT".into(),
                    Value::Number(element.size() as f64),
                    false,
                );
            } else {
                for (name, method) in [
                    ("buffer", TypedBuiltin::Buffer),
                    ("byteLength", TypedBuiltin::ByteLength),
                    ("byteOffset", TypedBuiltin::ByteOffset),
                    ("length", TypedBuiltin::Length),
                ] {
                    prototype.define_accessor(name.into(), native(method), true, false);
                }
                let values = native(TypedBuiltin::Values);
                for method in SearchMethod::METHODS {
                    prototype.define(
                        method.name().into(),
                        native(TypedBuiltin::Search(method)),
                        false,
                    );
                }
                for method in callback::Callback::METHODS {
                    prototype.define(
                        method.name().into(),
                        native(TypedBuiltin::Callback(method)),
                        false,
                    );
                }
                prototype.define("at".into(), native(TypedBuiltin::At), false);
                prototype.define("copyWithin".into(), native(TypedBuiltin::CopyWithin), false);
                prototype.define("fill".into(), native(TypedBuiltin::Fill), false);
                prototype.define("reverse".into(), native(TypedBuiltin::Reverse), false);
                prototype.define("join".into(), native(TypedBuiltin::Join), false);
                prototype.define(
                    "toLocaleString".into(),
                    native(TypedBuiltin::ToLocaleString),
                    false,
                );
                prototype.define("set".into(), native(TypedBuiltin::Set), false);
                prototype.define("slice".into(), native(TypedBuiltin::Slice), false);
                prototype.define("sort".into(), native(TypedBuiltin::Sort), false);
                prototype.define("subarray".into(), native(TypedBuiltin::Subarray), false);
                prototype.define(
                    "toString".into(),
                    NativeFunction::array_member("toString").expect("Array toString intrinsic"),
                    false,
                );
                for (name, method) in [
                    ("toReversed", TypedBuiltin::ToReversed),
                    ("toSorted", TypedBuiltin::ToSorted),
                    ("with", TypedBuiltin::With),
                ] {
                    prototype.define_realm_intrinsic(
                        name.into(),
                        &self.bind_array_intrinsic(native(method)),
                    );
                }
                prototype.define("keys".into(), native(TypedBuiltin::Keys), false);
                prototype.define("entries".into(), native(TypedBuiltin::Entries), false);
                prototype.define("values".into(), values.clone(), false);
                prototype.define_symbol(Symbol::iterator(), values, false);
                prototype.define_accessor_key(
                    crate::runtime::PropertyKey::Symbol(Symbol::to_string_tag()),
                    native(TypedBuiltin::Tag),
                    true,
                    false,
                );
            }
            prototype
        });
        let constructor = self.bind_array_intrinsic(NativeFunction::typed_builtin(
            TypedBuiltin::Constructor(element),
        ));
        prototype.define_realm_intrinsic("constructor".into(), &constructor);
        prototype
    }
}
