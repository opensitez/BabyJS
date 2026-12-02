//! Concrete ECMAScript runtime and persistent embedding context.

use std::{
    cell::{Cell, OnceCell, RefCell},
    cmp::Ordering,
    collections::HashMap,
    fmt,
    num::NonZeroUsize,
    rc::{Rc, Weak},
};

use crate::{
    AssignmentPattern, BindingElement, BindingPattern, BranchKind, ClassDef, Control, Env, Expr,
    FuncDef, NumberDisplay, ObjectLiteralPart, ObjectProperty, OptionalChainOperation,
    OptionalChainStep, Stmt, TemplateSegment, VarKind, Vm, VmResult, lookup, scope,
    syntax::{Grammar, Instrumentation},
    vm::{ScopeTracker, track_capture},
};

mod builtins;
mod diagnostics;
mod execution;
pub(crate) mod host;
mod intl;

use builtins::{array, atomic_waits, bigint, finalization, regexp, typed_array, weak_reference};
use execution::{bound_function, class, legacy_function_reflection, shadow_realm, template};
use host::module_host;

mod collector;
mod native;
mod object;
mod primitive;
mod promise;
mod realm;
mod script;
mod value;
mod vm_impl;

pub use value::Value;

pub use builtins::array::Array;
use builtins::array::LoopItems;
pub use builtins::array_buffer::SharedArrayBufferHandle;
use builtins::error::ErrorKind;
pub use collector::{
    CycleHeap, CycleStats, HeapNodeKind, HeapNodeSnapshot, HeapSnapshot, TimedCycleStats,
};
use diagnostics::branch_coverage::BranchCoverage;
pub use diagnostics::branch_coverage::BranchCoverageEntry;
use diagnostics::coverage::Coverage;
pub use diagnostics::coverage::{LineCoverage, ScriptCoverage};
pub use diagnostics::debug_expression::DebugExpression;
use diagnostics::debugger::Debugger;
pub use diagnostics::debugger::{
    DebugAction, DebugAsyncFrame, DebugAsyncKind, DebugFrame, DebugLocation, DebugOptions,
    DebugReason, DebugScope, DebugStackFrame,
};
use execution::class::{Class, SuperReference, is_object, private_key};
use execution::function_realm::SpecialFunctionRealm;
use execution::global_environment::BindingTarget;

const IMPORT_META: &str = "*import.meta*";
pub use object::Object;
use object::{Assignment, PrivateKey, PropertyValue, Prototype};

use builtins::symbol::PropertyKey;
pub use builtins::symbol::Symbol;
use diagnostics::profile::Profiler;
pub use diagnostics::profile::{
    CallGraphProfile, ProfileCaller, ProfileEdge, ProfileEntry, ProfileTarget,
};
pub use diagnostics::sampling::{SamplingProfile, StackSample};
pub use native::NativeFunction;
use native::NativeKey;
use primitive::{PrimitiveHint, PrimitiveKind};
use promise::JobQueue;
pub use promise::Promise;

/// A callable value that retains its lexical environment.
pub struct Function {
    realm: Option<std::rc::Weak<shadow_realm::RealmAnchor>>,
    definition: Rc<FuncDef>,
    environment: Env<Value>,
    properties: Rc<Object>,
    kind: FunctionKind,
    strict: bool,
    needs_arguments: OnceCell<bool>,
}

enum FunctionKind {
    Ordinary { source: Option<Rc<str>> },
    Method,
    Class(Box<Class>),
    Bound(Box<bound_function::BoundFunction>),
}

impl fmt::Debug for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Function")
    }
}

#[derive(Debug)]
pub enum EvalError {
    Syntax(String),
    Unsupported(String),
    Exception(Value),
    Stopped,
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(message) => write!(f, "Syntax error: {message}"),
            Self::Unsupported(message) => write!(f, "Unsupported: {message}"),
            Self::Exception(value) => write!(f, "Uncaught {value}"),
            Self::Stopped => f.write_str("execution stopped by debugger"),
        }
    }
}

impl std::error::Error for EvalError {}

impl EvalError {
    fn from_control(error: Control<Value>) -> Self {
        match error {
            Control::Bail(message) => Self::Unsupported(message),
            Control::Throw(value) => Self::Exception(value),
            Control::Halt => Self::Stopped,
            _ => Self::Syntax("unexpected control flow".into()),
        }
    }
}

/// A classic script compiled independently of a particular context.
/// The same script can run in multiple contexts.
pub struct Script {
    source: Rc<str>,
    body: Vec<Stmt>,
}

impl Script {
    pub fn parse(source: &str) -> std::result::Result<Self, EvalError> {
        let body = crate::syntax::compile_standalone(
            source,
            None,
            Instrumentation::default(),
            Grammar::BabyJs,
        )
        .map_err(EvalError::Syntax)?;
        Ok(Self {
            source: source.into(),
            body,
        })
    }
}

/// A standalone JavaScript context whose global bindings and closures persist
/// across script evaluations and calls.
pub struct Context {
    is_host_realm: bool,
    host_function_constructor: OnceCell<Prototype>,
    host_realms: Vec<Rc<shadow_realm::ShadowRealm>>,
    realm_anchor: Rc<shadow_realm::RealmAnchor>,
    shadow_realm_prototype: OnceCell<Rc<Object>>,
    active_module_referrer: Option<Rc<str>>,
    global: Env<Value>,
    global_object: OnceCell<Rc<Object>>,
    object_prototype: OnceCell<Rc<Object>>,
    regexp_prototype: OnceCell<Rc<Object>>,
    regexp_legacy: regexp::LegacyRegExp,
    error_prototypes: [OnceCell<Rc<Object>>; ErrorKind::COUNT],
    disposable_stack_prototypes: [OnceCell<Rc<Object>>; 2],
    collection_prototypes: [OnceCell<Rc<Object>>; 2],
    weak_collection_prototypes: [OnceCell<Rc<Object>>; 2],
    weak_ref_prototype: OnceCell<Rc<Object>>,
    finalization_registry_prototype: OnceCell<Rc<Object>>,
    collection_iterator_prototypes: [OnceCell<Rc<Object>>; 2],
    function_prototype: OnceCell<Rc<Function>>,
    throw_type_error_function: OnceCell<Value>,
    special_functions: [OnceCell<SpecialFunctionRealm>; 3],
    array_prototype: OnceCell<Rc<Array>>,
    joining_arrays: Vec<Rc<Array>>,
    array_buffer_prototype: OnceCell<Rc<Object>>,
    shared_array_buffer_prototype: OnceCell<Rc<Object>>,
    date_prototype: OnceCell<Rc<Object>>,
    intl: OnceCell<Rc<Object>>,
    collator_prototype: OnceCell<Rc<Object>>,
    plural_rules_prototype: OnceCell<Rc<Object>>,
    list_format_prototype: OnceCell<Rc<Object>>,
    number_format_prototype: OnceCell<Rc<Object>>,
    date_time_format_prototype: OnceCell<Rc<Object>>,
    duration_format_prototype: OnceCell<Rc<Object>>,
    intl_legacy_symbol: OnceCell<Symbol>,
    temporal: OnceCell<Rc<Object>>,
    plain_date_prototype: OnceCell<Rc<Object>>,
    zoned_date_time_prototype: OnceCell<Rc<Object>>,
    plain_month_day_prototype: OnceCell<Rc<Object>>,
    plain_year_month_prototype: OnceCell<Rc<Object>>,
    plain_date_time_prototype: OnceCell<Rc<Object>>,
    plain_time_prototype: OnceCell<Rc<Object>>,
    instant_prototype: OnceCell<Rc<Object>>,
    duration_prototype: OnceCell<Rc<Object>>,
    data_view_prototype: OnceCell<Rc<Object>>,
    typed_array_prototypes: [OnceCell<Rc<Object>>; typed_array::CONCRETE_TYPES.len() + 1],
    primitive_prototypes: [OnceCell<Rc<Object>>; 5],
    iterator_prototype: OnceCell<Rc<Object>>,
    iterator_wrapper_prototype: OnceCell<Rc<Object>>,
    iterator_helper_prototype: OnceCell<Rc<Object>>,
    async_iterator_prototype: OnceCell<Rc<Object>>,
    array_iterator_prototype: OnceCell<Rc<Object>>,
    string_iterator_prototype: OnceCell<Rc<Object>>,
    regexp_string_iterator_prototype: OnceCell<Rc<Object>>,
    promise_prototype: OnceCell<Rc<Object>>,
    // Stable builtins only need backing objects for mutation and reflection.
    native_objects: RefCell<HashMap<NativeKey, Rc<Object>>>,
    array_intrinsics: RefCell<HashMap<NativeKey, Value>>,
    template_objects: template::TemplateObjects,
    reflect: OnceCell<Rc<Object>>,
    math: OnceCell<Rc<Object>>,
    math_random_state: OnceCell<Cell<u64>>,
    wall_time_millis: Option<i64>,
    atomics: OnceCell<Rc<Object>>,
    json: OnceCell<Rc<Object>>,
    modules: module_host::ModuleState,
    has_proxies: bool,
    proxy_depth: usize,
    abstract_module_source_prototype: OnceCell<Rc<Object>>,
    this_key: Rc<str>,
    scope_tracker: ScopeTracker<Value>,
    heap: CycleHeap,
    steps: usize,
    step_limit: usize,
    agent_can_suspend: bool,
    call_depth: usize,
    active_functions: Vec<legacy_function_reflection::ActiveFunction>,
    active_function_boundary: usize,
    idle_call_frames: Vec<Env<Value>>,
    jobs: JobQueue,
    job_retention: weak_reference::JobRetention,
    finalizers: finalization::Finalizers,
    atomic_waits: atomic_waits::AtomicWaits,
    trace: Option<Box<StatementTrace>>,
    coverage: Option<Box<Coverage>>,
    branch_coverage: Option<Box<BranchCoverage>>,
    profile: Option<Box<Profiler>>,
    trace_sources: Vec<TraceSource>,
    annotated_scripts: HashMap<(usize, Instrumentation), AnnotatedScript>,
    debugger: Option<Box<Debugger>>,
}

struct AnnotatedScript {
    source: Weak<str>,
    script: Option<u32>,
    body: Rc<[Stmt]>,
}

type StatementTrace = dyn FnMut(u32, usize, usize, &str);
struct TraceSource {
    text: Box<str>,
    // Character offset and byte offset for each line start.
    lines: Vec<(usize, usize)>,
}

fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

impl TraceSource {
    fn new(text: &str) -> Self {
        let mut lines = vec![(0, 0)];
        let mut chars = text.char_indices().enumerate().peekable();
        while let Some((offset, (byte, c))) = chars.next() {
            if is_line_break(c) && !(c == '\r' && matches!(chars.peek(), Some((_, (_, '\n'))))) {
                lines.push((offset + 1, byte + c.len_utf8()));
            }
        }
        Self {
            text: text.into(),
            lines,
        }
    }

    fn line(&self, offset: usize) -> usize {
        self.lines.partition_point(|&(start, _)| start <= offset)
    }

    fn locate(&self, offset: usize) -> Option<(usize, usize, &str)> {
        let line = self.line(offset);
        let (start, byte) = self.lines[line - 1];
        let column = offset - start + 1;
        let text = &self.text[byte..];
        let (byte, _) = text.char_indices().nth(column - 1)?;
        let snippet = &text[byte..];
        let end = snippet
            .char_indices()
            .enumerate()
            .find_map(|(index, (byte, c))| (index == 80 || is_line_break(c)).then_some(byte))
            .unwrap_or(snippet.len());
        Some((line, column, &snippet[..end]))
    }

    fn statement(sources: &[Self], position: u64) -> Option<(u32, usize, usize, &str)> {
        let id = (position >> 32) as u32;
        let offset = position as u32 as usize;
        let (line, column, snippet) = sources.get(id as usize)?.locate(offset)?;
        Some((id, line, column, snippet))
    }
}

fn has_strict_directive(body: &[Stmt]) -> bool {
    body.iter()
        .map(Stmt::bare)
        .take_while(|statement| {
            matches!(
                statement,
                Stmt::Expr(Expr::Str(_) | Expr::Utf16String(_) | Expr::StrictDirective(_))
            )
        })
        .any(|statement| matches!(statement, Stmt::Expr(Expr::StrictDirective(_))))
}

const DEFAULT_STEP_LIMIT: usize = 1_000_000;
const MAX_CALL_DEPTH: usize = 128;

type Result<T> = VmResult<T, Value>;

fn unsupported<T>(reason: impl Into<String>) -> Result<T> {
    Err(Control::Bail(reason.into()))
}

fn to_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => *n,
        Value::Null | Value::Bool(false) => 0.0,
        Value::Bool(true) => 1.0,
        Value::String(text) => string_to_number(text),
        Value::Utf16String(text) => {
            String::from_utf16(text).map_or(f64::NAN, |text| string_to_number(&text))
        }
        _ => f64::NAN,
    }
}

fn string_to_number(text: &str) -> f64 {
    let text = text.trim_matches(js_whitespace);
    match text {
        "" => return 0.0,
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }

    let prefix = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = prefix {
        let digits = &text[2..];
        if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
            return f64::NAN;
        }
        if let Ok(integer) = u64::from_str_radix(digits, radix) {
            return integer as f64;
        }
        return crate::syntax::radix_integer(&digits.chars().collect::<Vec<_>>(), radix);
    }

    if text
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        text.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}')
}

fn to_uint32(value: f64) -> u32 {
    const MODULUS: f64 = 4_294_967_296.0;
    if value >= f64::from(i32::MIN) && value < MODULUS {
        return value as i64 as u32;
    }
    if value.is_finite() {
        value.trunc().rem_euclid(MODULUS) as u32
    } else {
        0
    }
}

fn exponentiate(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() || (exponent.is_infinite() && base.abs() == 1.0) {
        f64::NAN
    } else {
        base.powf(exponent)
    }
}

fn loose_eq(left: &Value, right: &Value) -> Result<bool> {
    if Context::nullish(left) {
        return Ok(Context::nullish(right) || NativeFunction::is_html_dda(right));
    }
    if Context::nullish(right) {
        return Ok(NativeFunction::is_html_dda(left));
    }
    match (is_object(left), is_object(right)) {
        (true, true) => return Ok(Context::strict_eq(left, right)),
        (true, false) | (false, true) => {
            return unsupported("equality requiring object coercion");
        }
        (false, false) => {}
    }
    if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
        return Ok(bigint::compare(left, right).is_some_and(Ordering::is_eq));
    }
    if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
        return Ok(Context::strict_eq(left, right));
    }
    if is_string(left) && is_string(right) {
        Ok(Context::strict_eq(left, right))
    } else {
        Ok(to_number(left) == to_number(right))
    }
}

fn is_string(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Utf16String(_))
}

fn string_length(value: &Value) -> Option<usize> {
    match value {
        Value::String(text) => Some(text.encode_utf16().count()),
        Value::Utf16String(text) => Some(text.len()),
        _ => None,
    }
}

#[derive(Clone)]
enum StringUnits<'a> {
    Scalar(std::str::EncodeUtf16<'a>),
    Exact(std::iter::Copied<std::slice::Iter<'a, u16>>),
}

impl Iterator for StringUnits<'_> {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        match self {
            Self::Scalar(units) => units.next(),
            Self::Exact(units) => units.next(),
        }
    }

    fn nth(&mut self, index: usize) -> Option<u16> {
        match self {
            Self::Scalar(units) => units.nth(index),
            Self::Exact(units) => units.nth(index),
        }
    }
}

fn string_units(value: &Value) -> Option<StringUnits<'_>> {
    match value {
        Value::String(text) => Some(StringUnits::Scalar(text.encode_utf16())),
        Value::Utf16String(text) => Some(StringUnits::Exact(text.iter().copied())),
        _ => None,
    }
}

/// Keep well-formed results on the existing UTF-8 string fast path.
fn utf16_value(text: Rc<[u16]>) -> Value {
    match String::from_utf16(&text) {
        Ok(text) => Value::String(text.into()),
        Err(_) => Value::Utf16String(text),
    }
}

fn string_code_unit(unit: u16) -> Value {
    match char::from_u32(u32::from(unit)) {
        Some(character) => Value::String(character.to_string().into()),
        None => Value::Utf16String(Rc::from([unit])),
    }
}

fn append_utf16(target: &mut Vec<u16>, value: &Value) {
    match value {
        Value::Utf16String(text) => target.extend_from_slice(text),
        Value::String(text) => target.extend(text.encode_utf16()),
        other => target.extend(other.to_string().encode_utf16()),
    }
}

impl Default for Context {
    fn default() -> Self {
        let (scope_tracker, global) = ScopeTracker::new_root();
        Self {
            is_host_realm: false,
            host_function_constructor: OnceCell::new(),
            host_realms: Vec::new(),
            realm_anchor: Rc::default(),
            shadow_realm_prototype: OnceCell::new(),
            active_module_referrer: None,
            global,
            global_object: OnceCell::new(),
            object_prototype: OnceCell::new(),
            regexp_prototype: OnceCell::new(),
            regexp_legacy: Default::default(),
            error_prototypes: std::array::from_fn(|_| OnceCell::new()),
            disposable_stack_prototypes: std::array::from_fn(|_| OnceCell::new()),
            collection_prototypes: std::array::from_fn(|_| OnceCell::new()),
            weak_collection_prototypes: std::array::from_fn(|_| OnceCell::new()),
            weak_ref_prototype: OnceCell::new(),
            finalization_registry_prototype: OnceCell::new(),
            collection_iterator_prototypes: std::array::from_fn(|_| OnceCell::new()),
            function_prototype: OnceCell::new(),
            throw_type_error_function: OnceCell::new(),
            special_functions: std::array::from_fn(|_| OnceCell::new()),
            array_prototype: OnceCell::new(),
            joining_arrays: Vec::new(),
            array_buffer_prototype: OnceCell::new(),
            shared_array_buffer_prototype: OnceCell::new(),
            date_prototype: OnceCell::new(),
            intl: OnceCell::new(),
            collator_prototype: OnceCell::new(),
            plural_rules_prototype: OnceCell::new(),
            list_format_prototype: OnceCell::new(),
            number_format_prototype: OnceCell::new(),
            date_time_format_prototype: OnceCell::new(),
            duration_format_prototype: OnceCell::new(),
            intl_legacy_symbol: OnceCell::new(),
            temporal: OnceCell::new(),
            plain_date_prototype: OnceCell::new(),
            zoned_date_time_prototype: OnceCell::new(),
            plain_month_day_prototype: OnceCell::new(),
            plain_year_month_prototype: OnceCell::new(),
            plain_date_time_prototype: OnceCell::new(),
            plain_time_prototype: OnceCell::new(),
            instant_prototype: OnceCell::new(),
            duration_prototype: OnceCell::new(),
            data_view_prototype: OnceCell::new(),
            typed_array_prototypes: std::array::from_fn(|_| OnceCell::new()),
            primitive_prototypes: std::array::from_fn(|_| OnceCell::new()),
            iterator_prototype: OnceCell::new(),
            iterator_wrapper_prototype: OnceCell::new(),
            iterator_helper_prototype: OnceCell::new(),
            async_iterator_prototype: OnceCell::new(),
            array_iterator_prototype: OnceCell::new(),
            string_iterator_prototype: OnceCell::new(),
            regexp_string_iterator_prototype: OnceCell::new(),
            promise_prototype: OnceCell::new(),
            native_objects: RefCell::new(HashMap::new()),
            array_intrinsics: RefCell::new(HashMap::new()),
            template_objects: HashMap::new(),
            reflect: OnceCell::new(),
            math: OnceCell::new(),
            math_random_state: OnceCell::new(),
            wall_time_millis: None,
            atomics: OnceCell::new(),
            json: OnceCell::new(),
            modules: module_host::ModuleState::default(),
            has_proxies: false,
            proxy_depth: 0,
            abstract_module_source_prototype: OnceCell::new(),
            this_key: "this".into(),
            scope_tracker,
            heap: CycleHeap::new(),
            steps: 0,
            step_limit: DEFAULT_STEP_LIMIT,
            agent_can_suspend: false,
            call_depth: 0,
            active_functions: Vec::new(),
            active_function_boundary: 0,
            idle_call_frames: Vec::new(),
            jobs: JobQueue::default(),
            job_retention: weak_reference::JobRetention::default(),
            finalizers: finalization::Finalizers::default(),
            atomic_waits: atomic_waits::AtomicWaits::default(),
            trace: None,
            coverage: None,
            branch_coverage: None,
            profile: None,
            trace_sources: Vec::new(),
            annotated_scripts: HashMap::new(),
            debugger: None,
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // Closures can own environments that store those same closures.
        // Break the cycles when their context goes away.
        self.trace = None;
        self.debugger = None;
        self.jobs = JobQueue::default();
        self.clear_kept_objects();
        self.finalizers = finalization::Finalizers::default();
        self.atomic_waits = atomic_waits::AtomicWaits::default();
        self.idle_call_frames.clear();
        self.active_functions.clear();
        self.scope_tracker.clear();
        self.global.borrow_mut().vars.clear();
        self.release_host_intrinsics();
        self.global_object.take();
        self.reflect.take();
        self.math.take();
        self.atomics.take();
        self.array_intrinsics.get_mut().clear();
        self.native_objects.get_mut().clear();
        for realm in &mut self.special_functions {
            realm.take();
        }
        if let Some(prototype) = self.function_prototype.take() {
            // The restricted accessors' functions inherit from this prototype.
            prototype.properties.clear_properties();
        }
        self.throw_type_error_function.take();
        self.array_prototype.take();
        self.array_buffer_prototype.take();
        self.shared_array_buffer_prototype.take();
        self.date_prototype.take();
        self.intl.take();
        self.collator_prototype.take();
        self.plural_rules_prototype.take();
        self.list_format_prototype.take();
        self.number_format_prototype.take();
        self.date_time_format_prototype.take();
        self.duration_format_prototype.take();
        self.temporal.take();
        self.plain_date_prototype.take();
        self.zoned_date_time_prototype.take();
        self.plain_month_day_prototype.take();
        self.plain_year_month_prototype.take();
        self.plain_date_time_prototype.take();
        self.plain_time_prototype.take();
        self.instant_prototype.take();
        self.duration_prototype.take();
        self.shadow_realm_prototype.take();
        self.data_view_prototype.take();
        for prototype in &mut self.typed_array_prototypes {
            prototype.take();
        }
        self.array_iterator_prototype.take();
        self.string_iterator_prototype.take();
        self.regexp_string_iterator_prototype.take();
        self.iterator_wrapper_prototype.take();
        self.iterator_helper_prototype.take();
        self.iterator_prototype.take();
        self.async_iterator_prototype.take();
        for prototype in &mut self.primitive_prototypes {
            prototype.take();
        }
        self.promise_prototype.take();
        for prototype in &mut self.error_prototypes {
            prototype.take();
        }
        for prototype in &mut self.disposable_stack_prototypes {
            prototype.take();
        }
        for prototype in &mut self.collection_prototypes {
            prototype.take();
        }
        self.weak_ref_prototype.take();
        self.finalization_registry_prototype.take();
        for prototype in &mut self.weak_collection_prototypes {
            prototype.take();
        }
        for prototype in &mut self.collection_iterator_prototypes {
            prototype.take();
        }
        self.object_prototype.take();
        self.heap.detach();
    }
}

impl Context {
    pub fn new() -> Self {
        Self::default()
    }

    /// The maximum interpreter steps per host evaluation, call, or job pump.
    pub fn step_limit(&self) -> usize {
        self.step_limit
    }

    /// Set the interpreter step limit for future evaluations, calls, and job
    /// pumps. The default is one million steps. The steps used by nested
    /// callbacks, eval calls, and jobs count toward the enclosing operation.
    /// A zero limit allows no interpreter steps.
    pub fn set_step_limit(&mut self, limit: usize) {
        self.step_limit = limit;
    }

    /// Start this realm's Math.random sequence from seed.
    pub fn set_math_random_seed(&mut self, seed: u64) {
        self.math_random_state
            .get_or_init(|| Cell::new(seed))
            .set(seed);
    }

    /// Override the wall-clock time used by Date and Temporal.Now, in
    /// milliseconds since the Unix epoch. Passing None restores the system clock.
    pub fn set_wall_time_millis(&mut self, time: Option<i64>) {
        self.wall_time_millis = time;
    }

    /// Allow JavaScript in this context to block its host thread in Atomics.wait.
    ///
    /// Contexts are non-suspending by default. Enable this for dedicated
    /// worker threads that can be woken by another agent.
    pub fn set_agent_can_suspend(&mut self, allowed: bool) {
        self.agent_can_suspend = allowed;
    }

    /// Collect unreachable ordinary object and array cycles at an idle point.
    /// Collection is explicit while the context is live, with one last pass
    /// on context drop. References from Rust, functions, captured scopes,
    /// promises, or other untraced owners keep their targets alive.
    /// FinalizationRegistry callbacks become runnable after collection.
    pub fn collect_cycles(&mut self) -> CycleStats {
        let stats = self.heap.collect();
        self.finalizers.schedule_collected_targets();
        stats
    }

    /// Snapshot the ordinary object and array graph, including global values.
    pub fn heap_snapshot(&self) -> HeapSnapshot {
        let global = self.global.borrow();
        self.heap
            .snapshot_with_global(global.vars.values(), self.global_object.get())
    }

    /// Collect cycles at an idle point and measure the elapsed wall-clock time.
    pub fn collect_cycles_timed(&mut self) -> TimedCycleStats {
        let stats = self.heap.collect_timed();
        self.finalizers.schedule_collected_targets();
        stats
    }

    /// Retain this context's weak cycle registry after dropping the context.
    /// Use its detached collection method after releasing external values.
    pub fn cycle_heap(&self) -> CycleHeap {
        self.heap.clone()
    }

    fn debugger_leave_call<T>(&mut self, result: &Result<T>) {
        if let Some(debugger) = &mut self.debugger {
            debugger.leave_call(self.call_depth, matches!(result, Err(Control::Throw(_))));
        }
    }

    fn debugger_async_exception(&mut self, fallback: &Env<Value>, reason: &Value) -> Result<()> {
        let action = self.debugger.as_mut().and_then(|debugger| {
            debugger.update_global(self.global_object.get());
            debugger.exception_at_current_frame(
                &self.trace_sources,
                self.call_depth,
                fallback,
                reason,
            )
        });
        self.debugger_action(action)
    }

    fn statement_entry(
        &mut self,
        position: u64,
        env: &Env<Value>,
        explicit_break: bool,
    ) -> Result<()> {
        self.note_statement(position);
        let action = self.debugger.as_mut().and_then(|debugger| {
            debugger.update_global(self.global_object.get());
            debugger.statement(
                &self.trace_sources,
                self.call_depth,
                position,
                env,
                explicit_break,
            )
        });
        self.debugger_action(action)?;
        if let Some(profile) = &mut self.profile {
            profile.sample_statement(position);
        }
        if let Some(coverage) = &mut self.coverage {
            let script = (position >> 32) as u32;
            if let Some(source) = self.trace_sources.get(script as usize) {
                coverage.hit(script, source.line(position as u32 as usize));
            }
        }
        Ok(())
    }

    fn debugger_action(&mut self, action: Option<DebugAction>) -> Result<()> {
        match action {
            Some(DebugAction::Continue | DebugAction::Finish) => {
                self.clear_debugger();
                Ok(())
            }
            Some(DebugAction::Quit) => {
                self.clear_debugger();
                Err(Control::Halt)
            }
            _ => Ok(()),
        }
    }

    /// Set a global binding for subsequent scripts and function calls.
    pub fn set_global(&mut self, name: impl Into<Rc<str>>, value: Value) {
        if let Value::Array(array) = &value {
            self.initialize_array_realm(array);
        }
        let name = name.into();
        if self.global.borrow().has_lexical(&name) {
            self.global.borrow_mut().vars.insert(name, value);
        } else {
            let object = self.global_object().clone();
            if matches!(value, Value::Object(_) | Value::Array(_)) {
                self.heap.record_mutation(&Value::Object(object.clone()));
            }
            object.set(name, value);
        }
    }

    /// Define a writable, configurable, non-enumerable host global.
    pub fn define_host_global(&self, name: impl Into<Rc<str>>, value: Value) {
        let object = self.global_object().clone();
        self.heap.record_mutation(&Value::Object(object.clone()));
        object.define(name.into(), value, false);
    }

    /// Read a global binding set by a script or by [`Self::set_global`].
    /// A missing binding returns `None`. A binding set to JavaScript
    /// `undefined` returns `Some(Value::Undefined)`.
    pub fn get_global(&self, name: &str) -> Option<Value> {
        let global = self.global.borrow();
        if global.has_lexical(name) {
            global.initialized_local(name)
        } else if let Some(object) = self.global_object.get() {
            object.get(name)
        } else {
            match name {
                "globalThis" => Some(Value::Object(self.global_object().clone())),
                _ => self.global_intrinsic(name),
            }
        }
    }

    /// Call a function value obtained from this context with an undefined
    /// receiver and a fresh execution budget. Repeated calls to the same
    /// function value share its captured state.
    pub fn call(
        &mut self,
        function: &Value,
        args: Vec<Value>,
    ) -> std::result::Result<Value, EvalError> {
        self.call_with_receiver(function, Value::Undefined, args)
    }

    /// Enter from the host and call a JavaScript function with an explicit
    /// receiver and a fresh execution budget, for example for a DOM listener.
    /// From inside a host function, use [`Vm::call`] to share the current budget.
    pub fn call_with_receiver(
        &mut self,
        function: &Value,
        receiver: Value,
        args: Vec<Value>,
    ) -> std::result::Result<Value, EvalError> {
        self.steps = 0;
        self.with_job(|context| {
            Vm::call(context, function, receiver, args).map_err(EvalError::from_control)
        })
    }

    /// Resolve a global by name and call its current value like [`Self::call`].
    /// A missing name or a non-callable value produces an exception.
    ///
    /// ```
    /// use baby_js::{Context, Value};
    ///
    /// # fn main() -> Result<(), baby_js::EvalError> {
    /// let mut context = Context::new();
    /// context.eval("let count = 0; function add(n) { return count += n; }")?;
    /// assert!(matches!(context.call_global("add", vec![Value::Number(2.0)])?, Value::Number(2.0)));
    /// assert!(matches!(context.call_global("add", vec![Value::Number(3.0)])?, Value::Number(5.0)));
    /// # Ok(())
    /// # }
    /// ```
    pub fn call_global(
        &mut self,
        name: &str,
        args: Vec<Value>,
    ) -> std::result::Result<Value, EvalError> {
        self.steps = 0;
        self.with_job(|context| {
            let global = context.global.clone();
            let name: Rc<str> = name.into();
            let binding = context
                .resolve_binding(&name, &global)
                .map_err(EvalError::from_control)?;
            let reference = Reference::Binding(binding, name);
            let function = context
                .read_reference(&reference, &global)
                .map_err(EvalError::from_control)?;
            Vm::call(context, &function, Value::Undefined, args).map_err(EvalError::from_control)
        })
    }

    fn evaluate(&mut self, script: &[Stmt], grammar: Grammar) -> Result<Value> {
        let env = self.global.clone();
        let previous = env.borrow_mut().legacy_functions.take();
        let result = self
            .instantiate_global(script, &env, false, grammar == Grammar::EcmaScript)
            .and_then(|()| match grammar {
                Grammar::BabyJs => self.evaluate_statements(script, &env),
                Grammar::EcmaScript => self.evaluate_with_completion(script, &env),
            });
        env.borrow_mut().legacy_functions = previous;
        result
    }

    fn evaluate_with_completion(&mut self, body: &[Stmt], env: &Env<Value>) -> Result<Value> {
        let mut value = Value::Undefined;
        for statement in body {
            self.exec_with_completion(statement, env, Some(&mut value))?;
        }
        Ok(value)
    }

    fn evaluate_statements(&mut self, script: &[Stmt], env: &Env<Value>) -> Result<Value> {
        let mut value = Value::Undefined;
        for statement in script {
            let (statement, position) = match statement {
                Stmt::At(position, inner) if matches!(inner.as_ref(), Stmt::Expr(_)) => {
                    self.before_statement(*position, env)?;
                    (inner.as_ref(), Some(*position))
                }
                _ => (statement, None),
            };
            if let Stmt::Expr(expr) = statement {
                self.tick()?;
                let result = Vm::eval(self, expr, env);
                if let (Some(position), Err(Control::Throw(reason))) = (position, &result) {
                    self.exception_raised(position, env, reason)?;
                }
                value = result?;
            } else {
                self.exec(statement, env)?;
            }
        }
        Ok(value)
    }

    fn spread(&mut self, source: &Expr, env: &Env<Value>, push: impl FnMut(Value)) -> Result<()> {
        let value = Vm::eval(self, source, env)?;
        self.spread_value(value, push)
    }

    fn spread_value(&mut self, value: Value, mut push: impl FnMut(Value)) -> Result<()> {
        let mut items = self.loop_items(&value, false)?;
        while let Some(item) = self.next_loop_item(&mut items)? {
            self.tick()?;
            push(item);
        }
        Ok(())
    }

    fn unary_runtime(&mut self, op: &str, value: Value) -> Result<Value> {
        match op {
            "!" => Ok(Value::Bool(!Self::truthy(&value))),
            "void" => Ok(Value::Undefined),
            "+" => self.coerce_number(value).map(Value::Number),
            "-" | "~" => match self.to_numeric(value)? {
                Value::BigInt(number) => bigint::unary(self, op, &number),
                Value::Number(number) if op == "-" => Ok(Value::Number(-number)),
                Value::Number(number) => Ok(Value::Number(f64::from(!(to_uint32(number) as i32)))),
                _ => unreachable!("ToNumeric returns a BigInt or Number"),
            },
            "typeof" => Ok(Value::String(Self::type_name(&value).into())),
            _ => unsupported("unary operator"),
        }
    }

    fn type_name(value: &Value) -> &'static str {
        match value {
            Value::Undefined => "undefined",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::BigInt(_) => "bigint",
            Value::Symbol(_) => "symbol",
            Value::String(_) | Value::Utf16String(_) => "string",
            value if NativeFunction::is_html_dda(value) => "undefined",
            value if value.is_callable() => "function",
            _ => "object",
        }
    }
}

enum Reference {
    Binding(BindingTarget, Rc<str>),
    Property(Value, Rc<str>),
    Extra(Value, PropertyKey),
    Computed(Value, Value, OnceCell<PropertyKey>),
    ArrayIndex(Rc<Array>, u32),
    Private(Value, PrivateKey),
    Super(Box<SuperReference>),
}

impl Reference {
    fn call_receiver(&self) -> Value {
        match self {
            Self::Property(receiver, _)
            | Self::Computed(receiver, _, _)
            | Self::Extra(receiver, _)
            | Self::Private(receiver, _) => receiver.clone(),
            Self::ArrayIndex(array, _) => Value::Array(array.clone()),
            Self::Super(reference) => reference.receiver.clone(),
            Self::Binding(BindingTarget::Object(object), _) => object.clone(),
            Self::Binding(..) => Value::Undefined,
        }
    }
}

fn ordinary_object(value: &Value) -> Option<&Object> {
    match value {
        Value::Object(object) => Some(object),
        Value::Function(function) => Some(&function.properties),
        Value::Promise(promise) => promise.backing().map(Rc::as_ref),
        _ => None,
    }
}

fn intrinsic(name: &str) -> Option<Value> {
    Some(match name {
        "undefined" => Value::Undefined,
        "null" => Value::Null,
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "NaN" => Value::Number(f64::NAN),
        "Infinity" => Value::Number(f64::INFINITY),
        _ => return NativeFunction::global(name),
    })
}

#[cfg(test)]
mod tests;
