//! Concrete value and execution operations for the interpreter.

use crate::runtime::{
    Array, BindingElement, BindingPattern, BindingTarget, BranchKind, ClassDef, Context, Control,
    Env, ErrorKind, Expr, FuncDef, FunctionKind, IMPORT_META, LoopItems, NativeFunction,
    ObjectLiteralPart, ObjectProperty, PrimitiveHint, PropertyKey, Rc, Reference, Result, Symbol,
    TemplateSegment, TraceSource, Value, VarKind, Vm, builtins::array, builtins::bigint,
    builtins::regexp, builtins::symbol, execution::bound_function, execution::class,
    execution::template, is_object, lookup, ordinary_object, private_key, scope, string_length,
    unsupported,
};

impl Vm for Context {
    type Value = Value;
    type LoopItems = LoopItems;

    fn global(&self) -> &Env<Value> {
        &self.global
    }

    fn const_assignment_error(&self) -> Value {
        self.error_value(ErrorKind::Type, "assignment to a constant variable")
    }

    fn binding_type_error(&self, message: &str) -> Value {
        self.error_value(ErrorKind::Type, message)
    }

    fn uninitialized_binding_error(&self, name: &str) -> Value {
        self.error_value(
            ErrorKind::Reference,
            format!("cannot access {name} before initialization"),
        )
    }

    fn unresolvable_binding_error(&self, name: &str) -> Value {
        self.error_value(ErrorKind::Reference, format!("{name} is not defined"))
    }

    fn call_eval_identifier(
        &mut self,
        function: &Value,
        receiver: Value,
        args: Vec<Value>,
        env: &Env<Value>,
    ) -> Result<Value> {
        if self.is_local_intrinsic_eval(function) {
            let source = args.into_iter().next().unwrap_or(Value::Undefined);
            self.perform_eval(source, Some(env))
        } else {
            Vm::call(self, function, receiver, args)
        }
    }

    fn tick(&mut self) -> Result<()> {
        if self.steps >= self.step_limit {
            return unsupported("step limit");
        }
        self.steps += 1;
        Ok(())
    }

    fn note_statement(&mut self, position: u64) {
        let Some(trace) = &mut self.trace else { return };
        if let Some((id, line, column, snippet)) =
            TraceSource::statement(&self.trace_sources, position)
        {
            trace(id, line, column, snippet);
        }
    }

    fn before_statement(&mut self, position: u64, env: &Env<Value>) -> Result<()> {
        self.statement_entry(position, env, false)
    }

    fn debugger_statement(&mut self, position: Option<u64>, env: &Env<Value>) -> Result<()> {
        if let Some(position) = position {
            self.statement_entry(position, env, true)?;
        }
        Ok(())
    }

    fn observe_branch(&mut self, position: u64, kind: BranchKind, predicate: &Value) {
        if let Some(coverage) = &mut self.branch_coverage {
            let taken = match kind {
                BranchKind::Or => !Self::truthy(predicate),
                BranchKind::Nullish => Self::nullish(predicate),
                _ => Self::truthy(predicate),
            };
            coverage.hit(position, kind, taken);
        }
    }

    fn exception_raised(&mut self, position: u64, env: &Env<Value>, reason: &Value) -> Result<()> {
        let action = self.debugger.as_mut().and_then(|debugger| {
            debugger.update_global(self.global_object.get());
            debugger.exception(&self.trace_sources, self.call_depth, position, env, reason)
        });
        self.debugger_action(action)
    }

    fn exception_caught(&mut self) {
        self.resume_exception_propagation(false);
    }

    fn exception_was_reported(&self) -> bool {
        self.debugger
            .as_ref()
            .is_some_and(|debugger| debugger.exception_was_reported())
    }

    fn resume_exception_propagation(&mut self, reported: bool) {
        if let Some(debugger) = &mut self.debugger {
            debugger.resume_exception_propagation(reported);
        }
    }

    fn undefined() -> Value {
        Value::Undefined
    }

    fn number(value: f64) -> Value {
        Value::Number(value)
    }

    fn bigint_literal(&mut self, magnitude: &num_bigint::BigUint) -> Result<Value> {
        Ok(bigint::literal(magnitude))
    }

    fn string(value: Rc<str>) -> Value {
        Value::String(value)
    }

    fn string_utf16_literal(&mut self, code_units: &Rc<[u16]>) -> Result<Value> {
        Ok(Value::Utf16String(code_units.clone()))
    }

    fn regexp_utf16_literal(&mut self, code_units: &[u16]) -> Result<Value> {
        self.regexp_literal(code_units)
    }

    fn eval_return(&mut self, mut expression: &Expr, env: &Env<Value>) -> Result<Value> {
        if matches!(
            expression,
            Expr::Func(_) | Expr::Class(_) | Expr::ExtendedClass(_)
        ) {
            let field_name = env
                .borrow()
                .initialized_local(class::FIELD_INITIALIZER_NAME);
            if let Some(name) = field_name {
                return self.eval_initializer_with_name(expression, || name, env);
            }
        }
        if !matches!(
            expression,
            Expr::Call(..)
                | Expr::OptionalChain(..)
                | Expr::TaggedTemplate { .. }
                | Expr::Cond(..)
                | Expr::Bin("&&" | "||" | "??", ..)
                | Expr::Seq(_)
        ) || !env.borrow().tail_returns
        {
            return Vm::eval(self, expression, env);
        }

        let mut call = loop {
            expression = match expression {
                Expr::Cond(test, consequent, alternate) => {
                    if Self::truthy(&Vm::eval(self, test, env)?) {
                        consequent
                    } else {
                        alternate
                    }
                }
                Expr::Bin(op @ ("&&" | "||" | "??"), left, right) => {
                    let value = Vm::eval(self, left, env)?;
                    let evaluate_right = match *op {
                        "&&" => Self::truthy(&value),
                        "||" => !Self::truthy(&value),
                        _ => Self::nullish(&value),
                    };
                    if !evaluate_right {
                        return Ok(value);
                    }
                    right
                }
                Expr::Seq(expressions) => {
                    let Some((last, prefix)) = expressions.split_last() else {
                        return Ok(Value::Undefined);
                    };
                    for expression in prefix {
                        Vm::eval(self, expression, env)?;
                    }
                    last
                }
                Expr::Call(callee, args) => {
                    // Resolve the callable and its receiver before evaluating arguments.
                    let (function, receiver) = if let Expr::SuperProperty(property) = &**callee {
                        let reference = self.super_reference(property, env)?;
                        (self.read_super(&reference)?, Some(reference.receiver))
                    } else {
                        crate::vm::eval_chain_base(self, callee, env)?
                    };
                    let args = self.list(args, env)?;
                    if matches!(&**callee, Expr::Id(name) if &**name == "eval")
                        && self.is_local_intrinsic_eval(&function)
                    {
                        let source = args.into_iter().next().unwrap_or(Value::Undefined);
                        return self.perform_eval(source, Some(env));
                    }
                    break crate::TailCall {
                        function,
                        receiver: receiver.unwrap_or(Value::Undefined),
                        args,
                    };
                }
                Expr::OptionalChain(base, steps) => {
                    if let Some((last, prefix)) = steps.split_last()
                        && let crate::OptionalChainOperation::Call(args) = &last.operation
                    {
                        match crate::vm::prepare_optional_tail_call(
                            self,
                            base,
                            prefix,
                            last.optional,
                            args,
                            env,
                        )? {
                            Some(call) => break call,
                            None => return Ok(Value::Undefined),
                        }
                    }
                    return Vm::eval(self, expression, env);
                }
                Expr::TaggedTemplate {
                    tag,
                    segments,
                    expressions,
                } => break self.prepare_tagged_template_call(tag, segments, expressions, env)?,
                expression => return Vm::eval(self, expression, env),
            };
        };
        if self.prepare_tail_target(&mut call)? {
            return Err(Control::TailCall(Box::new(call)));
        }
        Vm::call(self, &call.function, call.receiver, call.args)
    }

    fn tagged_template_object(&mut self, segments: &Rc<[TemplateSegment]>) -> Result<Value> {
        self.template_object(segments)
    }

    fn array(values: Vec<Value>) -> Value {
        Value::Array(Array::from_values(values))
    }

    fn create_array(&self, values: Vec<Value>) -> Value {
        self.attach_array_prototype(Array::from_values(values))
    }

    fn array_literal(&mut self, items: &[Expr], env: &Env<Value>) -> Result<Value> {
        let mut slots = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Expr::Hole => slots.push(None),
                Expr::Spread(source) => self.spread(source, env, |item| slots.push(Some(item)))?,
                item => slots.push(Some(Vm::eval(self, item, env)?)),
            }
        }
        Ok(self.attach_array_prototype(Array::from_slots(slots.into_iter())))
    }

    fn closure(def: &Rc<FuncDef>, env: &Env<Value>) -> Value {
        Self::allocate_closure(def, env, None)
    }

    fn make_closure(&mut self, def: &Rc<FuncDef>, env: &Env<Value>) -> Value {
        Self::allocate_closure(def, env, Some(self))
    }

    fn make_named_closure(&mut self, def: &Rc<FuncDef>, name: &Rc<str>, env: &Env<Value>) -> Value {
        let name = if name.as_ref() == crate::syntax::DEFAULT_EXPORT_LOCAL {
            "default".into()
        } else {
            name.clone()
        };
        self.make_closure_with_name(def, Value::String(name), env)
    }

    fn truthy(value: &Value) -> bool {
        match value {
            Value::Undefined | Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::BigInt(n) => n.sign() != num_bigint::Sign::NoSign,
            Value::String(value) => !value.is_empty(),
            Value::Utf16String(value) => !value.is_empty(),
            Value::Native(_) => !NativeFunction::is_html_dda(value),
            _ => true,
        }
    }

    fn nullish(value: &Value) -> bool {
        matches!(value, Value::Null | Value::Undefined)
    }

    fn strict_eq(left: &Value, right: &Value) -> bool {
        match (left, right) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Utf16String(a), Value::Utf16String(b)) => a == b,
            (Value::Utf16String(a), Value::String(b))
            | (Value::String(b), Value::Utf16String(a)) => a.iter().copied().eq(b.encode_utf16()),
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Rc::ptr_eq(a, b),
            (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
            (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
            (Value::Promise(a), Value::Promise(b)) => Rc::ptr_eq(a, b),
            (Value::Native(a), Value::Native(b)) => a.same(b),
            _ => false,
        }
    }

    fn binary(op: &str, left: &Value, right: &Value) -> Result<Value> {
        Self::new().binary_values(op, left, right)
    }

    fn binary_runtime(&mut self, op: &str, left: &Value, right: &Value) -> Result<Value> {
        let left_object = is_object(left);
        let right_object = is_object(right);
        if !left_object && !right_object || matches!(op, "===" | "!==") {
            return self.binary_values(op, left, right);
        }

        let hint = match op {
            "==" | "!=" => {
                if left_object && right_object || Self::nullish(left) || Self::nullish(right) {
                    return self.binary_values(op, left, right);
                }
                None
            }
            "+" => None,
            "<" | ">" | "<=" | ">=" => Some(PrimitiveHint::Number),
            _ => {
                // Numeric operations coerce the left operand completely
                // before running any conversion hooks on the right.
                let left = self.to_numeric(left.clone())?;
                let right = self.to_numeric(right.clone())?;
                return self.binary_values(op, &left, &right);
            }
        };

        // Addition and ordering first convert both operands to primitives.
        // A later Symbol conversion error must not skip the right-hand hook.
        let left = self.to_primitive(left.clone(), hint)?;
        let right = self.to_primitive(right.clone(), hint)?;
        self.binary_values(op, &left, &right)
    }

    fn this_value(&self, env: &Env<Value>) -> Value {
        self.read_this(env).unwrap_or(Value::Undefined)
    }

    fn read_this(&self, env: &Env<Value>) -> Result<Value> {
        match lookup(env, "this") {
            Some(value) => Ok(value),
            None if Self::has_binding(env, "this") => {
                self.reference_error("this is uninitialized before super()")
            }
            None => Ok(Value::Object(self.global_object().clone())),
        }
    }

    fn property_key(value: &Value) -> String {
        value.to_string()
    }

    fn ident(&mut self, name: &str, env: &Env<Value>) -> Result<Value> {
        if let Some(value) = lookup(env, name) {
            return Ok(value);
        }
        if let Some(value) = self.get_global_property(name)? {
            Ok(value)
        } else {
            self.reference_error(format!("{name} is not defined"))
        }
    }

    fn read_identifier(&mut self, name: &str, env: &Env<Value>) -> Result<Value> {
        if env.borrow().has_object_environment {
            let binding = self.resolve_binding(name, env)?;
            self.read_reference(&Reference::Binding(binding, name.into()), env)
        } else {
            self.read_lexical_identifier(name, env)
        }
    }

    fn read_callable_identifier(
        &mut self,
        name: &str,
        env: &Env<Value>,
    ) -> Result<(Value, Option<Value>)> {
        if env.borrow().has_object_environment {
            let binding = self.resolve_binding(name, env)?;
            let receiver = match &binding {
                BindingTarget::Object(object) => Some(object.clone()),
                _ => None,
            };
            let function = self.read_reference(&Reference::Binding(binding, name.into()), env)?;
            Ok((function, receiver))
        } else {
            Ok((self.read_lexical_identifier(name, env)?, None))
        }
    }

    fn object_environment(&mut self, object: Value, parent: &Env<Value>) -> Result<Env<Value>> {
        let object = if is_object(&object) {
            object
        } else if Self::nullish(&object) {
            return self.type_error("cannot use null or undefined as a with object");
        } else {
            self.box_primitive(object)?
        };
        let inner = scope(Some(parent), false);
        {
            let mut frame = inner.borrow_mut();
            frame.binding_object = Some(Box::new(object));
            frame.has_object_environment = true;
        }
        Ok(inner)
    }

    fn set_var(&mut self, name: &Rc<str>, value: Value, env: &Env<Value>) -> Result<()> {
        let binding = self.resolve_binding(name, env)?;
        self.assign_binding(binding, name.clone(), value, env)
    }

    fn evaluate_function_declaration(
        &mut self,
        name: &Rc<str>,
        definition: &Rc<FuncDef>,
        env: &Env<Value>,
    ) -> Result<()> {
        self.evaluate_legacy_block_function(name, definition, env)
    }

    fn bind_var(
        &mut self,
        name: &Rc<str>,
        value: Option<Value>,
        target: &Env<Value>,
        env: &Env<Value>,
    ) -> Result<()> {
        let resolve = {
            let scope = env.borrow();
            scope.has_object_environment || scope.has_catch_parameter
        };
        if resolve && let Some(value) = value {
            return self.set_var(name, value, env);
        }
        if Rc::ptr_eq(target, &self.global) {
            if let Some(value) = value {
                self.set_global_property(name.clone(), value, env)?;
            }
        } else {
            let mut target = target.borrow_mut();
            if let Some(value) = value {
                target.set_local(name.clone(), value);
            }
        }
        Ok(())
    }

    fn initialize_declarator(
        &mut self,
        kind: VarKind,
        binding: &BindingPattern,
        initializer: Option<&Expr>,
        env: &Env<Value>,
    ) -> Result<()> {
        if let Some(initializer) = initializer
            && let Some(reference) = self.object_var_initializer(kind, binding, env)?
        {
            let value = self.eval_binding_initializer(binding, initializer, env)?;
            return self.write_reference(reference, value, env);
        }
        let value = initializer
            .map(|expr| {
                if matches!(binding, BindingPattern::Name(name) if name.as_ref() == crate::syntax::DEFAULT_EXPORT_LOCAL) {
                    self.eval_using_initializer(&BindingPattern::Name("default".into()), expr, env)
                } else {
                    self.eval_binding_initializer(binding, expr, env)
                }
            })
            .transpose()?;
        self.bind_pattern(binding, value, kind, env)
    }

    fn get(&mut self, value: &Value, name: &str) -> Result<Value> {
        if self.has_proxies && !Self::nullish(value) {
            let key = PropertyKey::String(name.into());
            if let Some(target) = self.proxy_on_property_path(value, &key)? {
                return self.proxy_get(&target, value, &key);
            }
        }
        if self.modules.has_deferred() {
            self.ensure_deferred_lookup(value, &PropertyKey::String(name.into()))?;
        }
        if let Some(value) = self.read_legacy_function_property(value, value, name) {
            return value;
        }
        if let Some(object) = ordinary_object(value) {
            return self.read_object_property(object, value, name);
        }
        match value {
            Value::Array(array) => {
                self.initialize_array_realm(array);
                match array.property(name) {
                    Some(property) => self.read_property_value(value, property.value),
                    None => Ok(Value::Undefined),
                }
            }
            Value::String(_)
            | Value::Utf16String(_)
            | Value::Bool(_)
            | Value::Number(_)
            | Value::BigInt(_)
            | Value::Symbol(_) => self.get_primitive(value, name),
            Value::Native(function) => {
                let backing = self.existing_native_backing(function).or_else(|| {
                    (NativeFunction::is_regexp_constructor(value)
                        && regexp::RegExpBuiltin::is_legacy_property(name))
                    .then(|| self.native_backing(value))
                    .flatten()
                });
                if let Some(backing) = backing {
                    return self.read_object_property(&backing, value, name);
                }
                if name == "prototype"
                    && let Some(prototype) = function.default_prototype_property(self)
                {
                    return Ok(prototype);
                }
                let property = NativeFunction::property(value, name);
                if matches!(property, Value::Undefined) {
                    match function.default_parent(self).property(name) {
                        Some(property) => self.read_property_value(value, property.value),
                        None => Ok(Value::Undefined),
                    }
                } else {
                    Ok(property)
                }
            }
            Value::Promise(promise) => {
                let object = promise
                    .backing()
                    .unwrap_or_else(|| self.promise_prototype())
                    .clone();
                self.read_object_property(&object, value, name)
            }
            Value::Undefined | Value::Null => self.type_error(format!("cannot read {name}")),
            _ => unsupported(format!("property {name}")),
        }
    }

    fn get_index(&mut self, value: &Value, index: &Value) -> Result<Value> {
        match index {
            Value::String(name) => return self.get(value, name),
            Value::Symbol(symbol) => return self.get_symbol(value, symbol),
            _ => {}
        }
        if Self::nullish(value) {
            return self.type_error("cannot read a property of null or undefined");
        }
        if let Value::Array(array) = value
            && let Some(index) = array::numeric_index(index)
        {
            if let Some(item) = array.regular_index(index) {
                return Ok(item);
            }
        }
        let key = symbol::to_property_key(self, index.clone())?;
        self.get_key(value, &key)
    }

    fn get_private(&mut self, receiver: &Value, name: &str, env: &Env<Value>) -> Result<Value> {
        self.read_private(receiver, &private_key(self, env, name)?)
    }

    fn call_private(
        &mut self,
        receiver: Value,
        name: &str,
        args: &[Expr],
        env: &Env<Value>,
    ) -> Result<Value> {
        let callee = self.get_private(&receiver, name, env)?;
        let args = self.list(args, env)?;
        Vm::call(self, &callee, receiver, args)
    }

    fn call_super_property(
        &mut self,
        property: &Expr,
        args: &[Expr],
        env: &Env<Value>,
    ) -> Result<Value> {
        let reference = self.super_reference(property, env)?;
        let callee = self.read_super(&reference)?;
        let args = self.list(args, env)?;
        Vm::call(self, &callee, reference.receiver, args)
    }

    fn list(&mut self, exprs: &[Expr], env: &Env<Value>) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        for expr in exprs {
            if let Expr::Spread(source) = expr {
                self.spread(source, env, |value| values.push(value))?;
            } else {
                values.push(Vm::eval(self, expr, env)?);
            }
        }
        Ok(values)
    }

    fn call(&mut self, mut value: &Value, mut this: Value, mut args: Vec<Value>) -> Result<Value> {
        let mut bound_depth = 0;
        loop {
            match value {
                Value::Native(function) => return function.call(self, this, args),
                Value::Function(function)
                    if let Some(realm) = &function.realm
                        && !realm.ptr_eq(&Rc::downgrade(&self.realm_anchor)) =>
                {
                    return self
                        .with_host_realm(realm, |context| Vm::call(context, value, this, args));
                }
                Value::Function(function) => match &function.kind {
                    FunctionKind::Bound(bound) => {
                        if bound_depth >= bound_function::MAX_BOUND_CALL_LAYERS {
                            return unsupported("bound function call depth limit");
                        }
                        bound_depth += 1;
                        self.tick()?;
                        args = bound.prepend_arguments(args);
                        this = bound.receiver.clone();
                        value = &bound.target;
                    }
                    FunctionKind::Class(_) => {
                        return self.type_error("class constructor must be called with new");
                    }
                    _ => return self.call_function(function, this, args),
                },
                value if value.is_callable() => return self.proxy_call(value, this, args),
                _ => return self.type_error("value is not callable"),
            }
        }
    }

    fn call_method(&mut self, this: &Value, name: &str, args: Vec<Value>) -> Result<Value> {
        let function = self.get(this, name)?;
        Vm::call(self, &function, this.clone(), args)
    }

    fn call_member(
        &mut self,
        this: Value,
        name: &str,
        args: &[Expr],
        env: &Env<Value>,
    ) -> Result<Value> {
        let function = self.get(&this, name)?;
        let args = self.list(args, env)?;
        Vm::call(self, &function, this, args)
    }

    fn call_index(&mut self, this: Value, key: String, args: Vec<Value>) -> Result<Value> {
        self.call_method(&this, &key, args)
    }

    fn call_computed(
        &mut self,
        this: Value,
        key: Value,
        args: &[Expr],
        env: &Env<Value>,
    ) -> Result<Value> {
        let function = self.get_index(&this, &key)?;
        let args = self.list(args, env)?;
        Vm::call(self, &function, this, args)
    }

    fn sync_dispose_method(&mut self, resource: &Value) -> Result<Option<Value>> {
        if Self::nullish(resource) {
            return Ok(None);
        }
        if !is_object(resource) {
            return self.type_error("using resource must be an object, null, or undefined");
        }
        let method = self.get_symbol(resource, &Symbol::dispose())?;
        if !method.is_callable() {
            return self.type_error("using resource must have a callable Symbol.dispose method");
        }
        Ok(Some(method))
    }

    fn suppress_disposal_error(&mut self, error: Value, suppressed: Value) -> Value {
        self.new_suppressed_error(error, suppressed)
    }

    fn binding_items(&mut self, value: &Value) -> Result<Self::LoopItems> {
        self.synchronous_iterator(value)
    }

    fn next_loop_item(&mut self, items: &mut Self::LoopItems) -> Result<Option<Value>> {
        if let LoopItems::NamespaceKeys { namespace, keys } = items
            && let Some(key) = keys.next()
        {
            self.get_key(
                &Value::Object(namespace.clone()),
                &PropertyKey::from_value(&key),
            )?;
            return Ok(Some(key));
        }
        if let LoopItems::Protocol {
            iterator,
            next,
            done,
        } = items
        {
            if *done {
                return Ok(None);
            }
            let step = self.next_protocol_value(iterator, next);
            *done = !matches!(&step, Ok(Some(_)));
            return step;
        }
        Ok(items.next())
    }

    fn close_loop_items(&mut self, items: &mut Self::LoopItems) -> Result<()> {
        self.close_synchronous_iterator(items)
    }

    fn initialize_keyed_binding(
        &mut self,
        source: &Value,
        key: &Expr,
        binding: &BindingElement,
        kind: VarKind,
        env: &Env<Value>,
        excluded: Option<&mut Vec<Value>>,
    ) -> Result<()> {
        if kind == VarKind::Var
            && env.borrow().has_object_environment
            && let BindingPattern::Name(name) = &binding.pattern
        {
            let key = match key {
                Expr::Str(key) => PropertyKey::String(key.clone()),
                computed => {
                    let key = Vm::eval(self, computed, env)?;
                    symbol::to_property_key(self, key)?
                }
            };
            let reference = self.resolve_binding(name, env)?;
            let value = self.get_key(source, &key)?;
            if let Some(excluded) = excluded {
                excluded.push(key.into_value());
            }
            let value = if matches!(value, Value::Undefined)
                && let Some(default) = &binding.default
            {
                self.eval_binding_initializer(&binding.pattern, default, env)?
            } else {
                value
            };
            self.assign_binding(reference, name.clone(), value, env)
        } else {
            crate::vm::initialize_keyed_binding(self, source, key, binding, kind, env, excluded)
        }
    }

    fn read_binding_property(&mut self, source: &Value, key: Value) -> Result<(Value, Value)> {
        let canonical = symbol::to_property_key(self, key)?;
        let value = self.get_key(source, &canonical)?;
        Ok((canonical.into_value(), value))
    }

    fn object_rest(&mut self, source: &Value, excluded: &[Rc<str>]) -> Result<Value> {
        let excluded: Vec<_> = excluded.iter().cloned().map(PropertyKey::String).collect();
        self.rest_object(source, &excluded)
    }

    fn object_rest_with_keys(&mut self, source: &Value, excluded: &[Value]) -> Result<Value> {
        let excluded: Vec<_> = excluded.iter().map(PropertyKey::from_value).collect();
        self.rest_object(source, &excluded)
    }

    fn loop_items(&mut self, value: &Value, keys: bool) -> Result<Self::LoopItems> {
        if keys && self.has_proxies && is_object(value) && self.has_proxy_in_chain(value)? {
            let keys = self.proxy_enumerable_keys(value)?;
            return Ok(LoopItems::Snapshot(keys.into_iter()));
        }
        let items: Vec<Value> = match (value, keys) {
            (value, false) => return self.synchronous_iterator(value),
            (Value::Array(array), true) => {
                return Ok(LoopItems::ArrayKeys {
                    array: array.clone(),
                    keys: array.enumerable_keys().into_iter(),
                });
            }
            (Value::Object(namespace), true) if namespace.is_module_namespace() => {
                self.ensure_deferred_own(value, None)?;
                return Ok(LoopItems::NamespaceKeys {
                    namespace: namespace.clone(),
                    keys: namespace.own_keys(true).into_iter(),
                });
            }
            (Value::String(_) | Value::Utf16String(_), true) => (0..string_length(value).unwrap())
                .map(|index| Value::String(index.to_string().into()))
                .collect(),
            (
                Value::Undefined
                | Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::BigInt(_)
                | Value::Symbol(_),
                true,
            ) => Vec::new(),
            (value, true) => {
                let object = match value {
                    Value::Object(object) => object.clone(),
                    Value::Function(function) => function.properties.clone(),
                    Value::Promise(promise) => promise
                        .backing()
                        .unwrap_or_else(|| self.promise_prototype())
                        .clone(),
                    Value::Native(_) => self
                        .native_backing(value)
                        .ok_or_else(|| Control::Bail("enumeration over this value".into()))?,
                    _ => return unsupported("enumeration over this value"),
                };
                return Ok(LoopItems::ObjectKeys {
                    keys: object.enumerable_keys().into_iter(),
                    object,
                });
            }
        };
        Ok(LoopItems::Snapshot(items.into_iter()))
    }

    fn await_value(&mut self, _: Value) -> Result<Value> {
        unsupported("await outside a supported async suspension position")
    }

    fn eval_object_with_accessors(
        &mut self,
        properties: &[(Expr, ObjectProperty)],
        _has_prototype_setter: bool,
        env: &Env<Value>,
    ) -> Result<Value> {
        let object = self.ordinary_object();
        let mut home = None;
        for (name, property) in properties {
            self.define_literal_property(&object, &mut home, name, property, env)?;
        }
        Ok(Value::Object(object))
    }

    fn eval_object_with_spread(
        &mut self,
        parts: &[ObjectLiteralPart],
        _has_prototype_setter: bool,
        env: &Env<Value>,
    ) -> Result<Value> {
        let object = self.ordinary_object();
        let mut home = None;
        for part in parts {
            match part {
                ObjectLiteralPart::Property { name, property } => {
                    self.define_literal_property(&object, &mut home, name, property, env)?;
                }
                ObjectLiteralPart::Spread(source) => {
                    let source = Vm::eval(self, source, env)?;
                    self.copy_data_properties(&object, &source, &[])?;
                }
            }
        }
        Ok(Value::Object(object))
    }

    fn eval_cold(&mut self, expr: &Expr, env: &Env<Value>) -> Result<Value> {
        match expr {
            Expr::Regex(text) => self.regexp_literal(&text.encode_utf16().collect::<Vec<_>>()),
            Expr::Obj(properties) => {
                let object = self.ordinary_object();
                let mut home = None;
                for (key, initializer) in properties {
                    self.define_literal_value(
                        &object,
                        &mut home,
                        PropertyKey::String(key.clone()),
                        initializer,
                        env,
                    )?;
                }
                Ok(Value::Object(object))
            }
            Expr::ObjComputed(properties) => {
                let object = self.ordinary_object();
                let mut home = None;
                for (name, initializer) in properties {
                    let key = Vm::eval(self, name, env)?;
                    let key = symbol::to_property_key(self, key)?;
                    self.define_literal_value(&object, &mut home, key, initializer, env)?;
                }
                Ok(Value::Object(object))
            }
            Expr::Assign(op, target, rhs) => {
                let identifier = match target.as_ref() {
                    Expr::Id(name) => Some(name),
                    _ => None,
                };
                let target = self.reference(target, env)?;
                let value = match *op {
                    "=" | "||=" | "&&=" | "??=" => {
                        if *op != "=" {
                            let current = self.read_reference(&target, env)?;
                            if match *op {
                                "||=" => Self::truthy(&current),
                                "&&=" => !Self::truthy(&current),
                                _ => !Self::nullish(&current),
                            } {
                                return Ok(current);
                            }
                        }
                        match identifier {
                            Some(name) => self.eval_named_initializer(name, rhs, env)?,
                            None => Vm::eval(self, rhs, env)?,
                        }
                    }
                    _ => {
                        let Some(op) = op.strip_suffix('=') else {
                            return unsupported("assignment operator");
                        };
                        let left = self.read_reference(&target, env)?;
                        let right = Vm::eval(self, rhs, env)?;
                        self.binary_runtime(op, &left, &right)?
                    }
                };
                self.write_reference(target, value.clone(), env)?;
                Ok(value)
            }
            Expr::Update(op, prefix, target) => {
                let reference = self.reference(target, env)?;
                self.update_runtime(reference, op, *prefix, env)
            }
            Expr::Unary(op @ ("!" | "+" | "-" | "~" | "void"), argument) => {
                let value = Vm::eval(self, argument, env)?;
                self.unary_runtime(op, value)
            }
            Expr::Unary("typeof", argument) => {
                let value = match argument.as_ref() {
                    Expr::Id(name) if env.borrow().has_object_environment => {
                        let binding = self.resolve_binding(name, env)?;
                        if matches!(binding, BindingTarget::Unresolved) {
                            Value::Undefined
                        } else {
                            self.read_reference(&Reference::Binding(binding, name.clone()), env)?
                        }
                    }
                    Expr::Id(name)
                        if !Self::has_binding(env, name) && !self.has_global_property(name)? =>
                    {
                        Value::Undefined
                    }
                    _ => Vm::eval(self, argument, env)?,
                };
                self.unary_runtime("typeof", value)
            }
            Expr::Seq(items) => {
                let mut value = Value::Undefined;
                for item in items {
                    value = Vm::eval(self, item, env)?;
                }
                Ok(value)
            }
            Expr::Tpl(strings, expressions) => {
                let mut text = template::TemplateText::default();
                text.push_scalar(&strings[0]);
                for (expression, string) in expressions.iter().zip(&strings[1..]) {
                    let substitution = Vm::eval(self, expression, env)?;
                    text.push(&self.coerce_string_value(substitution)?);
                    text.push_scalar(string);
                }
                Ok(text.into_value())
            }
            Expr::TplUtf16(segments, expressions) => {
                let mut text = template::TemplateText::default();
                text.push(&template::cooked_value(&segments[0]));
                for (expression, segment) in expressions.iter().zip(&segments[1..]) {
                    let substitution = Vm::eval(self, expression, env)?;
                    text.push(&self.coerce_string_value(substitution)?);
                    text.push(&template::cooked_value(segment));
                }
                Ok(text.into_value())
            }
            Expr::NamedFunc(name, def) => {
                let own = scope(Some(env), false);
                let function = self.make_named_closure(def, name, &own);
                own.borrow_mut()
                    .initialize_function_name(name.clone(), function.clone());
                Ok(function)
            }
            Expr::AssignPattern(pattern, source) => {
                let value = Vm::eval(self, source, env)?;
                self.assign_destructured(pattern, value.clone(), env)?;
                Ok(value)
            }
            Expr::SuperCall(args) => self.construct_super(args, env),
            Expr::NewTarget => Ok(Self::new_target(env)),
            Expr::ImportMeta => lookup(env, IMPORT_META)
                .ok_or_else(|| Control::Throw(self.unresolvable_binding_error("import.meta"))),
            Expr::ImportCall(arguments) => {
                self.dynamic_import(arguments, env, crate::module::ModulePhase::Evaluation)
            }
            Expr::ImportDeferredCall(arguments) => {
                self.dynamic_import(arguments, env, crate::module::ModulePhase::Defer)
            }
            Expr::ImportSourceCall(argument) => self.dynamic_import(
                std::slice::from_ref(&**argument),
                env,
                crate::module::ModulePhase::Source,
            ),
            Expr::SuperProperty(property) => {
                let reference = self.super_reference(property, env)?;
                self.read_super(&reference)
            }
            Expr::Unary("delete", expr) if matches!(expr.as_ref(), Expr::OptionalChain(..)) => {
                let Expr::OptionalChain(base, steps) = expr.as_ref() else {
                    unreachable!()
                };
                self.delete_optional_chain(base, steps, env)
            }
            Expr::Unary("delete", expr) if matches!(expr.as_ref(), Expr::SuperProperty(_)) => {
                let Expr::SuperProperty(property) = expr.as_ref() else {
                    unreachable!()
                };
                self.super_reference(property, env)?;
                self.reference_error("cannot delete a super property")
            }
            Expr::Unary("delete", expr) if matches!(expr.as_ref(), Expr::Id(_)) => {
                let Expr::Id(name) = expr.as_ref() else {
                    unreachable!()
                };
                let deleted = match self.resolve_binding(name, env)? {
                    BindingTarget::Lexical(scope) => scope.borrow_mut().delete_binding(name),
                    BindingTarget::Object(object) => {
                        return self
                            .delete_reference(Reference::Property(object, name.clone()), env);
                    }
                    BindingTarget::Global => self.delete_global_binding(name),
                    BindingTarget::Unresolved => true,
                };
                Ok(Value::Bool(deleted))
            }
            Expr::Unary("delete", expr)
                if !matches!(expr.as_ref(), Expr::Member(..) | Expr::Index(..)) =>
            {
                Vm::eval(self, expr, env)?;
                Ok(Value::Bool(true))
            }
            Expr::Unary("delete", expr)
                if matches!(expr.as_ref(), Expr::Member(..) | Expr::Index(..)) =>
            {
                let reference = self.reference(expr, env)?;
                self.delete_reference(reference, env)
            }
            Expr::Yield(..) => unsupported("yield in a nested expression"),
            _ => unsupported("expression in the standalone context"),
        }
    }

    fn eval_class(&mut self, definition: &Rc<ClassDef>, env: &Env<Value>) -> Result<Value> {
        self.define_class(definition, None, env)
    }

    fn eval_named_class(
        &mut self,
        definition: &Rc<ClassDef>,
        name: &Rc<str>,
        env: &Env<Value>,
    ) -> Result<Value> {
        self.define_class(definition, Some(Value::String(name.clone())), env)
    }

    fn eval_extended_class(
        &mut self,
        class: &crate::ExtendedClass,
        inferred_name: Option<Value>,
        env: &Env<Value>,
    ) -> Result<Value> {
        self.define_extended_class(class, inferred_name, env)
    }

    fn eval_new(&mut self, callee: &Expr, args: &[Expr], env: &Env<Value>) -> Result<Value> {
        let callee = Vm::eval(self, callee, env)?;
        let args = self.list(args, env)?;
        self.construct_value(&callee, None, args, 0)
    }

    fn eval_instanceof(&mut self, left: &Expr, right: &Expr, env: &Env<Value>) -> Result<Value> {
        let candidate = Vm::eval(self, left, env)?;
        let constructor = Vm::eval(self, right, env)?;
        self.instanceof_values(candidate, constructor)
    }

    fn eval_in(&mut self, left: &Expr, right: &Expr, env: &Env<Value>) -> Result<Value> {
        if let Expr::PrivateName(name) = left {
            let receiver = Vm::eval(self, right, env)?;
            return self.has_private(&receiver, &private_key(self, env, name)?);
        }
        let key = Vm::eval(self, left, env)?;
        let target = Vm::eval(self, right, env)?;
        self.in_values(key, target)
    }
}
