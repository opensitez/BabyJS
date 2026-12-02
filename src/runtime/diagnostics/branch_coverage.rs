use std::collections::{BTreeMap, BTreeSet};

use crate::{BranchKind, Stmt};

use crate::runtime::{TraceSource, diagnostics::source_visitor::visit_branches};

/// Outcomes at one conditional expression, statement test, or short-circuit operator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchCoverageEntry {
    pub script: u32,
    pub line: usize,
    pub column: usize,
    pub kind: BranchKind,
    /// The consequent or loop body is entered, or the right operand is evaluated.
    pub taken: u64,
    /// The alternate is selected, the loop exits, or the right operand is skipped.
    pub skipped: u64,
}

#[derive(Default)]
pub(in crate::runtime) struct BranchCoverage {
    registered: BTreeSet<u32>,
    entries: BTreeMap<(u64, BranchKind), BranchCoverageEntry>,
}

impl BranchCoverage {
    pub fn register(&mut self, script: u32, source: &TraceSource, body: &[Stmt]) {
        if !self.registered.insert(script) {
            return;
        }
        visit_branches(body, |position, kind| {
            if let Some((line, column, _)) = source.locate(position as u32 as usize) {
                self.entries
                    .entry((position, kind))
                    .or_insert(BranchCoverageEntry {
                        script,
                        line,
                        column,
                        kind,
                        taken: 0,
                        skipped: 0,
                    });
            }
        });
    }

    pub fn hit(&mut self, position: u64, kind: BranchKind, taken: bool) {
        if let Some(entry) = self.entries.get_mut(&(position, kind)) {
            let count = if taken {
                &mut entry.taken
            } else {
                &mut entry.skipped
            };
            *count = count.saturating_add(1);
        }
    }

    pub fn report(&self) -> Vec<BranchCoverageEntry> {
        self.entries.values().cloned().collect()
    }
}
