//! Object literals, property definitions, and object spread.

use crate::runtime::{
    Context, Env, Expr, FuncDef, Object, ObjectProperty, PropertyKey, Rc, Result, Value, Vm,
    builtins::proxy, builtins::symbol, execution::class, is_object, ordinary_object, scope,
    string_code_unit, string_units, track_capture,
};

impl Context {
    pub(in crate::runtime) fn literal_method(
        &self,
        target: &Rc<Object>,
        home: &mut Option<Env<Value>>,
        function: &Rc<FuncDef>,
        name: Value,
        env: &Env<Value>,
    ) -> Value {
        let home = home.get_or_insert_with(|| {
            let home = scope(Some(env), false);
            track_capture(&home);
            home.borrow_mut()
                .vars
                .insert("*super-home*".into(), Value::Object(target.clone()));
            home
        });
        Value::Function(class::method(self, function, home, name))
    }

    pub(in crate::runtime) fn eval_initializer_with_name(
        &mut self,
        initializer: &Expr,
        name: impl FnOnce() -> Value,
        env: &Env<Value>,
    ) -> Result<Value> {
        match initializer {
            Expr::Func(definition) => Ok(self.make_closure_with_name(definition, name(), env)),
            Expr::Class(definition) if definition.name.is_none() => {
                self.define_class(definition, Some(name()), env)
            }
            Expr::ExtendedClass(class) if class.definition.name.is_none() => {
                self.eval_extended_class(class, Some(name()), env)
            }
            _ => Vm::eval(self, initializer, env),
        }
    }

    pub(in crate::runtime) fn define_literal_value(
        &mut self,
        target: &Rc<Object>,
        home: &mut Option<Env<Value>>,
        key: PropertyKey,
        initializer: &Expr,
        env: &Env<Value>,
    ) -> Result<()> {
        let value = match initializer {
            Expr::ObjectMethod(function) => {
                self.literal_method(target, home, function, key.function_name(""), env)
            }
            _ => self.eval_initializer_with_name(initializer, || key.function_name(""), env)?,
        };
        target.define_key(key, value, true);
        Ok(())
    }

    pub(in crate::runtime) fn define_literal_property(
        &mut self,
        target: &Rc<Object>,
        home: &mut Option<Env<Value>>,
        name: &Expr,
        property: &ObjectProperty,
        env: &Env<Value>,
    ) -> Result<()> {
        let key = Vm::eval(self, name, env)?;
        let key = symbol::to_property_key(self, key)?;
        match property {
            ObjectProperty::Data(initializer) => {
                self.define_literal_value(target, home, key, initializer, env)?;
            }
            ObjectProperty::Prototype(initializer) => {
                let prototype = Vm::eval(self, initializer, env)?;
                self.set_literal_prototype(target, prototype)?;
            }
            ObjectProperty::Getter(function) | ObjectProperty::Setter(function) => {
                let getter = matches!(property, ObjectProperty::Getter(_));
                self.define_literal_accessor(target, home, function, key, getter, env);
            }
        }
        Ok(())
    }

    pub(in crate::runtime) fn set_literal_prototype(
        &self,
        target: &Object,
        prototype: Value,
    ) -> Result<()> {
        if matches!(prototype, Value::Null) || is_object(&prototype) {
            let prototype = self.to_prototype(prototype)?;
            if !target.set_prototype(prototype) {
                return self.type_error("cyclic object prototype");
            }
        }
        Ok(())
    }

    pub(in crate::runtime) fn define_literal_accessor(
        &self,
        target: &Rc<Object>,
        home: &mut Option<Env<Value>>,
        function: &Rc<FuncDef>,
        key: PropertyKey,
        getter: bool,
        env: &Env<Value>,
    ) {
        let prefix = if getter { "get " } else { "set " };
        let name = key.function_name(prefix);
        let accessor = self.literal_method(target, home, function, name, env);
        target.define_accessor_key(key, accessor, getter, true);
    }

    pub(in crate::runtime) fn rest_object(
        &mut self,
        source: &Value,
        excluded: &[PropertyKey],
    ) -> Result<Value> {
        let target = self.ordinary_object();
        self.copy_data_properties(&target, source, excluded)?;
        Ok(Value::Object(target))
    }

    pub(in crate::runtime) fn copy_data_properties(
        &mut self,
        target: &Rc<Object>,
        source: &Value,
        excluded: &[PropertyKey],
    ) -> Result<()> {
        if proxy::ProxyState::of(source).is_some() {
            for key in self.proxy_own_keys(source)? {
                if !excluded.contains(&key)
                    && self
                        .proxy_target_property(source, &key)?
                        .is_some_and(|property| property.enumerable)
                {
                    let value = self.get_key(source, &key)?;
                    if matches!(&value, Value::Object(_) | Value::Array(_)) {
                        self.heap.record_mutation(&Value::Object(target.clone()));
                    }
                    target.define_key(key, value, true);
                }
            }
            return Ok(());
        }
        self.ensure_deferred_own(source, None)?;
        if let Some(units) = string_units(source) {
            for (index, unit) in units.enumerate() {
                let name: Rc<str> = index.to_string().into();
                if !excluded.contains(&PropertyKey::String(name.clone())) {
                    target.define(name, string_code_unit(unit), true);
                }
            }
            return Ok(());
        }
        let backing = self.native_backing(source);
        let object = ordinary_object(source).or(backing.as_deref());
        let keys = match source {
            Value::Array(array) => {
                let mut keys = array.own_keys(false);
                keys.extend(array.own_symbol_keys(false));
                keys
            }
            _ => match object {
                Some(object) => {
                    let mut keys = object.own_keys(false);
                    keys.extend(object.own_symbol_keys(false));
                    keys
                }
                None => return Ok(()),
            },
        };
        for key in keys {
            let key = PropertyKey::from_value(&key);
            if excluded.contains(&key) {
                continue;
            }
            let property = match (source, &key) {
                (Value::Array(array), PropertyKey::String(name)) => array.own_property(name),
                (Value::Array(array), key) => array.own_named_property(key),
                (_, key) => object.and_then(|object| object.own_property_key(key)),
            };
            // A prior getter can delete or reconfigure a later snapshot key.
            if let Some(property) = property
                && property.enumerable
            {
                let value = self.read_property_value(source, property.value)?;
                if matches!(&value, Value::Object(_) | Value::Array(_)) {
                    self.heap.record_mutation(&Value::Object(target.clone()));
                }
                target.define_key(key, value, true);
            }
        }
        Ok(())
    }
}
