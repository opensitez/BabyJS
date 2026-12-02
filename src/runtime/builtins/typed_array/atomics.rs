use std::{rc::Rc, time::Duration};

use super::{Context, Element, Result, TypedArray, Value, require_view, to_index};
use crate::runtime::{
    NativeFunction, Object, Symbol, builtins::bigint, object::PropertyDescriptor,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum AtomicsBuiltin {
    Add,
    And,
    CompareExchange,
    Exchange,
    IsLockFree,
    Load,
    Notify,
    Or,
    Pause,
    Store,
    Sub,
    Wait,
    WaitAsync,
    Xor,
}

impl AtomicsBuiltin {
    const ALL: [Self; 14] = [
        Self::Add,
        Self::And,
        Self::CompareExchange,
        Self::Exchange,
        Self::IsLockFree,
        Self::Load,
        Self::Notify,
        Self::Or,
        Self::Pause,
        Self::Store,
        Self::Sub,
        Self::Wait,
        Self::WaitAsync,
        Self::Xor,
    ];

    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Add => ("add", 3),
            Self::And => ("and", 3),
            Self::CompareExchange => ("compareExchange", 4),
            Self::Exchange => ("exchange", 3),
            Self::IsLockFree => ("isLockFree", 1),
            Self::Load => ("load", 2),
            Self::Notify => ("notify", 3),
            Self::Or => ("or", 3),
            Self::Pause => ("pause", 0),
            Self::Store => ("store", 3),
            Self::Sub => ("sub", 3),
            Self::Wait => ("wait", 4),
            Self::WaitAsync => ("waitAsync", 4),
            Self::Xor => ("xor", 3),
        }
    }

    pub(in crate::runtime) fn call(self, context: &mut Context, args: Vec<Value>) -> Result<Value> {
        if self == Self::Pause {
            std::hint::spin_loop();
            return Ok(Value::Undefined);
        }
        let mut args = args.into_iter();
        let input = args.next().unwrap_or(Value::Undefined);
        if self == Self::IsLockFree {
            return Ok(Value::Bool(to_integer(context, input)? == 4.0));
        }

        let view = require_view(context, &input)?;
        let waiting = matches!(self, Self::Wait | Self::WaitAsync);
        if !waiting && !matches!(self, Self::Load | Self::Notify) {
            view.require_writable(context)?;
        }
        let valid_type = if waiting || self == Self::Notify {
            matches!(view.element, Element::Int32 | Element::BigInt64)
        } else {
            !matches!(
                view.element,
                Element::Float16 | Element::Float32 | Element::Float64 | Element::Uint8Clamped
            )
        };
        if !valid_type {
            return context
                .type_error("Atomics requires an integer typed array of the expected type");
        }

        let length = view.valid_length(context)?;
        let buffer = view.buffer_object();
        let backing = TypedArray::backing(&buffer);
        let shared = backing.shared_data();
        if waiting && shared.is_none() {
            return context.type_error("Atomics.wait requires a SharedArrayBuffer");
        }
        let index = to_index(context, args.next().unwrap_or(Value::Undefined))?;
        if index >= length {
            return context.range_error("Atomics index is outside the typed array");
        }

        if self == Self::Notify {
            let count = match args.next().unwrap_or(Value::Undefined) {
                Value::Undefined => usize::MAX,
                value => to_integer(context, value)? as usize,
            };
            let position = view.byte_offset as usize + index as usize * view.element.size();
            let notified = shared.map_or(0, |bytes| {
                bytes.notify(position, count, context.atomic_waits.inbox())
            });
            context.queue_ready_atomic_waits();
            return Ok(Value::Number(notified as f64));
        }
        if waiting {
            let size = view.element.size();
            let position = view.byte_offset as usize + index as usize * size;
            let expected = view
                .element
                .encode(context, args.next().unwrap_or(Value::Undefined))?;
            let timeout = context.coerce_number(args.next().unwrap_or(Value::Undefined))?;
            let timeout = if timeout.is_nan() {
                None
            } else {
                Duration::try_from_secs_f64(timeout.max(0.0) / 1000.0).ok()
            };
            let shared = shared.expect("wait requires shared backing");
            let expected = expected.to_le_bytes();
            let expected = &expected[..size];
            if self == Self::Wait {
                if !context.agent_can_suspend {
                    return context.type_error("this agent cannot suspend in Atomics.wait");
                }
                let result = shared.wait(position, expected, timeout);
                return Ok(Value::String(result.as_str().into()));
            }
            let wake = context.atomic_waits.reserve();
            let id = wake.id;
            let (asynchronous, value) = match shared.wait_async(position, expected, timeout, wake) {
                Ok(wait) => (true, context.atomic_waits.register(id, wait)),
                Err(result) => (false, Value::String(result.as_str().into())),
            };
            return Ok(
                context.host_object([("async", Value::Bool(asynchronous)), ("value", value)])
            );
        }

        if self == Self::Load {
            let bytes = backing.borrow_bytes(context)?;
            let position = position(context, view, index, bytes.len())?;
            return Ok(view.read_element(&bytes, position));
        }

        let value = coerce_operand(
            context,
            view.element,
            args.next().unwrap_or(Value::Undefined),
        )?;
        let bits = view.element.encode(context, value.clone())?;
        let replacement = if self == Self::CompareExchange {
            let operand = coerce_operand(
                context,
                view.element,
                args.next().unwrap_or(Value::Undefined),
            )?;
            view.element.encode(context, operand)?
        } else {
            0
        };

        // Coercions can resize or detach ordinary ArrayBuffers. Revalidate
        // before touching memory, then hold the same write guard for the read
        // and the write on SharedArrayBuffer backing.
        let mut bytes = backing.borrow_bytes_mut(context)?;
        let position = position(context, view, index, bytes.len())?;
        if self == Self::Store {
            view.write_element(&mut bytes, position, bits);
            return Ok(value);
        }
        let old = view.element_bits(&bytes, position);
        let new = match self {
            Self::Add => old.wrapping_add(bits),
            Self::Sub => old.wrapping_sub(bits),
            Self::And => old & bits,
            Self::Or => old | bits,
            Self::Xor => old ^ bits,
            Self::Exchange => bits,
            Self::CompareExchange => {
                let mask = u64::MAX >> (64 - view.element.size() * 8);
                if old != (bits & mask) {
                    return Ok(view.element.decode(old));
                }
                replacement
            }
            Self::IsLockFree
            | Self::Load
            | Self::Notify
            | Self::Pause
            | Self::Store
            | Self::Wait
            | Self::WaitAsync => {
                unreachable!()
            }
        };
        view.write_element(&mut bytes, position, new);
        Ok(view.element.decode(old))
    }
}

fn position(context: &Context, view: &TypedArray, index: u64, byte_length: usize) -> Result<usize> {
    let Some(length) = view.length_with_bytes(byte_length) else {
        return context.type_error("typed array is detached or out of bounds");
    };
    match view.byte_index(index as f64, length) {
        Some(position) => Ok(position),
        None => context.range_error("Atomics index is outside the typed array"),
    }
}

fn coerce_operand(context: &mut Context, element: Element, value: Value) -> Result<Value> {
    if element.bigint() {
        bigint::to_bigint(context, value)
    } else {
        to_integer(context, value).map(Value::Number)
    }
}

fn to_integer(context: &mut Context, value: Value) -> Result<f64> {
    let number = context.coerce_number(value)?.trunc();
    Ok(if number.is_nan() || number == 0.0 {
        0.0
    } else {
        number
    })
}

impl Context {
    pub(in crate::runtime) fn atomics_object(&self) -> &Rc<Object> {
        self.atomics.get_or_init(|| {
            let object = self.ordinary_object();
            for method in AtomicsBuiltin::ALL {
                let (name, _) = method.name_length();
                object.define(name.into(), NativeFunction::atomics_builtin(method), false);
            }
            object.apply_symbol_descriptor(
                Symbol::to_string_tag(),
                PropertyDescriptor {
                    value: Some(Value::String("Atomics".into())),
                    configurable: Some(true),
                    ..PropertyDescriptor::default()
                },
                true,
            );
            object
        })
    }
}
