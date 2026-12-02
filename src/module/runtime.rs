use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashSet},
    rc::Rc,
};

use super::{Binding, ModuleBinding, ModuleData, ModuleGraph, ModulePhase, Resolution};
use crate::runtime::host::module_host::CachedModule;
use crate::{Context, Control, Env, FuncDef, Object, Promise, Value, Vm, VmResult};

/// The namespace is available after instantiation. Its bindings become
/// initialized as evaluation runs. Completion fulfills with undefined.
pub struct ModuleEvaluation {
    pub namespace: Value,
    pub completion: Rc<Promise>,
}

struct Instance {
    env: Env<Value>,
    namespace: Rc<Object>,
    previous: Option<Rc<Promise>>,
    source: Option<Value>,
    deferred: Option<Rc<Object>>,
    started: Rc<Cell<bool>>,
    fresh: bool,
    fresh_deferred: bool,
}

#[derive(Clone)]
pub(crate) struct DeferredPlan {
    graph: Rc<ModuleGraph>,
    root: usize,
}

type EvalResult<T> = VmResult<T, Value>;

impl DeferredPlan {
    pub(crate) fn ensure(&self, context: &mut Context) -> EvalResult<()> {
        if !self
            .graph
            .ready_for_sync(context, self.root, &mut HashSet::new())
        {
            return context.deferred_not_ready();
        }
        let result = self.graph.evaluate_at(context, self.root)?;
        match result.completion.result() {
            Some(Ok(_)) => Ok(()),
            Some(Err(reason)) => Err(Control::Throw(reason)),
            None => context.deferred_not_ready(),
        }
    }
}

impl ModuleGraph {
    pub(crate) fn evaluate(&self, context: &mut Context) -> VmResult<Value, Value> {
        let deferred = self.contains_defer();
        if !deferred && self.modules.iter().any(|record| record.has_await()) {
            return Err(Control::Bail(
                "top-level await requires asynchronous module evaluation".into(),
            ));
        }
        if context.caches_modules() || deferred {
            let evaluation = self.evaluate_async(context)?;
            return match evaluation.completion.result() {
                Some(Ok(_)) => Ok(evaluation.namespace),
                Some(Err(reason)) => Err(Control::Throw(reason)),
                None => Err(Control::Bail("module evaluation is suspended".into())),
            };
        }
        let instances = self.instantiate(context, false)?;
        for &index in &self.link_order {
            let record = &self.modules[index];
            let host_value = self.host_value(context, index)?;
            run_sync(
                context,
                record.code.as_deref(),
                &instances[index].env,
                host_value,
            )?;
        }
        Ok(Value::Object(instances[0].namespace.clone()))
    }

    fn contains_defer(&self) -> bool {
        self.modules.iter().any(|record| {
            record
                .requests
                .iter()
                .any(|(request, _)| request.phase == ModulePhase::Defer)
        })
    }

    fn instantiate(&self, context: &mut Context, deferred: bool) -> EvalResult<Vec<Instance>> {
        if self
            .modules
            .iter()
            .any(|record| matches!(record.data, ModuleData::Host))
        {
            return Err(Control::Bail("evaluation of this host module type".into()));
        }

        let plan = deferred.then(|| {
            context.enable_deferred_modules();
            Rc::new(self.clone())
        });
        let instances: Vec<_> = self
            .modules
            .iter()
            .enumerate()
            .map(|(index, record)| {
                let cached = context.cached_module(&record.id);
                let namespace = cached
                    .as_ref()
                    .map(|module| module.namespace.clone())
                    .unwrap_or_else(|| Object::module_namespace(None));
                let cached_deferred = cached.as_ref().and_then(|module| module.deferred.clone());
                let fresh_deferred = cached_deferred.is_none() && plan.is_some();
                let deferred = cached_deferred.or_else(|| {
                    plan.as_ref().map(|graph| {
                        Object::module_namespace(Some(DeferredPlan {
                            graph: graph.clone(),
                            root: index,
                        }))
                    })
                });
                let env = cached
                    .as_ref()
                    .map(|module| module.env.clone())
                    .unwrap_or_else(|| context.module_environment(&record.id));
                let source = cached
                    .as_ref()
                    .and_then(|module| module.source.clone())
                    .or_else(|| match &record.data {
                        ModuleData::Source(source) => Some(context.module_source(source.clone())),
                        _ => None,
                    });
                let started = cached
                    .as_ref()
                    .map(|module| module.started.clone())
                    .unwrap_or_default();
                let fresh = cached.is_none();
                let previous = cached
                    .as_ref()
                    .filter(|module| module.started.get())
                    .map(|module| module.completion.clone());
                Instance {
                    env,
                    namespace,
                    deferred,
                    fresh_deferred,
                    source,
                    previous,
                    started,
                    fresh,
                }
            })
            .collect();

        // Instantiate every environment before evaluating the first body. This
        // also provides function and var bindings to modules in the same cycle.
        for (index, record) in self.modules.iter().enumerate() {
            let instance = &instances[index];
            if !instance.fresh {
                continue;
            }
            let env = &instance.env;
            context.hoist(record.body(), env);
            let mut scope = env.borrow_mut();
            if !matches!(record.data, ModuleData::JavaScript) {
                scope.declare_lexical("default".into());
            }
            for (local, imported) in &record.imports {
                let binding = match &imported.binding {
                    ModuleBinding::Named(name) => self
                        .linked_binding(imported.module, name)
                        .expect("module imports were linked"),
                    ModuleBinding::DeferredNamespace => Binding {
                        module: imported.module,
                        binding: ModuleBinding::DeferredNamespace,
                    },
                    ModuleBinding::Namespace => Binding {
                        module: imported.module,
                        binding: ModuleBinding::Namespace,
                    },
                    ModuleBinding::Source => Binding {
                        module: imported.module,
                        binding: ModuleBinding::Source,
                    },
                };
                match binding.binding {
                    ModuleBinding::Named(name) => scope.link_module_import(
                        local.clone(),
                        instances[binding.module].env.clone(),
                        name,
                    ),
                    ModuleBinding::DeferredNamespace => scope.initialize_constant(
                        local.clone(),
                        Value::Object(
                            instances[binding.module]
                                .deferred
                                .clone()
                                .expect("deferred namespace"),
                        ),
                    ),
                    ModuleBinding::Namespace => scope.initialize_constant(
                        local.clone(),
                        Value::Object(instances[binding.module].namespace.clone()),
                    ),
                    ModuleBinding::Source => scope.initialize_constant(
                        local.clone(),
                        instances[binding.module]
                            .source
                            .clone()
                            .expect("linked module source"),
                    ),
                }
            }
        }

        for (index, instance) in instances.iter().enumerate() {
            if instance.fresh {
                self.define_namespace(context, index, &instance.namespace, &instances, false);
            }
            if instance.fresh_deferred {
                let namespace = instance.deferred.as_ref().expect("deferred namespace");
                self.define_namespace(context, index, namespace, &instances, true);
            }
            if let Some(previous) = &instance.previous {
                if instance.fresh_deferred {
                    context.cache_module(
                        &self.modules[index].id,
                        CachedModule {
                            env: instance.env.clone(),
                            namespace: instance.namespace.clone(),
                            source: instance.source.clone(),
                            deferred: instance.deferred.clone(),
                            started: instance.started.clone(),
                            completion: previous.clone(),
                        },
                    );
                }
            } else {
                context.cache_module(
                    &self.modules[index].id,
                    CachedModule {
                        env: instance.env.clone(),
                        namespace: instance.namespace.clone(),
                        source: instance.source.clone(),
                        deferred: instance.deferred.clone(),
                        started: instance.started.clone(),
                        completion: Promise::pending(),
                    },
                );
            }
        }

        Ok(instances)
    }

    fn define_namespace(
        &self,
        context: &Context,
        index: usize,
        namespace: &Rc<Object>,
        instances: &[Instance],
        deferred: bool,
    ) {
        let mut names = HashSet::new();
        self.exported_names(index, &mut names, &mut HashSet::new(), true);
        for name in names {
            if deferred && name.as_ref() == "then" {
                continue;
            }
            if let Some(binding) = self.linked_binding(index, &name) {
                let target = &instances[binding.module];
                match binding.binding {
                    ModuleBinding::Named(local) => {
                        namespace.define_module_binding(name, target.env.clone(), local)
                    }
                    ModuleBinding::Namespace => namespace
                        .define_module_namespace(name, Value::Object(target.namespace.clone())),
                    ModuleBinding::DeferredNamespace => namespace.define_module_namespace(
                        name,
                        Value::Object(target.deferred.clone().expect("deferred namespace")),
                    ),
                    ModuleBinding::Source => namespace.define_module_namespace(
                        name,
                        target.source.clone().expect("linked module source"),
                    ),
                }
            }
        }
        context.track_module_namespace(namespace);
    }

    fn ready_for_sync(&self, context: &Context, index: usize, seen: &mut HashSet<usize>) -> bool {
        if !seen.insert(index) {
            return true;
        }
        let record = &self.modules[index];
        if let Some(module) = context.cached_module(&record.id)
            && module.started.get()
        {
            return module.completion.result().is_some();
        }
        !record.has_await()
            && record
                .requests
                .iter()
                .all(|(_, target)| self.ready_for_sync(context, *target, seen))
    }

    fn host_value(&self, context: &mut Context, index: usize) -> VmResult<Option<Value>, Value> {
        Ok(match &self.modules[index].data {
            ModuleData::JavaScript => None,
            ModuleData::Json(node) => Some(context.module_json(node)?),
            ModuleData::Text(text) => Some(Value::String(text.as_str().into())),
            ModuleData::Bytes(bytes) => Some(context.module_bytes(bytes)?),
            ModuleData::Source(_) => Some(Value::Undefined),
            ModuleData::Host => unreachable!("unsupported host modules were rejected"),
        })
    }

    fn linked_binding(&self, index: usize, name: &Rc<str>) -> Option<Binding> {
        match self.resolve(index, name, &mut HashSet::new()) {
            Resolution::Binding(binding) => Some(binding),
            Resolution::Ambiguous | Resolution::Missing => None,
        }
    }

    fn exported_names(
        &self,
        index: usize,
        names: &mut HashSet<Rc<str>>,
        seen: &mut HashSet<usize>,
        include_default: bool,
    ) {
        if !seen.insert(index) {
            return;
        }
        let record = &self.modules[index];
        names.extend(record.exports.iter().filter_map(|(name, _)| {
            (include_default || name.as_ref() != "default").then(|| name.clone())
        }));
        for &star in &record.stars {
            self.exported_names(star, names, seen, false);
        }
    }
}

fn run_sync(
    context: &mut Context,
    code: Option<&FuncDef>,
    env: &Env<Value>,
    value: Option<Value>,
) -> VmResult<(), Value> {
    if let Some(code) = code {
        return context.evaluate_module_body(&code.body, env);
    }
    env.borrow_mut()
        .initialize_constant("default".into(), value.expect("synthetic module value"));
    Ok(())
}

struct Task {
    code: Option<Rc<FuncDef>>,
    env: Env<Value>,
    host_value: Option<Value>,
}

struct EvaluationNode {
    task: Option<Task>,
    previous: Option<Rc<Promise>>,
    cycle: Option<Rc<Cycle>>,
    pending: usize,
    dependents: Vec<usize>,
    order: usize,
}

struct Cycle {
    completion: Rc<Promise>,
    remaining: Cell<usize>,
}

/// Owned by pending module reactions so the graph may be dropped by the host.
pub(crate) struct ModuleJobs {
    nodes: RefCell<Vec<EvaluationNode>>,
}

impl ModuleGraph {
    pub(crate) fn evaluate_async(&self, context: &mut Context) -> EvalResult<ModuleEvaluation> {
        self.evaluate_at(context, 0)
    }

    pub(crate) fn evaluate_deferred(&self, context: &mut Context) -> EvalResult<ModuleEvaluation> {
        let instances = self.instantiate(context, true)?;
        let namespace = Value::Object(instances[0].deferred.clone().expect("deferred namespace"));
        let mut async_modules = Vec::new();
        self.gather_async(context, 0, &mut HashSet::new(), &mut async_modules);
        let mut promises = Vec::new();
        for index in async_modules {
            promises.push(self.evaluate_at(context, index)?.completion);
        }
        let completion = context.module_completions(promises)?;
        Ok(ModuleEvaluation {
            namespace,
            completion,
        })
    }

    fn evaluate_at(&self, context: &mut Context, root: usize) -> EvalResult<ModuleEvaluation> {
        if let Some(module) = context.cached_module(&self.modules[root].id)
            && module.started.get()
        {
            return Ok(ModuleEvaluation {
                namespace: Value::Object(module.namespace),
                completion: module.completion,
            });
        }
        let instances = self.instantiate(context, self.contains_defer())?;
        let namespace = Value::Object(instances[root].namespace.clone());
        let mut edges = vec![Vec::new(); instances.len()];
        let mut entered_at = vec![usize::MAX; instances.len()];
        let mut order = Vec::new();
        self.evaluation_order(context, root, &mut entered_at, &mut edges, &mut order);
        let components = self.components(&edges, &order);
        let mut members = vec![Vec::new(); instances.len()];
        for &index in &order {
            members[components[index]].push(index);
        }
        let mut cycles = vec![None; instances.len()];
        let mut nodes = Vec::with_capacity(self.modules.len());
        for (index, (record, instance)) in self.modules.iter().zip(&instances).enumerate() {
            let active = components[index] != usize::MAX;
            let (task, cycle) = if !active || instance.previous.is_some() {
                (None, None)
            } else {
                let component = components[index];
                let cycle = cycles[component].get_or_insert_with(|| {
                    Rc::new(Cycle {
                        completion: Promise::pending(),
                        remaining: Cell::new(members[component].len()),
                    })
                });
                let task = Task {
                    code: record.code.clone(),
                    env: instance.env.clone(),
                    host_value: self.host_value(context, index)?,
                };
                (Some(task), Some(cycle.clone()))
            };
            nodes.push(EvaluationNode {
                task,
                previous: if active {
                    instance.previous.clone()
                } else {
                    None
                },
                cycle,
                pending: 0,
                dependents: Vec::new(),
                order: 0,
            });
        }
        for (order, &index) in order.iter().enumerate() {
            nodes[index].order = order;
        }
        for &index in &order {
            if nodes[index].previous.is_some() {
                continue;
            }
            let mut prerequisites = HashSet::new();
            for &dependency in &edges[index] {
                if components[index] == components[dependency] {
                    // A DFS back edge within a cycle must not wait for its ancestor.
                    if nodes[dependency].order < nodes[index].order {
                        prerequisites.insert(dependency);
                    }
                } else {
                    // An import of any member waits for the entire imported cycle.
                    prerequisites.extend(members[components[dependency]].iter().copied());
                }
            }
            nodes[index].pending = prerequisites.len();
            for dependency in prerequisites {
                nodes[dependency].dependents.push(index);
            }
        }
        let completion = nodes[root]
            .cycle
            .as_ref()
            .expect("new entry cycle")
            .completion
            .clone();
        for ((record, instance), node) in self.modules.iter().zip(instances).zip(&nodes) {
            if let Some(cycle) = &node.cycle {
                instance.started.set(true);
                context.cache_module(
                    &record.id,
                    CachedModule {
                        env: instance.env,
                        namespace: instance.namespace,
                        completion: cycle.completion.clone(),
                        source: instance.source,
                        deferred: instance.deferred,
                        started: instance.started,
                    },
                );
            }
        }
        let jobs = Rc::new(ModuleJobs {
            nodes: RefCell::new(nodes),
        });
        for &index in &order {
            match jobs.start(context, index) {
                Ok(Some(completed)) => {
                    jobs.succeeded(context, completed)?;
                }
                Ok(None) => {}
                Err(Control::Throw(reason)) => {
                    // Keep earlier async work and the active DFS path. Later
                    // modules are still linked, but their evaluation has not begun.
                    let mut nodes = jobs.nodes.borrow_mut();
                    let cutoff = nodes[index].order;
                    for ((record, node), entered_at) in
                        self.modules.iter().zip(&mut *nodes).zip(entered_at)
                    {
                        if entered_at > cutoff
                            && node.task.take().is_some()
                            && let Some(module) = context.cached_module(&record.id)
                        {
                            module.started.set(false);
                        }
                    }
                    drop(nodes);
                    jobs.failed(context, index, reason)?;
                    break;
                }
                Err(error) => {
                    for (record, node) in self.modules.iter().zip(&*jobs.nodes.borrow()) {
                        if node.cycle.is_some() {
                            context.forget_module(&record.id);
                        }
                    }
                    return Err(error);
                }
            }
        }
        Ok(ModuleEvaluation {
            namespace,
            completion,
        })
    }

    fn gather_async(
        &self,
        context: &Context,
        index: usize,
        seen: &mut HashSet<usize>,
        result: &mut Vec<usize>,
    ) {
        if !seen.insert(index) {
            return;
        }
        let record = &self.modules[index];
        if context
            .cached_module(&record.id)
            .is_some_and(|module| module.started.get() && module.completion.result().is_some())
        {
            return;
        }
        if record.has_await() {
            result.push(index);
        } else {
            for &(_, dependency) in &record.requests {
                self.gather_async(context, dependency, seen, result);
            }
        }
    }

    fn evaluation_order(
        &self,
        context: &Context,
        index: usize,
        entered_at: &mut [usize],
        edges: &mut [Vec<usize>],
        order: &mut Vec<usize>,
    ) {
        if entered_at[index] != usize::MAX {
            return;
        }
        entered_at[index] = order.len();
        let record = &self.modules[index];
        if context
            .cached_module(&record.id)
            .is_none_or(|module| !module.started.get())
        {
            let mut dependencies = Vec::new();
            let mut unique = HashSet::new();
            for (request, dependency) in &record.requests {
                if request.phase == ModulePhase::Defer {
                    self.gather_async(context, *dependency, &mut HashSet::new(), &mut dependencies);
                } else {
                    dependencies.push(*dependency);
                }
            }
            dependencies.retain(|dependency| unique.insert(*dependency));
            for &dependency in &dependencies {
                self.evaluation_order(context, dependency, entered_at, edges, order);
            }
            edges[index] = dependencies;
        }
        order.push(index);
    }

    fn components(&self, edges: &[Vec<usize>], order: &[usize]) -> Vec<usize> {
        let mut incoming = vec![Vec::new(); self.modules.len()];
        for &index in order {
            for &dependency in &edges[index] {
                incoming[dependency].push(index);
            }
        }
        let mut component = vec![usize::MAX; self.modules.len()];
        let mut stack = Vec::new();
        for &root in order.iter().rev() {
            if component[root] != usize::MAX {
                continue;
            }
            component[root] = root;
            stack.push(root);
            while let Some(index) = stack.pop() {
                for &parent in &incoming[index] {
                    if component[parent] == usize::MAX {
                        component[parent] = root;
                        stack.push(parent);
                    }
                }
            }
        }
        component
    }
}

impl ModuleJobs {
    fn start(
        self: &Rc<Self>,
        context: &mut Context,
        index: usize,
    ) -> VmResult<Option<usize>, Value> {
        let (task, previous) = {
            let mut nodes = self.nodes.borrow_mut();
            let node = &mut nodes[index];
            if node.pending != 0 {
                return Ok(None);
            }
            (node.task.take(), node.previous.take())
        };
        if let Some(previous) = previous {
            return match previous.result() {
                Some(Ok(_)) => Ok(Some(index)),
                Some(Err(reason)) => Err(Control::Throw(reason)),
                None => {
                    context.subscribe_module(&previous, self.clone(), index);
                    Ok(None)
                }
            };
        }
        let Some(Task {
            code,
            env,
            host_value,
        }) = task
        else {
            return Ok(None);
        };
        if let Some(code) = &code
            && code.is_async
        {
            let promise = context.start_async_module(code.clone(), env)?;
            context.subscribe_module(&promise, self.clone(), index);
            return Ok(None);
        }
        run_sync(context, code.as_deref(), &env, host_value)?;
        Ok(Some(index))
    }

    fn succeeded(
        &self,
        context: &mut Context,
        index: usize,
    ) -> VmResult<Vec<(usize, usize)>, Value> {
        let mut ready = Vec::new();
        let mut nodes = self.nodes.borrow_mut();
        for dependent in std::mem::take(&mut nodes[index].dependents) {
            let node = &mut nodes[dependent];
            node.pending -= 1;
            if node.pending == 0 && node.task.is_some() {
                ready.push((node.order, dependent));
            }
        }
        let cycle = nodes[index].cycle.clone();
        drop(nodes);
        if let Some(cycle) = cycle {
            cycle.remaining.set(cycle.remaining.get() - 1);
            if cycle.remaining.get() == 0 {
                context.finish(&cycle.completion, Ok(Value::Undefined))?;
            }
        }
        Ok(ready)
    }

    fn failed(&self, context: &mut Context, index: usize, reason: Value) -> VmResult<(), Value> {
        let mut nodes = self.nodes.borrow_mut();
        let mut cycles = Vec::new();
        cycles.extend(nodes[index].cycle.clone());
        let mut dependent = std::mem::take(&mut nodes[index].dependents);
        while let Some(index) = dependent.pop() {
            if nodes[index].task.take().is_some() {
                cycles.extend(nodes[index].cycle.clone());
                dependent.append(&mut nodes[index].dependents);
            }
        }
        drop(nodes);
        for cycle in cycles {
            context.finish(&cycle.completion, Err(reason.clone()))?;
        }
        Ok(())
    }

    pub(crate) fn resume(
        self: &Rc<Self>,
        context: &mut Context,
        index: usize,
        outcome: Result<Value, Value>,
    ) -> VmResult<(), Value> {
        if let Err(reason) = outcome {
            return self.failed(context, index, reason);
        }
        let mut ready: BTreeSet<_> = self.succeeded(context, index)?.into_iter().collect();
        while let Some((_, index)) = ready.pop_first() {
            match self.start(context, index) {
                Ok(Some(completed)) => ready.extend(self.succeeded(context, completed)?),
                Ok(None) => {}
                Err(Control::Throw(reason)) => self.failed(context, index, reason)?,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
