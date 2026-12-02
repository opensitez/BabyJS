use std::{fmt, rc::Rc};

use crate::runtime::{Array, Function, NativeFunction, NumberDisplay, Object, Promise, Symbol};

/// A value produced by the standalone interpreter.
#[derive(Clone, Debug)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(Rc<num_bigint::BigInt>),
    String(Rc<str>),
    /// A JavaScript string whose code units include isolated surrogates.
    Utf16String(Rc<[u16]>),
    Symbol(Symbol),
    Array(Rc<Array>),
    Object(Rc<Object>),
    Function(Rc<Function>),
    Promise(Rc<Promise>),
    #[doc(hidden)]
    Native(NativeFunction),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undefined => f.write_str("undefined"),
            Self::Null => f.write_str("null"),
            Self::Bool(value) => write!(f, "{value}"),
            Self::Number(value) => fmt::Display::fmt(&NumberDisplay(*value), f),
            Self::BigInt(value) => fmt::Display::fmt(value, f),
            Self::String(value) => f.write_str(value),
            Self::Utf16String(value) => f.write_str(&String::from_utf16_lossy(value)),
            Self::Symbol(value) => fmt::Display::fmt(value, f),
            Self::Array(array) => fmt::Display::fmt(array, f),
            Self::Function(_) | Self::Native(_) => f.write_str("[function]"),
            Self::Promise(_) => f.write_str("[object Promise]"),
            Self::Object(object) if object.is_error() => {
                let name = match object.get("name") {
                    Some(Value::String(name)) => name,
                    _ => "Error".into(),
                };
                match object.get("message") {
                    Some(Value::String(message)) if !message.is_empty() => {
                        if name.is_empty() {
                            f.write_str(&message)
                        } else {
                            write!(f, "{name}: {message}")
                        }
                    }
                    _ => f.write_str(&name),
                }
            }
            Self::Object(_) => f.write_str("[object Object]"),
        }
    }
}
