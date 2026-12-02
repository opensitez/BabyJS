use crate::runtime::{Context, FunctionKind, Result, Value};
use crate::syntax::{EvalSource, compile_dynamic_function, parsed_function_source};

use crate::runtime::execution::function_realm::FunctionFlavor;

impl Context {
    pub(in crate::runtime) fn create_dynamic_function(
        &mut self,
        flavor: Option<FunctionFlavor>,
        args: Vec<Value>,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let body_argument = args.next_back();
        let mut parameters = String::new();
        for (index, value) in args.enumerate() {
            let text = self.coerce_string(value)?;
            if index != 0 {
                parameters.push(',');
            }
            parameters.push_str(&text);
        }
        let body = body_argument
            .map(|value| self.coerce_string(value))
            .transpose()?
            .unwrap_or_else(|| "".into());
        let is_async = matches!(
            flavor,
            Some(FunctionFlavor::Async | FunctionFlavor::AsyncGenerator)
        );
        let is_generator = matches!(
            flavor,
            Some(FunctionFlavor::Generator | FunctionFlavor::AsyncGenerator)
        );
        let source_id = self.next_source_id();
        let (definition, source) = match compile_dynamic_function(
            &parameters,
            &body,
            is_async,
            is_generator,
            source_id,
            self.source_instrumentation(),
        ) {
            Ok(parsed) => parsed,
            Err(message) => return self.syntax_error(message),
        };
        let prototype = if new_target.is_some() {
            Some(self.prototype_from_constructor(new_target, |context| {
                context.function_parent(&definition)
            })?)
        } else {
            None
        };
        self.register_source(&source, &definition.body, source_id);
        let environment = if let Some(referrer) = &self.active_module_referrer {
            // Dynamic functions use globals for name resolution, while import()
            // still uses the source record at the call to the constructor.
            let environment = crate::scope(Some(&self.global), false);
            environment.borrow_mut().module_referrer = Some(referrer.clone());
            environment
        } else {
            self.global.clone()
        };
        let function = Self::allocate_function(&definition, &environment, Some(self), Some(source));
        if let Some(prototype) = prototype
            && let Value::Function(function) = &function
        {
            function.properties.set_prototype(Some(prototype));
        }
        Ok(function)
    }

    pub(in crate::runtime) fn function_source(&self, receiver: Value) -> Result<Value> {
        let parsed_source = match &receiver {
            Value::Native(function) => {
                return Ok(Value::String(
                    native_source(function.name_length().0).into(),
                ));
            }
            Value::Function(function) => match &function.kind {
                FunctionKind::Ordinary {
                    source: Some(source),
                } => return Ok(Value::String(source.clone())),
                FunctionKind::Ordinary { source: None } | FunctionKind::Method => {
                    parsed_function_source(&function.definition)
                }
                FunctionKind::Class(class) => class.source.clone(),
                FunctionKind::Bound(_) => None,
            },
            _ => None,
        };
        if let Some(source) = parsed_source {
            return Ok(match source.text() {
                EvalSource::Utf8(source) => Value::String(source.into()),
                EvalSource::Utf16(source) => crate::runtime::utf16_value(source.into()),
            });
        }
        if receiver.is_callable() {
            return Ok(Value::String("function () { [native code] }".into()));
        }
        self.type_error("Function.prototype.toString requires a callable receiver")
    }
}

fn native_source(name: &str) -> String {
    let (prefix, property) = match name.split_once(' ') {
        Some(("get", property)) => ("get ", property),
        Some(("set", property)) => ("set ", property),
        _ => ("", name),
    };
    let is_identifier = property.bytes().enumerate().all(|(index, byte)| {
        byte.is_ascii_alphabetic()
            || matches!(byte, b'_' | b'$')
            || (index > 0 && byte.is_ascii_digit())
    });
    if is_identifier || property.starts_with("[Symbol.") {
        format!("function {prefix}{property}() {{ [native code] }}")
    } else {
        format!("function {prefix}[{property:?}]() {{ [native code] }}")
    }
}
