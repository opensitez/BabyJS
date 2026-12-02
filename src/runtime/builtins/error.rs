use std::{fmt::Write, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, PropertyKey, Result, Value,
    builtins::reflection::{define_property, reflect_set},
    is_object,
    object::{PropertyDescriptor, Prototype},
};
use crate::{Control, Vm};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ErrorKind {
    Error,
    Aggregate,
    Eval,
    Range,
    Reference,
    Syntax,
    Suppressed,
    Type,
    Uri,
}

impl ErrorKind {
    pub(in crate::runtime) const COUNT: usize = 9;

    pub(in crate::runtime) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "Error" => Self::Error,
            "AggregateError" => Self::Aggregate,
            "EvalError" => Self::Eval,
            "RangeError" => Self::Range,
            "ReferenceError" => Self::Reference,
            "SyntaxError" => Self::Syntax,
            "SuppressedError" => Self::Suppressed,
            "TypeError" => Self::Type,
            "URIError" => Self::Uri,
            _ => return None,
        })
    }

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Aggregate => "AggregateError",
            Self::Eval => "EvalError",
            Self::Range => "RangeError",
            Self::Reference => "ReferenceError",
            Self::Syntax => "SyntaxError",
            Self::Suppressed => "SuppressedError",
            Self::Type => "TypeError",
            Self::Uri => "URIError",
        }
    }

    pub(in crate::runtime) fn length(self) -> u8 {
        match self {
            Self::Suppressed => 3,
            Self::Aggregate => 2,
            _ => 1,
        }
    }
}

impl Context {
    pub(in crate::runtime) fn error_value(&self, kind: ErrorKind, message: impl Into<Rc<str>>) -> Value {
        let prototype = Prototype::Object(self.error_prototype(kind).clone());
        let object = self.allocate_error(prototype);
        object.define("message".into(), Value::String(message.into()), false);
        Value::Object(object)
    }

    pub(in crate::runtime) fn type_error<T>(&self, message: impl Into<Rc<str>>) -> Result<T> {
        Err(Control::Throw(self.error_value(ErrorKind::Type, message)))
    }

    pub(in crate::runtime) fn range_error<T>(&self, message: impl Into<Rc<str>>) -> Result<T> {
        Err(Control::Throw(self.error_value(ErrorKind::Range, message)))
    }

    pub(in crate::runtime) fn reference_error<T>(&self, message: impl Into<Rc<str>>) -> Result<T> {
        Err(Control::Throw(
            self.error_value(ErrorKind::Reference, message),
        ))
    }

    pub(in crate::runtime) fn syntax_error<T>(&self, message: impl Into<Rc<str>>) -> Result<T> {
        Err(Control::Throw(self.error_value(ErrorKind::Syntax, message)))
    }

    pub(in crate::runtime) fn error_prototype(&self, kind: ErrorKind) -> &Rc<Object> {
        self.error_prototypes[kind as usize].get_or_init(|| {
            let parent = if kind == ErrorKind::Error {
                self.object_prototype()
            } else {
                self.error_prototype(ErrorKind::Error)
            };
            let object = Object::new(Some(parent.clone()));
            object.define(
                "constructor".into(),
                NativeFunction::error_constructor(kind),
                false,
            );
            object.define("name".into(), Value::String(kind.name().into()), false);
            object.define("message".into(), Value::String("".into()), false);
            if kind == ErrorKind::Error {
                object.define("toString".into(), NativeFunction::error_to_string(), false);
                object.define_accessor(
                    "stack".into(),
                    NativeFunction::error_stack_accessor(self, false),
                    true,
                    false,
                );
                object.define_accessor(
                    "stack".into(),
                    NativeFunction::error_stack_accessor(self, true),
                    false,
                    false,
                );
            }
            object
        })
    }

    pub(in crate::runtime) fn new_suppressed_error(&self, error: Value, suppressed: Value) -> Value {
        let prototype = Prototype::Object(self.error_prototype(ErrorKind::Suppressed).clone());
        let object = self.allocate_error(prototype);
        Self::set_suppressed_errors(&object, error, suppressed);
        Value::Object(object)
    }

    fn set_suppressed_errors(object: &Object, error: Value, suppressed: Value) {
        object.define("error".into(), error, false);
        object.define("suppressed".into(), suppressed, false);
    }

    pub(in crate::runtime) fn construct_error(
        &mut self,
        kind: ErrorKind,
        args: Vec<Value>,
        prototype: Option<Prototype>,
    ) -> Result<Value> {
        let prototype =
            prototype.unwrap_or_else(|| Prototype::Object(self.error_prototype(kind).clone()));
        let object = self.allocate_error(prototype);
        let mut args = args.into_iter();
        let errors =
            (kind == ErrorKind::Aggregate).then(|| args.next().unwrap_or(Value::Undefined));
        let suppressed = (kind == ErrorKind::Suppressed).then(|| {
            (
                args.next().unwrap_or(Value::Undefined),
                args.next().unwrap_or(Value::Undefined),
            )
        });
        if let Some(message) = args.next()
            && !matches!(message, Value::Undefined)
        {
            let text = self.coerce_string(message)?;
            object.define("message".into(), Value::String(text), false);
        }
        if let Some((error, suppressed)) = suppressed {
            Self::set_suppressed_errors(&object, error, suppressed);
            return Ok(Value::Object(object));
        }
        if let Some(options) = args.next()
            && is_object(&options)
            && self.has_string_property(&options, "cause")?
        {
            let cause = self.get(&options, "cause")?;
            object.define("cause".into(), cause, false);
        }
        if let Some(errors) = errors {
            let mut values = Vec::new();
            let mut iterator = self.loop_items(&errors, false)?;
            while let Some(value) = self.next_loop_item(&mut iterator)? {
                self.tick()?;
                values.push(value);
            }
            object.define("errors".into(), self.create_array(values), false);
        }
        Ok(Value::Object(object))
    }

    pub(in crate::runtime) fn format_error(&mut self, receiver: Value) -> Result<Value> {
        if !is_object(&receiver) {
            return self.type_error("Error.prototype.toString requires an object");
        }
        let name = match self.get(&receiver, "name")? {
            Value::Undefined => "Error".into(),
            name => self.coerce_string(name)?,
        };
        let message = match self.get(&receiver, "message")? {
            Value::Undefined => "".into(),
            message => self.coerce_string(message)?,
        };
        let text = match (name.is_empty(), message.is_empty()) {
            (true, _) => message,
            (_, true) => name,
            _ => format!("{name}: {message}").into(),
        };
        Ok(Value::String(text))
    }

    pub(in crate::runtime) fn allocate_error(&self, prototype: Prototype) -> Rc<Object> {
        let mut stack = String::new();
        for frame in self.active_functions.iter().rev() {
            match frame.function.properties.get("name") {
                Some(Value::String(name)) if !name.is_empty() => {
                    let _ = write!(stack, "\n    at {name}");
                }
                _ => stack.push_str("\n    at <anonymous>"),
            }
        }
        Object::error(prototype, stack)
    }

    pub(in crate::runtime) fn get_error_stack(&self, receiver: Value) -> Result<Value> {
        if !is_object(&receiver) {
            return self.type_error("Error.prototype.stack requires an object");
        }
        if let Value::Object(object) = &receiver
            && let Some(stack) = object.error_stack()
        {
            return Ok(Value::String(format!("{receiver}{stack}").into()));
        }
        Ok(Value::Undefined)
    }

    pub(in crate::runtime) fn set_error_stack(&mut self, receiver: Value, value: Value) -> Result<Value> {
        if !is_object(&receiver) || !matches!(value, Value::String(_) | Value::Utf16String(_)) {
            return self.type_error("Error.prototype.stack requires an object and a string");
        }
        let home = Value::Object(self.error_prototype(ErrorKind::Error).clone());
        if Self::strict_eq(&receiver, &home) {
            return self.type_error("cannot write stack on Error.prototype");
        }
        let key = PropertyKey::String("stack".into());
        let written = if self.proxy_target_property(&receiver, &key)?.is_some() {
            reflect_set(self, &receiver, receiver.clone(), key, value)?
        } else {
            define_property(
                self,
                &receiver,
                key,
                PropertyDescriptor {
                    value: Some(value),
                    writable: Some(true),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..Default::default()
                },
            )?
        };
        if !written {
            return self.type_error("cannot write Error stack");
        }
        Ok(Value::Undefined)
    }
}
