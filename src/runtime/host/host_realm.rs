use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet},
    fmt,
    rc::{Rc, Weak},
};

use crate::Vm;

use crate::runtime::{
    Context, FunctionKind, NativeFunction, Object, Result, Value,
    execution::shadow_realm::{RealmAnchor, RealmSource},
    native::NativeKey,
    object::{PropertyDescriptor, PropertyValue, Prototype},
};

pub(in crate::runtime) struct RealmBuiltin {
    pub(in crate::runtime) callable: NativeFunction,
    pub(in crate::runtime) backing: OnceCell<Rc<Object>>,
    pub(in crate::runtime) realm: Weak<RealmAnchor>,
}

impl fmt::Debug for RealmBuiltin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RealmBuiltin")
            .field("callable", &self.callable)
            .finish()
    }
}

impl RealmBuiltin {
    pub(in crate::runtime) fn call(
        &self,
        caller: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let referrer = caller.active_module_referrer.clone();
        caller.with_host_realm(&self.realm, |context| {
            context.with_module_referrer(referrer, |context| {
                self.callable.call(context, receiver, args)
            })
        })
    }
}

impl Context {
    pub(in crate::runtime) fn bind_array_intrinsic(&self, callable: Value) -> Value {
        let Value::Native(ref native) = callable else {
            unreachable!("array intrinsic")
        };
        let key = native.key().expect("array intrinsic key");
        if let Some(function) = self.array_intrinsics.borrow().get(&key) {
            return function.clone();
        }
        let binding = Rc::new(RealmBuiltin {
            callable: native.clone(),
            backing: OnceCell::new(),
            realm: Rc::downgrade(&self.realm_anchor),
        });
        let function = NativeFunction::realm_builtin(binding.clone());
        // Constructor backings need their prototypes, which in turn use the
        // same binding for their constructor properties.
        self.array_intrinsics
            .borrow_mut()
            .insert(key, function.clone());
        let backing = self
            .native_backing(&callable)
            .expect("array intrinsic backing");
        assert!(binding.backing.set(backing).is_ok());
        function
    }

    pub(in crate::runtime) fn release_host_intrinsics(&self) {
        if !self.is_host_realm {
            return;
        }
        for backing in self.native_objects.borrow().values() {
            if let Some(prototype) = backing.get("prototype") {
                match prototype {
                    Value::Object(object) => object.clear_properties(),
                    Value::Array(array) => array.named_properties().clear_properties(),
                    Value::Function(function) => function.properties.clear_properties(),
                    _ => {}
                }
            }
            backing.clear_properties();
        }
    }
    pub(in crate::runtime) fn host_function_realm(&self) -> Option<Weak<RealmAnchor>> {
        Some(Rc::downgrade(&self.realm_anchor))
    }

    pub(in crate::runtime) fn with_host_realm<T>(
        &mut self,
        realm: &Weak<RealmAnchor>,
        operation: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if realm.ptr_eq(&Rc::downgrade(&self.realm_anchor)) {
            return operation(self);
        }
        let source = RealmSource::from_anchor(realm).ok_or_else(|| {
            crate::Control::Throw(self.error_value(crate::runtime::ErrorKind::Type, "realm is unavailable"))
        })?;
        let result =
            self.suspend_realm(|| source.access(|context| context.with_legacy_caller_boundary(operation)))?;
        if let Some(owner) = &source.owner {
            self.schedule_shadow_realm(owner);
        }
        result
    }

    pub(in crate::runtime) fn function_realm(&mut self, function: &Value) -> Result<Option<Weak<RealmAnchor>>> {
        let mut target = function.clone();
        loop {
            match target {
                Value::Native(ref native) => {
                    return Ok(native
                        .realm_builtin_binding()
                        .map(|bound| bound.realm.clone()));
                }
                Value::Function(ref function) => {
                    if let FunctionKind::Bound(bound) = &function.kind {
                        let next = bound.target.clone();
                        self.tick()?;
                        target = next;
                    } else {
                        return Ok(function.realm.clone());
                    }
                }
                _ => {
                    let Some(proxy) = crate::runtime::builtins::proxy::ProxyState::of(&target) else {
                        return Ok(None);
                    };
                    let next = proxy.target_for_realm(self)?;
                    self.tick()?;
                    target = next;
                }
            }
        }
    }

    pub(in crate::runtime) fn prototype_from_constructor(
        &mut self,
        new_target: Option<&Value>,
        intrinsic: impl FnOnce(&Context) -> Prototype,
    ) -> Result<Prototype> {
        let Some(constructor) = new_target else {
            return Ok(intrinsic(self));
        };
        if let Some(prototype) = self.constructor_prototype(constructor)? {
            return Ok(prototype);
        }
        if let Some(realm) = self.function_realm(constructor)? {
            return self.with_host_realm(&realm, |context| Ok(intrinsic(context)));
        }
        Ok(intrinsic(self))
    }

    /// Construct a host realm with distinct global state and intrinsics.
    /// The host object exposes the realm's global and script evaluation.
    pub fn create_host_realm(&mut self) -> crate::VmResult<Value, Value> {
        self.has_proxies = true;
        let realm = self.new_child_realm(true);

        let root = {
            let context = realm.context.borrow();
            context.global_object().clone()
        };
        {
            let context = realm.context.borrow();
            context.bind_global_intrinsics(&root);
        }

        let eval = {
            let anchor = Rc::downgrade(&realm.anchor);
            self.host_function("evalScript", 1, move |caller, _, args| {
                let source = args.into_iter().next().unwrap_or(Value::Undefined);
                caller.with_host_realm(&anchor, |context| {
                    context.steps = 0;
                    context.with_job(|context| context.eval_host_script(source))
                })
            })
        };
        let create = {
            let anchor = Rc::downgrade(&realm.anchor);
            self.host_function("createRealm", 0, move |caller, _, _| {
                caller.with_host_realm(&anchor, Context::create_host_realm)
            })
        };
        let gc = {
            let anchor = Rc::downgrade(&realm.anchor);
            self.host_function("gc", 0, move |caller, _, _| {
                caller.with_host_realm(&anchor, |context| {
                    context.collect_cycles();
                    Ok(Value::Undefined)
                })
            })
        };
        let (source_constructor, detach) = {
            let context = realm.context.borrow();
            let mut bindings = HashMap::new();
            let Value::Native(abstract_source) = context.abstract_module_source_constructor()
            else {
                unreachable!("module source constructor")
            };
            let Value::Native(detach) = context.host_detach_array_buffer_function() else {
                unreachable!("buffer host function")
            };
            (
                context
                    .bind_intrinsic(abstract_source, &mut bindings)
                    .expect("module source intrinsic"),
                context
                    .bind_intrinsic(detach, &mut bindings)
                    .expect("buffer host function binding"),
            )
        };
        let mut fields = vec![
            ("global", Value::Object(root)),
            ("evalScript", eval),
            ("createRealm", create),
            ("gc", gc),
            ("AbstractModuleSource", source_constructor),
            ("detachArrayBuffer", detach),
        ];
        if let Some(Value::Object(parent)) = self.get_global("$262")
            && let Some(agent) = parent.get("agent")
        {
            fields.push(("agent", agent));
        }
        let host = self.host_object(fields);
        realm
            .context
            .borrow()
            .define_host_global("$262", host.clone());
        self.host_realms.push(realm);
        Ok(host)
    }

    fn bind_global_intrinsics(&self, global: &Rc<Object>) {
        let mut bindings = HashMap::new();
        let mut visited = HashSet::new();
        self.bind_intrinsic_object(global, &mut bindings, &mut visited);
        if let Some(constructor) = bindings.get(&NativeKey::Function)
            && let Ok(Some(prototype)) = self.to_prototype(constructor.clone())
        {
            self.host_function_constructor.set(prototype).ok();
        }
        for key in global.own_keys(false) {
            let Value::String(name) = key else { continue };
            match global.get(&name) {
                Some(Value::Native(callable)) => {
                    self.bind_intrinsic_function(&callable, &mut bindings, &mut visited);
                }
                Some(Value::Object(object)) if !Rc::ptr_eq(global, &object) => {
                    self.bind_intrinsic_object(&object, &mut bindings, &mut visited);
                    if name.as_ref() == "Intl" {
                        for name in [
                            "Collator",
                            "PluralRules",
                            "ListFormat",
                            "NumberFormat",
                            "DateTimeFormat",
                            "DurationFormat",
                        ] {
                            if let Some(Value::Native(constructor)) = object.get(name) {
                                self.bind_intrinsic_function(
                                    &constructor,
                                    &mut bindings,
                                    &mut visited,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn bind_intrinsic_function(
        &self,
        callable: &NativeFunction,
        bindings: &mut HashMap<NativeKey, Value>,
        visited: &mut HashSet<*const Object>,
    ) {
        let Some(binding) = callable.realm_builtin_binding() else {
            return;
        };
        self.bind_intrinsic_object(binding.backing.get().unwrap(), bindings, visited);
        if let Some(prototype) = binding.callable.default_prototype_property(self) {
            if let Value::Array(array) = &prototype {
                self.bind_intrinsic_object(array.named_properties(), bindings, visited);
            } else if let Ok(Some(prototype)) = self.to_prototype(prototype)
                && let Some(object) = prototype.backing()
            {
                self.bind_intrinsic_object(object, bindings, visited);
            }
        }
    }

    fn bind_intrinsic_object(
        &self,
        object: &Object,
        bindings: &mut HashMap<NativeKey, Value>,
        visited: &mut HashSet<*const Object>,
    ) {
        if !visited.insert(std::ptr::from_ref(object)) {
            return;
        }
        let mut keys = object.own_keys(false);
        keys.extend(object.own_symbol_keys(false));
        for key in keys {
            let key = crate::runtime::PropertyKey::from_value(&key);
            let Some(property) = object.own_property_key(&key) else {
                continue;
            };
            let mut descriptor = PropertyDescriptor::default();
            match property.value {
                PropertyValue::Data(Value::Native(native)) => {
                    descriptor.value = self.bind_intrinsic(native, bindings);
                }
                PropertyValue::Accessor { get, set } => {
                    if let Some(Value::Native(native)) = get {
                        descriptor.get = self.bind_intrinsic(native, bindings).map(Some);
                    }
                    if let Some(Value::Native(native)) = set {
                        descriptor.set = self.bind_intrinsic(native, bindings).map(Some);
                    }
                }
                _ => {}
            }
            object.apply_descriptor_key(key, descriptor);
        }
        if let Some(prototype) = object.prototype() {
            if let Prototype::Native(native, backing) = &prototype
                && let Some(Value::Native(bound)) = self.bind_intrinsic(native.clone(), bindings)
            {
                object.set_prototype(Some(Prototype::Native(bound, backing.clone())));
            }
            if let Some(backing) = prototype.backing() {
                self.bind_intrinsic_object(backing, bindings, visited);
            }
        }
    }

    fn bind_intrinsic(
        &self,
        callable: NativeFunction,
        bindings: &mut HashMap<NativeKey, Value>,
    ) -> Option<Value> {
        let id = callable.key()?;
        Some(
            bindings
                .entry(id)
                .or_insert_with(|| {
                    let backing = self
                        .native_backing(&Value::Native(callable.clone()))
                        .expect("intrinsic backing");
                    NativeFunction::realm_builtin(Rc::new(RealmBuiltin {
                        realm: Rc::downgrade(&self.realm_anchor),
                        callable,
                        backing: OnceCell::from(backing),
                    }))
                })
                .clone(),
        )
    }
}
