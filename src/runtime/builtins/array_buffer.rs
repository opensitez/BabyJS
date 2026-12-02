use std::{
    cell::{Ref, RefCell, RefMut},
    ops::{Deref, DerefMut},
    rc::Rc,
    sync::{Arc, PoisonError, RwLockReadGuard, RwLockWriteGuard},
};

mod shared;

use crate::{EvalError, Vm};

use shared::SharedBytes;
pub(in crate::runtime) use shared::{AsyncWait, AsyncWake, ReadyWait, WaitInbox, WaitResult};

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value,
    builtins::array::relative_index,
    execution::class::species_constructor,
    is_object,
    object::{PropertyDescriptor, Prototype},
};

// Zero-initializing very large contiguous stores may exhaust the host even when
// the allocator accepts a reservation. Keep each BabyJS byte store bounded.
const MAX_BUFFER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SAFE_INDEX: f64 = 9_007_199_254_740_991.0;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum BufferKind {
    Ordinary,
    Shared,
}

impl BufferKind {
    fn name(self) -> &'static str {
        match self {
            Self::Ordinary => "ArrayBuffer",
            Self::Shared => "SharedArrayBuffer",
        }
    }
}

enum BufferData {
    Ordinary(RefCell<Option<Vec<u8>>>),
    Shared(Arc<SharedBytes>),
}

pub(in crate::runtime) enum BufferBytes<'a> {
    Ordinary(Ref<'a, [u8]>),
    Shared(RwLockReadGuard<'a, Vec<u8>>),
}

impl Deref for BufferBytes<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Ordinary(bytes) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

pub(in crate::runtime) enum BufferBytesMut<'a> {
    Ordinary(RefMut<'a, [u8]>),
    Shared(RwLockWriteGuard<'a, Vec<u8>>),
}

impl Deref for BufferBytesMut<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Ordinary(bytes) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

impl DerefMut for BufferBytesMut<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Ordinary(bytes) => bytes,
            Self::Shared(bytes) => bytes,
        }
    }
}

/// A shared ArrayBuffer backing store that can be sent to another host thread.
///
/// Import it into a separate Context on each thread to give each context its
/// own JavaScript wrapper and prototype while preserving shared bytes.
#[derive(Clone)]
pub struct SharedArrayBufferHandle {
    data: Arc<SharedBytes>,
    max_byte_length: Option<u64>,
}

pub(in crate::runtime) struct ArrayBuffer {
    data: BufferData,
    max_byte_length: Option<u64>,
    immutable: bool,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum BufferBuiltin {
    Constructor(BufferKind),
    IsView,
    Species(BufferKind),
    ByteLength(BufferKind),
    MaxByteLength(BufferKind),
    Resizable,
    Detached,
    Immutable,
    Resize,
    Growable,
    Grow,
    Slice(BufferKind),
    Transfer,
    TransferToFixedLength,
    SliceToImmutable,
    TransferToImmutable,
}

impl BufferBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor(kind) => (kind.name(), 1),
            Self::IsView => ("isView", 1),
            Self::Species(_) => ("get [Symbol.species]", 0),
            Self::ByteLength(_) => ("get byteLength", 0),
            Self::MaxByteLength(_) => ("get maxByteLength", 0),
            Self::Resizable => ("get resizable", 0),
            Self::Detached => ("get detached", 0),
            Self::Immutable => ("get immutable", 0),
            Self::Resize => ("resize", 1),
            Self::Growable => ("get growable", 0),
            Self::Grow => ("grow", 1),
            Self::Slice(_) => ("slice", 2),
            Self::Transfer => ("transfer", 0),
            Self::TransferToFixedLength => ("transferToFixedLength", 0),
            Self::SliceToImmutable => ("sliceToImmutable", 2),
            Self::TransferToImmutable => ("transferToImmutable", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Constructor(kind) => {
                return context.type_error(format!("{} requires new", kind.name()));
            }
            Self::IsView => {
                let view = matches!(args.first(), Some(Value::Object(object))
                    if object.viewed_array_buffer().is_some());
                return Ok(Value::Bool(view));
            }
            Self::Species(_) => return Ok(this),
            _ => {}
        }
        let buffer = ArrayBuffer::require(context, &this)?;
        let kind = match self {
            Self::ByteLength(kind) | Self::MaxByteLength(kind) | Self::Slice(kind) => kind,
            Self::Growable | Self::Grow => BufferKind::Shared,
            _ => BufferKind::Ordinary,
        };
        buffer.require_kind(context, kind)?;
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        match self {
            Self::ByteLength(_) => Ok(Value::Number(buffer.byte_length() as f64)),
            Self::MaxByteLength(_) => {
                let length = buffer
                    .attached_byte_length()
                    .map_or(0, |length| buffer.max_byte_length.unwrap_or(length as u64));
                Ok(Value::Number(length as f64))
            }
            Self::Resizable | Self::Growable => Ok(Value::Bool(buffer.variable_length())),
            Self::Detached => Ok(Value::Bool(buffer.attached_byte_length().is_none())),
            Self::Immutable => Ok(Value::Bool(buffer.immutable())),
            Self::Resize => buffer.resize(context, first),
            Self::Grow => buffer.grow(context, first),
            Self::Slice(_) => buffer.slice(
                context,
                &this,
                first,
                args.next().unwrap_or(Value::Undefined),
            ),
            Self::SliceToImmutable => {
                buffer.slice_to_immutable(context, first, args.next().unwrap_or(Value::Undefined))
            }
            Self::Transfer | Self::TransferToFixedLength | Self::TransferToImmutable => {
                buffer.transfer(context, first, self)
            }
            Self::Constructor(_) | Self::IsView | Self::Species(_) => unreachable!(),
        }
    }
}

pub(in crate::runtime) fn to_index(context: &mut Context, value: Value) -> Result<u64> {
    let integer = context.coerce_number(value)?.trunc();
    if integer.is_nan() {
        return Ok(0);
    }
    if !(0.0..=MAX_SAFE_INDEX).contains(&integer) {
        return context.range_error("ArrayBuffer index is out of range");
    }
    Ok(integer as u64)
}

fn grow_or_truncate(context: &Context, bytes: &mut Vec<u8>, length: u64) -> Result<()> {
    if length > MAX_BUFFER_BYTES {
        return context.range_error("ArrayBuffer allocation exceeds the available byte store");
    }
    let length = length as usize;
    if bytes
        .try_reserve_exact(length.saturating_sub(bytes.len()))
        .is_err()
    {
        return context.range_error("ArrayBuffer allocation failed");
    }
    bytes.resize(length, 0);
    Ok(())
}

impl ArrayBuffer {
    pub(in crate::runtime) fn detach(&self, context: &Context) -> Result<()> {
        self.ensure_mutable(context)?;
        self.ordinary_data(context)?.borrow_mut().take();
        Ok(())
    }

    pub(in crate::runtime) fn immutable(&self) -> bool {
        self.immutable
    }

    pub(in crate::runtime) fn ensure_mutable(&self, context: &Context) -> Result<()> {
        if self.immutable() {
            return context.type_error("ArrayBuffer is immutable");
        }
        Ok(())
    }

    fn kind(&self) -> BufferKind {
        match self.data {
            BufferData::Ordinary(_) => BufferKind::Ordinary,
            BufferData::Shared(_) => BufferKind::Shared,
        }
    }

    pub(in crate::runtime) fn shared(&self) -> bool {
        self.shared_data().is_some()
    }

    pub(in crate::runtime) fn shared_data(&self) -> Option<&Arc<SharedBytes>> {
        match &self.data {
            BufferData::Shared(data) => Some(data),
            BufferData::Ordinary(_) => None,
        }
    }

    fn require_kind(&self, context: &Context, kind: BufferKind) -> Result<()> {
        if self.kind() != kind {
            return context.type_error(format!(
                "{} method called on an incompatible receiver",
                kind.name()
            ));
        }
        Ok(())
    }

    fn ordinary_data(&self, context: &Context) -> Result<&RefCell<Option<Vec<u8>>>> {
        match &self.data {
            BufferData::Ordinary(data) => Ok(data),
            BufferData::Shared(_) => {
                context.type_error("operation requires an ordinary ArrayBuffer")
            }
        }
    }

    pub(in crate::runtime) fn same_data(&self, other: &Self) -> bool {
        match (&self.data, &other.data) {
            (BufferData::Shared(left), BufferData::Shared(right)) => Arc::ptr_eq(left, right),
            _ => std::ptr::eq(self, other),
        }
    }

    pub(in crate::runtime) fn variable_length(&self) -> bool {
        self.max_byte_length.is_some()
    }

    pub(in crate::runtime) fn borrow_bytes(&self, context: &Context) -> Result<BufferBytes<'_>> {
        match self.bytes() {
            Some(bytes) => Ok(bytes),
            None => context.type_error("ArrayBuffer is detached"),
        }
    }

    pub(in crate::runtime) fn borrow_bytes_mut(&self, context: &Context) -> Result<BufferBytesMut<'_>> {
        self.ensure_mutable(context)?;
        match self.bytes_mut() {
            Some(bytes) => Ok(bytes),
            None => context.type_error("ArrayBuffer is detached"),
        }
    }

    pub(in crate::runtime) fn bytes(&self) -> Option<BufferBytes<'_>> {
        match &self.data {
            BufferData::Ordinary(data) => Ref::filter_map(data.borrow(), Option::as_deref)
                .ok()
                .map(BufferBytes::Ordinary),
            BufferData::Shared(data) => Some(BufferBytes::Shared(
                data.bytes.read().unwrap_or_else(PoisonError::into_inner),
            )),
        }
    }

    pub(in crate::runtime) fn bytes_mut(&self) -> Option<BufferBytesMut<'_>> {
        if self.immutable() {
            return None;
        }
        match &self.data {
            BufferData::Ordinary(data) => {
                RefMut::filter_map(data.borrow_mut(), Option::as_deref_mut)
                    .ok()
                    .map(BufferBytesMut::Ordinary)
            }
            BufferData::Shared(data) => Some(BufferBytesMut::Shared(
                data.bytes.write().unwrap_or_else(PoisonError::into_inner),
            )),
        }
    }

    pub(in crate::runtime) fn attached_byte_length(&self) -> Option<usize> {
        self.bytes().map(|bytes| bytes.len())
    }

    pub(in crate::runtime) fn maximum_byte_length(&self) -> u64 {
        self.max_byte_length.unwrap_or_else(|| self.byte_length())
    }

    fn require<'a>(context: &Context, value: &'a Value) -> Result<&'a Self> {
        if let Value::Object(object) = value
            && let Some(buffer) = object.array_buffer_state()
        {
            return Ok(buffer);
        }
        context.type_error("ArrayBuffer method called on an incompatible receiver")
    }

    fn byte_length(&self) -> u64 {
        self.attached_byte_length().unwrap_or(0) as u64
    }

    fn validate_maximum(context: &Context, length: u64, maximum: Option<u64>) -> Result<()> {
        if maximum.is_some_and(|maximum| length > maximum) {
            return context.range_error("length exceeds the ArrayBuffer maximum");
        }
        Ok(())
    }

    pub(in crate::runtime) fn allocate(
        context: &Context,
        length: u64,
        maximum: Option<u64>,
        prototype: Option<Prototype>,
    ) -> Result<Value> {
        Self::allocate_kind(context, length, maximum, prototype, BufferKind::Ordinary)
    }

    fn allocate_kind(
        context: &Context,
        length: u64,
        maximum: Option<u64>,
        prototype: Option<Prototype>,
        kind: BufferKind,
    ) -> Result<Value> {
        if maximum.is_some_and(|maximum| maximum > MAX_BUFFER_BYTES) {
            return context.range_error("ArrayBuffer maximum exceeds the available byte store");
        }
        let mut bytes = Vec::new();
        grow_or_truncate(context, &mut bytes, length)?;
        let data = match kind {
            BufferKind::Ordinary => BufferData::Ordinary(RefCell::new(Some(bytes))),
            BufferKind::Shared => BufferData::Shared(Arc::new(SharedBytes::new(bytes))),
        };
        let prototype = prototype
            .unwrap_or_else(|| Prototype::Object(context.array_buffer_prototype(kind).clone()));
        Ok(Value::Object(Object::array_buffer(
            prototype,
            Self {
                data,
                max_byte_length: maximum,
                immutable: false,
            },
        )))
    }

    fn resize(&self, context: &mut Context, length: Value) -> Result<Value> {
        let Some(maximum) = self.max_byte_length else {
            return context.type_error("ArrayBuffer is not resizable");
        };
        let length = to_index(context, length)?;
        let mut data = self.ordinary_data(context)?.borrow_mut();
        let Some(bytes) = data.as_mut() else {
            return context.type_error("ArrayBuffer is detached");
        };
        Self::validate_maximum(context, length, Some(maximum))?;
        grow_or_truncate(context, bytes, length)?;
        Ok(Value::Undefined)
    }

    fn grow(&self, context: &mut Context, requested: Value) -> Result<Value> {
        let Some(maximum) = self.max_byte_length else {
            return context.type_error("SharedArrayBuffer is not growable");
        };
        let length = to_index(context, requested)?;
        let BufferData::Shared(data) = &self.data else {
            unreachable!("grow requires shared backing");
        };
        let mut bytes = data.bytes.write().unwrap_or_else(PoisonError::into_inner);
        if length < bytes.len() as u64 || length > maximum {
            return context
                .range_error("new length is outside the growable SharedArrayBuffer range");
        }
        grow_or_truncate(context, &mut bytes, length)?;
        Ok(Value::Undefined)
    }

    fn transfer(
        &self,
        context: &mut Context,
        length: Value,
        method: BufferBuiltin,
    ) -> Result<Value> {
        let length = if matches!(length, Value::Undefined) {
            self.byte_length()
        } else {
            to_index(context, length)?
        };
        self.ensure_mutable(context)?;
        let mut source = self.ordinary_data(context)?.borrow_mut();
        let Some(bytes) = source.as_mut() else {
            return context.type_error("ArrayBuffer is detached");
        };
        let maximum = self
            .max_byte_length
            .filter(|_| method == BufferBuiltin::Transfer);
        Self::validate_maximum(context, length, maximum)?;
        grow_or_truncate(context, bytes, length)?;
        let prototype =
            Prototype::Object(context.array_buffer_prototype(BufferKind::Ordinary).clone());
        Ok(Value::Object(Object::array_buffer(
            prototype,
            Self {
                data: BufferData::Ordinary(RefCell::new(source.take())),
                max_byte_length: maximum,
                immutable: method == BufferBuiltin::TransferToImmutable,
            },
        )))
    }

    fn from_immutable_bytes(context: &Context, bytes: Vec<u8>) -> Result<Value> {
        Self::from_host_bytes(context, bytes, true)
    }

    fn from_host_bytes(context: &Context, bytes: Vec<u8>, immutable: bool) -> Result<Value> {
        if bytes.len() as u64 > MAX_BUFFER_BYTES {
            return context.range_error("ArrayBuffer allocation exceeds the available byte store");
        }
        Ok(Value::Object(Object::array_buffer(
            Prototype::Object(context.array_buffer_prototype(BufferKind::Ordinary).clone()),
            Self {
                data: BufferData::Ordinary(RefCell::new(Some(bytes))),
                max_byte_length: None,
                immutable,
            },
        )))
    }

    fn slice_bounds(&self, context: &mut Context, start: Value, end: Value) -> Result<(u64, u64)> {
        let Some(length) = self.attached_byte_length() else {
            return context.type_error("ArrayBuffer is detached");
        };
        let length = length as u64;
        let start = relative_index(context, start, length)?;
        let end = if matches!(end, Value::Undefined) {
            length
        } else {
            relative_index(context, end, length)?
        };
        Ok((start, end))
    }

    fn slice_to_immutable(&self, context: &mut Context, start: Value, end: Value) -> Result<Value> {
        let (start, end) = self.slice_bounds(context, start, end)?;
        let source = self.borrow_bytes(context)?;
        if end > source.len() as u64 {
            return context.range_error("ArrayBuffer shrank below the immutable slice end");
        }
        let mut bytes = Vec::new();
        grow_or_truncate(context, &mut bytes, end.saturating_sub(start))?;
        if start < end {
            bytes.copy_from_slice(&source[start as usize..end as usize]);
        }
        Self::from_immutable_bytes(context, bytes)
    }

    fn slice(
        &self,
        context: &mut Context,
        receiver: &Value,
        start: Value,
        end: Value,
    ) -> Result<Value> {
        let (start, end) = self.slice_bounds(context, start, end)?;
        let count = end.saturating_sub(start);
        let kind = self.kind();
        let default = NativeFunction::buffer_builtin(BufferBuiltin::Constructor(kind));
        let constructor = species_constructor(context, receiver, default)?;
        let target =
            context.construct_value(&constructor, None, vec![Value::Number(count as f64)], 0)?;
        let buffer = Self::require(context, &target)?;
        buffer.require_kind(context, kind)?;
        if self.same_data(buffer) {
            return context.type_error("ArrayBuffer species returned the source backing");
        }
        buffer.ensure_mutable(context)?;
        let Some(target_length) = buffer.attached_byte_length() else {
            return context.type_error("ArrayBuffer species returned a detached buffer");
        };
        if (target_length as u64) < count {
            return context.type_error("ArrayBuffer species returned a short buffer");
        }
        let start = start as usize;
        let source = self.borrow_bytes(context)?;
        let count = (count as usize).min(source.len().saturating_sub(start));
        if count != 0 {
            if kind == BufferKind::Shared {
                let snapshot = source[start..start + count].to_vec();
                drop(source);
                buffer.borrow_bytes_mut(context)?[..count].copy_from_slice(&snapshot);
            } else {
                buffer.borrow_bytes_mut(context)?[..count]
                    .copy_from_slice(&source[start..start + count]);
            }
        }
        Ok(target)
    }
}

impl Context {
    pub(crate) fn module_bytes(&mut self, bytes: &[u8]) -> Result<Value> {
        let buffer = ArrayBuffer::from_immutable_bytes(self, bytes.to_vec())?;
        self.construct_typed_array(Some(crate::runtime::builtins::data_view::Element::Uint8), vec![buffer], None)
    }

    /// Create an immutable ArrayBuffer in this context from owned host bytes.
    ///
    /// Returns a RangeError when the byte length exceeds BabyJS's buffer limit.
    pub fn immutable_array_buffer(&self, bytes: Vec<u8>) -> std::result::Result<Value, EvalError> {
        ArrayBuffer::from_immutable_bytes(self, bytes).map_err(EvalError::from_control)
    }

    /// Move host bytes into a mutable, fixed-length ArrayBuffer.
    pub fn array_buffer_from_bytes(&self, bytes: Vec<u8>) -> std::result::Result<Value, EvalError> {
        ArrayBuffer::from_host_bytes(self, bytes, false).map_err(EvalError::from_control)
    }

    /// Snapshot the bytes of an attached, ordinary ArrayBuffer for the host.
    pub fn copy_array_buffer_bytes(&self, value: &Value) -> std::result::Result<Vec<u8>, EvalError> {
        let buffer = ArrayBuffer::require(self, value).map_err(EvalError::from_control)?;
        buffer.require_kind(self, BufferKind::Ordinary).map_err(EvalError::from_control)?;
        Ok(buffer.borrow_bytes(self).map_err(EvalError::from_control)?.to_vec())
    }

    /// Export the backing bytes and wait queues of a SharedArrayBuffer.
    ///
    /// An ordinary ArrayBuffer or other value produces a TypeError.
    pub fn export_shared_array_buffer(
        &self,
        value: &Value,
    ) -> std::result::Result<SharedArrayBufferHandle, EvalError> {
        let buffer = ArrayBuffer::require(self, value).map_err(EvalError::from_control)?;
        let BufferData::Shared(data) = &buffer.data else {
            return Err(EvalError::Exception(self.error_value(
                crate::runtime::ErrorKind::Type,
                "expected a SharedArrayBuffer",
            )));
        };
        Ok(SharedArrayBufferHandle {
            data: data.clone(),
            max_byte_length: buffer.max_byte_length,
        })
    }

    /// Create a realm-local SharedArrayBuffer wrapper over shared host bytes.
    pub fn import_shared_array_buffer(&self, handle: SharedArrayBufferHandle) -> Value {
        Value::Object(Object::array_buffer(
            Prototype::Object(self.array_buffer_prototype(BufferKind::Shared).clone()),
            ArrayBuffer {
                data: BufferData::Shared(handle.data),
                max_byte_length: handle.max_byte_length,
                immutable: false,
            },
        ))
    }

    pub(in crate::runtime) fn construct_array_buffer(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
        kind: BufferKind,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let length = to_index(self, args.next().unwrap_or(Value::Undefined))?;
        let maximum = if let Some(options) = args.next().filter(is_object) {
            let value = self.get(&options, "maxByteLength")?;
            if matches!(value, Value::Undefined) {
                None
            } else {
                Some(to_index(self, value)?)
            }
        } else {
            None
        };
        ArrayBuffer::validate_maximum(self, length, maximum)?;
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.array_buffer_prototype(kind).clone())
        })?;
        ArrayBuffer::allocate_kind(self, length, maximum, Some(prototype), kind)
    }

    pub(in crate::runtime) fn array_buffer_prototype(&self, kind: BufferKind) -> &Rc<Object> {
        let cell = match kind {
            BufferKind::Ordinary => &self.array_buffer_prototype,
            BufferKind::Shared => &self.shared_array_buffer_prototype,
        };
        cell.get_or_init(|| {
            let prototype = self.ordinary_object();
            let common_methods = [
                ("constructor", BufferBuiltin::Constructor(kind)),
                ("slice", BufferBuiltin::Slice(kind)),
            ];
            let methods: &[_] = match kind {
                BufferKind::Ordinary => &[
                    ("resize", BufferBuiltin::Resize),
                    ("sliceToImmutable", BufferBuiltin::SliceToImmutable),
                    ("transferToImmutable", BufferBuiltin::TransferToImmutable),
                    ("transfer", BufferBuiltin::Transfer),
                    (
                        "transferToFixedLength",
                        BufferBuiltin::TransferToFixedLength,
                    ),
                ],
                BufferKind::Shared => &[("grow", BufferBuiltin::Grow)],
            };
            for (name, method) in common_methods.into_iter().chain(methods.iter().copied()) {
                prototype.define(name.into(), NativeFunction::buffer_builtin(method), false);
            }
            let common_accessors = [
                ("byteLength", BufferBuiltin::ByteLength(kind)),
                ("maxByteLength", BufferBuiltin::MaxByteLength(kind)),
            ];
            let accessors: &[_] = match kind {
                BufferKind::Ordinary => &[
                    ("resizable", BufferBuiltin::Resizable),
                    ("detached", BufferBuiltin::Detached),
                    ("immutable", BufferBuiltin::Immutable),
                ],
                BufferKind::Shared => &[("growable", BufferBuiltin::Growable)],
            };
            for (name, getter) in common_accessors
                .into_iter()
                .chain(accessors.iter().copied())
            {
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::buffer_builtin(getter),
                    true,
                    false,
                );
            }
            prototype.apply_symbol_descriptor(
                Symbol::to_string_tag(),
                PropertyDescriptor {
                    value: Some(Value::String(kind.name().into())),
                    configurable: Some(true),
                    ..PropertyDescriptor::default()
                },
                true,
            );
            prototype
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicing_copies_bytes_and_transfer_moves_them() {
        let mut context = Context::new();
        context
            .eval_ecmascript("let input = new ArrayBuffer(4, {maxByteLength: 5});")
            .unwrap();
        let input = context.get_global("input").unwrap();
        let source = ArrayBuffer::require(&context, &input).ok().unwrap();
        source
            .borrow_bytes_mut(&context)
            .ok()
            .unwrap()
            .copy_from_slice(&[1, 2, 3, 4]);

        let result = context.eval_ecmascript("input.slice(1, 3)").unwrap();
        let slice = ArrayBuffer::require(&context, &result).ok().unwrap();
        assert_eq!(slice.bytes().as_deref(), Some([2, 3].as_slice()));

        context
            .eval_ecmascript("input.resize(2); input.resize(4);")
            .unwrap();
        let result = context.eval_ecmascript("input.transfer(5)").unwrap();
        let transfer = ArrayBuffer::require(&context, &result).ok().unwrap();
        assert_eq!(
            transfer.bytes().as_deref(),
            Some([1, 2, 0, 0, 0].as_slice())
        );
        assert!(source.bytes().is_none());
        assert_eq!(slice.bytes().as_deref(), Some([2, 3].as_slice()));
    }
}

#[cfg(test)]
mod immutable_tests {
    use super::*;

    #[test]
    fn host_bytes_are_read_only_through_all_views() {
        let mut context = Context::new();
        let buffer = context.immutable_array_buffer(vec![2, 7, 1]).unwrap();
        assert!(
            context
                .detach_host_buffer(buffer.clone(), Value::Undefined)
                .is_err()
        );
        context.set_global("hostBytes", buffer);
        let result = context
            .eval_ecmascript(
                r#"
                const view = new Uint8Array(hostBytes);
                const data = new DataView(hostBytes);
                const inherited = Object.create(view);
                const property = Object.getOwnPropertyDescriptor(view, "0");
                let coerced = false;
                const trap = { valueOf() { coerced = true; return 3; } };
                view[0] = trap;
                inherited[90] = trap;
                let failures = 0;
                try { data.setUint8(trap, trap); } catch (e) {
                    if (e instanceof TypeError) failures++;
                }
                try { view.copyWithin(trap, trap); } catch (e) {
                    if (e instanceof TypeError) failures++;
                }
                try { (function() { "use strict"; view[100] = trap; })(); } catch (e) {
                    if (e instanceof TypeError) failures++;
                }
                hostBytes.immutable && !hostBytes.resizable && !hostBytes.detached
                    && !coerced && failures === 3
                    && !property.writable && property.enumerable && !property.configurable
                    && Reflect.defineProperty(view, "0", { value: 2 })
                    && !Reflect.defineProperty(view, "0", { value: 258 })
                    && !Reflect.set(view, "0", trap)
                    && !Reflect.set(view, "90", trap, inherited)
                    && !Reflect.deleteProperty(view, "0")
                    && data.getUint8(0) === 2
                    && view.subarray(1).buffer === hostBytes
                    && !view.slice().buffer.immutable
                    && !view.toSorted().buffer.immutable
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }

    #[test]
    fn immutable_species_targets_fail_before_writes_and_mapping() {
        let mut context = Context::new();
        let result = context
            .eval_ecmascript(
                r#"
                const source = new Uint8Array([1, 2]);
                const output = new Uint8Array(new ArrayBuffer(2).transferToImmutable());
                function Factory() { return output; }
                source.constructor = { [Symbol.species]: Factory };
                const buffer = new ArrayBuffer(2);
                buffer.constructor = { [Symbol.species]: function() { return output.buffer; } };
                let callbacks = 0;
                let failures = 0;
                try { source.map(() => ++callbacks); } catch (e) { if (e instanceof TypeError) failures++; }
                try { source.filter(() => ++callbacks); } catch (e) { if (e instanceof TypeError) failures++; }
                try { source.slice(0, 0); } catch (e) { if (e instanceof TypeError) failures++; }
                try { buffer.slice(); } catch (e) { if (e instanceof TypeError) failures++; }
                try { Uint8Array.of.call(Factory); } catch (e) { if (e instanceof TypeError) failures++; }
                try { Uint8Array.from.call(Factory, [3, 4], () => ++callbacks); } catch (e) {
                    if (e instanceof TypeError) failures++;
                }
                failures === 6 && callbacks === 2 && output[0] === 0
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }

    #[test]
    fn immutable_slice_and_transfer_preserve_bytes_and_check_coercion() {
        let mut context = Context::new();
        let result = context
            .eval_ecmascript(
                r#"
                const source = new ArrayBuffer(3, {maxByteLength: 5});
                const view = new Uint8Array(source);
                view.set([1, 2, 3]);
                const slice = source.sliceToImmutable(1, 3);
                view[1] = 12;
                const transferred = source.transferToImmutable(5);
                let coercions = 0;
                let failures = 0;
                try { transferred.transfer({valueOf() { coercions++; return 0; }}); }
                catch (e) { if (e instanceof TypeError) failures++; }
                try { slice.resize({valueOf() { coercions++; return 0; }}); }
                catch (e) { if (e instanceof TypeError) failures++; }
                const resize = new ArrayBuffer(3, {maxByteLength: 5});
                try { resize.sliceToImmutable({valueOf() { resize.resize(1); return 0; }}); }
                catch (e) { if (e instanceof RangeError) failures++; }
                source.detached && slice.immutable && transferred.immutable
                    && new Uint8Array(slice).join() === "2,3"
                    && new Uint8Array(transferred).join() === "1,12,3,0,0"
                    && !transferred.resizable && transferred.maxByteLength === 5
                    && coercions === 1 && failures === 3
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }
}
