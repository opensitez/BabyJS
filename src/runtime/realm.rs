//! Per-realm prototypes and the backing objects for intrinsics.

use crate::runtime::{
    Array, Context, FuncDef, Function, FunctionKind, NativeFunction, Object, OnceCell,
    PrimitiveKind, Promise, Prototype, Rc, Result, Symbol, Value, Vm, builtins::array,
    builtins::iterator, builtins::proxy, builtins::reflection, object, ordinary_object, promise,
    unsupported,
};

impl Context {
    pub(in crate::runtime) fn object_prototype(&self) -> &Rc<Object> {
        self.object_prototype
            .get_or_init(reflection::object_prototype)
    }

    pub(in crate::runtime) fn ordinary_object(&self) -> Rc<Object> {
        Object::new(Some(self.object_prototype().clone()))
    }

    pub(in crate::runtime) fn array_prototype(&self) -> &Rc<Array> {
        if let Some(prototype) = self.array_prototype.get() {
            return prototype;
        }
        let prototype = self.array_prototype.get_or_init(|| {
            let prototype = Array::empty(0);
            prototype.initialize_prototype(Prototype::Object(self.object_prototype().clone()));
            let values = NativeFunction::iterator_method(iterator::IteratorBuiltin::ArrayValues);
            prototype
                .named_properties()
                .define("values".into(), values.clone(), false);
            prototype
                .named_properties()
                .define_symbol(Symbol::iterator(), values, false);
            for (name, method) in [
                ("keys", iterator::IteratorBuiltin::ArrayKeys),
                ("entries", iterator::IteratorBuiltin::ArrayEntries),
            ] {
                prototype.named_properties().define(
                    name.into(),
                    NativeFunction::iterator_method(method),
                    false,
                );
            }
            let unscopables = Object::new(None);
            for name in [
                "at",
                "copyWithin",
                "entries",
                "fill",
                "find",
                "findIndex",
                "findLast",
                "findLastIndex",
                "flat",
                "flatMap",
                "includes",
                "keys",
                "toReversed",
                "toSorted",
                "toSpliced",
                "values",
            ] {
                unscopables.define(name.into(), Value::Bool(true), true);
            }
            prototype.named_properties().apply_symbol_descriptor(
                Symbol::unscopables(),
                object::PropertyDescriptor {
                    value: Some(Value::Object(unscopables)),
                    configurable: Some(true),
                    ..Default::default()
                },
                true,
            );
            for name in [
                "constructor",
                "at",
                "fill",
                "flat",
                "flatMap",
                "push",
                "pop",
                "join",
                "concat",
                "copyWithin",
                "slice",
                "splice",
                "reverse",
                "shift",
                "unshift",
                "sort",
                "toSorted",
                "toReversed",
                "toSpliced",
                "with",
                "includes",
                "indexOf",
                "lastIndexOf",
                "toLocaleString",
                "toString",
            ] {
                let method = NativeFunction::array_member(name).expect("array prototype method");
                let properties = prototype.named_properties();
                if matches!(name, "toSorted" | "toReversed" | "toSpliced" | "with") {
                    properties
                        .define_realm_intrinsic(name.into(), &self.bind_array_intrinsic(method));
                } else {
                    properties.define(name.into(), method, false);
                }
            }
            for callback in array::ArrayBuiltin::callback_methods() {
                let name = callback.name();
                let method = NativeFunction::array_member(name).expect("array callback method");
                prototype
                    .named_properties()
                    .define(name.into(), method, false);
            }
            prototype
        });
        let constructor = NativeFunction::array_member("constructor").expect("Array constructor");
        let constructor = self.bind_array_intrinsic(constructor);
        prototype
            .named_properties()
            .define_realm_intrinsic("constructor".into(), &constructor);
        prototype
    }

    pub(in crate::runtime) fn attach_array_prototype(&self, array: Rc<Array>) -> Value {
        self.initialize_array_realm(&array);
        Value::Array(array)
    }

    pub(in crate::runtime) fn initialize_array_realm(&self, array: &Array) {
        if !array.has_initialized_prototype() {
            array.initialize_prototype(Prototype::Array(self.array_prototype().clone()));
        }
    }

    pub(in crate::runtime) fn to_prototype(&self, value: Value) -> Result<Option<Prototype>> {
        if let Value::Native(function) = &value
            && let Some(backing) = self.native_backing(&value)
        {
            return Ok(Some(Prototype::Native(function.clone(), backing)));
        }
        if let Value::Promise(promise) = value {
            self.promise_backing(&promise);
            return Ok(Some(Prototype::Promise(promise)));
        }
        if let Value::Array(array) = &value {
            self.initialize_array_realm(array);
        }
        Prototype::from_value(self, value)
    }

    pub(in crate::runtime) fn function_prototype(&self) -> &Rc<Function> {
        self.function_prototype.get_or_init(|| {
            let properties = Object::function_prototype(self.object_prototype().clone());
            properties.define_read_only("length".into(), Value::Number(0.0));
            properties.define_read_only("name".into(), Value::String("".into()));
            properties.define(
                "constructor".into(),
                NativeFunction::function_constructor(),
                false,
            );
            for (name, method) in [
                ("call", reflection::ObjectBuiltin::Call),
                ("apply", reflection::ObjectBuiltin::Apply),
                ("bind", reflection::ObjectBuiltin::Bind),
                ("toString", reflection::ObjectBuiltin::FunctionToString),
            ] {
                properties.define(name.into(), NativeFunction::object_builtin(method), false);
            }
            properties.apply_symbol_descriptor(
                Symbol::has_instance(),
                object::PropertyDescriptor {
                    value: Some(NativeFunction::object_builtin(
                        reflection::ObjectBuiltin::HasInstance,
                    )),
                    writable: Some(false),
                    enumerable: Some(false),
                    configurable: Some(false),
                    ..Default::default()
                },
                true,
            );
            let prototype = Rc::new(Function {
                realm: self.host_function_realm(),
                definition: Rc::new(FuncDef {
                    params: Vec::new(),
                    rest: None,
                    body: Vec::new(),
                    arrow: false,
                    is_async: false,
                    is_generator: false,
                }),
                environment: self.global.clone(),
                properties,
                kind: FunctionKind::Method,
                strict: false,
                needs_arguments: OnceCell::new(),
            });
            let poison = self
                .throw_type_error_function
                .get_or_init(|| NativeFunction::throw_type_error(self, &prototype));
            for name in ["caller", "arguments"] {
                prototype
                    .properties
                    .define_accessor(name.into(), poison.clone(), true, false);
                prototype
                    .properties
                    .define_accessor(name.into(), poison.clone(), false, false);
            }
            prototype
        })
    }

    pub(in crate::runtime) fn throw_type_error_function(&self) -> Value {
        self.function_prototype();
        self.throw_type_error_function
            .get()
            .expect("Function.prototype installed its restricted accessor")
            .clone()
    }

    pub(in crate::runtime) fn existing_native_backing(
        &self,
        function: &NativeFunction,
    ) -> Option<Rc<Object>> {
        if let Some(slot) = function.dynamic_backing_slot() {
            return slot.get().cloned();
        }
        let native_objects = self.native_objects.borrow();
        if native_objects.is_empty() {
            return None;
        }
        native_objects.get(&function.key()?).cloned()
    }

    pub(in crate::runtime) fn native_backing(&self, value: &Value) -> Option<Rc<Object>> {
        let Value::Native(function) = value else {
            return None;
        };
        if let Some(slot) = function.dynamic_backing_slot() {
            return Some(
                slot.get_or_init(|| {
                    let backing = Object::with_prototype(Some(function.default_parent(self)));
                    function.define_properties(self, &backing);
                    backing
                })
                .clone(),
            );
        }
        let key = function.key()?;
        if let Some(backing) = self.native_objects.borrow().get(&key) {
            return Some(backing.clone());
        }
        let backing = Object::with_prototype(Some(function.default_parent(self)));
        function.define_properties(self, &backing);
        self.native_objects
            .borrow_mut()
            .insert(key, backing.clone());
        Some(backing)
    }

    fn promise_backing<'a>(&self, promise: &'a Promise) -> &'a Rc<Object> {
        promise.backing().unwrap_or_else(|| {
            promise.ensure_backing(Prototype::Object(self.promise_prototype().clone()))
        })
    }

    pub(in crate::runtime) fn property_backing(&self, value: &Value) -> Option<Rc<Object>> {
        match value {
            Value::Promise(promise) => Some(self.promise_backing(promise).clone()),
            _ => self.native_backing(value),
        }
    }

    pub(in crate::runtime) fn promise_prototype(&self) -> &Rc<Object> {
        self.promise_prototype
            .get_or_init(|| promise::promise_prototype(self))
    }

    pub(in crate::runtime) fn prototype_value(&mut self, value: &Value) -> Result<Value> {
        if proxy::ProxyState::of(value).is_some() {
            return self.proxy_get_prototype(value);
        }
        if let Some(object) = ordinary_object(value) {
            return Ok(object
                .prototype()
                .map_or(Value::Null, Prototype::into_value));
        }
        if let Some(kind) = PrimitiveKind::of(value) {
            return Ok(Value::Object(self.primitive_prototype(kind).clone()));
        }
        match value {
            Value::Array(array) => {
                self.initialize_array_realm(array);
                Ok(array.prototype().map_or(Value::Null, Prototype::into_value))
            }
            Value::Native(function) => Ok(match self.existing_native_backing(function) {
                Some(backing) => backing
                    .prototype()
                    .map_or(Value::Null, Prototype::into_value),
                None => function.default_parent(self).into_value(),
            }),
            Value::Promise(promise) => Ok(self
                .promise_backing(promise)
                .prototype()
                .map_or(Value::Null, Prototype::into_value)),
            Value::Null | Value::Undefined => {
                self.type_error("cannot get prototype of null or undefined")
            }
            _ => unsupported("prototype of this value kind"),
        }
    }

    pub(in crate::runtime) fn value_has_prototype(
        &mut self,
        value: &Value,
        expected: &Value,
    ) -> Result<bool> {
        let mut prototype = self.prototype_value(value)?;
        while !matches!(prototype, Value::Null) {
            self.tick()?;
            if Self::strict_eq(&prototype, expected) {
                return Ok(true);
            }
            prototype = self.prototype_value(&prototype)?;
        }
        Ok(false)
    }

    pub(in crate::runtime) fn set_object_prototype(
        &mut self,
        receiver: &Value,
        prototype: Option<Prototype>,
    ) -> Result<bool> {
        if proxy::ProxyState::of(receiver).is_some() {
            return self.proxy_set_prototype(receiver, prototype);
        }
        let adds_edge = matches!(
            prototype,
            Some(Prototype::Object(_) | Prototype::Array(_) | Prototype::Native(..))
        );
        if let Some(backing) = self.property_backing(receiver) {
            let applied = backing.set_prototype(prototype);
            if applied && adds_edge {
                self.heap.record_mutation(&Value::Object(backing));
            }
            return Ok(applied);
        }
        let applied = if let Value::Array(array) = receiver {
            self.initialize_array_realm(array);
            array.set_prototype(prototype)
        } else if let Some(object) = ordinary_object(receiver) {
            object.set_prototype(prototype)
        } else {
            return unsupported("changing the prototype of this object kind");
        };
        if !applied {
            return Ok(false);
        }
        if adds_edge {
            self.heap.record_mutation(receiver);
        }
        Ok(true)
    }
}
