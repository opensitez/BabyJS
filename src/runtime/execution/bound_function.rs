use std::{cell::OnceCell, rc::Rc};

use crate::runtime::{
    Context, Function, FunctionKind, Object, PropertyKey, Result, Value, object::Prototype,
};
use crate::Vm;

pub(in crate::runtime) const MAX_BOUND_CALL_LAYERS: usize = 128;

pub(in crate::runtime) struct BoundFunction {
    pub(in crate::runtime) target: Value,
    pub(in crate::runtime) receiver: Value,
    pub(in crate::runtime) arguments: Vec<Value>,
    pub(in crate::runtime) constructable: bool,
}

impl BoundFunction {
    pub(in crate::runtime) fn prepend_arguments(&self, arguments: Vec<Value>) -> Vec<Value> {
        if self.arguments.is_empty() {
            return arguments;
        }
        let mut combined = Vec::with_capacity(self.arguments.len() + arguments.len());
        combined.extend(self.arguments.iter().cloned());
        combined.extend(arguments);
        combined
    }
}

impl Context {
    /// Normalize same-realm bound wrappers only if their terminal target can
    /// consume a prepared tail call. Fallback keeps the evaluated call intact.
    pub(in crate::runtime) fn prepare_tail_target(
        &mut self,
        call: &mut crate::TailCall<Value>,
    ) -> Result<bool> {
        let mut target = &call.function;
        let mut bindings = Vec::new();
        let function = loop {
            let Value::Function(function) = target else {
                return Ok(false);
            };
            if function
                .realm
                .as_ref()
                .is_some_and(|realm| !realm.ptr_eq(&Rc::downgrade(&self.realm_anchor)))
            {
                return Ok(false);
            }
            match &function.kind {
                FunctionKind::Bound(binding) if bindings.len() < MAX_BOUND_CALL_LAYERS => {
                    bindings.push(binding.as_ref());
                    target = &binding.target;
                }
                FunctionKind::Ordinary { .. } | FunctionKind::Method
                    if !function.definition.is_async && !function.definition.is_generator =>
                {
                    break function;
                }
                _ => return Ok(false),
            }
        };
        if bindings.is_empty() {
            return Ok(true);
        }
        let function = function.clone();
        for binding in bindings {
            self.tick()?;
            call.args = binding.prepend_arguments(std::mem::take(&mut call.args));
            call.receiver = binding.receiver.clone();
        }
        call.function = Value::Function(function);
        Ok(true)
    }

    pub(in crate::runtime) fn bind_function(
        &mut self,
        target: Value,
        receiver: Value,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        if !target.is_callable() {
            return self.type_error("bind requires a callable receiver");
        }
        let prototype = self.prototype_value(&target)?;
        let prototype = self.to_prototype(prototype)?;
        let properties = Object::with_prototype(prototype);
        let own_length = match &target {
            Value::Function(function) => function.properties.own_property("length").is_some(),
            Value::Native(function) => self
                .existing_native_backing(function)
                .is_none_or(|backing| backing.own_property("length").is_some()),
            _ => self
                .proxy_target_property(&target, &PropertyKey::String("length".into()))?
                .is_some(),
        };
        let length = if own_length {
            match self.get(&target, "length")? {
                Value::Number(length) => (length.trunc() - arguments.len() as f64).max(0.0),
                _ => 0.0,
            }
        } else {
            0.0
        };
        let name = self.get(&target, "name")?;
        let mut bound_name: Vec<_> = "bound ".encode_utf16().collect();
        if crate::runtime::is_string(&name) {
            crate::runtime::append_utf16(&mut bound_name, &name);
        }
        properties.define_read_only("length".into(), Value::Number(length));
        properties.define_read_only("name".into(), crate::runtime::utf16_value(bound_name.into()));
        let constructable = crate::runtime::execution::class::is_superclass_constructor(&target);
        Ok(self.allocate_bound_function(target, receiver, arguments, properties, constructable))
    }

    pub(in crate::runtime) fn allocate_anonymous_bound_function(
        &self,
        target: Value,
        receiver: Value,
        length: u8,
    ) -> Value {
        let properties =
            Object::with_prototype(Some(Prototype::Function(self.function_prototype().clone())));
        properties.define_read_only("length".into(), Value::Number(length.into()));
        properties.define_read_only("name".into(), Value::String("".into()));
        self.allocate_bound_function(target, receiver, Vec::new(), properties, false)
    }

    fn allocate_bound_function(
        &self,
        target: Value,
        receiver: Value,
        arguments: Vec<Value>,
        properties: Rc<Object>,
        constructable: bool,
    ) -> Value {
        Value::Function(Rc::new(Function {
            realm: self.host_function_realm(),
            definition: self.function_prototype().definition.clone(),
            environment: self.global.clone(),
            properties,
            kind: FunctionKind::Bound(Box::new(BoundFunction {
                target,
                receiver,
                arguments,
                constructable,
            })),
            strict: false,
            needs_arguments: OnceCell::new(),
        }))
    }
}
