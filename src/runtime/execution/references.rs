//! Evaluation and assignment of ECMAScript references.

use crate::runtime::{
    AssignmentPattern, BindingPattern, BindingTarget, Context, Control, Env, Expr, OnceCell,
    PrimitiveKind, PropertyKey, Rc, Reference, Result, Value, VarKind, Vm, builtins::array,
    builtins::bigint, builtins::symbol, is_object, ordinary_object, private_key, unsupported,
};

impl Context {
    pub(in crate::runtime) fn reference(
        &mut self,
        target: &Expr,
        env: &Env<Value>,
    ) -> Result<Reference> {
        match target {
            Expr::Id(name) | Expr::ParenthesizedAssignmentIdentifier(name) => Ok(
                Reference::Binding(self.resolve_binding(name, env)?, name.clone()),
            ),
            Expr::SuperProperty(property) => self
                .super_reference(property, env)
                .map(|reference| Reference::Super(Box::new(reference))),
            Expr::Member(receiver, name) => {
                let receiver = Vm::eval(self, receiver, env)?;
                self.member_reference(receiver, name, env)
            }
            Expr::Index(receiver, index) => {
                let receiver = Vm::eval(self, receiver, env)?;
                let index = Vm::eval(self, index, env)?;
                Ok(Self::index_reference(receiver, index))
            }
            Expr::Call(..) => {
                // Annex B requires evaluating the call before rejecting the
                // assignment target. The right-hand side is not evaluated.
                Vm::eval(self, target, env)?;
                self.reference_error("call expression is not an assignment target")
            }
            _ => unsupported("assignment target"),
        }
    }

    pub(in crate::runtime) fn object_var_initializer(
        &mut self,
        kind: VarKind,
        binding: &BindingPattern,
        env: &Env<Value>,
    ) -> Result<Option<Reference>> {
        if kind == VarKind::Var
            && env.borrow().has_object_environment
            && let BindingPattern::Name(name) = binding
        {
            let target = self.resolve_binding(name, env)?;
            return Ok(Some(Reference::Binding(target, name.clone())));
        }
        Ok(None)
    }

    pub(in crate::runtime) fn member_reference(
        &self,
        receiver: Value,
        name: &Rc<str>,
        env: &Env<Value>,
    ) -> Result<Reference> {
        if name.starts_with('#') {
            return Ok(Reference::Private(receiver, private_key(self, env, name)?));
        }
        Ok(Reference::Property(receiver, name.clone()))
    }

    pub(in crate::runtime) fn index_reference(receiver: Value, index: Value) -> Reference {
        match index {
            Value::String(name) => Reference::Property(receiver, name),
            Value::Symbol(symbol) => Reference::Extra(receiver, PropertyKey::Symbol(symbol)),
            _ => {
                if let Value::Array(_) = receiver
                    && let Some(index) = array::numeric_index(&index)
                    && let Value::Array(array) = receiver
                {
                    return Reference::ArrayIndex(array, index);
                }
                Reference::Computed(receiver, index, OnceCell::new())
            }
        }
    }

    fn assign_pattern_from(
        &mut self,
        pattern: &AssignmentPattern,
        default: Option<&Expr>,
        env: &Env<Value>,
        read: impl FnOnce(&mut Self) -> Result<Value>,
    ) -> Result<()> {
        self.tick()?;
        let reference = match pattern {
            AssignmentPattern::Reference(target) => Some(self.reference(target, env)?),
            _ => None,
        };
        let mut value = read(self)?;
        if matches!(value, Value::Undefined)
            && let Some(default) = default
        {
            value = match pattern {
                AssignmentPattern::Reference(Expr::Id(name)) => {
                    self.eval_named_initializer(name, default, env)?
                }
                _ => Vm::eval(self, default, env)?,
            };
        }
        if let Some(reference) = reference {
            return self.write_reference(reference, value, env);
        }
        self.assign_destructured(pattern, value, env)
    }

    pub(in crate::runtime) fn assign_destructured(
        &mut self,
        pattern: &AssignmentPattern,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        match pattern {
            AssignmentPattern::Reference(target) => {
                let reference = self.reference(target, env)?;
                self.write_reference(reference, value, env)
            }
            AssignmentPattern::Array(elements, rest) => {
                let mut items = self.binding_items(&value)?;
                let completion = (|| {
                    for element in elements {
                        if let Some(element) = element {
                            self.assign_pattern_from(
                                &element.pattern,
                                element.default.as_ref(),
                                env,
                                |ctx| {
                                    Ok(ctx.next_loop_item(&mut items)?.unwrap_or(Value::Undefined))
                                },
                            )?;
                        } else {
                            self.tick()?;
                            self.next_loop_item(&mut items)?;
                        }
                    }
                    if let Some(rest) = rest {
                        self.assign_pattern_from(rest, None, env, |ctx| {
                            let mut tail = Vec::new();
                            while let Some(item) = ctx.next_loop_item(&mut items)? {
                                ctx.tick()?;
                                tail.push(item);
                            }
                            Ok(ctx.create_array(tail))
                        })?;
                    }
                    Ok(())
                })();
                self.finish_iteration(&mut items, completion)
            }
            AssignmentPattern::Object(properties, rest) => {
                if Self::nullish(&value) {
                    return self.type_error("cannot destructure null or undefined");
                }
                let mut excluded = rest.as_ref().map(|_| Vec::with_capacity(properties.len()));
                for (key, element) in properties {
                    let key = Vm::eval(self, key, env)?;
                    let key = symbol::to_property_key(self, key)?;
                    self.assign_pattern_from(
                        &element.pattern,
                        element.default.as_ref(),
                        env,
                        |ctx| ctx.get_key(&value, &key),
                    )?;
                    if let Some(excluded) = &mut excluded {
                        excluded.push(key);
                    }
                }
                if let Some((rest, excluded)) = rest.as_ref().zip(excluded) {
                    self.tick()?;
                    let reference = self.reference(rest, env)?;
                    let rest = self.rest_object(&value, &excluded)?;
                    self.write_reference(reference, rest, env)?;
                }
                Ok(())
            }
        }
    }

    pub(in crate::runtime) fn computed_reference_key(
        &mut self,
        receiver: &Value,
        index: &Value,
        cached: &OnceCell<PropertyKey>,
    ) -> Result<PropertyKey> {
        if let Some(key) = cached.get() {
            return Ok(key.clone());
        }
        if Self::nullish(receiver) {
            return self.type_error("cannot access a property of null or undefined");
        }
        let key = symbol::to_property_key(self, index.clone())?;
        let _ = cached.set(key.clone());
        Ok(key)
    }

    pub(in crate::runtime) fn read_reference(
        &mut self,
        reference: &Reference,
        env: &Env<Value>,
    ) -> Result<Value> {
        match reference {
            Reference::Binding(BindingTarget::Lexical(target), name) => target
                .borrow()
                .initialized_local(name)
                .ok_or_else(|| Control::Throw(self.uninitialized_binding_error(name))),
            Reference::Binding(BindingTarget::Object(object), name) => {
                if !self.has_string_property(object, name)? {
                    return if env.borrow().strict {
                        self.reference_error(format!("{name} is not defined"))
                    } else {
                        Ok(Value::Undefined)
                    };
                }
                self.get(object, name)
            }
            Reference::Binding(BindingTarget::Global, name) => {
                match self.get_global_property(name)? {
                    Some(value) => Ok(value),
                    None if !env.borrow().strict => Ok(Value::Undefined),
                    None => self.reference_error(format!("{name} is not defined")),
                }
            }
            Reference::Binding(BindingTarget::Unresolved, name) => {
                self.reference_error(format!("{name} is not defined"))
            }
            Reference::Property(value, name) => self.get(value, name),
            Reference::Extra(value, key) => self.get_key(value, key),
            Reference::Computed(receiver, index, key) => {
                let key = self.computed_reference_key(receiver, index, key)?;
                self.get_key(receiver, &key)
            }
            Reference::ArrayIndex(array, index) => {
                if let Some(item) = array.regular_index(*index) {
                    return Ok(item);
                }
                self.get(&Value::Array(array.clone()), &index.to_string())
            }
            Reference::Private(value, key) => self.read_private(value, key),
            Reference::Super(reference) => self.read_super(reference),
        }
    }

    pub(in crate::runtime) fn write_reference(
        &mut self,
        reference: Reference,
        value: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        match reference {
            Reference::Binding(target, name) => self.assign_binding(target, name, value, env),
            Reference::Private(receiver, key) => self.write_private(receiver, &key, value),
            Reference::Super(reference) => self.write_super(*reference, value),
            Reference::Computed(receiver, index, key) => {
                let key = self.computed_reference_key(&receiver, &index, &key)?;
                let reference = match key {
                    PropertyKey::String(name) => Reference::Property(receiver, name),
                    key => Reference::Extra(receiver, key),
                };
                self.write_reference(reference, value, env)
            }
            Reference::ArrayIndex(array, index) => {
                if matches!(&value, Value::Object(_) | Value::Array(_)) {
                    self.heap.record_mutation(&Value::Array(array.clone()));
                }
                if array.regular_index(index).is_some() {
                    array.set_index(index, value);
                    Ok(())
                } else {
                    self.write_array_property(&array, index.to_string().into(), value, env)
                }
            }
            Reference::Extra(receiver, key) => self.write_extra(receiver, key, value, env),
            Reference::Property(receiver, name) => {
                if self.has_proxies && is_object(&receiver) {
                    let key = PropertyKey::String(name.clone());
                    if let Some(target) = self.proxy_on_property_path(&receiver, &key)? {
                        let success = self.proxy_set(&target, receiver, key, value)?;
                        return if !success && env.borrow().strict {
                            self.type_error(format!("cannot assign to {name}"))
                        } else {
                            Ok(())
                        };
                    }
                }
                if matches!(&value, Value::Object(_) | Value::Array(_)) {
                    self.heap.record_mutation(&receiver);
                }
                if let Value::Array(array) = receiver {
                    self.write_array_property(&array, name, value, env)
                } else if let Some(backing) = self.property_backing(&receiver) {
                    if matches!(&value, Value::Object(_) | Value::Array(_)) {
                        self.heap.record_mutation(&Value::Object(backing.clone()));
                    }
                    self.write_object_property(&backing, &receiver, &name, value, env)
                } else if let Some(object) = ordinary_object(&receiver) {
                    self.write_object_property(object, &receiver, &name, value, env)
                } else if let Some(kind) = PrimitiveKind::of(&receiver) {
                    self.write_primitive_property(
                        kind,
                        receiver,
                        PropertyKey::String(name),
                        value,
                        env,
                    )
                } else if Self::nullish(&receiver) {
                    self.type_error(format!("cannot set {name}"))
                } else {
                    unsupported("assignment to a property of this value")
                }
            }
        }
    }

    pub(in crate::runtime) fn update_runtime(
        &mut self,
        target: Reference,
        op: &str,
        prefix: bool,
        env: &Env<Value>,
    ) -> Result<Value> {
        let previous = self.read_reference(&target, env)?;
        let previous = self.to_numeric(previous)?;
        let (old, new) = if let Value::BigInt(number) = &previous {
            let new = if op == "++" {
                &**number + 1u8
            } else {
                &**number - 1u8
            };
            (previous, bigint::value(new))
        } else {
            let Value::Number(number) = previous else {
                unreachable!("ToNumeric returns a BigInt or Number");
            };
            let new = if op == "++" {
                number + 1.0
            } else {
                number - 1.0
            };
            (Value::Number(number), Value::Number(new))
        };
        self.write_reference(target, new.clone(), env)?;
        Ok(if prefix { new } else { old })
    }
}
