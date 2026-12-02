use std::{collections::HashMap, num::NonZeroUsize};

use crate::runtime::{ProfileTarget, TraceSource};

/// One sampled statement with its active stack, ordered outermost to innermost.
#[derive(Debug, PartialEq, Eq)]
pub struct StackSample {
    pub script: u32,
    pub line: usize,
    pub column: usize,
    /// Indices into the report's targets.
    pub stack: Vec<usize>,
    pub count: u64,
}

/// Cooperative samples of marked statement entries at a fixed interval.
#[derive(Debug)]
pub struct SamplingProfile {
    pub interval: NonZeroUsize,
    pub observed_statements: u64,
    pub targets: Vec<ProfileTarget>,
    pub samples: Vec<StackSample>,
}

pub(in crate::runtime) struct Sampler {
    interval: NonZeroUsize,
    remaining: usize,
    observed_statements: u64,
    active: Vec<usize>,
    sites: HashMap<u64, HashMap<Vec<usize>, u64>>,
}

impl Sampler {
    pub fn new(interval: NonZeroUsize) -> Self {
        Self {
            interval,
            remaining: interval.get(),
            observed_statements: 0,
            active: Vec::new(),
            sites: HashMap::new(),
        }
    }

    pub fn enter(&mut self, row: usize) {
        self.active.push(row);
    }

    pub fn leave(&mut self) {
        self.active.pop().expect("active sample frame");
    }

    pub fn observe(&mut self, position: u64) {
        self.observed_statements = self.observed_statements.saturating_add(1);
        self.remaining -= 1;
        if self.remaining != 0 {
            return;
        }
        self.remaining = self.interval.get();
        let stacks = self.sites.entry(position).or_default();
        if let Some(count) = stacks.get_mut(self.active.as_slice()) {
            *count = count.saturating_add(1);
        } else {
            stacks.insert(self.active.clone(), 1);
        }
    }

    pub fn finish(self, targets: Vec<ProfileTarget>, sources: &[TraceSource]) -> SamplingProfile {
        let mut samples = Vec::new();
        for (position, stacks) in self.sites {
            let Some((script, line, column, _)) = TraceSource::statement(sources, position) else {
                continue;
            };
            for (stack, count) in stacks {
                samples.push(StackSample {
                    script,
                    line,
                    column,
                    stack,
                    count,
                });
            }
        }
        samples.sort_unstable_by(|a, b| {
            (a.script, a.line, a.column, &a.stack).cmp(&(b.script, b.line, b.column, &b.stack))
        });
        SamplingProfile {
            interval: self.interval,
            observed_statements: self.observed_statements,
            targets,
            samples,
        }
    }
}
