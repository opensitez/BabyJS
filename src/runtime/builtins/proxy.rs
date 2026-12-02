use std::{cell::RefCell, collections::HashSet};

use crate::Vm;

use crate::runtime::{
    Context, Object, PropertyKey, Result, Value,
    builtins::reflection::{self, same_value},
    collector::Edge,
    is_object,
    object::{Property, PropertyDescriptor, PropertyValue, Prototype},
    primitive::PrimitiveKind,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ProxyBuiltin {
    Constructor,
    Revocable,
}

impl ProxyBuiltin {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Constructor => "Proxy",
            Self::Revocable => "revocable",
        }
    }

    pub(in crate::runtime) fn call(self, context: &mut Context, args: Vec<Value>) -> Result<Value> {
        if self == Self::Constructor {
            return context.type_error("Proxy must be called with new");
        }
        let proxy = context.create_proxy(args)?;
        let revocable = RefCell::new(Some(proxy.clone()));
        let revoke = context.host_function("", 0, move |_, _, _| {
            if let Some(proxy) = revocable.borrow_mut().take() {
                ProxyState::of(&proxy)
                    .expect("Proxy constructor result")
                    .revoke();
            }
            Ok(Value::Undefined)
        });
        let result = context.ordinary_object();
        result.define("proxy".into(), proxy, true);
        result.define("revoke".into(), revoke, true);
        Ok(Value::Object(result))
    }
}

pub(in crate::runtime) struct ProxyState {
    target_and_handler: RefCell<Option<(Value, Value)>>,
    callable: bool,
    constructor: bool,
}

impl ProxyState {
    pub(in crate::runtime) fn new(target: Value, handler: Value) -> Self {
        Self {
            callable: target.is_callable(),
            constructor: crate::runtime::execution::class::is_superclass_constructor(&target),
            target_and_handler: RefCell::new(Some((target, handler))),
        }
    }

    pub(in crate::runtime) fn of(value: &Value) -> Option<&Self> {
        match value {
            Value::Object(object) => object.proxy_state(),
            _ => None,
        }
    }

    pub(in crate::runtime) fn visit_edges(&self, mut visit: impl FnMut(Edge<'_>)) {
        if let Some((target, handler)) = &*self.target_and_handler.borrow() {
            for value in [target, handler] {
                if let Some(edge) = Edge::from_value(value) {
                    visit(edge);
                }
            }
        }
    }

    pub(in crate::runtime) fn revoke(&self) {
        self.target_and_handler.borrow_mut().take();
    }

    pub(in crate::runtime) fn callable(&self) -> bool {
        self.callable
    }

    pub(in crate::runtime) fn constructor(&self) -> bool {
        self.constructor
    }

    fn target_and_handler(&self, context: &Context) -> Result<(Value, Value)> {
        match &*self.target_and_handler.borrow() {
            Some(pair) => Ok(pair.clone()),
            None => context.type_error("cannot operate on a revoked Proxy"),
        }
    }

    pub(in crate::runtime) fn target_for_realm(&self, context: &Context) -> Result<Value> {
        self.target_and_handler(context).map(|(target, _)| target)
    }

    fn trap(&self, context: &mut Context, name: &str) -> Result<Trap> {
        context.tick()?;
        let (target, handler) = self.target_and_handler(context)?;
        let method = context.nested_proxy_operation(|context| context.get(&handler, name))?;
        let method = if Context::nullish(&method) {
            None
        } else if method.is_callable() {
            Some(method)
        } else {
            return context.type_error("Proxy trap must be callable");
        };
        Ok(Trap {
            target,
            handler,
            method,
        })
    }
}

struct Trap {
    target: Value,
    handler: Value,
    method: Option<Value>,
}

impl Trap {
    fn call<const N: usize>(&self, context: &mut Context, args: [Value; N]) -> Result<Value> {
        let mut arguments = Vec::with_capacity(N + 1);
        arguments.push(self.target.clone());
        arguments.extend(args);
        context.nested_proxy_operation(|context| {
            Vm::call(
                context,
                self.method.as_ref().expect("a Proxy trap is available"),
                self.handler.clone(),
                arguments,
            )
        })
    }
}

impl Context {
    fn nested_proxy_operation<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if self.proxy_depth >= 128 {
            return self.range_error("Proxy operation nesting limit");
        }
        self.proxy_depth += 1;
        let result = operation(self);
        self.proxy_depth -= 1;
        result
    }
    pub(in crate::runtime) fn proxy_call(
        &mut self,
        target: &Value,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let mut target = target.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "apply")?;
            if trap.method.is_some() {
                return trap.call(self, [receiver, self.create_array(args)]);
            }
            target = trap.target;
        }
        Vm::call(self, &target, receiver, args)
    }

    pub(in crate::runtime) fn proxy_construct(
        &mut self,
        target: &Value,
        new_target: &Value,
        args: Vec<Value>,
        depth: usize,
    ) -> Result<Value> {
        let mut target = target.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "construct")?;
            if trap.method.is_some() {
                let value = trap.call(self, [self.create_array(args), new_target.clone()])?;
                if !is_object(&value) {
                    return self.type_error("construct trap must return an object");
                }
                return Ok(value);
            }
            target = trap.target;
        }
        self.construct_value(&target, Some(new_target), args, depth)
    }

    pub(in crate::runtime) fn is_array_value(&mut self, value: &Value) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            self.tick()?;
            target = proxy.target_and_handler(self)?.0;
        }
        Ok(matches!(target, Value::Array(_)))
    }

    pub(in crate::runtime) fn create_proxy(&mut self, args: Vec<Value>) -> Result<Value> {
        let mut args = args.into_iter();
        let target = args.next().unwrap_or(Value::Undefined);
        let handler = args.next().unwrap_or(Value::Undefined);
        if !is_object(&target) || !is_object(&handler) {
            return self.type_error("Proxy requires an object target and handler");
        }
        let proxy = Value::Object(Object::proxy(ProxyState::new(target, handler)));
        self.has_proxies = true;
        self.heap.record_mutation(&proxy);
        Ok(proxy)
    }

    pub(in crate::runtime) fn proxy_on_property_path(
        &self,
        value: &Value,
        key: &PropertyKey,
    ) -> Result<Option<Value>> {
        let mut cursor = if let Some(kind) = PrimitiveKind::of(value) {
            if Self::primitive_string_has_own_property(value, key) {
                return Ok(None);
            }
            Some(Prototype::Object(self.primitive_prototype(kind).clone()))
        } else {
            self.to_prototype(value.clone())?
        };
        while let Some(object) = cursor {
            if matches!(&object, Prototype::Object(object) if object.proxy_state().is_some()) {
                return Ok(Some(object.into_value()));
            }
            if object.stops_property_lookup(key) {
                break;
            }
            cursor = object.prototype();
        }
        Ok(None)
    }

    pub(in crate::runtime) fn has_proxy_in_chain(&self, value: &Value) -> Result<bool> {
        let mut cursor = self.to_prototype(value.clone())?;
        while let Some(object) = cursor {
            if matches!(&object, Prototype::Object(object) if object.proxy_state().is_some()) {
                return Ok(true);
            }
            cursor = object.prototype();
        }
        Ok(false)
    }

    pub(in crate::runtime) fn proxy_enumerable_keys(&mut self, value: &Value) -> Result<Vec<Value>> {
        let mut visited = HashSet::new();
        let mut keys = Vec::new();
        let mut target = value.clone();
        while !matches!(target, Value::Null) {
            self.tick()?;
            for key in self.proxy_own_keys(&target)? {
                if matches!(key, PropertyKey::Symbol(_)) || visited.contains(&key) {
                    continue;
                }
                if let Some(property) = self.proxy_target_property(&target, &key)? {
                    visited.insert(key.clone());
                    if property.enumerable {
                        keys.push(key.into_value());
                    }
                }
            }
            target = self.prototype_value(&target)?;
        }
        Ok(keys)
    }

    pub(in crate::runtime) fn proxy_get_prototype(&mut self, value: &Value) -> Result<Value> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "getPrototypeOf")?;
            if trap.method.is_some() {
                let result = trap.call(self, [])?;
                if !is_object(&result) && !matches!(result, Value::Null) {
                    return self.type_error("getPrototypeOf trap must return an object or null");
                }
                if !self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?
                    && !same_value(
                        &result,
                        &self.nested_proxy_operation(|context| {
                            context.prototype_value(&trap.target)
                        })?,
                    )
                {
                    return self.type_error(
                        "getPrototypeOf trap changed a non-extensible target's prototype",
                    );
                }
                return Ok(result);
            }
            target = trap.target;
        }
        self.prototype_value(&target)
    }

    pub(in crate::runtime) fn proxy_set_prototype(
        &mut self,
        value: &Value,
        prototype: Option<Prototype>,
    ) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "setPrototypeOf")?;
            if trap.method.is_some() {
                let proposed = prototype.clone().map_or(Value::Null, Prototype::into_value);
                if !Self::truthy(&trap.call(self, [proposed.clone()])?) {
                    return Ok(false);
                }
                if !self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?
                    && !same_value(
                        &proposed,
                        &self.nested_proxy_operation(|context| {
                            context.prototype_value(&trap.target)
                        })?,
                    )
                {
                    return self
                        .type_error("setPrototypeOf trap cannot change a non-extensible target");
                }
                return Ok(true);
            }
            target = trap.target;
        }
        self.set_object_prototype(&target, prototype)
    }

    pub(in crate::runtime) fn is_extensible(&mut self, value: &Value) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "isExtensible")?;
            if trap.method.is_some() {
                let reported = Self::truthy(&trap.call(self, [])?);
                if reported
                    != self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?
                {
                    return self.type_error("isExtensible trap disagrees with its target");
                }
                return Ok(reported);
            }
            target = trap.target;
        }
        crate::runtime::builtins::reflection::object_extensibility(self, &target, false)
    }

    pub(in crate::runtime) fn prevent_extensions(&mut self, value: &Value) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "preventExtensions")?;
            if trap.method.is_some() {
                let result = Self::truthy(&trap.call(self, [])?);
                if result
                    && self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?
                {
                    return self.type_error("preventExtensions trap left its target extensible");
                }
                return Ok(result);
            }
            target = trap.target;
        }
        crate::runtime::builtins::reflection::object_extensibility(self, &target, true).map(|extensible| !extensible)
    }

    pub(in crate::runtime) fn proxy_get(
        &mut self,
        value: &Value,
        receiver: &Value,
        key: &PropertyKey,
    ) -> Result<Value> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "get")?;
            if trap.method.is_some() {
                let result = trap.call(self, [key.clone().into_value(), receiver.clone()])?;
                if let Some(property) = self.proxy_target_property(&trap.target, key)?
                    && !property.configurable
                {
                    match property.value {
                        PropertyValue::Data(actual)
                            if !property.writable && !same_value(&result, &actual) =>
                        {
                            return self.type_error("get trap changed a frozen data property");
                        }
                        PropertyValue::Accessor { get: None, .. }
                            if !matches!(result, Value::Undefined) =>
                        {
                            return self.type_error("get trap changed a getterless property");
                        }
                        _ => {}
                    }
                }
                return Ok(result);
            }
            target = trap.target;
        }
        self.nested_proxy_operation(|context| {
            context.get_object_property_with_receiver(&target, receiver, key)
        })
    }

    pub(in crate::runtime) fn proxy_has(&mut self, value: &Value, key: &PropertyKey) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "has")?;
            if trap.method.is_some() {
                let result = Self::truthy(&trap.call(self, [key.clone().into_value()])?);
                if !result
                    && let Some(property) = self.proxy_target_property(&trap.target, key)?
                    && (!property.configurable
                        || !self.nested_proxy_operation(|context| {
                            context.is_extensible(&trap.target)
                        })?)
                {
                    return self.type_error("has trap hid a protected property");
                }
                return Ok(result);
            }
            target = trap.target;
        }
        self.nested_proxy_operation(|context| context.has_object_property(&target, key))
    }

    pub(in crate::runtime) fn proxy_delete(&mut self, value: &Value, key: &PropertyKey) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "deleteProperty")?;
            if trap.method.is_some() {
                let result = Self::truthy(&trap.call(self, [key.clone().into_value()])?);
                if result
                    && let Some(property) = self.proxy_target_property(&trap.target, key)?
                    && (!property.configurable
                        || !self.nested_proxy_operation(|context| {
                            context.is_extensible(&trap.target)
                        })?)
                {
                    return self.type_error(
                        "deleteProperty trap reported deletion of a protected property",
                    );
                }
                return Ok(result);
            }
            target = trap.target;
        }
        self.delete_property(&target, key)
    }

    pub(in crate::runtime) fn proxy_set(
        &mut self,
        value: &Value,
        receiver: Value,
        key: PropertyKey,
        value_to_set: Value,
    ) -> Result<bool> {
        let mut target = value.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "set")?;
            if trap.method.is_some() {
                let reported = trap.call(
                    self,
                    [key.clone().into_value(), value_to_set.clone(), receiver],
                )?;
                if !Self::truthy(&reported) {
                    return Ok(false);
                }
                if let Some(property) = self.proxy_target_property(&trap.target, &key)?
                    && !property.configurable
                {
                    match property.value {
                        PropertyValue::Data(actual)
                            if !property.writable && !same_value(&value_to_set, &actual) =>
                        {
                            return self
                                .type_error("set trap cannot change a frozen data property");
                        }
                        PropertyValue::Accessor { set: None, .. } => {
                            return self
                                .type_error("set trap cannot assign to a setterless property");
                        }
                        _ => {}
                    }
                }
                return Ok(true);
            }
            target = trap.target;
        }
        self.nested_proxy_operation(|context| {
            reflection::reflect_set(context, &target, receiver, key, value_to_set)
        })
    }

    pub(in crate::runtime) fn proxy_target_property(
        &mut self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<Option<Property>> {
        let mut target = target.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "getOwnPropertyDescriptor")?;
            if trap.method.is_none() {
                target = trap.target;
                continue;
            }
            let result = trap.call(self, [key.clone().into_value()])?;
            if !is_object(&result) && !matches!(result, Value::Undefined) {
                return self.type_error("Proxy property descriptor must be an object or undefined");
            }
            let existing = self.nested_proxy_operation(|context| {
                context.proxy_target_property(&trap.target, key)
            })?;
            if matches!(result, Value::Undefined) {
                if let Some(existing) = existing
                    && (!existing.configurable
                        || !self.nested_proxy_operation(|context| {
                            context.is_extensible(&trap.target)
                        })?)
                {
                    return self.type_error("Proxy descriptor trap hid a protected property");
                }
                return Ok(None);
            }
            let extensible =
                self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?;
            let mut desc = reflection::to_property_descriptor(self, &result)?;
            if desc.is_accessor() {
                desc.get.get_or_insert(None);
                desc.set.get_or_insert(None);
            } else {
                desc.value.get_or_insert(Value::Undefined);
                desc.writable.get_or_insert(false);
            }
            desc.enumerable.get_or_insert(false);
            desc.configurable.get_or_insert(false);
            self.check_proxy_descriptor(extensible, existing.as_ref(), &desc)?;
            let value = if desc.is_accessor() {
                PropertyValue::Accessor {
                    get: desc.get.flatten(),
                    set: desc.set.flatten(),
                }
            } else {
                PropertyValue::Data(desc.value.unwrap_or(Value::Undefined))
            };
            return Ok(Some(Property {
                value,
                enumerable: desc.enumerable.unwrap_or(false),
                configurable: desc.configurable.unwrap_or(false),
                writable: desc.writable.unwrap_or(false),
            }));
        }
        self.ensure_deferred_own(&target, Some(key))?;
        let object = self
            .to_prototype(target.clone())?
            .expect("Proxy target is an object");
        object
            .own_property_key(key)
            .map(|value| reflection::reflected_property(self, value))
            .transpose()
    }

    pub(in crate::runtime) fn proxy_define(
        &mut self,
        target: &Value,
        key: PropertyKey,
        desc: PropertyDescriptor,
    ) -> Result<bool> {
        let mut target = target.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "defineProperty")?;
            if trap.method.is_none() {
                target = trap.target;
                continue;
            }
            let object = self.ordinary_object();
            for (name, field) in [
                ("value", desc.value.clone()),
                ("writable", desc.writable.map(Value::Bool)),
                (
                    "get",
                    desc.get
                        .clone()
                        .map(|field| field.unwrap_or(Value::Undefined)),
                ),
                (
                    "set",
                    desc.set
                        .clone()
                        .map(|field| field.unwrap_or(Value::Undefined)),
                ),
                ("enumerable", desc.enumerable.map(Value::Bool)),
                ("configurable", desc.configurable.map(Value::Bool)),
            ] {
                if let Some(field) = field {
                    object.define(name.into(), field, true);
                }
            }
            let result = trap.call(self, [key.clone().into_value(), Value::Object(object)])?;
            if !Self::truthy(&result) {
                return Ok(false);
            }
            let existing = self.proxy_target_property(&trap.target, &key)?;
            let extensible =
                self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?;
            self.check_proxy_descriptor(extensible, existing.as_ref(), &desc)?;
            return Ok(true);
        }
        reflection::define_property(self, &target, key, desc)
    }

    fn check_proxy_descriptor(
        &self,
        extensible: bool,
        existing: Option<&Property>,
        desc: &PropertyDescriptor,
    ) -> Result<()> {
        let Some(existing) = existing else {
            if !extensible || desc.configurable == Some(false) {
                return self.type_error("Proxy descriptor cannot report this new property");
            }
            return Ok(());
        };
        if !existing.allows_update(desc)
            || (existing.configurable && desc.configurable == Some(false))
            || (!existing.configurable && existing.writable && desc.writable == Some(false))
        {
            return self.type_error("Proxy descriptor is incompatible with the target property");
        }
        Ok(())
    }

    pub(in crate::runtime) fn proxy_own_keys(&mut self, target: &Value) -> Result<Vec<PropertyKey>> {
        let mut target = target.clone();
        while let Some(proxy) = ProxyState::of(&target) {
            let trap = proxy.trap(self, "ownKeys")?;
            if trap.method.is_none() {
                target = trap.target;
                continue;
            }
            let result = trap.call(self, [])?;
            if !is_object(&result) {
                return self.type_error("Proxy ownKeys trap must return an object");
            }
            let (result, length) = crate::runtime::builtins::array::array_like(self, result)?;
            let mut keys = Vec::new();
            for index in 0..length {
                self.tick()?;
                let value = self.get(&result, &index.to_string())?;
                if !matches!(
                    value,
                    Value::String(_) | Value::Utf16String(_) | Value::Symbol(_)
                ) {
                    return self.type_error("Proxy ownKeys result contains an invalid key");
                }
                keys.push(PropertyKey::from_value(&value));
            }
            let mut reported: HashSet<_> = keys.iter().cloned().collect();
            if reported.len() != keys.len() {
                return self.type_error("Proxy ownKeys result contains a duplicate");
            }
            let extensible =
                self.nested_proxy_operation(|context| context.is_extensible(&trap.target))?;
            let target_keys =
                self.nested_proxy_operation(|context| context.proxy_own_keys(&trap.target))?;
            let mut required = Vec::new();
            for key in target_keys {
                let protected = self
                    .proxy_target_property(&trap.target, &key)?
                    .is_some_and(|property| !property.configurable);
                if protected || !extensible {
                    required.push(key);
                }
            }
            for key in required {
                if !reported.remove(&key) {
                    return self.type_error("Proxy ownKeys trap omitted a protected key");
                }
            }
            if !extensible && !reported.is_empty() {
                return self
                    .type_error("Proxy ownKeys reported extra keys on a non-extensible target");
            }
            return Ok(keys);
        }
        self.ensure_deferred_own(&target, None)?;
        let object = self
            .to_prototype(target)?
            .expect("Proxy target is an object");
        Ok(reflection::own_property_keys(&object).collect())
    }
}
