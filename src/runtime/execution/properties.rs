//! Property access, mutation, deletion, and prototype tests.

use crate::runtime::{
    Array, Assignment, Context, Control, Env, Expr, FunctionKind, NativeFunction, Object,
    OptionalChainOperation, OptionalChainStep, PrimitiveKind, PropertyKey, PropertyValue,
    Prototype, Rc, Reference, Result, Symbol, Value, Vm, builtins::array, builtins::proxy,
    builtins::reflection, builtins::symbol, builtins::typed_array, is_object, is_string, object,
    ordinary_object, string_units, unsupported,
};

impl Context {
    pub(in crate::runtime) fn primitive_string_has_own_property(
        target: &Value,
        key: &PropertyKey,
    ) -> bool {
        let PropertyKey::String(name) = key else {
            return false;
        };
        is_string(target)
            && (&**name == "length"
                || array::array_index(name)
                    .and_then(|index| string_units(target)?.nth(index as usize))
                    .is_some())
    }

    pub(in crate::runtime) fn write_primitive_property(
        &mut self,
        kind: PrimitiveKind,
        receiver: Value,
        key: PropertyKey,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        let written = if Self::primitive_string_has_own_property(&receiver, &key) {
            false
        } else {
            let prototype = Value::Object(self.primitive_prototype(kind).clone());
            reflection::reflect_set(self, &prototype, receiver, key.clone(), value)?
        };
        if !written && env.borrow().strict {
            return self.type_error(format!("cannot assign to {key}"));
        }
        Ok(())
    }

    pub(in crate::runtime) fn delete_optional_chain(
        &mut self,
        base: &Expr,
        steps: &[OptionalChainStep],
        env: &Env<Value>,
    ) -> Result<Value> {
        let (last, prefix) = steps.split_last().expect("nonempty optional chain");
        let Some((value, receiver)) = crate::vm::resolve_optional_chain(self, base, prefix, env)?
        else {
            return Ok(Value::Bool(true));
        };
        if last.optional && Self::nullish(&value) {
            return Ok(Value::Bool(true));
        }
        let reference = match &last.operation {
            OptionalChainOperation::Member(name) => self.member_reference(value, name, env)?,
            OptionalChainOperation::Index(key) => {
                let key = Vm::eval(self, key, env)?;
                Self::index_reference(value, key)
            }
            OptionalChainOperation::Call(arguments) => {
                let args = self.list(arguments, env)?;
                Vm::call(self, &value, receiver.unwrap_or(Value::Undefined), args)?;
                return Ok(Value::Bool(true));
            }
        };
        self.delete_reference(reference, env)
    }

    pub(in crate::runtime) fn delete_reference(
        &mut self,
        reference: Reference,
        env: &Env<Value>,
    ) -> Result<Value> {
        let (receiver, key) = match reference {
            Reference::Property(receiver, name) => (receiver, PropertyKey::String(name)),
            Reference::Extra(receiver, key) => (receiver, key),
            Reference::ArrayIndex(array, index) => (
                Value::Array(array),
                PropertyKey::String(index.to_string().into()),
            ),
            Reference::Computed(receiver, index, cached) => {
                let key = self.computed_reference_key(&receiver, &index, &cached)?;
                (receiver, key)
            }
            Reference::Super(_) => return self.reference_error("cannot delete a super property"),
            _ => return unsupported("delete of this property kind"),
        };
        if Self::nullish(&receiver) {
            return self.type_error(format!("cannot delete {key}"));
        }
        let deleted = self.delete_property(&receiver, &key)?;
        if !deleted && env.borrow().strict {
            return self.type_error(format!("cannot delete {key}"));
        }
        Ok(Value::Bool(deleted))
    }

    pub(in crate::runtime) fn delete_property(
        &mut self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<bool> {
        if proxy::ProxyState::of(target).is_some() {
            return self.proxy_delete(target, key);
        }
        if PrimitiveKind::of(target).is_some() {
            return Ok(!Self::primitive_string_has_own_property(target, key));
        }
        self.ensure_deferred_own(target, Some(key))?;
        if let Value::Array(array) = target {
            return Ok(array.delete_property(key));
        }
        let backing = self.property_backing(target);
        let Some(object) = ordinary_object(target).or(backing.as_deref()) else {
            return unsupported("delete of a property on this value");
        };
        Ok(object.delete_own_property(key))
    }

    pub(in crate::runtime) fn instanceof_values(
        &mut self,
        candidate: Value,
        constructor: Value,
    ) -> Result<Value> {
        if !is_object(&constructor) {
            return self.type_error("right operand of instanceof is not an object");
        }
        let method = self.get_symbol(&constructor, &Symbol::has_instance())?;
        if !Self::nullish(&method) {
            let value = Vm::call(self, &method, constructor, vec![candidate])?;
            return Ok(Value::Bool(Self::truthy(&value)));
        }
        if !constructor.is_callable() {
            return self.type_error("right operand of instanceof is not callable");
        }
        self.ordinary_has_instance(&constructor, &candidate)
    }

    pub(in crate::runtime) fn ordinary_has_instance(
        &mut self,
        target: &Value,
        candidate: &Value,
    ) -> Result<Value> {
        if !target.is_callable() {
            return Ok(Value::Bool(false));
        }
        if let Value::Function(function) = target
            && let FunctionKind::Bound(bound) = &function.kind
        {
            self.tick()?;
            return self.instanceof_values(candidate.clone(), bound.target.clone());
        }
        if !is_object(&candidate) {
            return Ok(Value::Bool(false));
        }
        let prototype = self.get(target, "prototype")?;
        if !is_object(&prototype) {
            return self.type_error("function has a non-object prototype");
        }
        self.value_has_prototype(candidate, &prototype)
            .map(Value::Bool)
    }

    pub(in crate::runtime) fn in_values(&mut self, key: Value, target: Value) -> Result<Value> {
        if !is_object(&target) {
            return self.type_error("right operand of in must be an object");
        }
        let key = symbol::to_property_key(self, key)?;
        if self.has_proxies
            && let Some(proxy) = self.proxy_on_property_path(&target, &key)?
        {
            return self.proxy_has(&proxy, &key).map(Value::Bool);
        }
        let key = match key {
            PropertyKey::String(name) => name,
            PropertyKey::Symbol(symbol) => {
                return Ok(Value::Bool(
                    self.symbol_property(&target, &symbol).is_some(),
                ));
            }
            key @ PropertyKey::Utf16(_) => {
                self.ensure_deferred_lookup(&target, &key)?;
                return Ok(Value::Bool(self.utf16_property(&target, &key).is_some()));
            }
        };
        self.has_string_property(&target, &key).map(Value::Bool)
    }

    pub(in crate::runtime) fn write_extra(
        &mut self,
        receiver: Value,
        key: PropertyKey,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        if self.has_proxies
            && is_object(&receiver)
            && let Some(target) = self.proxy_on_property_path(&receiver, &key)?
        {
            let success = self.proxy_set(&target, receiver, key.clone(), value)?;
            return if !success && env.borrow().strict {
                self.type_error(format!("cannot assign to {key}"))
            } else {
                Ok(())
            };
        }
        if Self::nullish(&receiver) {
            return self.type_error(format!("cannot set {key}"));
        }
        if let Some(kind) = PrimitiveKind::of(&receiver) {
            return self.write_primitive_property(kind, receiver, key, value, env);
        }
        if matches!(&value, Value::Object(_) | Value::Array(_)) {
            self.heap.record_mutation(&receiver);
        }
        let assignment = if let Value::Array(array) = &receiver {
            self.initialize_array_realm(array);
            array.named_properties().assign_extra(
                &key,
                value,
                array.prototype(),
                array.is_extensible(),
            )
        } else if let Some(backing) = self.property_backing(&receiver) {
            if matches!(&value, Value::Object(_) | Value::Array(_)) {
                self.heap.record_mutation(&Value::Object(backing.clone()));
            }
            backing.assign_extra(&key, value, backing.prototype(), backing.is_extensible())
        } else if let Some(object) = ordinary_object(&receiver) {
            object.assign_extra(&key, value, object.prototype(), object.is_extensible())
        } else {
            return unsupported("assignment to this property of this value");
        };
        match assignment {
            Assignment::Setter(set, value) => {
                Vm::call(self, &set, receiver, vec![value])?;
                Ok(())
            }
            Assignment::ReadOnly if env.borrow().strict => {
                self.type_error(format!("cannot assign to {key}"))
            }
            Assignment::ReadOnly | Assignment::Written => Ok(()),
        }
    }

    fn utf16_property(&self, receiver: &Value, key: &PropertyKey) -> Option<object::Property> {
        if let Some(kind) = PrimitiveKind::of(receiver) {
            return Prototype::Object(self.primitive_prototype(kind).clone()).property_key(key);
        }
        if let Value::Native(function) = receiver
            && self.existing_native_backing(function).is_none()
        {
            return function.default_parent(self).property_key(key);
        }
        self.to_prototype(receiver.clone())
            .ok()
            .flatten()?
            .property_key(key)
    }

    pub(in crate::runtime) fn symbol_property(
        &self,
        receiver: &Value,
        symbol: &Symbol,
    ) -> Option<object::Property> {
        if let Some(object) = ordinary_object(receiver) {
            return object.symbol_property(symbol);
        }
        match receiver {
            Value::Array(array) => {
                self.initialize_array_realm(array);
                array.symbol_property(symbol)
            }
            Value::Native(function) => {
                let backing = self.existing_native_backing(function).or_else(|| {
                    ((NativeFunction::is_array_constructor(receiver)
                        || NativeFunction::is_promise_constructor(receiver)
                        || NativeFunction::is_regexp_constructor(receiver)
                        || NativeFunction::array_buffer_constructor(receiver).is_some()
                        || NativeFunction::typed_constructor(receiver).is_some()
                        || NativeFunction::collection_constructor(receiver).is_some())
                        && *symbol == Symbol::species())
                    .then(|| self.native_backing(receiver))
                    .flatten()
                });
                if let Some(backing) = backing {
                    backing.symbol_property(symbol)
                } else {
                    function.default_parent(self).symbol_property(symbol)
                }
            }
            Value::Promise(promise) => promise
                .backing()
                .unwrap_or_else(|| self.promise_prototype())
                .symbol_property(symbol),
            primitive => self
                .primitive_prototype(PrimitiveKind::of(primitive)?)
                .symbol_property(symbol),
        }
    }

    pub(in crate::runtime) fn get_key(
        &mut self,
        receiver: &Value,
        key: &PropertyKey,
    ) -> Result<Value> {
        match key {
            PropertyKey::String(name) => self.get(receiver, name),
            PropertyKey::Symbol(symbol) => self.get_symbol(receiver, symbol),
            PropertyKey::Utf16(_) => {
                if self.has_proxies
                    && !Self::nullish(receiver)
                    && let Some(target) = self.proxy_on_property_path(receiver, key)?
                {
                    return self.proxy_get(&target, receiver, key);
                }
                if Self::nullish(receiver) {
                    return self.type_error(format!("cannot read {key}"));
                }
                self.ensure_deferred_lookup(receiver, key)?;
                match self.utf16_property(receiver, key) {
                    Some(property) => self.read_property_value(receiver, property.value),
                    None => Ok(Value::Undefined),
                }
            }
        }
    }

    pub(in crate::runtime) fn get_symbol(
        &mut self,
        receiver: &Value,
        symbol: &Symbol,
    ) -> Result<Value> {
        if self.has_proxies && !Self::nullish(receiver) {
            let key = PropertyKey::Symbol(symbol.clone());
            if let Some(target) = self.proxy_on_property_path(receiver, &key)? {
                return self.proxy_get(&target, receiver, &key);
            }
        }
        if Self::nullish(receiver) {
            return self.type_error(format!("cannot read {symbol}"));
        }
        match self.symbol_property(receiver, symbol) {
            Some(property) => self.read_property_value(receiver, property.value),
            None => Ok(Value::Undefined),
        }
    }

    pub(in crate::runtime) fn write_object_property(
        &mut self,
        object: &Object,
        receiver: &Value,
        name: &Rc<str>,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        if self.ignores_legacy_function_write(receiver, receiver, name) {
            return Ok(());
        }
        if let Some(view) = object.typed_array_state()
            && let Some(index) = typed_array::numeric_index(name)
        {
            if !view.immutable() {
                return view.set_element(self, index, value);
            }
            if env.borrow().strict {
                return self.type_error(format!("cannot assign to {name}"));
            }
            return Ok(());
        }
        if let Some(success) = object.inherited_numeric_assignment(name) {
            if !success && env.borrow().strict {
                return self.type_error(format!("cannot assign to {name}"));
            }
            return Ok(());
        }
        match object.assign(name, value) {
            Assignment::Setter(set, value) => {
                Vm::call(self, &set, receiver.clone(), vec![value])?;
                Ok(())
            }
            Assignment::ReadOnly if env.borrow().strict => {
                self.type_error(format!("cannot assign to {name}"))
            }
            Assignment::ReadOnly | Assignment::Written => Ok(()),
        }
    }

    pub(in crate::runtime) fn write_array_property(
        &mut self,
        array: &Rc<Array>,
        name: Rc<str>,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        if self.has_proxies {
            let receiver = Value::Array(array.clone());
            let key = PropertyKey::String(name.clone());
            if let Some(proxy) = self.proxy_on_property_path(&receiver, &key)? {
                let success = self.proxy_set(&proxy, receiver, key, value)?;
                return if !success && env.borrow().strict {
                    self.type_error(format!("cannot assign to {name}"))
                } else {
                    Ok(())
                };
            }
        }
        if !array.assign_property(self, name.clone(), value)? && env.borrow().strict {
            return self.type_error(format!("cannot assign to {name}"));
        }
        Ok(())
    }

    pub(in crate::runtime) fn read_object_property(
        &mut self,
        object: &Object,
        receiver: &Value,
        name: &str,
    ) -> Result<Value> {
        match object.property(name).map(|property| property.value) {
            Some(property) => self.read_property_value(receiver, property),
            None => Ok(Value::Undefined),
        }
    }

    #[inline]
    pub(in crate::runtime) fn read_property_value(
        &mut self,
        receiver: &Value,
        property: PropertyValue,
    ) -> Result<Value> {
        match property {
            PropertyValue::Accessor { get: Some(get), .. } => {
                Vm::call(self, &get, receiver.clone(), Vec::new())
            }
            PropertyValue::Data(value) => Ok(value),
            PropertyValue::ModuleBinding(env, name) => env
                .borrow()
                .initialized_local(&name)
                .ok_or_else(|| Control::Throw(self.uninitialized_binding_error(&name))),
            property => Ok(property.inspect()),
        }
    }
}
