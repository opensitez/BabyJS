use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use crate::vm::Scope;

use crate::runtime::{
    Context, Env, Function, FunctionKind, Object, Result, Value, execution::arguments,
    object::PropertyValue,
};

pub(in crate::runtime) struct PreparedInvocation {
    pub(in crate::runtime) environment: Env<Value>,
    pub(in crate::runtime) legacy_arguments: Option<InvocationArguments>,
}

pub(in crate::runtime) struct InvocationArguments {
    values: Vec<Value>,
    simple_parameters: Option<Weak<RefCell<Scope<Value>>>>,
}

impl InvocationArguments {
    pub(in crate::runtime) fn new(values: Vec<Value>, simple_parameters: Option<&Env<Value>>) -> Self {
        Self {
            values,
            simple_parameters: simple_parameters.map(Rc::downgrade),
        }
    }

    fn snapshot(&self, context: &Context, function: &Rc<Function>) -> Value {
        let Some(scope) = self.simple_parameters.as_ref().and_then(Weak::upgrade) else {
            return arguments::create_snapshot(context, function, &self.values);
        };
        let scope = scope.borrow();
        let parameters = &function.definition.params;
        let mut values = self.values.clone();
        for (index, (name, value)) in parameters.iter().zip(&mut values).enumerate() {
            if !parameters[index + 1..].contains(name)
                && let Some(current) = scope.initialized_local(name)
            {
                *value = current;
            }
        }
        arguments::create_snapshot(context, function, &values)
    }
}

pub(in crate::runtime) struct ActiveFunction {
    pub(in crate::runtime) function: Rc<Function>,
    arguments: Option<InvocationArguments>,
    has_caller: bool,
}

impl Function {
    pub(in crate::runtime) fn permits_legacy_reflection(&self) -> bool {
        !self.strict
            && !self.definition.arrow
            && !self.definition.is_async
            && !self.definition.is_generator
            && matches!(self.kind, FunctionKind::Ordinary { .. })
    }
}

impl Context {
    pub(in crate::runtime) fn with_active_function<T>(
        &mut self,
        function: Rc<Function>,
        arguments: Option<InvocationArguments>,
        operation: impl FnOnce(&mut Self) -> T,
    ) -> T {
        self.active_functions.push(ActiveFunction {
            function,
            arguments,
            has_caller: self.active_functions.len() > self.active_function_boundary,
        });
        let result = operation(self);
        self.active_functions.pop();
        result
    }

    pub(in crate::runtime) fn with_legacy_caller_boundary<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let boundary = std::mem::replace(
            &mut self.active_function_boundary,
            self.active_functions.len(),
        );
        let result = operation(self);
        self.active_function_boundary = boundary;
        result
    }

    pub(in crate::runtime) fn read_legacy_function_property(
        &mut self,
        target: &Value,
        receiver: &Value,
        key: &str,
    ) -> Option<Result<Value>> {
        let function = self
            .legacy_function_accessor(target, receiver, key, true)?
            .clone();
        let realm = function.realm.clone().expect("legacy accessor has a realm");
        Some(self.with_host_realm(&realm, |context| {
            let Some(index) = context
                .active_functions
                .iter()
                .rposition(|frame| Rc::ptr_eq(&frame.function, &function))
            else {
                return Ok(Value::Null);
            };
            if key == "arguments" {
                let arguments = context.active_functions[index].arguments.as_ref();
                return Ok(arguments
                    .map(|arguments| arguments.snapshot(context, &function))
                    .unwrap_or(Value::Null));
            }
            let caller = context.active_functions[index]
                .has_caller
                .then(|| &context.active_functions[index - 1])
                .filter(|frame| !frame.function.strict);
            Ok(caller.map_or(Value::Null, |frame| Value::Function(frame.function.clone())))
        }))
    }

    pub(in crate::runtime) fn ignores_legacy_function_write(
        &self,
        target: &Value,
        receiver: &Value,
        key: &str,
    ) -> bool {
        self.legacy_function_accessor(target, receiver, key, false)
            .is_some()
    }

    fn legacy_function_accessor<'a>(
        &self,
        target: &Value,
        receiver: &'a Value,
        key: &str,
        getter: bool,
    ) -> Option<&'a Rc<Function>> {
        if !matches!(key, "caller" | "arguments") {
            return None;
        }
        let Value::Function(function) = receiver else {
            return None;
        };
        if !function.permits_legacy_reflection() {
            return None;
        }
        let mut holder = self.to_prototype(target.clone()).ok()?;
        while let Some(current) = holder {
            if let Some(property) = current.own_property(key) {
                // Keep the canonical %ThrowTypeError% descriptor visible to
                // reflection. Only its use as this inherited accessor is legacy.
                if !current.backing().is_some_and(Object::is_function_prototype) {
                    return None;
                }
                let PropertyValue::Accessor { get, set } = property.value else {
                    return None;
                };
                let Value::Native(accessor) = (if getter { get } else { set })? else {
                    return None;
                };
                return accessor
                    .restricted_function_property_realm()?
                    .ptr_eq(function.realm.as_ref()?)
                    .then_some(function);
            }
            holder = current.prototype();
        }
        None
    }
}
