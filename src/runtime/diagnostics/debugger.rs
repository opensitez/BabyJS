use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    rc::{Rc, Weak},
};

use crate::runtime::{DebugExpression, Object, Promise, TraceSource, Value};
use crate::{Env, visible_bindings, vm::debug_scope_bindings};

/// How the context should resume execution after a debugger stop.
pub enum DebugAction {
    /// Pause before the next marked statement.
    Step,
    /// Pause at the next marked statement at the current or an outer depth.
    Next,
    /// Pause at the next marked statement in the caller.
    Finish,
    /// Let execution run until a breakpoint or an enabled exception or resume pause.
    Run,
    /// Continue without pausing until a debugger callback is installed again.
    Continue,
    /// Stop execution and report a debugger halt to the host.
    Quit,
}

/// The event that paused execution.
pub enum DebugReason<'a> {
    Step,
    Breakpoint,
    /// A suspended function is about to receive its resumption.
    Resume,
    Exception(&'a Value),
}

/// The location of a statement in an instrumented script.
#[derive(Clone, Copy)]
pub struct DebugLocation<'a> {
    pub script: u32,
    pub line: usize,
    pub column: usize,
    pub snippet: &'a str,
}

/// Bindings in a single lexical scope. A missing value marks a binding in
/// its temporal dead zone.
pub type DebugScope = Vec<(Rc<str>, Option<Value>)>;

/// One active call and its lexical scopes, innermost first.
pub struct DebugStackFrame<'a> {
    pub call_depth: usize,
    pub location: Option<DebugLocation<'a>>,
    /// Bindings visible from this frame. Inner bindings shadow outer ones.
    pub bindings: DebugScope,
    /// Bindings in each lexical scope, including shadowed outer bindings.
    pub scopes: Vec<DebugScope>,
}

/// How a Promise job or asynchronous continuation was scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugAsyncKind {
    Microtask,
    PromiseReaction,
    PromiseResolution,
    Await,
}

impl DebugAsyncKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Microtask => "queueMicrotask",
            Self::PromiseReaction => "Promise reaction",
            Self::PromiseResolution => "Promise resolution",
            Self::Await => "await",
        }
    }
}

pub struct DebugAsyncFrame<'a> {
    pub kind: DebugAsyncKind,
    pub location: Option<DebugLocation<'a>>,
}

const MAX_ASYNC_LINKS: u8 = 16;

pub(in crate::runtime) struct AsyncOrigin {
    kind: DebugAsyncKind,
    position: Option<u64>,
    parent: Option<Rc<Self>>,
    depth: u8,
}

impl AsyncOrigin {
    fn newest(origin: &Rc<Self>, limit: u8) -> Rc<Self> {
        if origin.depth <= limit {
            return origin.clone();
        }
        let parent = (limit > 1).then(|| {
            Self::newest(
                origin
                    .parent
                    .as_ref()
                    .expect("origin depth includes a parent"),
                limit - 1,
            )
        });
        Rc::new(Self {
            kind: origin.kind,
            position: origin.position,
            parent,
            depth: limit,
        })
    }
}

impl DebugStackFrame<'_> {
    /// Evaluate a read-only expression in this frame's visible bindings.
    pub fn evaluate(&self, expression: &DebugExpression) -> Result<Value, String> {
        expression.evaluate(&self.bindings)
    }
}

/// Statement location and a snapshot of the paused call stack.
pub struct DebugFrame<'a> {
    pub script: u32,
    pub line: usize,
    pub column: usize,
    pub snippet: &'a str,
    pub call_depth: usize,
    /// Bindings visible from the innermost call frame.
    pub bindings: &'a [(Rc<str>, Option<Value>)],
    pub reason: DebugReason<'a>,
    /// The current call followed by its callers.
    pub stack: &'a [DebugStackFrame<'a>],
    /// Scheduling sites from the current job back to earlier jobs.
    pub async_stack: &'a [DebugAsyncFrame<'a>],
    pub options: &'a mut DebugOptions,
}

/// Breakpoints and pause settings for the currently attached debugger.
#[derive(Default)]
pub struct DebugOptions {
    breakpoints: BTreeSet<(u32, usize)>,
    pause_on_exceptions: bool,
    pause_on_resumes: bool,
}

impl DebugOptions {
    /// Pause at statements on a one-based line in the given script.
    pub fn add_breakpoint(&mut self, script: u32, line: usize) -> bool {
        line > 0 && self.breakpoints.insert((script, line))
    }

    pub fn remove_breakpoint(&mut self, script: u32, line: usize) -> bool {
        self.breakpoints.remove(&(script, line))
    }

    pub fn breakpoints(&self) -> impl Iterator<Item = (u32, usize)> + '_ {
        self.breakpoints.iter().copied()
    }

    pub fn set_pause_on_exceptions(&mut self, enabled: bool) {
        self.pause_on_exceptions = enabled;
    }

    pub fn pause_on_exceptions(&self) -> bool {
        self.pause_on_exceptions
    }
    /// Pause before a suspended async function or generator receives its resumption.
    pub fn set_pause_on_resumes(&mut self, enabled: bool) {
        self.pause_on_resumes = enabled;
    }

    pub fn pause_on_resumes(&self) -> bool {
        self.pause_on_resumes
    }
}

type Callback = dyn FnMut(DebugFrame<'_>) -> DebugAction;

pub(in crate::runtime) struct Debugger {
    callback: Box<Callback>,
    pub options: DebugOptions,
    frames: Vec<Option<LiveFrame>>,
    suspended: HashMap<*const Promise, (Weak<Promise>, LiveFrame)>,
    generators: HashMap<*const (), (Weak<()>, LiveFrame)>,
    suspending_depth: Option<usize>,
    stepping: Stepping,
    propagating_throw: bool,
    async_origin: Option<Rc<AsyncOrigin>>,
    registrations: HashMap<*const Promise, Registrations>,
    global: Weak<Object>,
}

struct Registrations {
    promise: Weak<Promise>,
    origins: VecDeque<(usize, Rc<AsyncOrigin>)>,
}

struct LiveFrame {
    position: u64,
    env: Weak<std::cell::RefCell<crate::Scope<Value>>>,
    finally: Vec<bool>,
    suspended_scope: Option<Env<Value>>,
}

enum Stepping {
    Any,
    AtMost(usize),
    Run,
}

impl Debugger {
    pub fn new(callback: impl FnMut(DebugFrame<'_>) -> DebugAction + 'static) -> Self {
        Self {
            callback: Box::new(callback),
            options: DebugOptions::default(),
            frames: Vec::new(),
            suspended: HashMap::new(),
            generators: HashMap::new(),
            suspending_depth: None,
            stepping: Stepping::Any,
            propagating_throw: false,
            async_origin: None,
            registrations: HashMap::new(),
            global: Weak::new(),
        }
    }

    pub(in crate::runtime) fn update_global(&mut self, object: Option<&Rc<Object>>) {
        if let Some(object) = object {
            self.global = Rc::downgrade(object);
        }
    }

    pub fn clear_stack(&mut self) {
        self.frames.clear();
        self.generators
            .retain(|_, (owner, _)| owner.strong_count() != 0);
        self.propagating_throw = false;
    }

    pub(in crate::runtime) fn schedule(&self, kind: DebugAsyncKind) -> Rc<AsyncOrigin> {
        self.schedule_at(kind, None)
    }

    pub(in crate::runtime) fn schedule_at(
        &self,
        kind: DebugAsyncKind,
        position: Option<u64>,
    ) -> Rc<AsyncOrigin> {
        let parent = self
            .async_origin
            .as_ref()
            .map(|origin| AsyncOrigin::newest(origin, MAX_ASYNC_LINKS - 1));
        Rc::new(AsyncOrigin {
            kind,
            position: position.or_else(|| {
                self.frames
                    .iter()
                    .rev()
                    .flatten()
                    .find(|frame| frame.position != u64::MAX)
                    .map(|frame| frame.position)
            }),
            depth: parent.as_ref().map_or(1, |origin| origin.depth + 1),
            parent,
        })
    }

    pub(in crate::runtime) fn active_origin(&self) -> Option<Rc<AsyncOrigin>> {
        self.async_origin.clone()
    }

    pub(in crate::runtime) fn enter_job(&mut self, origin: Option<Rc<AsyncOrigin>>) -> Option<Rc<AsyncOrigin>> {
        std::mem::replace(&mut self.async_origin, origin)
    }

    pub(in crate::runtime) fn record_registration(
        &mut self,
        promise: &Rc<Promise>,
        index: usize,
        origin: Rc<AsyncOrigin>,
    ) {
        if self.registrations.len() >= self.registrations.capacity()
            && self.registrations.len() > 64
        {
            self.registrations
                .retain(|_, entry| entry.promise.strong_count() != 0);
        }
        self.registrations
            .entry(Rc::as_ptr(promise))
            .or_insert_with(|| Registrations {
                promise: Rc::downgrade(promise),
                origins: VecDeque::new(),
            })
            .origins
            .push_back((index, origin));
    }

    pub(in crate::runtime) fn take_registrations(
        &mut self,
        promise: &Promise,
    ) -> VecDeque<(usize, Rc<AsyncOrigin>)> {
        self.registrations
            .remove(&std::ptr::from_ref(promise))
            .map_or_else(VecDeque::new, |entry| entry.origins)
    }

    fn slot(&mut self, depth: usize) -> &mut Option<LiveFrame> {
        if self.frames.len() <= depth {
            self.frames.resize_with(depth + 1, || None);
        }
        &mut self.frames[depth]
    }

    fn record(&mut self, depth: usize, position: u64, env: &Env<Value>) {
        let generator = self.suspending_depth == Some(depth);
        let frame = self.slot(depth).get_or_insert_with(|| LiveFrame {
            position,
            env: Weak::new(),
            finally: Vec::new(),
            suspended_scope: None,
        });
        frame.position = position;
        frame.env = Rc::downgrade(env);
        frame.suspended_scope = generator.then(|| env.clone());
    }

    pub fn enter_finally(&mut self, depth: usize) {
        let reported = self.propagating_throw;
        if let Some(Some(frame)) = self.frames.get_mut(depth) {
            frame.finally.push(reported);
        }
    }

    pub fn leave_finally(&mut self, depth: usize, rethrowing: bool) {
        let reported = self
            .frames
            .get_mut(depth)
            .and_then(Option::as_mut)
            .and_then(|frame| frame.finally.pop())
            .unwrap_or(false);
        if rethrowing {
            self.propagating_throw = reported;
        }
    }

    pub(in crate::runtime) fn enter_async(
        &mut self,
        depth: usize,
        promise: &Rc<Promise>,
    ) -> (Option<usize>, bool) {
        let restored = self
            .suspended
            .remove(&Rc::as_ptr(promise))
            .map(|(_, frame)| frame);
        let resumed = restored.is_some();
        if let Some(frame) = restored {
            *self.slot(depth) = Some(frame);
        }
        (self.suspending_depth.replace(depth), resumed)
    }

    pub(in crate::runtime) fn leave_async(
        &mut self,
        depth: usize,
        previous_depth: Option<usize>,
        promise: &Rc<Promise>,
        suspended: bool,
    ) {
        self.suspending_depth = previous_depth;
        if suspended {
            self.suspend_call(depth, promise);
        }
        // An async throw settles the function's Promise.
        self.leave_call(depth - 1, false);
    }

    fn suspend_call(&mut self, depth: usize, promise: &Rc<Promise>) {
        let Some(frame) = self.frames.get_mut(depth).and_then(Option::take) else {
            return;
        };
        if self.suspended.len() == self.suspended.capacity() && self.suspended.len() > 64 {
            self.suspended
                .retain(|_, (promise, _)| promise.strong_count() != 0);
        }
        self.suspended
            .insert(Rc::as_ptr(promise), (Rc::downgrade(promise), frame));
    }

    pub(in crate::runtime) fn enter_generator(
        &mut self,
        depth: usize,
        owner: Option<&Rc<()>>,
    ) -> (Option<usize>, bool) {
        let restored = owner.and_then(|owner| self.generators.remove(&Rc::as_ptr(owner)));
        let resumed = restored.is_some();
        if let Some((_, frame)) = restored {
            *self.slot(depth) = Some(frame);
        }
        (self.suspending_depth.replace(depth), resumed)
    }

    pub(in crate::runtime) fn leave_generator(
        &mut self,
        depth: usize,
        previous_depth: Option<usize>,
        owner: &mut Option<Rc<()>>,
        suspended: bool,
        throwing: bool,
    ) {
        self.suspending_depth = previous_depth;
        if suspended && let Some(frame) = self.frames.get_mut(depth).and_then(Option::take) {
            let owner = owner.get_or_insert_with(|| Rc::new(()));
            if self.generators.len() == self.generators.capacity() && self.generators.len() > 64 {
                self.generators
                    .retain(|_, (owner, _)| owner.strong_count() != 0);
            }
            self.generators
                .insert(Rc::as_ptr(owner), (Rc::downgrade(owner), frame));
        }
        self.leave_call(depth - 1, throwing);
    }

    pub(in crate::runtime) fn forget_generator(&mut self, owner: &Rc<()>) {
        self.generators.remove(&Rc::as_ptr(owner));
    }

    pub fn leave_call(&mut self, depth: usize, throwing: bool) {
        self.frames.truncate(depth + 1);
        self.propagating_throw &= throwing;
    }

    pub fn exception_was_reported(&self) -> bool {
        self.propagating_throw
    }

    pub fn resume_exception_propagation(&mut self, reported: bool) {
        self.propagating_throw = reported;
    }

    pub fn statement(
        &mut self,
        sources: &[TraceSource],
        depth: usize,
        position: u64,
        env: &Env<Value>,
        explicit_break: bool,
    ) -> Option<DebugAction> {
        self.propagating_throw = false;
        self.record(depth, position, env);
        if !explicit_break
            && matches!(self.stepping, Stepping::Run)
            && self.options.breakpoints.is_empty()
        {
            return None;
        }
        let location = location(sources, position)?;
        let reason = if explicit_break
            || self
                .options
                .breakpoints
                .contains(&(location.script, location.line))
        {
            DebugReason::Breakpoint
        } else {
            match self.stepping {
                Stepping::Run => return None,
                Stepping::AtMost(maximum) if depth > maximum => return None,
                _ => DebugReason::Step,
            }
        };
        Some(self.pause(sources, depth, location, reason))
    }

    pub(in crate::runtime) fn pause_at_resume(
        &mut self,
        sources: &[TraceSource],
        depth: usize,
    ) -> Option<DebugAction> {
        if !self.options.pause_on_resumes {
            return None;
        }
        let position = self.frames.get(depth)?.as_ref()?.position;
        let location = location(sources, position)?;
        Some(self.pause(sources, depth, location, DebugReason::Resume))
    }

    pub fn exception(
        &mut self,
        sources: &[TraceSource],
        depth: usize,
        position: u64,
        env: &Env<Value>,
        reason: &Value,
    ) -> Option<DebugAction> {
        if !self.options.pause_on_exceptions || self.propagating_throw {
            return None;
        }
        self.record(depth, position, env);
        self.exception_at_current_frame(sources, depth, env, reason)
    }

    pub fn exception_at_current_frame(
        &mut self,
        sources: &[TraceSource],
        depth: usize,
        fallback: &Env<Value>,
        reason: &Value,
    ) -> Option<DebugAction> {
        if !self.options.pause_on_exceptions || self.propagating_throw {
            return None;
        }
        let frame = self.frames.get_mut(depth)?.as_mut()?;
        let location = location(sources, frame.position)?;
        if frame.env.strong_count() == 0 {
            frame.env = Rc::downgrade(fallback);
        }
        self.propagating_throw = true;
        Some(self.pause(sources, depth, location, DebugReason::Exception(reason)))
    }

    fn pause(
        &mut self,
        sources: &[TraceSource],
        depth: usize,
        location: DebugLocation<'_>,
        reason: DebugReason<'_>,
    ) -> DebugAction {
        let globals: DebugScope = self.global.upgrade().map_or_else(Vec::new, |global| {
            global
                .own_keys(false)
                .into_iter()
                .filter_map(|key| {
                    let Value::String(name) = key else {
                        return None;
                    };
                    let value = global.get(&name);
                    Some((name, value))
                })
                .collect()
        });
        let stack: Vec<_> = self.frames[..=depth]
            .iter()
            .enumerate()
            .rev()
            .map(|(call_depth, frame)| {
                let env = frame.as_ref().and_then(|frame| frame.env.upgrade());
                let mut bindings = env.as_ref().map(visible_bindings).unwrap_or_default();
                let mut scopes = env.as_ref().map(debug_scope_bindings).unwrap_or_default();
                if env.is_some() && !globals.is_empty() {
                    merge_globals(&mut bindings, &globals);
                    if let Some(global_scope) = scopes.last_mut() {
                        merge_globals(global_scope, &globals);
                    }
                }
                DebugStackFrame {
                    call_depth,
                    location: frame
                        .as_ref()
                        .and_then(|frame| self::location(sources, frame.position)),
                    bindings,
                    scopes,
                }
            })
            .collect();
        let async_stack: Vec<_> = std::iter::successors(self.async_origin.as_deref(), |origin| {
            origin.parent.as_deref()
        })
        .map(|origin| DebugAsyncFrame {
            kind: origin.kind,
            location: origin
                .position
                .and_then(|position| self::location(sources, position)),
        })
        .collect();
        let action = (self.callback)(DebugFrame {
            script: location.script,
            line: location.line,
            column: location.column,
            snippet: location.snippet,
            call_depth: depth,
            bindings: &stack[0].bindings,
            reason,
            stack: &stack,
            async_stack: &async_stack,
            options: &mut self.options,
        });
        self.stepping = match action {
            DebugAction::Step => Stepping::Any,
            DebugAction::Next => Stepping::AtMost(depth),
            DebugAction::Finish if depth > 0 => Stepping::AtMost(depth - 1),
            DebugAction::Run => Stepping::Run,
            _ => return action,
        };
        DebugAction::Run
    }
}

fn merge_globals(bindings: &mut DebugScope, globals: &DebugScope) {
    let existing: BTreeSet<_> = bindings.iter().map(|(name, _)| name.clone()).collect();
    bindings.extend(
        globals
            .iter()
            .filter(|(name, _)| !existing.contains(name))
            .cloned(),
    );
    bindings.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
}

fn location(sources: &[TraceSource], position: u64) -> Option<DebugLocation<'_>> {
    let (script, line, column, snippet) = TraceSource::statement(sources, position)?;
    Some(DebugLocation {
        script,
        line,
        column,
        snippet,
    })
}
