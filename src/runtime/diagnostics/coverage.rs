use std::collections::BTreeMap;

use crate::Stmt;

use crate::runtime::{TraceSource, diagnostics::source_visitor::visit_source};

/// Counts of marked statement entries on each instrumented line of a script.
#[derive(Debug, PartialEq, Eq)]
pub struct ScriptCoverage {
    pub script: u32,
    pub lines: Vec<LineCoverage>,
}

/// A one-based source line and its total number of marked statement entries.
/// Zero means the line has a marked statement that execution never reached.
#[derive(Debug, PartialEq, Eq)]
pub struct LineCoverage {
    pub line: usize,
    pub hits: u64,
}

#[derive(Default)]
pub(in crate::runtime) struct Coverage {
    scripts: BTreeMap<u32, BTreeMap<usize, u64>>,
}

impl Coverage {
    pub fn register(&mut self, script: u32, source: &TraceSource, body: &[Stmt]) {
        let lines = self.scripts.entry(script).or_default();
        visit_source(
            body,
            |position| {
                let line = source.line(position as u32 as usize);
                lines.entry(line).or_insert(0);
            },
            |_, _| {},
        );
    }

    pub fn is_registered(&self, script: u32) -> bool {
        self.scripts.contains_key(&script)
    }

    pub fn hit(&mut self, script: u32, line: usize) {
        if let Some(hits) = self
            .scripts
            .get_mut(&script)
            .and_then(|lines| lines.get_mut(&line))
        {
            *hits = hits.saturating_add(1);
        }
    }

    pub fn report(&self) -> Vec<ScriptCoverage> {
        self.scripts
            .iter()
            .map(|(&script, lines)| ScriptCoverage {
                script,
                lines: lines
                    .iter()
                    .map(|(&line, &hits)| LineCoverage { line, hits })
                    .collect(),
            })
            .collect()
    }
}
