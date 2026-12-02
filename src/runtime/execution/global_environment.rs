use std::{collections::HashSet, rc::Rc};

use crate::runtime::{
    Context, Env, NativeFunction, Object, Result, Value, intrinsic,
    object::{PropertyDescriptor, PropertyValue},
};
use crate::{
    Control, Stmt, Vm,
    vm::{Assignment, binding_environment, hoist_lexical, visit_lexical_names},
};

const GLOBAL_CONSTANTS: &[&str] = &["Infinity", "NaN", "undefined"];
const GLOBAL_FUNCTIONS: &[&str] = &[
    "AggregateError",
    "Array",
    "ArrayBuffer",
    "AsyncDisposableStack",
    "BigInt",
    "Boolean",
    "DataView",
    "Date",
    "DisposableStack",
    "Error",
    "EvalError",
    "FinalizationRegistry",
    "Function",
    "Iterator",
    "Map",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "RegExp",
    "Set",
    "ShadowRealm",
    "SharedArrayBuffer",
    "String",
    "SuppressedError",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "URIError",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "eval",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "queueMicrotask",
    "unescape",
];

pub(in crate::runtime) enum BindingTarget {
    Lexical(Env<Value>),
    Object(Value),
    Global,
    Unresolved,
}

impl Context {
    pub(in crate::runtime) fn global_object(&self) -> &Rc<Object> {
        self.global_object.get_or_init(|| {
            let object = self.ordinary_object();
            for &name in GLOBAL_CONSTANTS {
                object.define_frozen(name.into(), intrinsic(name).unwrap(), false);
            }
            for &name in GLOBAL_FUNCTIONS {
                object.define(
                    name.into(),
                    self.global_intrinsic(name).expect("global function"),
                    false,
                );
            }
            for &(_, name) in &crate::runtime::builtins::typed_array::CONCRETE_TYPES {
                object.define(
                    name.into(),
                    self.global_intrinsic(name)
                        .expect("typed array constructor"),
                    false,
                );
            }
            for name in ["Atomics", "Intl", "JSON", "Math", "Reflect", "Temporal"] {
                object.define(name.into(), self.global_intrinsic(name).unwrap(), false);
            }
            object.define_self_reference("globalThis".into());
            object
        })
    }

    pub(in crate::runtime) fn global_intrinsic(&self, name: &str) -> Option<Value> {
        match name {
            "Intl" => Some(Value::Object(self.intl_object().clone())),
            "Temporal" => Some(Value::Object(self.temporal_object().clone())),
            "Atomics" => Some(Value::Object(self.atomics_object().clone())),
            "JSON" => Some(Value::Object(
                self.json.get_or_init(|| crate::runtime::builtins::json::object(self)).clone(),
            )),
            "Reflect" => Some(Value::Object(
                self.reflect
                    .get_or_init(|| crate::runtime::builtins::reflection::reflect_object(self))
                    .clone(),
            )),
            "Math" => Some(Value::Object(
                self.math.get_or_init(|| crate::runtime::builtins::math::object(self)).clone(),
            )),
            _ => {
                let raw = intrinsic(name)?;
                if NativeFunction::is_array_constructor(&raw)
                    || NativeFunction::typed_constructor(&raw).is_some()
                {
                    Some(self.bind_array_intrinsic(raw))
                } else {
                    Some(raw)
                }
            }
        }
    }

    pub(in crate::runtime) fn has_global_property(&mut self, name: &str) -> Result<bool> {
        if matches!(name, "true" | "false" | "null") {
            return Ok(true);
        }
        if let Some(object) = self.global_object.get().cloned() {
            self.has_string_property(&Value::Object(object), name)
        } else {
            Ok(matches!(
                name,
                "Atomics" | "Intl" | "JSON" | "Math" | "Reflect" | "Temporal" | "globalThis"
            ) || intrinsic(name).is_some()
                || self.object_prototype().property(name).is_some())
        }
    }

    pub(in crate::runtime) fn get_global_property(&mut self, name: &str) -> Result<Option<Value>> {
        if matches!(name, "true" | "false" | "null") {
            return Ok(intrinsic(name));
        }
        if let Some(object) = self.global_object.get().cloned() {
            if !self.has_proxies {
                let Some(property) = object.property(name) else {
                    return Ok(None);
                };
                return self
                    .read_property_value(&Value::Object(object), property.value)
                    .map(Some);
            }
            let receiver = Value::Object(object);
            if !self.has_string_property(&receiver, name)? {
                return Ok(None);
            }
            return self.get(&receiver, name).map(Some);
        }
        if name != "globalThis"
            && let Some(value) = self.global_intrinsic(name)
        {
            return Ok(Some(value));
        }
        if !self.has_global_property(name)? {
            return Ok(None);
        }
        let receiver = Value::Object(self.global_object().clone());
        self.get(&receiver, name).map(Some)
    }

    pub(in crate::runtime) fn resolve_binding(
        &mut self,
        name: &str,
        env: &Env<Value>,
    ) -> Result<BindingTarget> {
        if !matches!(name, "true" | "false" | "null") {
            if env.borrow().has_object_environment {
                let mut current = Some(env.clone());
                while let Some(env) = current {
                    let (object, parent) = {
                        let scope = env.borrow();
                        if scope.has_local_binding(name) {
                            return Ok(BindingTarget::Lexical(env.clone()));
                        }
                        (scope.binding_object.as_deref().cloned(), scope.parent())
                    };
                    if let Some(object) = object
                        && self.object_binding_visible(&object, name)?
                    {
                        return Ok(BindingTarget::Object(object));
                    }
                    current = parent;
                }
            } else if let Some(env) = binding_environment(env, name) {
                return Ok(BindingTarget::Lexical(env));
            }
        }
        Ok(if self.has_global_property(name)? {
            BindingTarget::Global
        } else {
            BindingTarget::Unresolved
        })
    }

    fn object_binding_visible(&mut self, object: &Value, name: &str) -> Result<bool> {
        if !self.has_string_property(object, name)? {
            return Ok(false);
        }
        let unscopables = self.get_symbol(object, &crate::runtime::Symbol::unscopables())?;
        if crate::runtime::is_object(&unscopables) {
            let excluded = self.get(&unscopables, name)?;
            return Ok(!Self::truthy(&excluded));
        }
        Ok(true)
    }

    pub(in crate::runtime) fn assign_binding(
        &mut self,
        binding: BindingTarget,
        name: Rc<str>,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        match binding {
            BindingTarget::Lexical(target) => {
                let assignment = target.borrow_mut().assign_binding(&name, &value);
                match assignment {
                    Assignment::Written => Ok(()),
                    Assignment::Uninitialized => {
                        Err(Control::Throw(self.uninitialized_binding_error(&name)))
                    }
                    Assignment::Immutable => Err(Control::Throw(self.const_assignment_error())),
                    Assignment::ImmutableInStrict => {
                        if env.borrow().strict {
                            Err(Control::Throw(self.const_assignment_error()))
                        } else {
                            Ok(())
                        }
                    }
                    Assignment::Missing if env.borrow().strict => {
                        Err(Control::Throw(self.unresolvable_binding_error(&name)))
                    }
                    Assignment::Missing => {
                        let mut target = target.borrow_mut();
                        target.mark_eval_binding(name.clone());
                        target.set_local(name, value);
                        Ok(())
                    }
                }
            }
            BindingTarget::Unresolved if env.borrow().strict => {
                Err(Control::Throw(self.unresolvable_binding_error(&name)))
            }
            BindingTarget::Global if env.borrow().strict && !self.has_global_property(&name)? => {
                Err(Control::Throw(self.unresolvable_binding_error(&name)))
            }
            BindingTarget::Object(object) => {
                if !self.has_string_property(&object, &name)? && env.borrow().strict {
                    return Err(Control::Throw(self.unresolvable_binding_error(&name)));
                }
                self.write_reference(crate::runtime::Reference::Property(object, name), value, env)
            }
            _ => self.set_global_property(name, value, env),
        }
    }

    pub(in crate::runtime) fn set_global_property(
        &mut self,
        name: Rc<str>,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        let receiver = Value::Object(self.global_object().clone());
        self.write_reference(crate::runtime::Reference::Property(receiver, name), value, env)
    }

    pub(in crate::runtime) fn delete_global_binding(&mut self, name: &str) -> bool {
        self.global_object()
            .delete_own_property(&crate::runtime::PropertyKey::String(name.into()))
    }

    pub(in crate::runtime) fn instantiate_global(
        &mut self,
        body: &[Stmt],
        env: &Env<Value>,
        configurable: bool,
        check_lexical: bool,
    ) -> Result<()> {
        if check_lexical {
            let mut conflict = None;
            let global = self.global.borrow();
            visit_lexical_names(body, &mut |name| {
                let restricted = self.global_object.get().map_or_else(
                    || GLOBAL_CONSTANTS.contains(&name.as_ref()),
                    |object| {
                        object
                            .own_property(name)
                            .is_some_and(|property| !property.configurable)
                    },
                );
                if restricted || global.has_lexical(name) {
                    conflict = Some(name.clone());
                }
            });
            if let Some(name) = conflict {
                return self.syntax_error(format!(
                    "global lexical declaration conflicts with `{name}`"
                ));
            }
        }

        let mut variables = Vec::new();
        let mut functions = Vec::new();
        let mut function_names = HashSet::new();
        for statement in body.iter().rev() {
            if let Stmt::Func(name, definition) = statement.bare()
                && function_names.insert(name.clone())
            {
                functions.push((name, definition));
            }
        }
        let mut variable_names = HashSet::new();
        for statement in body {
            statement.visit_var_declarations(&mut |name| {
                if !function_names.contains(name) && variable_names.insert(name.clone()) {
                    variables.push(name.clone());
                }
            });
        }
        self.prepare_global_block_bindings(body, env, |name| {
            if !function_names.contains(name) && variable_names.insert(name.clone()) {
                variables.push(name.clone());
            }
        });
        if functions.is_empty() && variables.is_empty() {
            hoist_lexical(body, env);
            return Ok(());
        }
        let object = self.global_object().clone();
        {
            let global = self.global.borrow();
            for name in function_names.iter().chain(&variable_names) {
                if global.has_lexical(name) && (check_lexical || configurable) {
                    return self
                        .syntax_error(format!("global declaration conflicts with `{name}`"));
                }
            }
        }
        for (name, _) in &functions {
            let allowed = match object.own_property(name) {
                Some(property) => {
                    property.configurable
                        || (!matches!(property.value, PropertyValue::Accessor { .. })
                            && property.writable
                            && property.enumerable)
                }
                None => object.is_extensible(),
            };
            if !allowed {
                return self.type_error(format!("cannot declare global function `{name}`"));
            }
        }
        for name in &variables {
            if object.own_property(name).is_none() && !object.is_extensible() {
                return self.type_error(format!("cannot declare global variable `{name}`"));
            }
        }
        hoist_lexical(body, env);
        for (name, definition) in functions.into_iter().rev() {
            let value = self.make_named_closure(definition, name, env);
            let only_value = object
                .own_property(name)
                .is_some_and(|property| !property.configurable);
            let descriptor = if only_value {
                PropertyDescriptor {
                    value: Some(value),
                    ..Default::default()
                }
            } else {
                global_declaration(value, configurable)
            };
            assert!(object.apply_descriptor(name.clone(), descriptor));
        }
        for name in variables {
            if object.own_property(&name).is_none() {
                assert!(
                    object
                        .apply_descriptor(name, global_declaration(Value::Undefined, configurable))
                );
            }
        }
        Ok(())
    }
}

fn global_declaration(value: Value, configurable: bool) -> PropertyDescriptor {
    PropertyDescriptor {
        value: Some(value),
        configurable: Some(configurable),
        enumerable: Some(true),
        writable: Some(true),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_max_coerces_all_arguments_and_prefers_positive_zero() {
        let mut context = Context::new();
        let result = context
            .eval_ecmascript(
                r#"
                let order = "";
                const first = { valueOf() { order += "a"; return NaN; } };
                const second = { valueOf() { order += "b"; return 7; } };
                let threw = false;
                try { Math.max(NaN, 1n); } catch (e) { threw = e instanceof TypeError; }
                Number.isNaN(Math.max(first, second))
                    && order === "ab" && threw
                    && Math.max() === -Infinity
                    && Math.max("3", 2, 5) === 5
                    && Object.is(Math.max(-0, -0), -0)
                    && Object.is(Math.max(-0, 0, -0), 0)
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }
}
