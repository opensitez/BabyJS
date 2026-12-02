//! Controls for tracing, coverage, profiling, and debugging.

use crate::runtime::{
    BranchCoverageEntry, CallGraphProfile, Context, DebugAction, DebugFrame, DebugOptions,
    Debugger, NonZeroUsize, ProfileEntry, Profiler, SamplingProfile, ScriptCoverage,
};

impl Context {
    /// Report each marked statement before it runs. The callback receives the
    /// traced script ID, one-based line and character column, and up to 80
    /// characters from the statement's source line.
    ///
    /// Enable tracing before evaluating the source you want to instrument.
    /// The context retains traced sources so later calls can locate statements
    /// inside functions defined by earlier evaluations.
    pub fn set_statement_trace(&mut self, trace: impl FnMut(u32, usize, usize, &str) + 'static) {
        self.trace = Some(Box::new(trace));
    }

    /// Disable trace output. Previously traced functions keep their locations
    /// if tracing is enabled again.
    pub fn clear_statement_trace(&mut self) {
        self.trace = None;
    }

    /// Start a new line-coverage session. Enable it before evaluating or
    /// running the source you want to measure. Later calls and Promise jobs
    /// update the counts for these registered scripts.
    pub fn start_line_coverage(&mut self) {
        self.coverage = Some(Box::default());
    }

    /// Snapshot marked source lines and their statement-entry counts.
    pub fn line_coverage(&self) -> Vec<ScriptCoverage> {
        self.coverage
            .as_ref()
            .map_or_else(Vec::new, |coverage| coverage.report())
    }

    /// Stop recording and return the final coverage snapshot.
    pub fn stop_line_coverage(&mut self) -> Vec<ScriptCoverage> {
        self.coverage
            .take()
            .map_or_else(Vec::new, |coverage| coverage.report())
    }

    /// Start recording branch outcomes in scripts compiled or run afterward.
    pub fn start_branch_coverage(&mut self) {
        self.branch_coverage = Some(Box::default());
    }

    /// Return branch counters in script and source order, including unvisited sites.
    pub fn branch_coverage(&self) -> Vec<BranchCoverageEntry> {
        self.branch_coverage
            .as_ref()
            .map_or_else(Vec::new, |coverage| coverage.report())
    }

    /// Stop recording and return the final branch counters.
    pub fn stop_branch_coverage(&mut self) -> Vec<BranchCoverageEntry> {
        let report = self.branch_coverage();
        self.branch_coverage = None;
        report
    }

    /// Start a new call profile. Run scripts after enabling profiling to
    /// associate function definitions with their names and source locations.
    pub fn start_call_profile(&mut self) {
        self.profile = Some(Box::default());
    }

    /// Read the current profile, in order of first execution.
    pub fn call_profile(&self) -> &[ProfileEntry] {
        self.profile
            .as_ref()
            .map_or(&[], |profile| profile.report())
    }

    /// Stop profiling and return the final timing and counts.
    pub fn stop_call_profile(&mut self) -> Vec<ProfileEntry> {
        self.profile
            .take()
            .map_or_else(Vec::new, |profile| profile.finish())
    }

    /// Start a new call profile with caller edges enabled.
    pub fn start_call_graph_profile(&mut self) {
        self.profile = Some(Box::new(Profiler::with_call_graph()));
    }

    /// Stop profiling and return the entries and recorded caller edges.
    pub fn stop_call_graph_profile(&mut self) -> CallGraphProfile {
        self.profile
            .take()
            .map_or_else(CallGraphProfile::default, |profile| profile.finish_graph())
    }

    /// Sample the current script and function stack every `interval` marked
    /// statement entries. Start before compiling or running the source.
    pub fn start_sampling_profile(&mut self, interval: NonZeroUsize) {
        self.profile = Some(Box::new(Profiler::with_sampling(interval)));
    }

    /// Stop statement sampling and return the observed stacks and counts.
    pub fn stop_sampling_profile(&mut self) -> Option<SamplingProfile> {
        if !self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.is_sampling())
        {
            return None;
        }
        self.profile.take()?.finish_sampling(&self.trace_sources)
    }

    /// Synchronously pause before each marked statement until the callback
    /// chooses how to resume. Install the debugger before evaluating the
    /// source to collect statement locations and step into its functions.
    pub fn set_debugger(&mut self, debugger: impl FnMut(DebugFrame<'_>) -> DebugAction + 'static) {
        self.debugger = Some(Box::new(Debugger::new(debugger)));
    }

    /// Configure the attached debugger before the next statement or call.
    pub fn debugger_options(&mut self) -> Option<&mut DebugOptions> {
        self.debugger.as_mut().map(|debugger| &mut debugger.options)
    }

    /// Detach the current debugger.
    pub fn clear_debugger(&mut self) {
        self.debugger = None;
    }
}
