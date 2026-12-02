use std::{cell::RefCell, rc::Rc};

use crate::Vm;

use num_bigint::BigInt;
use num_traits::ToPrimitive;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value,
    builtins::array_buffer::to_index,
    builtins::bigint,
    object::{PropertyDescriptor, Prototype},
    to_uint32,
};

pub(in crate::runtime) struct DataView {
    pub(in crate::runtime) buffer: RefCell<Option<Rc<Object>>>,
    offset: u64,
    fixed_length: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DataViewBuiltin {
    Constructor,
    Buffer,
    ByteLength,
    ByteOffset,
    Get(Element),
    Set(Element),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum Element {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float16,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

const METHODS: [(Element, &str, &str); 11] = {
    use Element::*;
    [
        (BigInt64, "getBigInt64", "setBigInt64"),
        (BigUint64, "getBigUint64", "setBigUint64"),
        (Float16, "getFloat16", "setFloat16"),
        (Float32, "getFloat32", "setFloat32"),
        (Float64, "getFloat64", "setFloat64"),
        (Int8, "getInt8", "setInt8"),
        (Int16, "getInt16", "setInt16"),
        (Int32, "getInt32", "setInt32"),
        (Uint8, "getUint8", "setUint8"),
        (Uint16, "getUint16", "setUint16"),
        (Uint32, "getUint32", "setUint32"),
    ]
};

impl DataViewBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("DataView", 1),
            Self::Buffer => ("get buffer", 0),
            Self::ByteLength => ("get byteLength", 0),
            Self::ByteOffset => ("get byteOffset", 0),
            Self::Get(kind) | Self::Set(kind) => {
                let (_, get, set) = METHODS.iter().find(|method| method.0 == kind).unwrap();
                if matches!(self, Self::Get(_)) {
                    (get, 1)
                } else {
                    (set, 2)
                }
            }
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        if self == Self::Constructor {
            return context.type_error("DataView requires new");
        }
        let Value::Object(receiver) = this else {
            return context.type_error("DataView method called on an incompatible receiver");
        };
        let Some(view) = receiver.data_view_state() else {
            return context.type_error("DataView method called on an incompatible receiver");
        };
        let buffer = view
            .buffer
            .borrow()
            .as_ref()
            .expect("live view holds its buffer")
            .clone();
        if self == Self::Buffer {
            return Ok(Value::Object(buffer));
        }
        let buffer = buffer
            .array_buffer_state()
            .expect("DataView holds an ArrayBuffer");
        let length = |size: usize| view.length(context, size as u64);
        match self {
            Self::ByteLength => {
                let data = buffer.borrow_bytes(context)?;
                Ok(Value::Number(length(data.len())? as f64))
            }
            Self::ByteOffset => {
                let data = buffer.borrow_bytes(context)?;
                length(data.len())?;
                Ok(Value::Number(view.offset as f64))
            }
            Self::Get(kind) | Self::Set(kind) => {
                if matches!(self, Self::Set(_)) {
                    buffer.ensure_mutable(context)?;
                }
                let mut args = args.into_iter();
                let index = to_index(context, args.next().unwrap_or(Value::Undefined))?;
                let value = match self {
                    Self::Set(_) => {
                        Some(kind.encode(context, args.next().unwrap_or(Value::Undefined))?)
                    }
                    _ => None,
                };
                let little_endian = Context::truthy(&args.next().unwrap_or(Value::Undefined));
                if let Some(value) = value {
                    let mut data = buffer.borrow_bytes_mut(context)?;
                    let range = view.range(context, data.len(), index, kind.size())?;
                    let mut bytes = value.to_le_bytes();
                    let bytes = &mut bytes[..kind.size()];
                    if !little_endian {
                        bytes.reverse();
                    }
                    data[range].copy_from_slice(bytes);
                    Ok(Value::Undefined)
                } else {
                    let data = buffer.borrow_bytes(context)?;
                    let range = view.range(context, data.len(), index, kind.size())?;
                    let mut bytes = [0; 8];
                    let element = &mut bytes[..kind.size()];
                    element.copy_from_slice(&data[range]);
                    if !little_endian {
                        element.reverse();
                    }
                    Ok(kind.decode(u64::from_le_bytes(bytes)))
                }
            }
            Self::Constructor | Self::Buffer => unreachable!(),
        }
    }
}

impl DataView {
    fn length(&self, context: &Context, buffer_length: u64) -> Result<u64> {
        if let Some(remaining) = buffer_length.checked_sub(self.offset) {
            let length = self.fixed_length.unwrap_or(remaining);
            if length <= remaining {
                return Ok(length);
            }
        }
        context.type_error("DataView is outside its buffer bounds")
    }

    fn range(
        &self,
        context: &Context,
        buffer_length: usize,
        index: u64,
        size: usize,
    ) -> Result<std::ops::Range<usize>> {
        if index + size as u64 > self.length(context, buffer_length as u64)? {
            return context.range_error("DataView index is outside the view");
        }
        let start = (self.offset + index) as usize;
        Ok(start..start + size)
    }
}

impl Element {
    pub(in crate::runtime) fn bigint(self) -> bool {
        matches!(self, Self::BigInt64 | Self::BigUint64)
    }

    pub(in crate::runtime) fn size(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 | Self::Float16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    pub(in crate::runtime) fn encode(self, context: &mut Context, value: Value) -> Result<u64> {
        if self.bigint() {
            let Value::BigInt(value) = bigint::narrow(context, Value::Number(64.0), value, false)?
            else {
                unreachable!("BigInt narrowing returns a BigInt");
            };
            return Ok(value.to_u64().expect("value narrowed to 64 unsigned bits"));
        }
        let value = context.coerce_number(value)?;
        Ok(match self {
            Self::Uint8Clamped => value.round_ties_even() as u8 as u64,
            Self::Float16 => u64::from(float16_bits(value)),
            Self::Float32 => u64::from((value as f32).to_bits()),
            Self::Float64 => value.to_bits(),
            _ => u64::from(to_uint32(value)),
        })
    }

    pub(in crate::runtime) fn decode(self, bits: u64) -> Value {
        Value::Number(match self {
            Self::Int8 => f64::from(bits as i8),
            Self::Uint8 | Self::Uint8Clamped => f64::from(bits as u8),
            Self::Int16 => f64::from(bits as i16),
            Self::Uint16 => f64::from(bits as u16),
            Self::Int32 => f64::from(bits as i32),
            Self::Uint32 => f64::from(bits as u32),
            Self::Float16 => float16_number(bits as u16),
            Self::Float32 => f64::from(f32::from_bits(bits as u32)),
            Self::Float64 => f64::from_bits(bits),
            Self::BigInt64 => return bigint::value(BigInt::from(bits as i64)),
            Self::BigUint64 => return bigint::value(BigInt::from(bits)),
        })
    }
}

pub(in crate::runtime) fn float16_bits(number: f64) -> u16 {
    let sign = u16::from(number.is_sign_negative()) << 15;
    let magnitude = number.abs();
    let bits = if magnitude.is_nan() {
        0x7e00
    } else if magnitude >= 65_520.0 {
        0x7c00
    } else if magnitude < 2.0_f64.powi(-14) {
        (magnitude * 2.0_f64.powi(24)).round_ties_even() as u16
    } else {
        let exponent = ((magnitude.to_bits() >> 52) as i32) - 1023;
        let significand = (magnitude * 2.0_f64.powi(10 - exponent)).round_ties_even() as u16;
        // The rounded significand can carry into the next exponent.
        (((exponent + 14) as u16) << 10) + significand
    };
    sign | bits
}

pub(in crate::runtime) fn float16_number(bits: u16) -> f64 {
    let exponent = (bits >> 10) & 0x1f;
    let fraction = bits & 0x3ff;
    let magnitude = match exponent {
        0 => f64::from(fraction) * 2.0_f64.powi(-24),
        31 if fraction == 0 => f64::INFINITY,
        31 => f64::NAN,
        _ => f64::from(fraction + 1024) * 2.0_f64.powi(i32::from(exponent) - 25),
    };
    if bits & 0x8000 == 0 {
        magnitude
    } else {
        -magnitude
    }
}

impl Context {
    pub(in crate::runtime) fn construct_data_view(
        &mut self,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let Some(Value::Object(buffer_object)) = args.next() else {
            return self.type_error("DataView requires an ArrayBuffer");
        };
        let Some(buffer) = buffer_object.array_buffer_state() else {
            return self.type_error("DataView requires an ArrayBuffer");
        };
        let offset = to_index(self, args.next().unwrap_or(Value::Undefined))?;
        let initial_length = buffer.borrow_bytes(self)?.len() as u64;
        if offset > initial_length {
            return self.range_error("DataView offset exceeds its buffer length");
        }
        let length = args.next().unwrap_or(Value::Undefined);
        let fixed_length = if matches!(length, Value::Undefined) {
            (!buffer.variable_length()).then_some(initial_length - offset)
        } else {
            let length = to_index(self, length)?;
            if length > initial_length - offset {
                return self.range_error("DataView length exceeds its buffer length");
            }
            Some(length)
        };
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.data_view_prototype().clone())
        })?;
        let current_length = buffer.borrow_bytes(self)?.len() as u64;
        if offset + fixed_length.unwrap_or(0) > current_length {
            return self.range_error("DataView range exceeds its buffer length");
        }
        let view = Value::Object(Object::data_view(
            prototype,
            DataView {
                buffer: RefCell::new(Some(buffer_object)),
                offset,
                fixed_length,
            },
        ));
        self.heap.record_mutation(&view);
        Ok(view)
    }

    pub(in crate::runtime) fn data_view_prototype(&self) -> &Rc<Object> {
        self.data_view_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            let native = NativeFunction::data_view_builtin;
            prototype.define(
                "constructor".into(),
                native(DataViewBuiltin::Constructor),
                false,
            );
            for (name, method) in [
                ("buffer", DataViewBuiltin::Buffer),
                ("byteLength", DataViewBuiltin::ByteLength),
                ("byteOffset", DataViewBuiltin::ByteOffset),
            ] {
                prototype.define_accessor(name.into(), native(method), true, false);
            }
            for (element, get, set) in METHODS {
                prototype.define(get.into(), native(DataViewBuiltin::Get(element)), false);
                prototype.define(set.into(), native(DataViewBuiltin::Set(element)), false);
            }
            prototype.apply_symbol_descriptor(
                Symbol::to_string_tag(),
                PropertyDescriptor {
                    value: Some(Value::String("DataView".into())),
                    configurable: Some(true),
                    ..Default::default()
                },
                true,
            );
            prototype
        })
    }
}
