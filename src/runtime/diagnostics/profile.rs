use std::{
    collections::{HashMap, HashSet},
    num::NonZeroUsize,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use crate::{FuncDef, Stmt};

use crate::runtime::{
    SamplingProfile, TraceSource, diagnostics::sampling::Sampler,
    diagnostics::source_visitor::visit_source,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileTarget {
    Script(u32),
    Function {
        name: Option<Rc<str>>,
        script: Option<u32>,
        /// Line and character column of the function's first marked statement.
        location: Option<(usize, usize)>,
    },
}

/// Aggregated monotonic wall-clock time for a function or a script body.
/// Time between an async function suspending and resuming is excluded.
/// Inclusive time includes nested calls. Self time removes those intervals.
#[derive(Clone, Debug)]
pub struct ProfileEntry {
    pub target: ProfileTarget,
    pub calls: u64,
    pub resumes: u64,
    pub inclusive: Duration,
    pub self_time: Duration,
}

/// The immediate caller of an edge in a call graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProfileCaller {
    /// Index into the report's profile entries.
    Entry(usize),
    /// A host call, script execution, or callback without a profiled caller.
    External,
    /// A suspended async function resumed by the Promise job queue.
    AsyncResume,
}

/// Counts and elapsed time attributed to one caller and callee pair.
#[derive(Clone, Debug)]
pub struct ProfileEdge {
    pub caller: ProfileCaller,
    /// Index into the report's profile entries.
    pub callee: usize,
    pub calls: u64,
    pub resumes: u64,
    pub inclusive: Duration,
    pub self_time: Duration,
}

/// Script and function entries and their caller edges, in first-seen order.
#[derive(Debug, Default)]
pub struct CallGraphProfile {
    pub entries: Vec<ProfileEntry>,
    pub edges: Vec<ProfileEdge>,
}

#[derive(Default)]
struct CallGraph {
    indices: HashMap<(ProfileCaller, usize), usize>,
    edges: Vec<ProfileEdge>,
}

impl CallGraph {
    fn enter(&mut self, caller: ProfileCaller, callee: usize, resumed: bool) -> usize {
        let index = *self.indices.entry((caller, callee)).or_insert_with(|| {
            let index = self.edges.len();
            self.edges.push(ProfileEdge {
                caller,
                callee,
                calls: 0,
                resumes: 0,
                inclusive: Duration::ZERO,
                self_time: Duration::ZERO,
            });
            index
        });
        let edge = &mut self.edges[index];
        let count = if resumed {
            &mut edge.resumes
        } else {
            &mut edge.calls
        };
        *count = count.saturating_add(1);
        index
    }
}

#[derive(Default)]
pub(in crate::runtime) struct Profiler {
    scripts: HashSet<u32>,
    script_rows: HashMap<u32, usize>,
    functions: HashMap<*const FuncDef, Function>,
    rows: Vec<ProfileEntry>,
    stack: Vec<Call>,
    graph: Option<Box<CallGraph>>,
    sampler: Option<Box<Sampler>>,
}

struct Function {
    // Keep the allocation identity reserved without retaining the AST.
    _identity: Weak<FuncDef>,
    target: ProfileTarget,
    row: Option<usize>,
}

struct Call {
    row: usize,
    edge: Option<usize>,
    start: Instant,
    children: Duration,
}

impl Profiler {
    pub fn with_call_graph() -> Self {
        Self {
            graph: Some(Box::default()),
            ..Self::default()
        }
    }

    pub fn with_sampling(interval: NonZeroUsize) -> Self {
        Self {
            sampler: Some(Box::new(Sampler::new(interval))),
            ..Self::default()
        }
    }

    pub fn is_sampling(&self) -> bool {
        self.sampler.is_some()
    }

    pub fn sample_statement(&mut self, position: u64) {
        if let Some(sampler) = &mut self.sampler {
            sampler.observe(position);
        }
    }

    pub fn register(&mut self, script: u32, source: &TraceSource, body: &[Stmt]) {
        if !self.scripts.insert(script) {
            return;
        }
        visit_source(
            body,
            |_| {},
            |definition, name| {
                let location = first_statement(&definition.body)
                    .and_then(|position| source.locate(position as u32 as usize))
                    .map(|(line, column, _)| (line, column));
                let target = ProfileTarget::Function {
                    name: name.map(Rc::from),
                    script: Some(script),
                    location,
                };
                let function = self
                    .functions
                    .entry(Rc::as_ptr(definition))
                    .or_insert_with(|| Function {
                        _identity: Rc::downgrade(definition),
                        target: target.clone(),
                        row: None,
                    });
                function.target = target;
                if let Some(row) = function.row {
                    self.rows[row].target = function.target.clone();
                }
            },
        );
    }

    pub fn enter_script(&mut self, script: u32) {
        let row = *self
            .script_rows
            .entry(script)
            .or_insert_with(|| new_row(&mut self.rows, ProfileTarget::Script(script)));
        self.enter(row, false);
    }

    pub fn enter_function(&mut self, definition: &Rc<FuncDef>, resumed: bool) {
        let function = self
            .functions
            .entry(Rc::as_ptr(definition))
            .or_insert_with(|| Function {
                _identity: Rc::downgrade(definition),
                target: ProfileTarget::Function {
                    name: None,
                    script: None,
                    location: None,
                },
                row: None,
            });
        let row = *function
            .row
            .get_or_insert_with(|| new_row(&mut self.rows, function.target.clone()));
        self.enter(row, resumed);
    }

    fn enter(&mut self, row: usize, resumed: bool) {
        if let Some(sampler) = &mut self.sampler {
            sampler.enter(row);
            return;
        }
        let entry = &mut self.rows[row];
        let count = if resumed {
            &mut entry.resumes
        } else {
            &mut entry.calls
        };
        *count = count.saturating_add(1);
        let edge = self.graph.as_mut().map(|graph| {
            let caller = match self.stack.last() {
                Some(frame) => ProfileCaller::Entry(frame.row),
                None if resumed => ProfileCaller::AsyncResume,
                None => ProfileCaller::External,
            };
            graph.enter(caller, row, resumed)
        });
        self.stack.push(Call {
            row,
            edge,
            start: Instant::now(),
            children: Duration::ZERO,
        });
    }

    pub fn leave(&mut self) {
        if let Some(sampler) = &mut self.sampler {
            sampler.leave();
            return;
        }
        let call = self.stack.pop().expect("active profile frame");
        let elapsed = call.start.elapsed();
        let row = &mut self.rows[call.row];
        let self_time = elapsed.saturating_sub(call.children);
        row.inclusive = row.inclusive.saturating_add(elapsed);
        row.self_time = row.self_time.saturating_add(self_time);
        if let (Some(graph), Some(edge)) = (&mut self.graph, call.edge) {
            let edge = &mut graph.edges[edge];
            edge.inclusive = edge.inclusive.saturating_add(elapsed);
            edge.self_time = edge.self_time.saturating_add(self_time);
        }
        if let Some(parent) = self.stack.last_mut() {
            parent.children = parent.children.saturating_add(elapsed);
        }
    }

    pub fn report(&self) -> &[ProfileEntry] {
        if self.is_sampling() { &[] } else { &self.rows }
    }

    pub fn finish(self) -> Vec<ProfileEntry> {
        if self.is_sampling() {
            Vec::new()
        } else {
            self.rows
        }
    }

    pub fn finish_sampling(self, sources: &[TraceSource]) -> Option<SamplingProfile> {
        let sampler = self.sampler?;
        let targets = self.rows.into_iter().map(|row| row.target).collect();
        Some(sampler.finish(targets, sources))
    }

    pub fn finish_graph(self) -> CallGraphProfile {
        if self.is_sampling() {
            return CallGraphProfile::default();
        }
        CallGraphProfile {
            entries: self.rows,
            edges: self.graph.map_or_else(Vec::new, |graph| graph.edges),
        }
    }
}

fn new_row(rows: &mut Vec<ProfileEntry>, target: ProfileTarget) -> usize {
    let index = rows.len();
    rows.push(ProfileEntry {
        target,
        calls: 0,
        resumes: 0,
        inclusive: Duration::ZERO,
        self_time: Duration::ZERO,
    });
    index
}

fn first_statement(body: &[Stmt]) -> Option<u64> {
    body.iter().find_map(|statement| match statement {
        Stmt::At(position, _) => Some(*position),
        Stmt::Block(body) => first_statement(body),
        _ => None,
    })
}
