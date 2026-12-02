use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

use crate::{
    BindingElement, BindingPattern, ClassDef, Expr, ExtendedClass, FuncDef, ObjectLiteralPart, ObjectProperty,
    OptionalChainOperation, OptionalChainStep, Stmt, TemplateSegment, UsingMode, VarKind,
};

pub type Env<V> = Rc<RefCell<Scope<V>>>;
pub(crate) type ParameterSlot<V> = Rc<RefCell<V>>;
type CapturedScopes<V> = RefCell<Captures<V>>;

struct Captures<V> {
    scopes: Vec<Weak<RefCell<Scope<V>>>>,
    next_prune: usize,
}

pub(crate) struct ScopeTracker<V>(Rc<CapturedScopes<V>>);

impl<V> ScopeTracker<V> {
    pub(crate) fn new_root() -> (Self, Env<V>) {
        let tracker = Rc::new(RefCell::new(Captures {
            scopes: Vec::new(),
            next_prune: 1024,
        }));
        let root = scope(None, true);
        root.borrow_mut().tracker = Some(Rc::downgrade(&tracker));
        (Self(tracker), root)
    }

    pub(crate) fn clear(&self) {
        let captures = std::mem::take(&mut self.0.borrow_mut().scopes);
        for scope in captures.into_iter().filter_map(|scope| scope.upgrade()) {
            scope.borrow_mut().clear_heap_storage();
        }
    }
}

pub(crate) fn track_capture<V>(env: &Env<V>) {
    let Some(tracker) = env.borrow().tracker.as_ref().and_then(Weak::upgrade) else {
        return;
    };
    let mut current = Some(env.clone());
    let mut captures = tracker.borrow_mut();
    while let Some(env) = current {
        let mut scope = env.borrow_mut();
        if scope.tracked {
            break;
        }
        scope.tracked = true;
        captures.scopes.push(Rc::downgrade(&env));
        current = scope.parent.clone();
    }
    if captures.scopes.len() >= captures.next_prune {
        captures.scopes.retain(|scope| scope.strong_count() != 0);
        captures.next_prune = captures.scopes.len().saturating_mul(2).max(1024);
    }
}

pub struct Scope<V> {
    pub vars: HashMap<Rc<str>, V>,
    parameters: Option<Box<HashMap<Rc<str>, ParameterSlot<V>>>>,
    module_imports: Option<Box<HashMap<Rc<str>, (Env<V>, Rc<str>)>>>,
    lexical: HashMap<Rc<str>, LexicalState>,
    resources: Vec<DisposableResource<V>>,
    parent: Option<Env<V>>,
    pub(crate) module_referrer: Option<Rc<str>>,
    tracker: Option<Weak<CapturedScopes<V>>>,
    tracked: bool,
    private_names: Option<Box<HashMap<Rc<str>, Rc<()>>>>,
    /// A function (or the global) scope: where `var` declarations land.
    func: bool,
    pub(crate) strict: bool,
    pub(crate) tail_returns: bool,
    pub(crate) forbid_eval_arguments: bool,
    eval_bindings: Option<Box<HashSet<Rc<str>>>>,
    pub(crate) legacy_functions: Option<Box<Vec<LegacyBlockFunction>>>,
    pub(crate) binding_object: Option<Box<V>>,
    pub(crate) has_object_environment: bool,
    pub(crate) has_catch_parameter: bool,
}

pub(crate) struct LegacyBlockFunction {
    pub(crate) definition: Weak<FuncDef>,
    pub(crate) implicit_block: bool,
}

pub(crate) enum DisposableResource<V> {
    Sync(DisposalCall<V>),
    Async(DisposalCall<V>),
    AsyncFromSync(DisposalCall<V>),
    AsyncEmpty,
}

impl<V> DisposableResource<V> {
    pub(crate) fn visit_values(&self, mut visit: impl FnMut(&V)) {
        let call = match self {
            Self::Sync(call) | Self::Async(call) | Self::AsyncFromSync(call) => call,
            Self::AsyncEmpty => return,
        };
        visit(&call.receiver);
        visit(&call.method);
        if let Some(argument) = &call.argument {
            visit(argument);
        }
    }
}

pub(crate) struct DisposalCall<V> {
    pub receiver: V,
    pub method: V,
    pub argument: Option<V>,
}

impl<V> DisposalCall<V> {
    pub(crate) fn call<H: Vm<Value = V> + ?Sized>(self, host: &mut H) -> VmResult<V, V>
    where
        V: Clone,
    {
        host.call(
            &self.method,
            self.receiver,
            self.argument.into_iter().collect(),
        )
    }
}

pub(crate) enum ScopeEdge<'a, V> {
    Value(&'a V),
    Environment(&'a Env<V>),
    Parameter(&'a ParameterSlot<V>),
}

impl<V> Scope<V> {
    pub(crate) fn visit_heap_storage(&self, mut visit: impl FnMut(ScopeEdge<'_, V>)) {
        for value in self.vars.values().chain(self.binding_object.as_deref()) {
            visit(ScopeEdge::Value(value));
        }
        for resource in &self.resources {
            resource.visit_values(|value| visit(ScopeEdge::Value(value)));
        }
        for environment in self.parent.iter().chain(
            self.module_imports
                .iter()
                .flat_map(|imports| imports.values().map(|(env, _)| env)),
        ) {
            visit(ScopeEdge::Environment(environment));
        }
        for parameter in self
            .parameters
            .iter()
            .flat_map(|parameters| parameters.values())
        {
            visit(ScopeEdge::Parameter(parameter));
        }
    }

    pub(crate) fn clear_heap_storage(&mut self) {
        self.vars.clear();
        self.parameters = None;
        self.module_imports = None;
        self.lexical.clear();
        self.binding_object = None;
        self.resources.clear();
        self.legacy_functions = None;
    }

    pub(crate) fn add_resource(&mut self, resource: DisposableResource<V>) {
        self.resources.push(resource);
    }

    pub(crate) fn take_resources(&mut self) -> Vec<DisposableResource<V>> {
        std::mem::take(&mut self.resources)
    }

    pub(crate) fn initialized_local(&self, name: &str) -> Option<V>
    where
        V: Clone,
    {
        if let Some((env, name)) = self
            .module_imports
            .as_ref()
            .and_then(|imports| imports.get(name))
        {
            let scope = env.borrow();
            if scope.lexical.get(name) == Some(&LexicalState::Uninitialized) {
                return None;
            }
            return scope.local_value(name);
        }
        if self.lexical.get(name) == Some(&LexicalState::Uninitialized) {
            return None;
        }
        self.local_value(name)
    }

    fn local_value(&self, name: &str) -> Option<V>
    where
        V: Clone,
    {
        if let Some(value) = self.vars.get(name) {
            return Some(value.clone());
        }
        self.parameter(name)
            .map(|parameter| parameter.borrow().clone())
    }

    fn parameter(&self, name: &str) -> Option<&ParameterSlot<V>> {
        self.parameters.as_ref()?.get(name)
    }

    pub(crate) fn alias_parameter(&mut self, name: Rc<str>) -> ParameterSlot<V> {
        let value = self
            .vars
            .remove(&name)
            .expect("initialized mapped parameter");
        let slot = Rc::new(RefCell::new(value));
        self.parameters
            .get_or_insert_with(Box::default)
            .insert(name, slot.clone());
        slot
    }

    fn contains_local(&self, name: &str) -> bool {
        self.vars.contains_key(name) || self.parameter(name).is_some()
    }

    fn local_values(&self) -> impl Iterator<Item = (&Rc<str>, V)>
    where
        V: Clone,
    {
        self.vars
            .iter()
            .map(|(name, value)| (name, value.clone()))
            .chain(
                self.parameters
                    .iter()
                    .flat_map(|params| params.iter())
                    .map(|(name, slot)| (name, slot.borrow().clone())),
            )
    }

    pub(crate) fn initialize_var(&mut self, name: &Rc<str>, initial: impl FnOnce() -> V) {
        if self.parameter(name).is_none() {
            self.vars.entry(name.clone()).or_insert_with(initial);
        }
    }

    pub(crate) fn set_local(&mut self, name: Rc<str>, value: V) {
        if let Some(slot) = self.parameter(&name) {
            *slot.borrow_mut() = value;
        } else {
            self.vars.insert(name, value);
        }
    }

    fn assign_local(&mut self, name: &str, value: &V) -> bool
    where
        V: Clone,
    {
        if let Some(slot) = self.vars.get_mut(name) {
            *slot = value.clone();
            return true;
        }
        if let Some(slot) = self.parameter(name) {
            *slot.borrow_mut() = value.clone();
            return true;
        }
        false
    }

    pub fn declare_lexical(&mut self, name: Rc<str>) {
        self.lexical.insert(name, LexicalState::Uninitialized);
    }

    pub(crate) fn finish_parameter_initialization(&mut self, name: &str) {
        self.lexical.remove(name);
    }

    pub fn initialize_constant(&mut self, name: Rc<str>, value: V) {
        self.lexical.insert(name.clone(), LexicalState::Constant);
        self.vars.insert(name, value);
    }

    pub(crate) fn mark_simple_catch_parameter(&mut self, name: Rc<str>) {
        self.lexical.insert(name, LexicalState::CatchParameter);
        self.has_catch_parameter = true;
    }

    pub(crate) fn initialize_function_name(&mut self, name: Rc<str>, value: V) {
        self.lexical
            .insert(name.clone(), LexicalState::FunctionName);
        self.vars.insert(name, value);
    }

    /// Link to the defining binding, which may still be uninitialized.
    pub(crate) fn link_module_import(&mut self, name: Rc<str>, source: Env<V>, binding: Rc<str>) {
        self.lexical.insert(name.clone(), LexicalState::Constant);
        self.module_imports
            .get_or_insert_with(Box::default)
            .insert(name, (source, binding));
    }

    pub(crate) fn declare_private_name(&mut self, name: Rc<str>) {
        self.private_names
            .get_or_insert_with(Default::default)
            .entry(name)
            .or_insert_with(|| Rc::new(()));
    }

    pub(crate) fn set_parent(&mut self, parent: &Env<V>) {
        let source = parent.borrow();
        self.has_object_environment = source.has_object_environment;
        self.module_referrer = source.module_referrer.clone();
        self.parent = Some(parent.clone());
    }

    pub(crate) fn reset_for_reuse(&mut self) {
        self.tail_returns = false;
        self.vars.clear();
        self.parameters = None;
        self.module_imports = None;
        self.lexical.clear();
        self.resources.clear();
        self.parent = None;
        self.module_referrer = None;
        self.forbid_eval_arguments = false;
        self.eval_bindings = None;
        self.legacy_functions = None;
        self.binding_object = None;
        self.has_object_environment = false;
        self.has_catch_parameter = false;
    }

    pub(crate) fn has_method_home(&self) -> bool {
        self.parent
            .as_ref()
            .is_some_and(|parent| parent.borrow().vars.contains_key("*super-home*"))
    }

    pub(crate) fn mark_eval_binding(&mut self, name: Rc<str>) {
        if !self.contains_local(&name) {
            self.eval_bindings
                .get_or_insert_with(Box::default)
                .insert(name);
        }
    }

    pub(crate) fn delete_binding(&mut self, name: &str) -> bool {
        let deleted = self
            .eval_bindings
            .as_mut()
            .is_some_and(|names| names.remove(name));
        if deleted {
            self.vars.remove(name);
        }
        deleted
    }

    pub(crate) fn has_lexical(&self, name: &str) -> bool {
        self.lexical.contains_key(name)
    }

    pub(crate) fn has_local_binding(&self, name: &str) -> bool {
        self.has_lexical(name) || self.contains_local(name)
    }

    pub(crate) fn parent(&self) -> Option<Env<V>> {
        self.parent.clone()
    }

    pub(crate) fn is_variable_environment(&self) -> bool {
        self.func
    }

    pub(crate) fn assign_binding(&mut self, name: &str, value: &V) -> Assignment
    where
        V: Clone,
    {
        match self.lexical.get(name).copied() {
            Some(LexicalState::Uninitialized) => Assignment::Uninitialized,
            Some(LexicalState::Constant) => Assignment::Immutable,
            Some(LexicalState::FunctionName) => Assignment::ImmutableInStrict,
            _ if self.assign_local(name, value) => Assignment::Written,
            _ => Assignment::Missing,
        }
    }
}

/// Return the root environment of a function or block.
pub fn root_scope<V>(env: &Env<V>) -> Env<V> {
    let mut current = env.clone();
    loop {
        let parent = current.borrow().parent.clone();
        match parent {
            Some(parent) => current = parent,
            None => return current,
        }
    }
}

pub fn scope<V>(parent: Option<&Env<V>>, func: bool) -> Env<V> {
    let (tracker, strict, has_object_environment, has_catch_parameter, tail_returns, module_referrer) =
        parent.map_or((None, false, false, false, false, None), |env| {
            let scope = env.borrow();
            (
                scope.tracker.clone(),
                scope.strict,
                scope.has_object_environment,
                !func && scope.has_catch_parameter,
                !func && scope.tail_returns,
                scope.module_referrer.clone(),
            )
        });
    Rc::new(RefCell::new(Scope {
        vars: HashMap::new(),
        parameters: None,
        module_imports: None,
        lexical: HashMap::new(),
        resources: Vec::new(),
        parent: parent.cloned(),
        module_referrer,
        tracker,
        tracked: false,
        private_names: None,
        func,
        strict,
        tail_returns,
        forbid_eval_arguments: false,
        eval_bindings: None,
        legacy_functions: None,
        binding_object: None,
        has_object_environment,
        has_catch_parameter,
    }))
}

#[derive(Clone, Copy, PartialEq)]
enum LexicalState {
    Uninitialized,
    Mutable,
    Constant,
    FunctionName,
    CatchParameter,
}

enum Binding<V> {
    Uninitialized,
    Initialized(V),
    Missing,
}

fn binding<V: Clone>(env: &Env<V>, name: &str) -> Binding<V> {
    let mut current = env.clone();
    loop {
        let next = {
            let scope = current.borrow();
            if scope.lexical.get(name) == Some(&LexicalState::Uninitialized) {
                return Binding::Uninitialized;
            }
            if let Some(value) = scope.local_value(name) {
                return Binding::Initialized(value);
            }
            if scope
                .module_imports
                .as_ref()
                .is_some_and(|imports| imports.contains_key(name))
            {
                return scope
                    .initialized_local(name)
                    .map_or(Binding::Uninitialized, Binding::Initialized);
            }
            scope.parent.clone()
        };
        match next {
            Some(parent) => current = parent,
            None => return Binding::Missing,
        }
    }
}

pub fn lookup<V: Clone>(env: &Env<V>, name: &str) -> Option<V> {
    match binding(env, name) {
        Binding::Initialized(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn private_name<V>(env: &Env<V>, name: &str) -> Option<Rc<()>> {
    let mut current = env.clone();
    loop {
        let parent = {
            let scope = current.borrow();
            if let Some(key) = scope
                .private_names
                .as_ref()
                .and_then(|names| names.get(name))
            {
                return Some(key.clone());
            }
            scope.parent.clone()
        };
        current = parent?;
    }
}

pub(crate) fn binding_environment<V>(env: &Env<V>, name: &str) -> Option<Env<V>> {
    let mut current = env.clone();
    loop {
        let next = {
            let scope = current.borrow();
            if scope.lexical.contains_key(name) || scope.contains_local(name) {
                return Some(current.clone());
            }
            scope.parent.clone()
        };
        current = next?;
    }
}

/// Snapshot bindings visible from the innermost scope. Suspended lexical
/// bindings have no value and still shadow bindings in outer scopes.
pub fn visible_bindings<V: Clone>(env: &Env<V>) -> Vec<(Rc<str>, Option<V>)> {
    let mut names = HashMap::new();
    let mut current = Some(env.clone());
    while let Some(env) = current {
        let scope = env.borrow();
        for (name, state) in &scope.lexical {
            if *state == LexicalState::Uninitialized && !name.starts_with('*') {
                names.entry(name.clone()).or_insert(None);
            }
        }
        for (name, value) in scope.local_values() {
            if !name.starts_with('*') {
                names.entry(name.clone()).or_insert_with(|| Some(value));
            }
        }
        current = scope.parent.clone();
    }
    let mut bindings: Vec<_> = names.into_iter().collect();
    bindings.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    bindings
}

pub(crate) fn debug_scope_bindings<V: Clone>(env: &Env<V>) -> Vec<Vec<(Rc<str>, Option<V>)>> {
    let mut scopes = Vec::new();
    let mut current = Some(env.clone());
    while let Some(environment) = current {
        let scope = environment.borrow();
        let mut bindings = HashMap::new();
        for (name, value) in scope.local_values() {
            if !name.starts_with('*') {
                bindings.insert(name.clone(), Some(value));
            }
        }
        for (name, state) in &scope.lexical {
            if *state == LexicalState::Uninitialized && !name.starts_with('*') {
                bindings.insert(name.clone(), None);
            }
        }
        let mut bindings: Vec<_> = bindings.into_iter().collect();
        bindings.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        scopes.push(bindings);
        current = scope.parent.clone();
    }
    scopes
}

pub(crate) enum Assignment {
    Written,
    Uninitialized,
    Immutable,
    ImmutableInStrict,
    Missing,
}

fn assign_existing<V: Clone>(env: &Env<V>, name: &str, value: &V) -> Assignment {
    let mut current = env.clone();
    loop {
        let next = {
            let mut scope = current.borrow_mut();
            match scope.assign_binding(name, value) {
                Assignment::Missing => {}
                assignment => return assignment,
            }
            scope.parent.clone()
        };
        match next {
            Some(parent) => current = parent,
            None => return Assignment::Missing,
        }
    }
}

// Blocks without declarations execute in the enclosing environment.
fn binds_current_scope(statement: &Stmt) -> bool {
    match statement.bare() {
        Stmt::Var(VarKind::Let | VarKind::Const, _) | Stmt::Using(..) | Stmt::Func(..) => true,
        Stmt::If(_, yes, no) => {
            binds_current_scope(yes) || no.as_deref().is_some_and(binds_current_scope)
        }
        Stmt::While(_, body) | Stmt::DoWhile(body, _) => binds_current_scope(body),
        _ => false,
    }
}

pub(crate) fn function_scope<V>(env: &Env<V>) -> Env<V> {
    let mut cur = env.clone();
    loop {
        let next = {
            let s = cur.borrow();
            if s.func { None } else { s.parent.clone() }
        };
        match next {
            Some(n) => cur = n,
            None => return cur,
        }
    }
}

pub(crate) fn eval_var_conflict<V>(caller: &Env<V>, var_env: &Env<V>, name: &str) -> bool {
    let mut current = caller.clone();
    loop {
        let scope = current.borrow();
        let is_var = Rc::ptr_eq(&current, var_env);
        if scope.lexical.get(name) != Some(&LexicalState::CatchParameter)
            && (scope.has_lexical(name) || (!is_var && scope.contains_local(name)))
        {
            return true;
        }
        if is_var {
            return false;
        }
        let next = scope.parent.clone().expect("eval variable environment");
        drop(scope);
        current = next;
    }
}

/// An evaluated call that replaces the current function invocation.
pub struct TailCall<V> {
    pub function: V,
    pub receiver: V,
    pub args: Vec<V>,
}

pub enum Control<V> {
    Ret(V),
    TailCall(Box<TailCall<V>>),
    Brk,
    Cont,
    BrkTo(Rc<str>),
    ContTo(usize),
    Throw(V),
    /// The host stopped execution. Script handlers and finally blocks
    /// are skipped while unwinding.
    Halt,
    /// Stop execution when the runtime cannot complete an operation.
    Bail(String),
}

pub type VmResult<T, V> = Result<T, Control<V>>;

/// Execute a compiled body using the supplied host and lexical environment.
///
/// The host provides values, bindings and runtime operations. It controls
/// when to enter the engine, including for event handlers and queued jobs.
pub fn execute<H: Vm + ?Sized>(
    host: &mut H,
    body: &[Stmt],
    env: &Env<H::Value>,
) -> VmResult<(), H::Value> {
    host.hoist(body, env);
    let completion = body
        .iter()
        .try_for_each(|statement| host.exec(statement, env));
    dispose_resources(host, env, completion)
}

fn execute_with_completion<H: Vm + ?Sized>(
    host: &mut H,
    body: &[Stmt],
    env: &Env<H::Value>,
    mut value: Option<&mut H::Value>,
) -> VmResult<(), H::Value> {
    host.hoist(body, env);
    let completion = body
        .iter()
        .try_for_each(|statement| host.exec_with_completion(statement, env, value.as_deref_mut()));
    dispose_resources(host, env, completion)
}

pub(crate) fn dispose_resources<H: Vm + ?Sized, T>(
    host: &mut H,
    env: &Env<H::Value>,
    completion: VmResult<T, H::Value>,
) -> VmResult<T, H::Value> {
    let resources = env.borrow_mut().take_resources();
    dispose_registered_resources(host, resources, completion)
}

pub(crate) fn dispose_registered_resources<H: Vm + ?Sized, T>(
    host: &mut H,
    resources: Vec<DisposableResource<H::Value>>,
    mut completion: VmResult<T, H::Value>,
) -> VmResult<T, H::Value> {
    if matches!(completion, Err(Control::Halt | Control::Bail(_))) {
        return completion;
    }
    for resource in resources.into_iter().rev() {
        let DisposableResource::Sync(call) = resource else {
            return Err(Control::Bail(
                "asynchronous resource in a synchronous scope".into(),
            ));
        };
        let reported =
            matches!(completion, Err(Control::Throw(_))).then(|| host.exception_was_reported());
        match call.call(host) {
            Ok(_) => {
                if let Some(reported) = reported {
                    host.resume_exception_propagation(reported);
                }
            }
            Err(Control::Throw(error)) => {
                completion = Err(merge_disposal_error(host, completion, error));
            }
            Err(control) => return Err(control),
        }
    }
    completion
}

pub(crate) fn merge_disposal_error<H: Vm + ?Sized, T>(
    host: &mut H,
    completion: VmResult<T, H::Value>,
    error: H::Value,
) -> Control<H::Value> {
    Control::Throw(match completion {
        Err(Control::Throw(suppressed)) => host.suppress_disposal_error(error, suppressed),
        _ => error,
    })
}

type ChainValue<V> = (V, Option<V>);

pub(crate) fn eval_chain_base<V: Vm + ?Sized>(
    vm: &mut V,
    expression: &Expr,
    env: &Env<V::Value>,
) -> VmResult<ChainValue<V::Value>, V::Value> {
    match expression {
        Expr::Id(name) => vm.read_callable_identifier(name, env),
        Expr::Member(base, name) => {
            let receiver = vm.eval(base, env)?;
            let value = read_chain_member(vm, &receiver, name, env)?;
            Ok((value, Some(receiver)))
        }
        Expr::Index(base, key) => {
            let receiver = vm.eval(base, env)?;
            let key = vm.eval(key, env)?;
            Ok((vm.get_index(&receiver, &key)?, Some(receiver)))
        }
        Expr::SuperProperty(_) => {
            let receiver = vm.read_this(env)?;
            Ok((vm.eval(expression, env)?, Some(receiver)))
        }
        Expr::OptionalChain(base, steps) => eval_optional_chain(vm, base, steps, env),
        _ => Ok((vm.eval(expression, env)?, None)),
    }
}

fn read_chain_member<V: Vm + ?Sized>(
    vm: &mut V,
    receiver: &V::Value,
    name: &str,
    env: &Env<V::Value>,
) -> VmResult<V::Value, V::Value> {
    if name.starts_with('#') {
        vm.get_private(receiver, name, env)
    } else {
        vm.get(receiver, name)
    }
}

fn eval_optional_chain<V: Vm + ?Sized>(
    vm: &mut V,
    base: &Expr,
    steps: &[OptionalChainStep],
    env: &Env<V::Value>,
) -> VmResult<ChainValue<V::Value>, V::Value> {
    Ok(resolve_optional_chain(vm, base, steps, env)?.unwrap_or_else(|| (V::undefined(), None)))
}

pub(crate) fn prepare_optional_tail_call<V: Vm + ?Sized>(
    vm: &mut V,
    base: &Expr,
    prefix: &[OptionalChainStep],
    optional: bool,
    args: &[Expr],
    env: &Env<V::Value>,
) -> VmResult<Option<TailCall<V::Value>>, V::Value> {
    let Some((function, receiver)) = resolve_optional_chain(vm, base, prefix, env)? else {
        return Ok(None);
    };
    if optional && V::nullish(&function) {
        return Ok(None);
    }
    Ok(Some(TailCall {
        function,
        receiver: receiver.unwrap_or_else(V::undefined),
        args: vm.list(args, env)?,
    }))
}

pub(crate) fn resolve_optional_chain<V: Vm + ?Sized>(
    vm: &mut V,
    base: &Expr,
    steps: &[OptionalChainStep],
    env: &Env<V::Value>,
) -> VmResult<Option<ChainValue<V::Value>>, V::Value> {
    let (mut value, mut receiver) = eval_chain_base(vm, base, env)?;
    for step in steps {
        if step.optional && V::nullish(&value) {
            return Ok(None);
        }
        match &step.operation {
            OptionalChainOperation::Member(name) => {
                let next = read_chain_member(vm, &value, name, env)?;
                receiver = Some(value);
                value = next;
            }
            OptionalChainOperation::Index(key) => {
                let key = vm.eval(key, env)?;
                let next = vm.get_index(&value, &key)?;
                receiver = Some(value);
                value = next;
            }
            OptionalChainOperation::Call(args) => {
                let args = vm.list(args, env)?;
                value = vm.call(&value, receiver.take().unwrap_or_else(V::undefined), args)?;
            }
        }
    }
    Ok(Some((value, receiver)))
}

pub(crate) fn initialize_keyed_binding<T: Vm + ?Sized>(
    vm: &mut T,
    source: &T::Value,
    key: &Expr,
    binding: &BindingElement,
    kind: VarKind,
    env: &Env<T::Value>,
    excluded: Option<&mut Vec<T::Value>>,
) -> VmResult<(), T::Value> {
    let value = if let Expr::Str(key) = key {
        if let Some(excluded) = excluded {
            excluded.push(T::string(key.clone()));
        }
        vm.get(source, key)?
    } else {
        let key = vm.eval(key, env)?;
        if let Some(excluded) = excluded {
            let (canonical, value) = vm.read_binding_property(source, key)?;
            excluded.push(canonical);
            value
        } else {
            vm.get_index(source, &key)?
        }
    };
    vm.bind_element(binding, value, kind, env)
}

/// The BabyJS interpreter's runtime hooks. The embedder supplies its values
/// and host objects. The interpreter owns statement and expression dispatch.
pub trait Vm {
    type Value: Clone;
    type LoopItems: Iterator<Item = Self::Value>;

    fn global(&self) -> &Env<Self::Value>;
    fn tick(&mut self) -> VmResult<(), Self::Value>;
    fn note_statement(&mut self, position: u64);
    fn undefined() -> Self::Value;
    fn number(value: f64) -> Self::Value;
    fn bigint_literal(
        &mut self,
        _magnitude: &num_bigint::BigUint,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail("BigInt execution on this host".into()))
    }
    fn string(value: Rc<str>) -> Self::Value;
    /// Construct a literal whose UTF-16 code units include isolated surrogates.
    fn string_utf16_literal(
        &mut self,
        _code_units: &Rc<[u16]>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail(
            "exact UTF-16 string literals on this host".into(),
        ))
    }
    /// Evaluate a literal whose pattern spelling contains isolated UTF-16
    /// surrogates. The code units include both delimiters and flags.
    fn regexp_utf16_literal(&mut self, _code_units: &[u16]) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail(
            "regular expression literal with isolated surrogates".into(),
        ))
    }
    /// Return the cached, frozen strings array for a tagged template site.
    fn tagged_template_object(
        &mut self,
        _segments: &Rc<[TemplateSegment]>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail(
            "tagged template execution on this host".into(),
        ))
    }
    fn prepare_tagged_template_call(
        &mut self,
        tag: &Expr,
        segments: &Rc<[TemplateSegment]>,
        expressions: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<TailCall<Self::Value>, Self::Value> {
        let (function, receiver) = eval_chain_base(self, tag, env)?;
        let mut args = Vec::with_capacity(expressions.len() + 1);
        args.push(self.tagged_template_object(segments)?);
        for expression in expressions {
            args.push(self.eval(expression, env)?);
        }
        Ok(TailCall {
            function,
            receiver: receiver.unwrap_or_else(Self::undefined),
            args,
        })
    }

    fn eval_return(
        &mut self,
        expression: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.eval(expression, env)
    }

    fn array(values: Vec<Self::Value>) -> Self::Value;
    fn create_array(&self, values: Vec<Self::Value>) -> Self::Value {
        Self::array(values)
    }
    fn array_literal(
        &mut self,
        items: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        Ok(Self::array(self.list(items, env)?))
    }
    fn closure(def: &Rc<FuncDef>, env: &Env<Self::Value>) -> Self::Value;
    fn make_closure(&mut self, def: &Rc<FuncDef>, env: &Env<Self::Value>) -> Self::Value {
        Self::closure(def, env)
    }
    fn make_named_closure(
        &mut self,
        def: &Rc<FuncDef>,
        _name: &Rc<str>,
        env: &Env<Self::Value>,
    ) -> Self::Value {
        self.make_closure(def, env)
    }
    fn truthy(value: &Self::Value) -> bool;
    fn nullish(value: &Self::Value) -> bool;
    fn strict_eq(left: &Self::Value, right: &Self::Value) -> bool;
    fn binary(
        op: &str,
        left: &Self::Value,
        right: &Self::Value,
    ) -> VmResult<Self::Value, Self::Value>;
    fn this_value(&self, env: &Env<Self::Value>) -> Self::Value;
    fn read_this(&self, env: &Env<Self::Value>) -> VmResult<Self::Value, Self::Value> {
        Ok(self.this_value(env))
    }
    fn property_key(value: &Self::Value) -> String;
    fn ident(&mut self, name: &str, env: &Env<Self::Value>) -> VmResult<Self::Value, Self::Value>;

    fn read_identifier(
        &mut self,
        name: &str,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.read_lexical_identifier(name, env)
    }

    fn read_lexical_identifier(
        &mut self,
        name: &str,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        match binding(env, name) {
            Binding::Initialized(value) => Ok(value),
            Binding::Uninitialized => Err(Control::Throw(self.uninitialized_binding_error(name))),
            Binding::Missing => self.ident(name, env),
        }
    }

    fn read_callable_identifier(
        &mut self,
        name: &str,
        env: &Env<Self::Value>,
    ) -> VmResult<(Self::Value, Option<Self::Value>), Self::Value> {
        Ok((self.read_identifier(name, env)?, None))
    }

    fn object_environment(
        &mut self,
        _object: Self::Value,
        _parent: &Env<Self::Value>,
    ) -> VmResult<Env<Self::Value>, Self::Value> {
        Err(Control::Bail(
            "with statement requires object environments".into(),
        ))
    }
    fn binary_runtime(
        &mut self,
        op: &str,
        left: &Self::Value,
        right: &Self::Value,
    ) -> VmResult<Self::Value, Self::Value> {
        Self::binary(op, left, right)
    }
    fn get(&mut self, value: &Self::Value, name: &str) -> VmResult<Self::Value, Self::Value>;
    fn get_index(
        &mut self,
        value: &Self::Value,
        index: &Self::Value,
    ) -> VmResult<Self::Value, Self::Value>;
    fn list(
        &mut self,
        values: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Vec<Self::Value>, Self::Value>;
    fn call(
        &mut self,
        f: &Self::Value,
        this: Self::Value,
        args: Vec<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn call_method(
        &mut self,
        this: &Self::Value,
        name: &str,
        args: Vec<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    /// Dispatch a member call whose arguments have yet to be evaluated.
    fn call_member(
        &mut self,
        this: Self::Value,
        name: &str,
        args: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        let args = self.list(args, env)?;
        self.call_method(&this, name, args)
    }
    fn call_index(
        &mut self,
        this: Self::Value,
        key: String,
        args: Vec<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn call_computed(
        &mut self,
        this: Self::Value,
        key: Self::Value,
        args: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        let key = Self::property_key(&key);
        let args = self.list(args, env)?;
        self.call_index(this, key, args)
    }
    fn get_private(
        &mut self,
        receiver: &Self::Value,
        name: &str,
        _: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.get(receiver, name)
    }
    fn call_private(
        &mut self,
        receiver: Self::Value,
        name: &str,
        args: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        let args = self.list(args, env)?;
        self.call_method(&receiver, name, args)
    }
    fn call_super_property(
        &mut self,
        _: &Expr,
        _: &[Expr],
        _: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail("super property call".into()))
    }
    fn loop_items(
        &mut self,
        value: &Self::Value,
        keys: bool,
    ) -> VmResult<Self::LoopItems, Self::Value>;
    fn await_value(&mut self, value: Self::Value) -> VmResult<Self::Value, Self::Value>;
    fn eval_cold(
        &mut self,
        expr: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn eval_object_with_accessors(
        &mut self,
        _properties: &[(Expr, ObjectProperty)],
        _has_prototype_setter: bool,
        _env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail(
            "object literal accessor execution on this host".into(),
        ))
    }

    fn eval_object_with_spread(
        &mut self,
        _parts: &[ObjectLiteralPart],
        _has_prototype_setter: bool,
        _env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail(
            "object literal spread execution on this host".into(),
        ))
    }

    fn eval_class(
        &mut self,
        def: &Rc<ClassDef>,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn eval_named_class(
        &mut self,
        def: &Rc<ClassDef>,
        _name: &Rc<str>,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.eval_class(def, env)
    }
    fn eval_extended_class(
        &mut self,
        _class: &ExtendedClass,
        _inferred_name: Option<Self::Value>,
        _env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail("class decorators and auto-accessors".into()))
    }
    fn eval_new(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn eval_instanceof(
        &mut self,
        left: &Expr,
        right: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;
    fn eval_in(
        &mut self,
        left: &Expr,
        right: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value>;

    /// Create the iterator record for an array binding pattern.
    fn binding_items(&mut self, value: &Self::Value) -> VmResult<Self::LoopItems, Self::Value> {
        self.loop_items(value, false)
    }

    /// Advance using the executing host, including user-defined iterator methods.
    fn next_loop_item(
        &mut self,
        items: &mut Self::LoopItems,
    ) -> VmResult<Option<Self::Value>, Self::Value> {
        Ok(items.next())
    }

    fn close_loop_items(&mut self, _items: &mut Self::LoopItems) -> VmResult<(), Self::Value> {
        Ok(())
    }

    fn finish_iteration<T>(
        &mut self,
        items: &mut Self::LoopItems,
        completion: VmResult<T, Self::Value>,
    ) -> VmResult<T, Self::Value> {
        if matches!(completion, Err(Control::Halt | Control::Bail(_))) {
            return completion;
        }
        let closed = self.close_loop_items(items);
        if matches!(completion, Err(Control::Throw(_)))
            && !matches!(closed, Err(Control::Halt | Control::Bail(_)))
        {
            return completion;
        }
        closed?;
        completion
    }

    fn binding_type_error(&self, message: &str) -> Self::Value {
        Self::string(format!("TypeError: {message}").into())
    }

    fn object_rest(
        &mut self,
        _source: &Self::Value,
        _excluded: &[Rc<str>],
    ) -> VmResult<Self::Value, Self::Value> {
        Err(Control::Bail("object rest".into()))
    }

    fn read_binding_property(
        &mut self,
        source: &Self::Value,
        key: Self::Value,
    ) -> VmResult<(Self::Value, Self::Value), Self::Value> {
        let canonical = Self::string(Self::property_key(&key).into());
        Ok((canonical, self.get_index(source, &key)?))
    }

    fn object_rest_with_keys(
        &mut self,
        source: &Self::Value,
        excluded: &[Self::Value],
    ) -> VmResult<Self::Value, Self::Value> {
        let excluded: Vec<_> = excluded
            .iter()
            .map(|key| Self::property_key(key).into())
            .collect();
        self.object_rest(source, &excluded)
    }

    fn initialize_keyed_binding(
        &mut self,
        source: &Self::Value,
        key: &Expr,
        binding: &BindingElement,
        kind: VarKind,
        env: &Env<Self::Value>,
        excluded: Option<&mut Vec<Self::Value>>,
    ) -> VmResult<(), Self::Value> {
        initialize_keyed_binding(self, source, key, binding, kind, env, excluded)
    }

    fn bind_pattern(
        &mut self,
        pattern: &BindingPattern,
        value: Option<Self::Value>,
        kind: VarKind,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        match pattern {
            BindingPattern::Name(name) => {
                let target = if kind == VarKind::Var {
                    function_scope(env)
                } else {
                    env.clone()
                };
                if kind == VarKind::Var {
                    return self.bind_var(name, value, &target, env);
                }
                let mut scope = target.borrow_mut();
                if kind == VarKind::Const {
                    scope.lexical.insert(name.clone(), LexicalState::Constant);
                } else if kind == VarKind::Let {
                    scope.lexical.insert(name.clone(), LexicalState::Mutable);
                }
                scope.set_local(name.clone(), value.unwrap_or_else(Self::undefined));
            }
            BindingPattern::Object(properties, rest) => {
                let value = value
                    .ok_or_else(|| Control::Bail("binding pattern requires a value".into()))?;
                if Self::nullish(&value) {
                    return Err(Control::Throw(
                        self.binding_type_error("cannot destructure null or undefined"),
                    ));
                }
                let mut excluded = rest.as_ref().map(|_| Vec::with_capacity(properties.len()));
                for (key, binding) in properties {
                    self.initialize_keyed_binding(
                        &value,
                        key,
                        binding,
                        kind,
                        env,
                        excluded.as_mut(),
                    )?;
                }
                if let Some((name, excluded)) = rest.as_ref().zip(excluded) {
                    let rest = self.object_rest_with_keys(&value, &excluded)?;
                    self.bind_pattern(&BindingPattern::Name(name.clone()), Some(rest), kind, env)?;
                }
            }
            BindingPattern::Array(elements, rest) => {
                let value = value
                    .ok_or_else(|| Control::Bail("binding pattern requires a value".into()))?;
                let mut items = self.binding_items(&value)?;
                let completion = (|| {
                    let mut exhausted = false;
                    for binding in elements {
                        let item = if exhausted {
                            None
                        } else {
                            self.next_loop_item(&mut items)?
                        };
                        exhausted = item.is_none();
                        if let Some(binding) = binding {
                            self.bind_element(
                                binding,
                                item.unwrap_or_else(Self::undefined),
                                kind,
                                env,
                            )?;
                        }
                    }
                    if let Some(rest) = rest {
                        let mut tail = Vec::new();
                        if !exhausted {
                            while let Some(item) = self.next_loop_item(&mut items)? {
                                self.tick()?;
                                tail.push(item);
                            }
                        }
                        self.bind_pattern(rest, Some(self.create_array(tail)), kind, env)?;
                    }
                    Ok(())
                })();
                self.finish_iteration(&mut items, completion)?;
            }
        }
        Ok(())
    }

    fn bind_element(
        &mut self,
        binding: &BindingElement,
        value: Self::Value,
        kind: VarKind,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        let value = if Self::strict_eq(&value, &Self::undefined())
            && let Some(default) = &binding.default
        {
            self.eval_binding_initializer(&binding.pattern, default, env)?
        } else {
            value
        };
        self.bind_pattern(&binding.pattern, Some(value), kind, env)
    }

    /// Resolve and validate the current synchronous disposal method for a resource.
    /// Nullish resources have no disposal method.
    fn sync_dispose_method(
        &mut self,
        _value: &Self::Value,
    ) -> VmResult<Option<Self::Value>, Self::Value> {
        Err(Control::Bail(
            "using declarations require resource disposal".into(),
        ))
    }

    /// Combine a newer disposal exception with the exception it supersedes.
    fn suppress_disposal_error(
        &mut self,
        error: Self::Value,
        _suppressed: Self::Value,
    ) -> Self::Value {
        error
    }

    /// Evaluate an initializer and infer names for anonymous definitions.
    fn eval_using_initializer(
        &mut self,
        binding: &BindingPattern,
        initializer: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.eval_binding_initializer(binding, initializer, env)
    }

    fn eval_binding_initializer(
        &mut self,
        binding: &BindingPattern,
        initializer: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        if let BindingPattern::Name(name) = binding {
            self.eval_named_initializer(name, initializer, env)
        } else {
            self.eval(initializer, env)
        }
    }

    fn eval_named_initializer(
        &mut self,
        name: &Rc<str>,
        initializer: &Expr,
        env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        match initializer {
            Expr::Func(def) => {
                self.tick()?;
                Ok(self.make_named_closure(def, name, env))
            }
            Expr::Class(def) if def.name.is_none() => {
                self.tick()?;
                self.eval_named_class(def, name, env)
            }
            Expr::ExtendedClass(class) if class.definition.name.is_none() => {
                self.tick()?;
                self.eval_extended_class(class, Some(Self::string(name.clone())), env)
            }
            _ => self.eval(initializer, env),
        }
    }

    /// Capture the method before initializing the immutable resource binding.
    fn bind_disposable(
        &mut self,
        binding: &BindingPattern,
        resource: Self::Value,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        if let Some(method) = self.sync_dispose_method(&resource)? {
            env.borrow_mut()
                .add_resource(DisposableResource::Sync(DisposalCall {
                    receiver: resource.clone(),
                    method,
                    argument: None,
                }));
        }
        self.bind_pattern(binding, Some(resource), VarKind::Const, env)
    }

    fn bind_var(
        &mut self,
        name: &Rc<str>,
        value: Option<Self::Value>,
        target: &Env<Self::Value>,
        _env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        let mut scope = target.borrow_mut();
        if let Some(value) = value {
            scope.set_local(name.clone(), value);
        } else {
            scope.initialize_var(name, Self::undefined);
        }
        Ok(())
    }

    fn initialize_declarator(
        &mut self,
        kind: VarKind,
        binding: &BindingPattern,
        initializer: Option<&Expr>,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        let value = initializer
            .map(|expr| self.eval_binding_initializer(binding, expr, env))
            .transpose()?;
        self.bind_pattern(binding, value, kind, env)
    }

    fn evaluate_function_declaration(
        &mut self,
        _name: &Rc<str>,
        _definition: &Rc<FuncDef>,
        _env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        Ok(())
    }

    fn hoist(&mut self, stmts: &[Stmt], env: &Env<Self::Value>) {
        self.hoist_in(stmts, env, env);
    }

    fn hoist_in(&mut self, stmts: &[Stmt], env: &Env<Self::Value>, var_env: &Env<Self::Value>) {
        if var_env.borrow().func {
            let mut var_scope = var_env.borrow_mut();
            for statement in stmts {
                statement.visit_var_declarations(&mut |name| {
                    var_scope.initialize_var(name, Self::undefined);
                });
            }
        }
        hoist_lexical(stmts, env);
        for statement in stmts {
            if let Stmt::Func(name, def) = statement.bare() {
                let f = self.make_named_closure(def, name, env);
                var_env.borrow_mut().set_local(name.clone(), f);
            }
        }
    }

    fn has_binding(env: &Env<Self::Value>, name: &str) -> bool {
        !matches!(binding(env, name), Binding::Missing)
    }

    fn uninitialized_binding_error(&self, name: &str) -> Self::Value {
        Self::string(format!("ReferenceError: cannot access {name} before initialization").into())
    }

    fn unresolvable_binding_error(&self, name: &str) -> Self::Value {
        Self::string(format!("ReferenceError: {name} is not defined").into())
    }

    fn call_eval_identifier(
        &mut self,
        function: &Self::Value,
        receiver: Self::Value,
        args: Vec<Self::Value>,
        _env: &Env<Self::Value>,
    ) -> VmResult<Self::Value, Self::Value> {
        self.call(function, receiver, args)
    }

    fn before_statement(
        &mut self,
        position: u64,
        _env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        self.note_statement(position);
        Ok(())
    }

    /// Handle a debugger statement. The optional position uses the same
    /// script ID and offset encoding as before_statement.
    fn debugger_statement(
        &mut self,
        position: Option<u64>,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        if let Some(position) = position {
            self.before_statement(position, env)?;
        }
        Ok(())
    }

    /// Observe an opt-in branch predicate after it evaluates successfully.
    fn observe_branch(
        &mut self,
        _position: u64,
        _kind: crate::BranchKind,
        _predicate: &Self::Value,
    ) {
    }

    /// Observe an exception before a marked statement unwinds. Enclosing
    /// statements may observe the same propagation on its way to a handler.
    fn exception_raised(
        &mut self,
        _position: u64,
        _env: &Env<Self::Value>,
        _reason: &Self::Value,
    ) -> VmResult<(), Self::Value> {
        Ok(())
    }

    fn exception_caught(&mut self) {}

    fn exception_was_reported(&self) -> bool {
        false
    }

    fn resume_exception_propagation(&mut self, _reported: bool) {}

    fn looped(&mut self, body: &Stmt, env: &Env<Self::Value>) -> VmResult<bool, Self::Value> {
        self.looped_with_completion(body, env, None)
    }

    fn looped_with_completion(
        &mut self,
        body: &Stmt,
        env: &Env<Self::Value>,
        value: Option<&mut Self::Value>,
    ) -> VmResult<bool, Self::Value> {
        match self.exec_with_completion(body, env, value) {
            Ok(()) | Err(Control::Cont | Control::ContTo(0)) => Ok(false),
            Err(Control::Brk) => Ok(true),
            Err(Control::ContTo(remaining)) => Err(Control::ContTo(remaining - 1)),
            Err(e) => Err(e),
        }
    }

    fn const_assignment_error(&self) -> Self::Value;

    fn set_var(
        &mut self,
        name: &Rc<str>,
        v: Self::Value,
        env: &Env<Self::Value>,
    ) -> VmResult<(), Self::Value> {
        match assign_existing(env, name, &v) {
            Assignment::Written => {}
            Assignment::Uninitialized => {
                return Err(Control::Throw(self.uninitialized_binding_error(name)));
            }
            Assignment::Immutable => return Err(Control::Throw(self.const_assignment_error())),
            Assignment::ImmutableInStrict => {
                if env.borrow().strict {
                    return Err(Control::Throw(self.const_assignment_error()));
                }
            }
            Assignment::Missing => {
                if env.borrow().strict {
                    return Err(Control::Throw(self.unresolvable_binding_error(name)));
                }
                self.global().borrow_mut().vars.insert(name.clone(), v);
            }
        }
        Ok(())
    }

    fn exec(&mut self, s: &Stmt, env: &Env<Self::Value>) -> VmResult<(), Self::Value> {
        self.exec_with_completion(s, env, None)
    }

    fn exec_with_completion(
        &mut self,
        s: &Stmt,
        env: &Env<Self::Value>,
        mut value: Option<&mut Self::Value>,
    ) -> VmResult<(), Self::Value> {
        if let Stmt::At(position, inner) = s {
            let result = if matches!(inner.as_ref(), Stmt::Debugger) {
                self.debugger_statement(Some(*position), env)
                    .and_then(|()| self.tick())
            } else {
                self.before_statement(*position, env)?;
                self.exec_with_completion(inner, env, value)
            };
            if let Err(Control::Throw(reason)) = &result {
                self.exception_raised(*position, env, reason)?;
            }
            return result;
        }
        self.tick()?;
        if matches!(
            s,
            Stmt::If(..)
                | Stmt::For(..)
                | Stmt::ForOf(..)
                | Stmt::ForUsingOf { .. }
                | Stmt::While(..)
                | Stmt::DoWhile(..)
                | Stmt::Switch(..)
                | Stmt::Try(..)
                | Stmt::With(..)
        ) && let Some(value) = value.as_deref_mut()
        {
            *value = Self::undefined();
        }
        match s {
            Stmt::Expr(e) => {
                let result = self.eval(e, env)?;
                if let Some(value) = value {
                    *value = result;
                }
            }
            Stmt::Var(kind, decls) => {
                for (binding, init) in decls {
                    self.initialize_declarator(*kind, binding, init.as_ref(), env)?;
                }
            }
            Stmt::Func(name, definition) => self.evaluate_function_declaration(name, definition, env)?,
            Stmt::Empty
            | Stmt::Import(..)
            | Stmt::ExportFrom(..)
            | Stmt::At(..) => {}
            Stmt::Debugger => self.debugger_statement(None, env)?,
            Stmt::ModuleAttributes(..) => {
                return Err(Control::Bail(
                    "import attributes require module host support".into(),
                ));
            }
            Stmt::ImportDeferred(..) => {
                return Err(Control::Bail(
                    "deferred namespace import requires module host support".into(),
                ));
            }
            Stmt::ImportSource(..) => {
                return Err(Control::Bail(
                    "source-phase import requires module host support".into(),
                ));
            }
            Stmt::ImportWithStarName(..)
            | Stmt::ExportFromWithStarName(..)
            | Stmt::ExportNamespaceAsStar(..) => {
                return Err(Control::Bail(
                    "literal '*' module name requires module host support".into(),
                ));
            }
            Stmt::Export(decl, _) => self.exec_with_completion(decl, env, value)?,
            Stmt::Using(UsingMode::Sync, declarations) => {
                env.borrow_mut().tail_returns = false;
                for (binding, init) in declarations {
                    let Some(init) = init else {
                        return Err(Control::Bail("using declaration has no initializer".into()));
                    };
                    let resource = self.eval_using_initializer(binding, init, env)?;
                    self.bind_disposable(binding, resource, env)?;
                }
            }
            Stmt::Using(UsingMode::Async, _) => {
                return Err(Control::Bail("await using execution".into()));
            }
            Stmt::With(object, body) => {
                let object = self.eval(object, env)?;
                let inner = self.object_environment(object, env)?;
                self.exec_with_completion(body, &inner, value)?;
            }
            Stmt::Ret(e) => {
                let v = match e {
                    Some(e) => self.eval_return(e, env)?,
                    None => Self::undefined(),
                };
                return Err(Control::Ret(v));
            }
            Stmt::If(c, then, otherwise) => {
                if Self::truthy(&self.eval(c, env)?) {
                    self.exec_with_completion(then, env, value)?;
                } else if let Some(otherwise) = otherwise {
                    self.exec_with_completion(otherwise, env, value)?;
                }
            }
            Stmt::Block(body) => {
                if body.iter().any(binds_current_scope) {
                    let inner = scope(Some(env), false);
                    execute_with_completion(self, body, &inner, value)?;
                } else {
                    for statement in body {
                        self.exec_with_completion(statement, env, value.as_deref_mut())?;
                    }
                }
            }
            Stmt::While(c, body) => {
                while Self::truthy(&self.eval(c, env)?) {
                    if self.looped_with_completion(body, env, value.as_deref_mut())? {
                        break;
                    }
                }
            }
            Stmt::Switch(discriminant, cases) => {
                let discriminant = self.eval(discriminant, env)?;
                let inner = scope(Some(env), false);
                for (_, body) in cases {
                    self.hoist(body, &inner);
                }
                let mut start = None;
                for (index, (test, _)) in cases.iter().enumerate() {
                    if let Some(test) = test
                        && Self::strict_eq(&discriminant, &self.eval(test, &inner)?)
                    {
                        start = Some(index);
                        break;
                    }
                }
                let start = start.or_else(|| cases.iter().position(|(test, _)| test.is_none()));
                let completion = (|| {
                    if let Some(start) = start {
                        for (_, body) in &cases[start..] {
                            for statement in body {
                                self.exec_with_completion(statement, &inner, value.as_deref_mut())?;
                            }
                        }
                    }
                    Ok(())
                })();
                match dispose_resources(self, &inner, completion) {
                    Err(Control::Brk) => {}
                    completion => completion?,
                }
            }
            Stmt::DoWhile(body, c) => loop {
                if self.looped_with_completion(body, env, value.as_deref_mut())?
                    || !Self::truthy(&self.eval(c, env)?)
                {
                    break;
                }
            },
            Stmt::For(init, cond, update, body) => {
                let mut inner = scope(Some(env), false);
                let using = matches!(init.as_deref().map(Stmt::bare), Some(Stmt::Using(..)));
                let completion = (|| {
                    if let Some(init) = init {
                        self.hoist(std::slice::from_ref(init.as_ref()), &inner);
                        self.exec(init, &inner)?;
                    }
                    // ECMA-262 §14.7.4.4 CreatePerIterationEnvironment: with a
                    // `let` head each iteration gets its own copy of the
                    // bindings (made before the first test and before each
                    // increment), so closures keep their iteration's values.
                    let per_iteration = matches!(init.as_deref(), Some(Stmt::Var(VarKind::Let, _)));
                    let next_iteration = |inner: &Env<Self::Value>| -> Env<Self::Value> {
                        let copy = scope(Some(env), false);
                        let inner = inner.borrow();
                        copy.borrow_mut().vars = inner.vars.clone();
                        copy.borrow_mut().lexical = inner.lexical.clone();
                        copy
                    };
                    if per_iteration && Rc::strong_count(&inner) != 1 {
                        inner = next_iteration(&inner);
                    }
                    loop {
                        if let Some(c) = cond
                            && !Self::truthy(&self.eval(c, &inner)?)
                        {
                            break;
                        }
                        if self.looped_with_completion(body, &inner, value.as_deref_mut())? {
                            break;
                        }
                        if per_iteration && Rc::strong_count(&inner) != 1 {
                            inner = next_iteration(&inner);
                        }
                        if let Some(u) = update {
                            self.eval(u, &inner)?;
                        }
                    }
                    Ok(())
                })();
                if using {
                    dispose_resources(self, &inner, completion)?;
                } else {
                    completion?;
                }
            }
            Stmt::ForAwaitOf(..) => return Err(Control::Bail("for await execution".into())),
            Stmt::ForOf(..) | Stmt::ForUsingOf { .. } => {
                let (kind, binding, iter, body, is_in, using) = match s {
                    Stmt::ForOf(kind, binding, iter, body, is_in) => {
                        (*kind, binding, iter, body, *is_in, false)
                    }
                    Stmt::ForUsingOf {
                        mode: UsingMode::Sync,
                        await_iteration: false,
                        binding,
                        iterable,
                        body,
                    } => (Some(VarKind::Const), binding, iterable, body, false, true),
                    _ => return Err(Control::Bail("asynchronous using iteration".into())),
                };
                let lexical = matches!(kind, Some(VarKind::Let | VarKind::Const));
                let iterable = if lexical {
                    let head = scope(Some(env), false);
                    binding.visit_names(&mut |name| {
                        head.borrow_mut()
                            .lexical
                            .insert(name.clone(), LexicalState::Uninitialized);
                    });
                    self.eval(iter, &head)?
                } else {
                    self.eval(iter, env)?
                };
                let mut items = self.loop_items(&iterable, is_in)?;
                let completion = (|| {
                    while let Some(item) = self.next_loop_item(&mut items)? {
                        let inner = scope(Some(env), false);
                        // An of-loop must still close its iterator after the return.
                        if !is_in {
                            inner.borrow_mut().tail_returns = false;
                        }
                        if lexical {
                            binding.visit_names(&mut |name| {
                                inner
                                    .borrow_mut()
                                    .lexical
                                    .insert(name.clone(), LexicalState::Uninitialized);
                            });
                        }
                        if using {
                            let completion =
                                self.bind_disposable(binding, item, &inner).and_then(|()| {
                                    self.exec_with_completion(body, &inner, value.as_deref_mut())
                                });
                            match dispose_resources(self, &inner, completion) {
                                Ok(()) | Err(Control::Cont | Control::ContTo(0)) => {}
                                Err(Control::Brk) => break,
                                Err(Control::ContTo(remaining)) => {
                                    return Err(Control::ContTo(remaining - 1));
                                }
                                Err(error) => return Err(error),
                            }
                            continue;
                        }
                        if let Some(kind) = kind {
                            self.bind_pattern(binding, Some(item), kind, &inner)?;
                        } else if let BindingPattern::Name(name) = binding {
                            self.set_var(name, item, env)?;
                        } else {
                            return Err(Control::Bail(
                                "unsupported assignment pattern in loop head".into(),
                            ));
                        }
                        if self.looped_with_completion(body, &inner, value.as_deref_mut())? {
                            break;
                        }
                    }
                    Ok(())
                })();
                self.finish_iteration(&mut items, completion)?;
            }
            Stmt::Break => return Err(Control::Brk),
            Stmt::Continue => return Err(Control::Cont),
            Stmt::BreakTo(name) => return Err(Control::BrkTo(name.clone())),
            Stmt::ContinueTo(remaining) => return Err(Control::ContTo(*remaining)),
            Stmt::Labeled(labels, body) => match self.exec_with_completion(body, env, value) {
                Err(Control::BrkTo(name)) if labels.contains(&name) => {}
                completion => completion?,
            },
            Stmt::Throw(e) => {
                let v = self.eval(e, env)?;
                return Err(Control::Throw(v));
            }
            Stmt::Try(body, catch, finally) => {
                let protected = scope(Some(env), false);
                protected.borrow_mut().tail_returns = false;
                let result = execute_with_completion(self, body, &protected, value.as_deref_mut());
                let result = match (result, catch) {
                    (Err(Control::Throw(v)), Some((name, handler))) => {
                        self.exception_caught();
                        if let Some(value) = value.as_deref_mut() {
                            *value = Self::undefined();
                        }
                        let inner = scope(Some(env), false);
                        if finally.is_some() {
                            inner.borrow_mut().tail_returns = false;
                        }
                        let bind = if let Some(binding) = name {
                            binding.visit_names(&mut |name| {
                                inner
                                    .borrow_mut()
                                    .lexical
                                    .insert(name.clone(), LexicalState::Uninitialized);
                            });
                            self.bind_pattern(binding, Some(v), VarKind::Let, &inner)
                                .map(|()| {
                                    if let BindingPattern::Name(name) = binding {
                                        inner.borrow_mut().mark_simple_catch_parameter(name.clone());
                                    }
                                })
                        } else {
                            Ok(())
                        };
                        bind.and_then(|()| {
                            let block = if name.is_some() {
                                scope(Some(&inner), false)
                            } else {
                                inner
                            };
                            execute_with_completion(self, handler, &block, value.as_deref_mut())
                        })
                    }
                    (result, _) => result,
                };
                // A halted continuation never resumes, so its `finally`
                // never runs either.
                if !matches!(result, Err(Control::Halt)) {
                    if let Some(f) = finally {
                        let propagate = matches!(result, Err(Control::Throw(_)))
                            .then(|| self.exception_was_reported());
                        let mut finally_value = Self::undefined();
                        let output = value.as_ref().map(|_| &mut finally_value);
                        if let Err(error) =
                            execute_with_completion(self, f, &scope(Some(env), false), output)
                        {
                            if let Some(value) = value {
                                *value = finally_value;
                            }
                            return Err(error);
                        }
                        if let Some(reported) = propagate {
                            self.resume_exception_propagation(reported);
                        }
                    }
                }
                result?;
            }
        }
        Ok(())
    }

    fn eval(&mut self, e: &Expr, env: &Env<Self::Value>) -> VmResult<Self::Value, Self::Value> {
        Ok(match e {
            Expr::Num(n) => Self::number(*n),
            Expr::BigInt(magnitude) => self.bigint_literal(magnitude)?,
            Expr::Str(s) | Expr::StrictDirective(s) => Self::string(s.clone()),
            Expr::Utf16String(code_units) => self.string_utf16_literal(code_units)?,
            Expr::PrivateName(name) => Self::string(name.clone()),
            Expr::Id(name) | Expr::ParenthesizedAssignmentIdentifier(name) => {
                self.read_identifier(name, env)?
            }
            Expr::This => self.read_this(env)?,
            Expr::Hole => Self::undefined(),
            Expr::Class(def) => return self.eval_class(def, env),
            Expr::ExtendedClass(class) => return self.eval_extended_class(class, None, env),
            Expr::Branch(position, kind, predicate) => {
                let value = self.eval(predicate, env)?;
                self.observe_branch(*position, *kind, &value);
                value
            }
            Expr::Await(x) => {
                let v = self.eval(x, env)?;
                self.await_value(v)?
            }
            Expr::Arr(items) => self.array_literal(items, env)?,
            Expr::Func(def) | Expr::ObjectMethod(def) => self.make_closure(def, env),
            Expr::Member(o, name) => {
                let ov = self.eval(o, env)?;
                if name.starts_with('#') {
                    self.get_private(&ov, name, env)?
                } else {
                    self.get(&ov, name)?
                }
            }
            Expr::OptionalChain(base, steps) => eval_optional_chain(self, base, steps, env)?.0,
            Expr::Index(o, i) => {
                let ov = self.eval(o, env)?;
                let iv = self.eval(i, env)?;
                self.get_index(&ov, &iv)?
            }
            Expr::Call(callee, args) => match &**callee {
                Expr::SuperProperty(property) => {
                    return self.call_super_property(property, args, env);
                }
                Expr::Member(o, name) => {
                    let ov = self.eval(o, env)?;
                    if name.starts_with('#') {
                        return self.call_private(ov, name, args, env);
                    }
                    self.call_member(ov, name, args, env)?
                }
                Expr::OptionalChain(base, steps) => {
                    let (function, receiver) = eval_optional_chain(self, base, steps, env)?;
                    let args = self.list(args, env)?;
                    self.call(&function, receiver.unwrap_or_else(Self::undefined), args)?
                }
                Expr::Index(o, i) => {
                    let ov = self.eval(o, env)?;
                    let key = self.eval(i, env)?;
                    self.call_computed(ov, key, args, env)?
                }
                Expr::Id(name) => {
                    let (function, receiver) = self.read_callable_identifier(name, env)?;
                    let receiver = receiver.unwrap_or_else(Self::undefined);
                    let args = self.list(args, env)?;
                    if name.as_ref() == "eval" {
                        return self.call_eval_identifier(&function, receiver, args, env);
                    }
                    self.call(&function, receiver, args)?
                }
                _ => {
                    let f = self.eval(callee, env)?;
                    let argv = self.list(args, env)?;
                    self.call(&f, Self::undefined(), argv)?
                }
            },
            Expr::New(c, args) => return self.eval_new(c, args, env),
            Expr::Bin(op, l, r) => match *op {
                "&&" => {
                    let lv = self.eval(l, env)?;
                    if Self::truthy(&lv) {
                        self.eval(r, env)?
                    } else {
                        lv
                    }
                }
                "||" => {
                    let lv = self.eval(l, env)?;
                    if Self::truthy(&lv) {
                        lv
                    } else {
                        self.eval(r, env)?
                    }
                }
                "??" => {
                    let lv = self.eval(l, env)?;
                    if Self::nullish(&lv) {
                        self.eval(r, env)?
                    } else {
                        lv
                    }
                }
                "instanceof" => return self.eval_instanceof(l, r, env),
                "in" => return self.eval_in(l, r, env),
                _ => {
                    let lv = self.eval(l, env)?;
                    let rv = self.eval(r, env)?;
                    self.binary_runtime(op, &lv, &rv)?
                }
            },
            Expr::DefaultValue(source, fallback) => {
                let value = self.eval(source, env)?;
                if Self::strict_eq(&value, &Self::undefined()) {
                    match source.as_ref() {
                        Expr::Id(name) if !name.starts_with('\u{1}') => {
                            self.eval_named_initializer(name, fallback, env)?
                        }
                        _ => self.eval(fallback, env)?,
                    }
                } else {
                    value
                }
            }
            Expr::Cond(c, x, y) => {
                if Self::truthy(&self.eval(c, env)?) {
                    self.eval(x, env)?
                } else {
                    self.eval(y, env)?
                }
            }
            Expr::ObjWithAccessors {
                properties,
                has_prototype_setter,
            } => {
                return self.eval_object_with_accessors(properties, *has_prototype_setter, env);
            }
            Expr::ObjWithSpread {
                parts,
                has_prototype_setter,
            } => {
                return self.eval_object_with_spread(parts, *has_prototype_setter, env);
            }
            Expr::TaggedTemplate {
                tag,
                segments,
                expressions,
            } => {
                let prepared =
                    self.prepare_tagged_template_call(tag, segments, expressions, env)?;
                self.call(&prepared.function, prepared.receiver, prepared.args)?
            }
            Expr::RegexUtf16(code_units) => return self.regexp_utf16_literal(code_units),
            Expr::Tpl(..)
            | Expr::TplUtf16(..)
            | Expr::AssignPattern(..)
            | Expr::Regex(_)
            | Expr::ImportCall(_)
            | Expr::ImportDeferredCall(_)
            | Expr::ImportSourceCall(_)
            | Expr::ImportMeta
            | Expr::SuperCall(_)
            | Expr::SuperProperty(_)
            | Expr::NewTarget
            | Expr::Yield(..)
            | Expr::Obj(_)
            | Expr::ObjComputed(_)
            | Expr::NamedFunc(..)
            | Expr::Unary(..)
            | Expr::Assign(..)
            | Expr::Update(..)
            | Expr::Seq(_) => return self.eval_cold(e, env),
            Expr::Spread(_) => return Err(Control::Bail("spread outside a call or array".into())),
        })
    }
}

pub(crate) fn visit_lexical_names(body: &[Stmt], visit: &mut impl FnMut(&Rc<str>)) {
    for statement in body {
        if let Stmt::Var(VarKind::Let | VarKind::Const, declarations)
        | Stmt::Using(_, declarations) = statement.bare()
        {
            for (binding, _) in declarations {
                binding.visit_names(visit);
            }
        }
    }
}

pub(crate) fn hoist_lexical<V>(body: &[Stmt], env: &Env<V>) {
    let mut scope = env.borrow_mut();
    visit_lexical_names(body, &mut |name| scope.declare_lexical(name.clone()));
}
