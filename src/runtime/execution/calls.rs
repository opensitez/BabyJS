//! JavaScript function allocation, activation, and tail calls.

use crate::runtime::{
    Context, Control, Env, ErrorKind, FuncDef, Function, FunctionKind, MAX_CALL_DEPTH,
    NativeFunction, Object, OnceCell, Rc, Result, Value, Vm, builtins::reflection,
    execution::arguments, execution::legacy_function_reflection, has_strict_directive, is_object,
    scope, track_capture, unsupported,
};

impl Context {
    pub(in crate::runtime) fn make_closure_with_name(
        &mut self,
        definition: &Rc<FuncDef>,
        name: Value,
        env: &Env<Value>,
    ) -> Value {
        let value = self.make_closure(definition, env);
        if let Value::Function(function) = &value {
            function.properties.define_read_only("name".into(), name);
        }
        value
    }

    pub(in crate::runtime) fn allocate_closure(
        def: &Rc<FuncDef>,
        env: &Env<Value>,
        realm: Option<&Self>,
    ) -> Value {
        Self::allocate_function(def, env, realm, None)
    }

    pub(in crate::runtime) fn allocate_function(
        def: &Rc<FuncDef>,
        env: &Env<Value>,
        realm: Option<&Self>,
        source: Option<Rc<str>>,
    ) -> Value {
        track_capture(env);
        Value::Function(Rc::new_cyclic(|function| {
            let properties =
                Object::with_prototype(realm.map(|context| context.function_parent(def)));
            properties.define_read_only(
                "length".into(),
                Value::Number(arguments::expected_argument_count(def) as f64),
            );
            let name = if source.is_some() { "anonymous" } else { "" };
            properties.define_read_only("name".into(), Value::String(name.into()));
            if !def.arrow && !def.is_async && !def.is_generator {
                let prototype =
                    Object::new(realm.map(|context| context.object_prototype().clone()));
                prototype.define_constructor(function.clone());
                properties.define_function_prototype(Value::Object(prototype), true);
            } else if let Some(context) = realm {
                context.initialize_generator_prototype(&properties, def);
            }
            let strict =
                (source.is_none() && env.borrow().strict) || has_strict_directive(&def.body);
            Function {
                realm: realm.and_then(Context::host_function_realm),
                definition: def.clone(),
                environment: env.clone(),
                properties,
                kind: FunctionKind::Ordinary { source },
                strict,
                needs_arguments: OnceCell::new(),
            }
        }))
    }

    pub(in crate::runtime) fn is_local_intrinsic_eval(&self, function: &Value) -> bool {
        NativeFunction::is_eval(function)
            || matches!(function, Value::Native(native)
            if native.realm_builtin_binding().is_some_and(|binding| {
                binding.realm.ptr_eq(&Rc::downgrade(&self.realm_anchor))
                    && NativeFunction::is_eval(&Value::Native(binding.callable.clone()))
            }))
    }

    pub(in crate::runtime) fn call_function(
        &mut self,
        function: &Rc<Function>,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let invocation = self.prepare_function_call(function, this, args)?;
        if function.definition.is_generator {
            self.start_generator(function, invocation.environment)
        } else {
            self.invoke_prepared(function, invocation)
        }
    }

    fn prepare_function_call(
        &mut self,
        function: &Rc<Function>,
        mut this: Value,
        args: Vec<Value>,
    ) -> Result<legacy_function_reflection::PreparedInvocation> {
        if !function.strict && !function.definition.arrow && !is_object(&this) {
            this = if Self::nullish(&this) {
                Value::Object(self.global_object().clone())
            } else {
                reflection::construct(self, vec![this])?
            };
        }
        Ok(self.prepare_call(function, Some(this), args))
    }

    pub(in crate::runtime) fn prepare_call(
        &mut self,
        function: &Rc<Function>,
        this: Option<Value>,
        args: Vec<Value>,
    ) -> legacy_function_reflection::PreparedInvocation {
        use legacy_function_reflection::{InvocationArguments, PreparedInvocation};

        let def = &function.definition;
        let env = if let Some(env) = self.idle_call_frames.pop() {
            env.borrow_mut().set_parent(&function.environment);
            env
        } else {
            scope(Some(&function.environment), true)
        };
        let legacy_arguments = {
            let mut scope = env.borrow_mut();
            scope.strict = function.strict;
            scope.tail_returns = function.strict && !def.is_async && !def.is_generator;
            let given = args.len();
            let needs_arguments = if self.debugger.is_some() {
                arguments::has_implicit_binding(def)
            } else {
                *function
                    .needs_arguments
                    .get_or_init(|| arguments::needs_arguments(def))
            };
            let arguments = needs_arguments.then(|| arguments::create(self, function, &args));
            let legacy_arguments = if function.permits_legacy_reflection() {
                self.bind_call_arguments(def, &mut scope, args.iter().cloned());
                let simple_parameters = (!needs_arguments
                    && !args.is_empty()
                    && !def.params.is_empty()
                    && arguments::simple_parameters(def))
                .then_some(&env);
                Some(InvocationArguments::new(args, simple_parameters))
            } else {
                self.bind_call_arguments(def, &mut scope, args.into_iter());
                None
            };
            if let Some((object, mapped)) = arguments {
                let traced =
                    mapped && arguments::map_parameters(&object, &mut scope, &def.params, given);
                let value = Value::Object(object);
                if traced {
                    self.heap.record_mutation(&value);
                }
                scope.vars.insert("arguments".into(), value);
            }
            if !def.arrow {
                if let Some(this) = this {
                    scope.vars.insert(self.this_key.clone(), this);
                } else {
                    scope.declare_lexical(self.this_key.clone());
                }
            }
            legacy_arguments
        };
        PreparedInvocation {
            environment: env,
            legacy_arguments,
        }
    }

    #[inline]
    fn bind_call_arguments(
        &self,
        definition: &FuncDef,
        scope: &mut crate::vm::Scope<Value>,
        mut args: impl Iterator<Item = Value>,
    ) {
        scope.vars.extend(
            definition
                .params
                .iter()
                .map(|name| (name.clone(), args.next().unwrap_or(Value::Undefined))),
        );
        if let Some(rest) = &definition.rest {
            scope
                .vars
                .insert(rest.clone(), self.create_array(args.collect()));
        }
    }

    pub(in crate::runtime) fn invoke_prepared(
        &mut self,
        function: &Rc<Function>,
        invocation: legacy_function_reflection::PreparedInvocation,
    ) -> Result<Value> {
        if function.definition.is_generator {
            return unsupported("generator function");
        }
        if !function.definition.is_async {
            self.check_call_depth(0).map_err(Control::Throw)?;
        }
        match self.invoke_activation(function, invocation) {
            // A removed strict frame must not expose its own caller.
            Err(Control::TailCall(call)) => {
                self.with_legacy_caller_boundary(|context| context.run_tail_calls(*call))
            }
            result => result,
        }
    }

    pub(in crate::runtime) fn check_call_depth(
        &self,
        additional: usize,
    ) -> std::result::Result<(), Value> {
        if self.call_depth.saturating_add(additional) < MAX_CALL_DEPTH {
            return Ok(());
        }
        Err(self.error_value(ErrorKind::Range, "Maximum call stack size exceeded"))
    }

    #[cold]
    fn invoke_profiled(&mut self, function: &Rc<Function>, env: Env<Value>) -> Result<Value> {
        self.profile
            .as_mut()
            .unwrap()
            .enter_function(&function.definition, false);
        let result = self.invoke_body(function, env);
        self.profile.as_mut().unwrap().leave();
        result
    }

    #[inline(always)]
    fn invoke_activation(
        &mut self,
        function: &Rc<Function>,
        invocation: legacy_function_reflection::PreparedInvocation,
    ) -> Result<Value> {
        self.with_active_function(function.clone(), invocation.legacy_arguments, |context| {
            if context.profile.is_some() {
                context.invoke_profiled(function, invocation.environment)
            } else {
                context.invoke_body(function, invocation.environment)
            }
        })
    }

    #[cold]
    fn run_tail_calls(&mut self, mut call: crate::TailCall<Value>) -> Result<Value> {
        loop {
            let Value::Function(function) = call.function else {
                unreachable!("tail calls are prepared for ordinary functions");
            };
            let invocation = self.prepare_function_call(&function, call.receiver, call.args)?;
            match self.invoke_activation(&function, invocation) {
                Err(Control::TailCall(next)) => call = *next,
                result => return result,
            }
        }
    }

    #[inline(always)]
    fn invoke_body(&mut self, function: &Rc<Function>, env: Env<Value>) -> Result<Value> {
        let def = &function.definition;
        if def.is_async {
            return self.start_async(function.clone(), env);
        }
        self.call_depth += 1;
        let referrer = env.borrow().module_referrer.clone();
        let result = self.with_module_referrer(referrer, |context| {
            context
                .instantiate_function_parameters(def, &env)
                .and_then(|(body_env, start)| {
                    if !Rc::ptr_eq(&env, &body_env) {
                        body_env.borrow_mut().tail_returns = env.borrow().tail_returns;
                    }
                    crate::execute(context, &def.body[start..], &body_env)
                })
        });
        self.call_depth -= 1;
        self.debugger_leave_call(&result);
        self.recycle_call_frame(env);
        match result {
            Ok(()) => Ok(Value::Undefined),
            Err(Control::Ret(value)) => Ok(value),
            Err(error) => Err(error),
        }
    }

    pub(in crate::runtime) fn recycle_call_frame(&mut self, env: Env<Value>) {
        if Rc::strong_count(&env) == 1 && self.idle_call_frames.len() < 16 {
            env.borrow_mut().reset_for_reuse();
            self.idle_call_frames.push(env);
        }
    }
}
