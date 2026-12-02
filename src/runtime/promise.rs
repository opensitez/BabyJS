pub(super) mod combinators;

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    fmt,
    rc::Rc,
};

use crate::runtime::{
    Context, EvalError, Object, Result, Value,
    builtins::array::from_async::{FromAsync, Phase},
    builtins::error::ErrorKind,
    collector::Edge,
    diagnostics::debugger::{AsyncOrigin, DebugAsyncKind},
    execution::async_disposal::Disposal,
    execution::async_execution::AsyncContinuation,
    execution::async_generator::GeneratorAwait,
    execution::shadow_realm::ShadowRealm,
    is_object,
    object::Prototype,
};
use crate::{Control, Vm};
use super::native::{Native, NativeFunction};
use combinators::Capability;

/// A promise created by the standalone runtime. Use it with its originating
/// context, which owns the queue that runs its handlers.
pub struct Promise {
    state: RefCell<PromiseState>,
    properties: OnceCell<Rc<Object>>,
}

type Outcome = std::result::Result<Value, Value>;

enum PromiseState {
    Pending(Vec<Reaction>),
    Settled(Outcome),
}

impl fmt::Debug for Promise {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match &*self.state.borrow() {
            PromiseState::Pending(_) => "Promise(pending)",
            PromiseState::Settled(Ok(_)) => "Promise(fulfilled)",
            PromiseState::Settled(Err(_)) => "Promise(rejected)",
        };
        f.write_str(name)
    }
}

impl Promise {
    pub(crate) fn pending() -> Rc<Self> {
        Rc::new(Self {
            state: RefCell::new(PromiseState::Pending(Vec::new())),
            properties: OnceCell::new(),
        })
    }

    pub(super) fn backing(&self) -> Option<&Rc<Object>> {
        self.properties.get()
    }

    pub(super) fn ensure_backing(&self, prototype: Prototype) -> &Rc<Object> {
        self.properties
            .get_or_init(|| Object::with_prototype(Some(prototype)))
    }

    pub(super) fn with_settled_value(&self, visit: impl FnOnce(&Value)) {
        if let PromiseState::Settled(Ok(value) | Err(value)) = &*self.state.borrow() {
            visit(value);
        }
    }

    pub(super) fn visit_collection_edges(&self, mut visitor: impl FnMut(Edge<'_>)) {
        if let Some(backing) = self.backing() {
            visitor(Edge::Object(backing));
        }
        let Ok(state) = self.state.try_borrow() else {
            return;
        };
        match &*state {
            PromiseState::Settled(Ok(value) | Err(value)) => {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            }
            PromiseState::Pending(reactions) => {
                for reaction in reactions {
                    use Reaction::*;
                    let (completion, values): (_, &[&Value]) = match reaction {
                        Then {
                            fulfilled,
                            rejected,
                            derived,
                        } => {
                            derived.visit_edges(&mut visitor);
                            for handler in [fulfilled, rejected] {
                                if let Some(edge) = Edge::from_value(handler) {
                                    visitor(edge);
                                }
                            }
                            continue;
                        }
                        Discard(completion) => (completion, &[]),
                        Imported { result, namespace } => (result, &[namespace]),
                        ResumeArrayFrom(state, phase) => {
                            state.visit_edges(phase, &mut visitor);
                            continue;
                        }
                        ResolveSyncIterator {
                            result,
                            close_on_rejection,
                            ..
                        } => {
                            visitor(Edge::Promise(result));
                            if let Some(edge) =
                                close_on_rejection.as_ref().and_then(Edge::from_value)
                            {
                                visitor(edge);
                            }
                            continue;
                        }
                        // Execution continuations and module records keep their
                        // own roots outside the collector's Promise subgraph.
                        _ => continue,
                    };
                    visitor(Edge::Promise(completion));
                    for value in values {
                        if let Some(edge) = Edge::from_value(value) {
                            visitor(edge);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn collection_state_borrowed(&self) -> bool {
        self.state.try_borrow_mut().is_err()
    }

    pub(super) fn clear_collection_edges(&self) {
        *self.state.borrow_mut() = PromiseState::Pending(Vec::new());
    }

    /// Read a settled value or rejection reason. Pending promises return `None`.
    pub fn result(&self) -> Option<std::result::Result<Value, Value>> {
        match &*self.state.borrow() {
            PromiseState::Pending(_) => None,
            PromiseState::Settled(outcome) => Some(outcome.clone()),
        }
    }
}

enum ThenResult {
    Intrinsic(Rc<Promise>),
    Custom(Capability),
}

impl ThenResult {
    fn new(context: &mut Context, constructor: &Value) -> Result<Self> {
        if NativeFunction::is_promise_constructor(constructor) {
            Ok(Self::Intrinsic(Promise::pending()))
        } else {
            Capability::new(context, constructor).map(Self::Custom)
        }
    }

    fn value(&self) -> Value {
        match self {
            Self::Intrinsic(promise) => Value::Promise(promise.clone()),
            Self::Custom(capability) => capability.promise.clone(),
        }
    }

    fn finish(self, context: &mut Context, outcome: Outcome) -> Result<()> {
        match self {
            Self::Intrinsic(promise) => context.finish(&promise, outcome),
            Self::Custom(capability) => match outcome {
                Ok(value) => capability.resolve(context, value).map(|_| ()),
                Err(reason) => capability.reject(context, reason).map(|_| ()),
            },
        }
    }

    fn visit_edges<'a>(&'a self, mut visit: impl FnMut(Edge<'a>)) {
        match self {
            Self::Intrinsic(promise) => visit(Edge::Promise(promise)),
            Self::Custom(capability) => capability.visit_edges(visit),
        }
    }
}

enum Reaction {
    Then {
        fulfilled: Value,
        rejected: Value,
        derived: ThenResult,
    },
    Discard(Rc<Promise>),
    Resume(AsyncContinuation),
    ResumeDisposal(Box<Disposal>, Rc<Promise>),
    ResumeIterator(AsyncContinuation),
    ResumeAsyncGenerator(Rc<Object>, GeneratorAwait),
    ResumeArrayFrom(Box<FromAsync>, Phase),
    ResolveSyncIterator {
        result: Rc<Promise>,
        done: bool,
        close_on_rejection: Option<Value>,
    },
    ResumeModule(Rc<crate::module::runtime::ModuleJobs>, usize),
    DeferredReady(Rc<DeferredReady>),
    Imported {
        result: Rc<Promise>,
        namespace: Value,
    },
}

enum Job {
    ShadowRealm(Rc<ShadowRealm>),
    Callback(Value),
    FinalizationRegistry(Rc<Object>),
    AtomicWait(Rc<Promise>, Value),
    DynamicImport(crate::runtime::host::module_host::DynamicImport),
    Reaction(Reaction, Outcome),
    Thenable {
        target: Rc<Promise>,
        receiver: Value,
        then: Value,
    },
}

#[derive(Default)]
pub(super) struct JobQueue {
    jobs: VecDeque<Job>,
    origins: Option<VecDeque<Option<Rc<AsyncOrigin>>>>,
}

struct DeferredReady {
    remaining: Cell<usize>,
    completion: Rc<Promise>,
}

impl JobQueue {
    fn push(&mut self, job: Job, origin: Option<Rc<AsyncOrigin>>) {
        if let Some(origins) = &mut self.origins {
            origins.push_back(origin);
        } else if origin.is_some() {
            let mut origins = VecDeque::from(vec![None; self.jobs.len()]);
            origins.push_back(origin);
            self.origins = Some(origins);
        }
        self.jobs.push_back(job);
    }

    fn pop(&mut self) -> Option<(Job, Option<Rc<AsyncOrigin>>)> {
        let job = self.jobs.pop_front()?;
        let origin = self
            .origins
            .as_mut()
            .and_then(VecDeque::pop_front)
            .flatten();
        if self.jobs.is_empty() {
            self.origins = None;
        }
        Some((job, origin))
    }
}

#[derive(Debug)]
pub(super) struct Resolver {
    pub(super) promise: Rc<Promise>,
    used: Cell<bool>,
    pub(super) backings: [OnceCell<Rc<Object>>; 2],
}

impl Resolver {
    fn new(promise: &Rc<Promise>) -> Rc<Self> {
        Rc::new(Self {
            promise: promise.clone(),
            used: Cell::new(false),
            backings: [OnceCell::new(), OnceCell::new()],
        })
    }

    fn functions(self: &Rc<Self>) -> (Value, Value) {
        let create = |reject| {
            Native::Settle {
                resolver: self.clone(),
                reject,
            }
            .value()
        };
        (create(false), create(true))
    }

    pub(super) fn visit_collection_edges(&self, mut visit: impl FnMut(Edge<'_>)) {
        visit(Edge::Promise(&self.promise));
        for backing in self.backings.iter().filter_map(OnceCell::get) {
            visit(Edge::Object(backing));
        }
    }
}

#[derive(Debug)]
pub(super) struct FinallyHandler {
    pub(super) action: FinallyAction,
    pub(super) reject: bool,
    pub(super) backing: OnceCell<Rc<Object>>,
}

#[derive(Debug)]
pub(super) enum FinallyAction {
    Cleanup { callback: Value, constructor: Value },
    Complete(Value),
}

impl FinallyHandler {
    pub(super) fn function(action: FinallyAction, reject: bool) -> Value {
        Native::FinallyHandler(Rc::new(Self {
            action,
            reject,
            backing: OnceCell::new(),
        }))
        .value()
    }
}

pub(super) fn promise_prototype(context: &Context) -> Rc<Object> {
    let prototype = context.ordinary_object();
    crate::runtime::builtins::collection::define_tag(&prototype, "Promise");
    for (name, builtin) in [
        ("constructor", Native::Promise),
        ("then", Native::Then),
        ("catch", Native::Catch),
        ("finally", Native::Finally),
    ] {
        prototype.define(name.into(), builtin.value(), false);
    }
    prototype
}

fn callable(value: &Value) -> bool {
    value.is_callable()
}

fn thenable_candidate(value: &Value) -> bool {
    matches!(
        value,
        Value::Object(_)
            | Value::Function(_)
            | Value::Array(_)
            | Value::Native(_)
            | Value::Promise(_)
    )
}

impl Context {
    pub(super) fn queue_microtask(&mut self, first: Value) -> Result<Value> {
        if !callable(&first) {
            return self.type_error("queueMicrotask requires a callback");
        }
        let origin = self
            .debugger
            .as_ref()
            .map(|debugger| debugger.schedule(DebugAsyncKind::Microtask));
        self.jobs.push(Job::Callback(first), origin);
        Ok(Value::Undefined)

    }

    pub(super) fn promise_finally(&mut self, this: Value, first: Value) -> Result<Value> {
        if !is_object(&this) {
            return self.type_error("Promise.prototype.finally requires an object");
        }
        let constructor =
            crate::runtime::execution::class::species_constructor(self, &this, Native::Promise.value())?;
        let (fulfilled, rejected) = if callable(&first) {
            (
                FinallyHandler::function(
                    FinallyAction::Cleanup {
                        callback: first.clone(),
                        constructor: constructor.clone(),
                    },
                    false,
                ),
                FinallyHandler::function(
                    FinallyAction::Cleanup {
                        callback: first,
                        constructor,
                    },
                    true,
                ),
            )
        } else {
            (first.clone(), first)
        };
        let then = self.get(&this, "then")?;
        Vm::call(self, &then, this, vec![fulfilled, rejected])

    }

    pub(super) fn promise_then(&mut self, this: Value, fulfilled: Value, rejected: Value) -> Result<Value> {
        let Value::Promise(source) = &this else {
            return self.type_error("Promise.prototype.then requires a Promise");
        };
        let constructor =
            crate::runtime::execution::class::species_constructor(self, &this, Native::Promise.value())?;
        let derived = ThenResult::new(self, &constructor)?;
        let output = derived.value();
        self.subscribe(
            source,
            Reaction::Then {
                fulfilled,
                rejected,
                derived,
            },
        );
        Ok(output)

    }

    pub(super) fn dispose_async_iterator(&mut self, receiver: Value) -> Result<Value> {
        let result = Promise::pending();
        let prepared = (|| {
            let method = self.get(&receiver, "return")?;
            if Self::nullish(&method) {
                return Ok(None);
            }
            let value = Vm::call(self, &method, receiver, Vec::new())?;
            self.promise_for(value).map(Some)
        })();
        match prepared {
            Ok(Some(wait)) => self.subscribe(&wait, Reaction::Discard(result.clone())),
            Ok(None) => self.settle(&result, Ok(Value::Undefined)),
            Err(Control::Throw(reason)) => self.settle(&result, Err(reason)),
            Err(error) => return Err(error),
        }
        Ok(Value::Promise(result))
    }

    pub(super) fn promise_for_sync_iterator_next(
        &mut self,
        record: &mut super::LoopItems,
    ) -> Result<Value> {
        let step = self.async_from_sync_iterator_step(record);
        let iterator = match (&step, &*record) {
            (Ok((_, false)), super::LoopItems::Protocol { iterator, .. }) => Some(iterator.clone()),
            _ => None,
        };
        self.promise_for_sync_iterator_result(step, iterator)
    }

    pub(super) fn promise_for_sync_iterator_return(
        &mut self,
        record: &mut super::LoopItems,
    ) -> Result<Value> {
        let returned = self.iterator_return(record);
        let step = match returned {
            Ok(None) => {
                let result = Promise::pending();
                let value = crate::runtime::builtins::iterator::iterator_result(self, Value::Undefined, true);
                self.resolve(&result, value)?;
                return Ok(Value::Promise(result));
            }
            Ok(Some(value)) => self.read_iterator_result(&value, true),
            Err(error) => Err(error),
        };
        self.promise_for_sync_iterator_result(step, None)
    }

    fn promise_for_sync_iterator_result(
        &mut self,
        step: Result<(Value, bool)>,
        close_on_rejection: Option<Value>,
    ) -> Result<Value> {
        let result = Promise::pending();
        let prepared =
            step.and_then(|(value, done)| self.promise_for(value).map(|awaited| (awaited, done)));
        match prepared {
            Ok((awaited, done)) => self.subscribe(
                &awaited,
                Reaction::ResolveSyncIterator {
                    result: result.clone(),
                    done,
                    close_on_rejection,
                },
            ),
            Err(Control::Throw(reason)) => {
                self.reject_sync_iterator(&result, close_on_rejection, reason)?;
            }
            Err(error) => return Err(error),
        }
        Ok(Value::Promise(result))
    }

    fn reject_sync_iterator(
        &mut self,
        result: &Promise,
        iterator: Option<Value>,
        reason: Value,
    ) -> Result<()> {
        if let Some(iterator) = iterator {
            let mut record = super::LoopItems::Protocol {
                iterator,
                next: Value::Undefined,
                done: false,
            };
            match self.close_synchronous_iterator(&mut record) {
                Ok(()) | Err(Control::Throw(_)) => {}
                Err(error) => return Err(error),
            }
        }
        self.settle(result, Err(reason));
        Ok(())
    }

    /// The number of runnable jobs currently queued on this context.
    pub fn pending_jobs(&self) -> usize {
        self.jobs.jobs.len() + self.atomic_waits.ready_count() + self.finalizers.jobs.len()
    }

    /// Run up to `limit` jobs. Regular jobs run in FIFO order, including jobs
    /// scheduled by their callbacks. Finalization cleanup runs when the
    /// regular queue is empty. Script evaluation and function calls leave
    /// jobs queued until the host explicitly calls this method.
    ///
    /// Promise handlers that throw reject their derived promise. An exception
    /// from a standalone microtask, or an engine error in any job, stops this
    /// call and returns the error. Remaining jobs stay queued for the next call.
    pub fn run_jobs(&mut self, limit: usize) -> std::result::Result<usize, EvalError> {
        self.steps = 0;
        let mut ran = 0;
        while ran < limit {
            self.queue_ready_atomic_waits();
            if self.jobs.jobs.is_empty() && self.finalizers.jobs.is_empty() {
                break;
            }
            self.tick().map_err(EvalError::from_control)?;
            let (job, origin) = self.jobs.pop().unwrap_or_else(|| {
                let registry = self
                    .finalizers
                    .jobs
                    .pop_front()
                    .expect("pending cleanup job");
                (Job::FinalizationRegistry(registry), None)
            });
            let previous = self
                .debugger
                .as_mut()
                .and_then(|debugger| debugger.enter_job(origin));
            let result = self.with_job(|context| context.run_job(job));
            if let Some(debugger) = &mut self.debugger {
                debugger.enter_job(previous);
            }
            result.map_err(EvalError::from_control)?;
            ran += 1;
        }
        Ok(ran)
    }

    /// Construct a branded promise for a native super call. A concrete
    /// prototype is selected by the caller from the constructor's new target.
    pub(super) fn construct_promise_with_prototype(
        &mut self,
        executor: Value,
        prototype: Option<Prototype>,
    ) -> Result<Value> {
        if !callable(&executor) {
            return self.type_error("Promise executor must be a function");
        }
        let promise = Promise::pending();
        if let Some(prototype) = prototype {
            promise.ensure_backing(prototype);
        }
        self.call_with_resolvers(&promise, &executor, Value::Undefined)?;
        Ok(Value::Promise(promise))
    }

    fn call_with_resolvers(
        &mut self,
        promise: &Rc<Promise>,
        function: &Value,
        receiver: Value,
    ) -> Result<()> {
        let resolver = Resolver::new(promise);
        let (resolve, reject) = resolver.functions();
        match Vm::call(self, function, receiver, vec![resolve, reject]) {
            Ok(_) => Ok(()),
            Err(Control::Throw(reason)) => self.use_resolver(&resolver, true, reason),
            Err(error) => Err(error),
        }
    }

    pub(super) fn schedule_async_resume(
        &mut self,
        input: Value,
        continuation: AsyncContinuation,
        from_sync_iterator: bool,
        origin: Option<Rc<AsyncOrigin>>,
    ) -> Result<()> {
        let reaction = if from_sync_iterator {
            Reaction::ResumeIterator(continuation)
        } else {
            Reaction::Resume(continuation)
        };
        self.schedule_await_reaction(input, reaction, origin)
    }

    pub(crate) fn subscribe_module(
        &mut self,
        promise: &Rc<Promise>,
        jobs: Rc<crate::module::runtime::ModuleJobs>,
        index: usize,
    ) {
        self.subscribe(promise, Reaction::ResumeModule(jobs, index));
    }

    pub(crate) fn module_completions(&mut self, promises: Vec<Rc<Promise>>) -> Result<Rc<Promise>> {
        let completion = Promise::pending();
        if promises.is_empty() {
            self.finish(&completion, Ok(Value::Undefined))?;
            return Ok(completion);
        }
        let ready = Rc::new(DeferredReady {
            remaining: Cell::new(promises.len()),
            completion: completion.clone(),
        });
        for promise in promises {
            self.subscribe(&promise, Reaction::DeferredReady(ready.clone()));
        }
        Ok(completion)
    }

    pub(super) fn queue_dynamic_import(&mut self, import: crate::runtime::host::module_host::DynamicImport) {
        self.jobs.push(Job::DynamicImport(import), None);
    }

    pub(super) fn queue_shadow_realm(&mut self, realm: Rc<ShadowRealm>) {
        self.jobs.push(Job::ShadowRealm(realm), None);
    }

    pub(super) fn finish_dynamic_import(
        &mut self,
        completion: Rc<Promise>,
        result: Rc<Promise>,
        namespace: Value,
    ) {
        self.subscribe(&completion, Reaction::Imported { result, namespace });
    }

    pub(super) fn schedule_stack_disposal(
        &mut self,
        input: Value,
        disposal: Box<Disposal>,
        result: Rc<Promise>,
    ) -> Result<()> {
        let origin = self
            .debugger
            .as_mut()
            .map(|debugger| debugger.schedule_at(DebugAsyncKind::Await, None));
        self.schedule_await_reaction(input, Reaction::ResumeDisposal(disposal, result), origin)
    }

    pub(super) fn schedule_async_generator(
        &mut self,
        generator: Rc<Object>,
        input: Value,
        pause: GeneratorAwait,
        origin: Option<Rc<AsyncOrigin>>,
    ) -> Result<()> {
        let origin = origin.or_else(|| {
            self.debugger
                .as_mut()
                .map(|debugger| debugger.schedule_at(DebugAsyncKind::Await, None))
        });
        self.schedule_await_reaction(
            input,
            Reaction::ResumeAsyncGenerator(generator, pause),
            origin,
        )
    }

    fn schedule_await_reaction(
        &mut self,
        input: Value,
        reaction: Reaction,
        origin: Option<Rc<AsyncOrigin>>,
    ) -> Result<()> {
        match input {
            Value::Promise(awaited) => self.subscribe_at(&awaited, reaction, origin),
            object if thenable_candidate(&object) => {
                let awaited = self.promise_for(object)?;
                self.subscribe_at(&awaited, reaction, origin);
            }
            // PromiseResolve would create an already fulfilled internal promise.
            // This observable part is just the single queued resume.
            primitive => self
                .jobs
                .push(Job::Reaction(reaction, Ok(primitive)), origin),
        }
        Ok(())
    }

    pub(super) fn await_array_from(
        &mut self,
        input: Value,
        state: Box<FromAsync>,
        phase: Phase,
    ) -> Result<()> {
        let origin = self
            .debugger
            .as_ref()
            .map(|debugger| debugger.schedule(DebugAsyncKind::Await));
        self.schedule_await_reaction(input, Reaction::ResumeArrayFrom(state, phase), origin)
    }

    pub(super) fn use_resolver(&mut self, resolver: &Resolver, reject: bool, value: Value) -> Result<()> {
        if resolver.used.replace(true) {
            return Ok(());
        }
        if reject {
            self.settle(&resolver.promise, Err(value));
            Ok(())
        } else {
            self.resolve(&resolver.promise, value)
        }
    }

    pub(super) fn promise_resolve_for(&mut self, constructor: &Value, value: Value) -> Result<Value> {
        if !is_object(constructor) {
            return self.type_error("Promise.resolve requires a constructor receiver");
        }
        if NativeFunction::is_promise_constructor(constructor) {
            return self.promise_for(value).map(Value::Promise);
        }
        if matches!(value, Value::Promise(_))
            && Self::strict_eq(&self.get(&value, "constructor")?, constructor)
        {
            return Ok(value);
        }
        let capability = Capability::new(self, constructor)?;
        capability.resolve(self, value)?;
        Ok(capability.promise)
    }

    pub(super) fn promise_for(&mut self, value: Value) -> Result<Rc<Promise>> {
        if let Value::Promise(promise) = &value {
            let constructor = self.get(&value, "constructor")?;
            if self.is_local_promise_constructor(&constructor) {
                return Ok(promise.clone());
            }
        }
        let promise = Promise::pending();
        self.resolve(&promise, value)?;
        Ok(promise)
    }

    fn is_local_promise_constructor(&self, value: &Value) -> bool {
        if self.is_host_realm {
            matches!(
                value,
                Value::Native(NativeFunction(Native::RealmBuiltin(bound)))
                    if std::ptr::eq(bound.realm.as_ptr(), Rc::as_ptr(&self.realm_anchor))
                        && matches!(bound.callable.0, Native::Promise)
            )
        } else {
            NativeFunction::is_promise_constructor(value)
        }
    }

    fn resolve(&mut self, target: &Rc<Promise>, value: Value) -> Result<()> {
        match value {
            Value::Promise(source) if Rc::ptr_eq(&source, target) => {
                self.settle(
                    target,
                    Err(self
                        .error_value(super::ErrorKind::Type, "promise cannot resolve to itself")),
                );
            }
            object if thenable_candidate(&object) => {
                // Read `then` synchronously. The queued call uses the original
                // method even if the property changes before the job runs.
                match self.get(&object, "then") {
                    Ok(then) if callable(&then) => {
                        let origin = self
                            .debugger
                            .as_ref()
                            .map(|debugger| debugger.schedule(DebugAsyncKind::PromiseResolution));
                        let job = Job::Thenable {
                            target: target.clone(),
                            receiver: object,
                            then,
                        };
                        self.jobs.push(job, origin);
                    }
                    Ok(_) => self.settle(target, Ok(object)),
                    Err(Control::Throw(reason)) => self.settle(target, Err(reason)),
                    Err(error) => return Err(error),
                }
            }
            value => self.settle(target, Ok(value)),
        }
        Ok(())
    }

    fn subscribe(&mut self, promise: &Rc<Promise>, reaction: Reaction) {
        let origin = self.debugger.as_ref().and_then(|debugger| {
            if matches!(reaction, Reaction::Then { .. }) {
                Some(debugger.schedule(DebugAsyncKind::PromiseReaction))
            } else {
                debugger.active_origin()
            }
        });
        self.subscribe_at(promise, reaction, origin);
    }

    fn subscribe_at(
        &mut self,
        promise: &Rc<Promise>,
        reaction: Reaction,
        origin: Option<Rc<AsyncOrigin>>,
    ) {
        match &mut *promise.state.borrow_mut() {
            PromiseState::Pending(reactions) => {
                if let Some(origin) = origin
                    && let Some(debugger) = &mut self.debugger
                {
                    debugger.record_registration(promise, reactions.len(), origin);
                }
                reactions.push(reaction);
            }
            PromiseState::Settled(outcome) => self
                .jobs
                .push(Job::Reaction(reaction, outcome.clone()), origin),
        }
    }

    pub(super) fn settle(&mut self, promise: &Promise, outcome: Outcome) {
        let mut state = promise.state.borrow_mut();
        let PromiseState::Pending(reactions) = &mut *state else {
            return;
        };
        let mut registrations = self
            .debugger
            .as_mut()
            .map(|debugger| debugger.take_registrations(promise))
            .unwrap_or_default();
        for (index, reaction) in reactions.drain(..).enumerate() {
            let origin = if registrations
                .front()
                .is_some_and(|(position, _)| *position == index)
            {
                registrations.pop_front().map(|(_, origin)| origin)
            } else {
                None
            };
            self.jobs
                .push(Job::Reaction(reaction, outcome.clone()), origin);
        }
        *state = PromiseState::Settled(outcome);
    }

    pub(crate) fn finish(&mut self, target: &Rc<Promise>, outcome: Outcome) -> Result<()> {
        match outcome {
            Ok(value) => self.resolve(target, value),
            Err(reason) => {
                self.settle(target, Err(reason));
                Ok(())
            }
        }
    }

    pub(super) fn queue_atomic_wait_completion(
        &mut self,
        promise: Rc<Promise>,
        value: Value,
        same_agent: bool,
    ) {
        if same_agent {
            self.settle(&promise, Ok(value));
        } else {
            self.jobs.push(Job::AtomicWait(promise, value), None);
        }
    }

    fn run_job(&mut self, job: Job) -> Result<()> {
        match job {
            Job::ShadowRealm(realm) => self.run_shadow_realm(realm)?,
            Job::FinalizationRegistry(registry) => self.run_finalization_registry(registry)?,
            Job::AtomicWait(promise, value) => self.settle(&promise, Ok(value)),
            Job::Callback(callback) => {
                Vm::call(self, &callback, Value::Undefined, Vec::new())?;
            }
            Job::DynamicImport(import) => self.run_dynamic_import(import)?,
            Job::Reaction(Reaction::Imported { result, namespace }, outcome) => {
                self.finish(&result, outcome.map(|_| namespace))?;
            }
            Job::Thenable {
                target,
                receiver,
                then,
            } => {
                self.call_with_resolvers(&target, &then, receiver)?;
            }
            Job::Reaction(Reaction::Discard(target), outcome) => {
                self.settle(&target, outcome.map(|_| Value::Undefined));
            }
            Job::Reaction(
                Reaction::ResumeAsyncGenerator(generator, GeneratorAwait::IteratorBridge),
                outcome,
            ) => {
                if let Err(reason) = &outcome {
                    self.close_rejected_async_generator_iterator(&generator, reason)?;
                }
                let origin = self
                    .debugger
                    .as_ref()
                    .and_then(|debugger| debugger.active_origin());
                self.jobs.push(
                    Job::Reaction(
                        Reaction::ResumeAsyncGenerator(generator, GeneratorAwait::Body),
                        outcome,
                    ),
                    origin,
                );
            }
            Job::Reaction(Reaction::ResumeAsyncGenerator(generator, pause), outcome) => {
                self.resume_async_generator(&generator, pause, outcome)?;
            }
            Job::Reaction(Reaction::ResumeDisposal(disposal, result), outcome) => {
                self.advance_stack_disposal(result, *disposal, outcome.map_err(Control::Throw))?;
            }
            Job::Reaction(Reaction::ResumeArrayFrom(state, phase), outcome) => {
                state.resume(self, phase, outcome)?;
            }
            Job::Reaction(
                Reaction::ResolveSyncIterator {
                    result,
                    done,
                    close_on_rejection,
                },
                outcome,
            ) => match outcome {
                Ok(value) => {
                    let result_object = crate::runtime::builtins::iterator::iterator_result(self, value, done);
                    self.resolve(&result, result_object)?;
                }
                Err(reason) => self.reject_sync_iterator(&result, close_on_rejection, reason)?,
            },
            Job::Reaction(Reaction::Resume(continuation), outcome) => {
                self.resume_async(continuation, outcome)?;
            }
            Job::Reaction(Reaction::ResumeModule(jobs, index), outcome) => {
                jobs.resume(self, index, outcome)?;
            }
            Job::Reaction(Reaction::DeferredReady(ready), outcome) => match outcome {
                Err(reason) => self.finish(&ready.completion, Err(reason))?,
                Ok(_) => {
                    ready.remaining.set(ready.remaining.get() - 1);
                    if ready.remaining.get() == 0 {
                        self.finish(&ready.completion, Ok(Value::Undefined))?;
                    }
                }
            },
            Job::Reaction(Reaction::ResumeIterator(mut continuation), outcome) => {
                if let Err(reason) = &outcome {
                    continuation.close_rejected_sync_iterator(self, reason)?;
                }
                // Async-from-Sync first unwraps the yielded value and fulfills
                // or rejects next(); the loop then resumes its separate await.
                let origin = self
                    .debugger
                    .as_ref()
                    .and_then(|debugger| debugger.active_origin());
                self.jobs.push(
                    Job::Reaction(Reaction::Resume(continuation), outcome),
                    origin,
                );
            }
            Job::Reaction(
                Reaction::Then {
                    fulfilled,
                    rejected,
                    derived,
                },
                outcome,
            ) => {
                let (handler, value) = match &outcome {
                    Ok(value) => (fulfilled, value),
                    Err(value) => (rejected, value),
                };
                if !callable(&handler) {
                    return derived.finish(self, outcome);
                }
                match Vm::call(self, &handler, Value::Undefined, vec![value.clone()]) {
                    Ok(value) => derived.finish(self, Ok(value))?,
                    Err(Control::Throw(reason)) => derived.finish(self, Err(reason))?,
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_promise_roots_terminate_on_rejection_cycles() {
        let first = Promise::pending();
        let second = Promise::pending();
        *first.state.borrow_mut() = PromiseState::Settled(Err(Value::Promise(second.clone())));
        *second.state.borrow_mut() = PromiseState::Settled(Err(Value::Promise(first.clone())));
        let rooted = Value::Promise(first.clone());
        let mut context = Context::new();
        context.global_object();
        let realm_nodes = context.heap_snapshot().nodes.len();
        context.set_global("first", rooted);
        let snapshot = context.heap_snapshot();
        assert_eq!(snapshot.nodes.len(), realm_nodes);

        // Release the synthetic Promise-only cycle after testing discovery.
        *second.state.borrow_mut() = PromiseState::Settled(Err(Value::Null));
    }

    fn promise(ctx: &Context, name: &str) -> Rc<Promise> {
        let Some(Value::Promise(promise)) = ctx.get_global(name) else {
            panic!("{name} is not a promise");
        };
        promise
    }

    #[test]
    fn promise_ordinary_storage_is_lazy_and_uses_the_selected_prototype() {
        let mut ctx = Context::new();
        ctx.eval(
            "const native = Promise.resolve(1);
             const chosen = Object.create(Promise.prototype);
             chosen.marker = 42;
             const executor = resolve => resolve(7);",
        )
        .unwrap();
        assert!(promise(&ctx, "native").backing().is_none());
        let executor = ctx.get_global("executor").unwrap();
        let prototype = ctx
            .to_prototype(ctx.get_global("chosen").unwrap())
            .map_err(EvalError::from_control)
            .unwrap();
        let instance = ctx
            .construct_promise_with_prototype(executor, prototype)
            .map_err(EvalError::from_control)
            .unwrap();
        ctx.set_global("instance", instance);
        let result = ctx
            .eval(
                "Object.getPrototypeOf(instance) === chosen && instance instanceof Promise &&
             instance.marker === 42 && Promise.resolve(instance) === instance",
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
        assert!(matches!(
            promise(&ctx, "instance").result(),
            Some(Ok(Value::Number(7.0)))
        ));
        assert!(promise(&ctx, "native").backing().is_none());
    }

    #[test]
    fn promises_can_own_properties_and_use_extensible_prototype_chains() {
        let mut ctx = Context::new();
        let result = ctx
            .eval(
                r#"
            const p = Promise.resolve(1);
            const custom = Object.create(Promise.prototype);
            p.item = 2;
            Object.defineProperty(p, "hidden", { value: 3 });
            const child = Object.create(p);
            const changed = Reflect.setPrototypeOf(p, custom);
            const prevented = Reflect.preventExtensions(p);
            p.item = 4;
            p.newItem = 5;
            changed && prevented && !Reflect.isExtensible(p) &&
                p.item === 4 && p.newItem === undefined && child.item === 4 &&
                Object.getOwnPropertyNames(p).join(",") === "item,hidden" &&
                Object.keys(p).join(",") === "item" && Object.hasOwn(p, "hidden") &&
                "then" in p && !Reflect.setPrototypeOf(p, null) &&
                !Reflect.setPrototypeOf(custom, child) && Reflect.setPrototypeOf(p, custom);
            "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }

    #[test]
    fn reflects_the_realm_promise_prototype_and_inherits_its_methods() {
        let mut ctx = Context::new();
        let result = ctx
            .eval(
                r#"
            const p = Promise.resolve(1);
            const proto = Promise.prototype;
            const then = Object.getOwnPropertyDescriptor(proto, "then");
            proto.marker = function () { return this; };
            let keys = "";
            for (const key in p) keys += key;
            p instanceof Promise && p instanceof Object &&
                Object.getPrototypeOf(proto) === Object.prototype &&
                Reflect.getPrototypeOf(p) === proto &&
                p.constructor === Promise && p.then === then.value &&
                then.value.length === 2 && then.value.name === "then" &&
                then.writable && then.configurable && !then.enumerable &&
                Object.getOwnPropertyNames(p).length === 0 &&
                !Object.hasOwn(p, "then") && "then" in p &&
                p.marker() === p && keys === "marker";
            "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
        let mut second = Context::new();
        assert!(matches!(
            second.eval("Promise.prototype.marker"),
            Ok(Value::Undefined)
        ));
    }

    #[test]
    fn promise_adoption_captures_overridden_then_and_catch_dispatches_to_it() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const source = Promise.resolve(7);
            const original = Promise.prototype.then;
            let caught;
            Promise.prototype.then = function (resolve, reject) {
                if (this !== source) throw "wrong receiver";
                if (resolve === undefined) { reject("caught"); return 9; }
                resolve(41);
            };
            const target = new Promise(resolve => resolve(source));
            const catchResult = source.catch(reason => { caught = reason; });
            Promise.prototype.then = original;
            const downstream = target.then(value => value + 1);
            "#,
        )
        .unwrap();
        assert!(matches!(
            ctx.get_global("catchResult"),
            Some(Value::Number(9.0))
        ));
        assert!(matches!(ctx.get_global("caught"), Some(Value::String(s)) if &*s == "caught"));
        assert!(promise(&ctx, "target").result().is_none());
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        assert!(matches!(
            promise(&ctx, "downstream").result(),
            Some(Ok(Value::Number(42.0)))
        ));
    }

    #[test]
    fn promise_finally_uses_an_overridden_then_and_preserves_the_original_outcome() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const source = Promise.resolve();
            source.then = function (thenFinally, catchFinally) {
                if (this !== source || thenFinally === catchFinally) throw "wrong handlers";
                return catchFinally("original");
            };
            const settled = source.finally(() => Promise.resolve(42));
            "#,
        )
        .unwrap();
        assert_eq!(ctx.run_jobs(10).unwrap(), 1);
        assert!(
            matches!(promise(&ctx, "settled").result(), Some(Err(Value::String(s))) if &*s == "original")
        );
    }

    #[test]
    fn promise_resolve_uses_the_observed_constructor_for_its_identity_shortcut() {
        let mut ctx = Context::new();
        let result = ctx
            .eval(
                r#"
            const source = Promise.resolve(41);
            Promise.prototype.constructor = function Alternate() {};
            const target = Promise.resolve(source);
            target !== source;
            "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        assert!(matches!(
            promise(&ctx, "target").result(),
            Some(Ok(Value::Number(41.0)))
        ));
    }

    #[test]
    fn pump_is_fifo_and_includes_jobs_enqueued_by_other_jobs() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let order = "";
            Promise.resolve().then(() => {
                order += "a";
                queueMicrotask(() => { order += "c"; });
                return 4;
            }).then(n => { order += n; });
            queueMicrotask(() => { order += "b"; });
            "#,
        )
        .unwrap();
        assert_eq!(ctx.pending_jobs(), 2);
        assert_eq!(ctx.run_jobs(0).unwrap(), 0);
        assert!(matches!(ctx.eval(r#"order += "s";"#), Ok(Value::String(s)) if &*s == "s"));
        assert_eq!(ctx.run_jobs(1).unwrap(), 1);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "sa"));
        assert_eq!(ctx.pending_jobs(), 3);
        assert_eq!(ctx.run_jobs(10).unwrap(), 3);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "sabc4"));
        assert_eq!(ctx.pending_jobs(), 0);
    }

    #[test]
    fn pending_resolution_survives_host_calls_and_adopts_a_promise_once() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let resolveLater;
            let rejectLater;
            const pending = new Promise((resolve, reject) => {
                resolveLater = resolve;
                rejectLater = reject;
            });
            const downstream = pending.then(value => value + 1);
            "#,
        )
        .unwrap();
        assert_eq!(ctx.pending_jobs(), 0);
        assert!(promise(&ctx, "pending").result().is_none());
        assert!(matches!(
            ctx.eval("Promise.resolve(pending) === pending"),
            Ok(Value::Bool(true))
        ));
        let value = ctx.eval("Promise.resolve(41)").unwrap();
        ctx.call_global("resolveLater", vec![value]).unwrap();
        ctx.call_global("rejectLater", vec![Value::Number(7.0)])
            .unwrap();
        assert!(promise(&ctx, "pending").result().is_none());
        assert_eq!(ctx.run_jobs(10).unwrap(), 3);
        assert!(matches!(
            promise(&ctx, "downstream").result(),
            Some(Ok(Value::Number(42.0)))
        ));
    }

    #[test]
    fn adopting_an_already_settled_promise_still_queues_a_job() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let order = "";
            Promise.resolve().then(() => {
                order += "a";
                return Promise.resolve();
            }).then(() => { order += "d"; });
            Promise.resolve().then(() => { order += "b"; }).then(() => { order += "c"; });
            "#,
        )
        .unwrap();
        assert_eq!(ctx.run_jobs(4).unwrap(), 4);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "abc"));
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "abcd"));
    }

    #[test]
    fn rejects_on_throws_and_self_resolution_and_forwards_missing_handlers() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const caught = Promise.resolve(3).then(n => { throw n; }).then().catch(n => n + 1);
            const propagated = Promise.reject("reason").then(0);
            const self = Promise.resolve().then(() => self);
            const threw = new Promise(() => { throw 7; });
            "#,
        )
        .unwrap();
        ctx.run_jobs(10).unwrap();
        assert!(matches!(
            promise(&ctx, "caught").result(),
            Some(Ok(Value::Number(4.0)))
        ));
        assert!(
            matches!(promise(&ctx, "propagated").result(), Some(Err(Value::String(s))) if &*s == "reason")
        );
        assert!(
            matches!(promise(&ctx, "self").result(), Some(Err(Value::Object(ref s))) if matches!(s.get("name"), Some(Value::String(name)) if &*name == "TypeError"))
        );
        assert!(matches!(
            promise(&ctx, "threw").result(),
            Some(Err(Value::Number(7.0)))
        ));
    }

    #[test]
    fn thenable_jobs_capture_the_method_and_receiver_in_fifo_order() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let order = "";
            const thenable = {
                answer: 40,
                then(resolve, reject) {
                    order += "t";
                    resolve(this.answer);
                    reject(88);
                    throw "ignored";
                }
            };
            queueMicrotask(() => { order += "a"; });
            const pending = Promise.resolve(thenable);
            pending.then(n => { order += n; });
            queueMicrotask(() => { order += "b"; });
            thenable.then = resolve => resolve(99);
            "#,
        )
        .unwrap();
        assert_eq!(ctx.pending_jobs(), 3);
        assert!(promise(&ctx, "pending").result().is_none());
        assert_eq!(ctx.run_jobs(2).unwrap(), 2);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "at"));
        assert!(matches!(
            promise(&ctx, "pending").result(),
            Some(Ok(Value::Number(40.0)))
        ));
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        assert!(matches!(ctx.get_global("order"), Some(Value::String(s)) if &*s == "atb40"));
    }

    #[test]
    fn resolution_adopts_nested_thenables_and_a_native_promise() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            function Source() {}
            Source.prototype.then = resolve => resolve(Promise.resolve(41));
            const outer = Promise.resolve().then(() => ({
                then(resolve) { resolve(new Source()); }
            })).then(value => value + 1);
            "#,
        )
        .unwrap();
        assert_eq!(ctx.run_jobs(1).unwrap(), 1);
        assert!(promise(&ctx, "outer").result().is_none());
        assert_eq!(ctx.run_jobs(10).unwrap(), 5);
        assert!(matches!(
            promise(&ctx, "outer").result(),
            Some(Ok(Value::Number(42.0)))
        ));
    }

    #[test]
    fn preserves_thenable_rejection_reasons_and_plain_object_identity() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const reason = { error: 7 };
            const plain = { then: 0 };
            const fulfilled = Promise.resolve(plain);
            const threw = Promise.resolve({ then() { throw reason; } });
            const rejected = Promise.resolve({ then(resolve, reject) { reject(reason); resolve(1); } });
            "#,
        ).unwrap();
        let Some(Value::Object(plain)) = ctx.get_global("plain") else {
            panic!("plain object")
        };
        assert!(
            matches!(promise(&ctx, "fulfilled").result(), Some(Ok(Value::Object(value))) if Rc::ptr_eq(&value, &plain))
        );
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        let Some(Value::Object(reason)) = ctx.get_global("reason") else {
            panic!("rejection reason")
        };
        for name in ["threw", "rejected"] {
            assert!(
                matches!(promise(&ctx, name).result(), Some(Err(Value::Object(value))) if Rc::ptr_eq(&value, &reason))
            );
        }
    }

    #[test]
    fn forwarded_values_can_become_thenable_between_resolutions() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const object = {};
            const native = Promise.resolve(object);
            const adopted = new Promise(resolve => resolve(native));
            const passedThrough = native.then();
            object.then = resolve => resolve(42);
            "#,
        )
        .unwrap();
        ctx.run_jobs(10).unwrap();
        for name in ["adopted", "passedThrough"] {
            assert!(matches!(
                promise(&ctx, name).result(),
                Some(Ok(Value::Number(42.0)))
            ));
        }
    }

    #[test]
    fn finally_waits_for_cleanup_and_preserves_the_original_value() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let called = false;
            let release;
            const finished = Promise.resolve(42).finally(function (unexpected) {
                "use strict";
                called = this === undefined && unexpected === undefined;
                return { then(resolve) { release = resolve; } };
            });
            "#,
        )
        .unwrap();
        assert!(matches!(ctx.get_global("called"), Some(Value::Bool(false))));
        assert_eq!(ctx.run_jobs(10).unwrap(), 3);
        assert!(matches!(ctx.get_global("called"), Some(Value::Bool(true))));
        assert!(promise(&ctx, "finished").result().is_none());
        ctx.call_global("release", vec![Value::String("ignored".into())])
            .unwrap();
        assert_eq!(ctx.run_jobs(10).unwrap(), 2);
        assert!(matches!(
            promise(&ctx, "finished").result(),
            Some(Ok(Value::Number(42.0)))
        ));
    }

    #[test]
    fn finally_propagates_or_replaces_rejections_as_appropriate() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            const retained = Promise.reject("original").finally(() => 1);
            const replaced = Promise.reject("original").finally(() => Promise.reject("later"));
            const thrown = Promise.resolve(0).finally(() => { throw "thrown"; });
            const noop = Promise.reject("unchanged").finally("not a function");
            "#,
        )
        .unwrap();
        ctx.run_jobs(20).unwrap();
        for (name, expected) in [
            ("retained", "original"),
            ("replaced", "later"),
            ("thrown", "thrown"),
            ("noop", "unchanged"),
        ] {
            assert!(
                matches!(promise(&ctx, name).result(), Some(Err(Value::String(reason))) if &*reason == expected),
                "{name}: {:?}",
                promise(&ctx, name).result()
            );
        }
    }

    #[test]
    fn host_errors_leave_other_queued_jobs_available_after_failure() {
        let mut ctx = Context::new();
        ctx.eval(
            r#"
            let count = 0;
            queueMicrotask(() => { throw "job failed"; });
            Promise.resolve().then(() => /(a+)+b/.test('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'));
            queueMicrotask(() => { count++; });
            "#,
        )
        .unwrap();
        assert!(
            matches!(ctx.run_jobs(10), Err(EvalError::Exception(Value::String(s))) if &*s == "job failed")
        );
        assert_eq!(ctx.pending_jobs(), 2);
        assert!(matches!(ctx.run_jobs(10), Err(EvalError::Unsupported(_))));
        assert_eq!(ctx.pending_jobs(), 1);
        assert_eq!(ctx.run_jobs(10).unwrap(), 1);
        assert!(matches!(ctx.get_global("count"), Some(Value::Number(1.0))));
    }
}
