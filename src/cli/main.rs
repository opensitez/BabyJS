use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Write},
    num::NonZeroUsize,
    path::Path,
    process::ExitCode,
};

use baby_js::{
    Context, DebugAction, DebugExpression, DebugFrame, DebugReason, DebugStackFrame, EvalError,
    ProfileCaller, ProfileEntry, ProfileTarget, Value,
    module::{ModuleContents, ModuleGraph, ModuleSource},
};

mod file_modules;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("babyjs: {message}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = concat!(
    "Usage: babyjs [options] <file.js|file.mjs|->\n",
    "       babyjs [options] -e <source>\n",
    "  --module           Run input as an ES module (automatic for .mjs files)\n",
    "  --trace            Print up to 1,000 executed statement locations to stderr\n",
    "  --debug            Step through a file or inline script using commands on stdin\n",
    "  --coverage         Report marked source lines and statement hits on stderr\n",
    "  --branch-coverage  Report conditional and short-circuit outcomes on stderr\n",
    "  --profile          Report script and function call timings on stderr\n",
    "  --profile-graph    Report call timings with caller edges on stderr\n",
    "  --heap-snapshot    Report the ordinary object and array cycle graph on stderr\n",
    "  --gc-timing        Collect unreachable cycles once and report elapsed time on stderr\n",
    "  --heap-allocations Count object and array allocations (requires heap-allocation-counts)\n",
    "  --sample N         Sample the active stack every N marked statements",
);
const TRACE_LIMIT: usize = 1_000;
const JOB_LIMIT: usize = 10_000;

fn run() -> Result<(), String> {
    let mut input = env::args_os().skip(1);
    let mut args = Vec::new();
    let (mut trace, mut debug, mut coverage, mut profile) = (false, false, false, false);
    let mut profile_graph = false;
    let mut branch_coverage = false;
    let mut heap_snapshot = false;
    let mut heap_allocations = false;
    let mut gc_timing = false;
    let mut sampling = None;
    let mut module = false;
    while let Some(arg) = input.next() {
        match arg.to_str() {
            Some("--module") => module = true,
            Some("--trace") => trace = true,
            Some("--debug") => debug = true,
            Some("--coverage") => coverage = true,
            Some("--branch-coverage") => branch_coverage = true,
            Some("--profile") => profile = true,
            Some("--profile-graph") => profile_graph = true,
            Some("--sample") => {
                sampling = Some(
                    input
                        .next()
                        .and_then(|interval| interval.to_str()?.parse::<NonZeroUsize>().ok())
                        .ok_or("--sample requires a positive statement interval")?,
                );
            }
            Some("--heap-snapshot") => heap_snapshot = true,
            Some("--heap-allocations") => heap_allocations = true,
            Some("--gc-timing") => gc_timing = true,
            _ => {
                let inline = arg == "-e" && args.is_empty();
                args.push(arg);
                if inline {
                    args.extend(input.next());
                }
            }
        }
    }
    if heap_allocations && !cfg!(feature = "heap-allocation-counts") {
        return Err("--heap-allocations requires the heap-allocation-counts Cargo feature".into());
    }
    let (source, name, path) = match args.as_slice() {
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        [flag, source] if flag == "-e" => (
            source.to_str().ok_or("source must be UTF-8")?.to_owned(),
            "<inline>".into(),
            None,
        ),
        [path] if path == "-" && debug => {
            return Err("--debug needs stdin for commands; use a file or -e".into());
        }
        [path] if path == "-" => {
            let mut source = String::new();
            io::stdin()
                .read_to_string(&mut source)
                .map_err(|error| error.to_string())?;
            (source, "<stdin>".into(), None)
        }
        [path] if path != "-e" => {
            let name = path.to_string_lossy();
            let source = fs::read_to_string(path).map_err(|error| format!("{name}: {error}"))?;
            let path = Path::new(path);
            module |= path.extension().is_some_and(|ext| ext == "mjs");
            let absolute = fs::canonicalize(path).map_err(|error| format!("{name}: {error}"))?;
            (source, name.into_owned(), Some(absolute))
        }
        _ => return Err(USAGE.into()),
    };
    if sampling.is_some() && (profile || profile_graph) {
        return Err(
            "--sample, --profile, and --profile-graph select separate profiling modes".into(),
        );
    }
    let mut context = Context::new();
    let referrer = match path {
        Some(path) => file_modules::file_url(&path)?,
        None => {
            let cwd = env::current_dir().map_err(|error| error.to_string())?;
            file_modules::file_url(&cwd.join(&name))?
        }
    };
    context.set_module_loader(file_modules::load);
    context.set_script_module_referrer(referrer.clone());
    context.set_module_meta_url(|id| Some(id.to_owned()));
    if coverage {
        context.start_line_coverage();
    }
    if branch_coverage {
        context.start_branch_coverage();
    }
    if let Some(interval) = sampling {
        context.start_sampling_profile(interval);
    } else if profile_graph {
        context.start_call_graph_profile();
    } else if profile {
        context.start_call_profile();
    }
    if trace {
        let name = name.clone();
        let mut statements = 0;
        context.set_statement_trace(move |_, line, column, snippet| {
            match statements {
                0..TRACE_LIMIT => {
                    eprintln!(
                        "trace {}:{line}:{column} {}",
                        name.escape_debug(),
                        snippet.escape_debug()
                    );
                }
                TRACE_LIMIT => eprintln!("trace: output truncated after {TRACE_LIMIT} statements"),
                _ => return,
            }
            statements += 1;
        });
    }
    if debug {
        let mut debugger = InteractiveDebugger {
            name: name.clone(),
            watches: BTreeMap::new(),
        };
        context.set_debugger(move |frame| debugger.pause(frame));
    }
    let execute = || -> Result<Value, String> {
        let (result, completion) = if module {
            let entry = ModuleSource {
                id: referrer,
                contents: ModuleContents::JavaScript(
                    source
                        .strip_prefix('\u{feff}')
                        .map(str::to_owned)
                        .unwrap_or(source),
                ),
            };
            let graph =
                ModuleGraph::link(entry, |id, request| file_modules::load(Some(id), request))
                    .map_err(|error| error.to_string())?;
            let evaluation = context
                .evaluate_module_async(&graph)
                .map_err(|error| error.to_string())?;
            (Value::Undefined, Some(evaluation.completion))
        } else {
            (
                context.eval(&source).map_err(|error| error.to_string())?,
                None,
            )
        };
        context
            .run_jobs(JOB_LIMIT)
            .map_err(|error| error.to_string())?;
        if context.pending_jobs() != 0 {
            return Err(format!("microtask limit of {JOB_LIMIT} exceeded"));
        }
        if let Some(promise) = completion {
            promise
                .result()
                .ok_or_else(|| {
                    format!("{name}: module evaluation is pending after all jobs completed")
                })?
                .map_err(|reason| format!("{name}: {}", EvalError::Exception(reason)))?;
        }
        Ok(result)
    };
    let run = if heap_allocations {
        #[cfg(feature = "heap-allocation-counts")]
        {
            let (result, counts) = baby_js::count_heap_allocations(execute);
            eprintln!(
                "allocations objects={} arrays={}",
                counts.objects, counts.arrays
            );
            result
        }
        #[cfg(not(feature = "heap-allocation-counts"))]
        unreachable!("feature availability was checked before execution")
    } else {
        execute()
    };
    if heap_snapshot {
        let snapshot = context.heap_snapshot();
        eprintln!(
            "heap nodes={} live_receivers={} tracked_receivers={}",
            snapshot.nodes.len(),
            snapshot.live_receivers,
            snapshot.tracked_receivers
        );
        for (index, node) in snapshot.nodes.iter().enumerate() {
            eprintln!(
                "heap {index} {:?} retained={} outside_references={} edges={:?}",
                node.kind, node.retained, node.external_references, node.outgoing
            );
        }
    }
    if gc_timing {
        let collection = context.collect_cycles_timed();
        eprintln!(
            "gc visited={} reclaimed={} elapsed_ms={:.3}",
            collection.stats.visited,
            collection.stats.reclaimed,
            collection.elapsed.as_secs_f64() * 1_000.0
        );
    }
    if coverage {
        for script in context.stop_line_coverage() {
            let covered = script.lines.iter().filter(|line| line.hits != 0).count();
            eprintln!(
                "coverage {}: {covered}/{} lines",
                name.escape_debug(),
                script.lines.len()
            );
            for line in script.lines {
                eprintln!(
                    "coverage {}:{} {}",
                    name.escape_debug(),
                    line.line,
                    line.hits
                );
            }
        }
    }
    if branch_coverage {
        for branch in context.stop_branch_coverage() {
            eprintln!(
                "branch {}:{}:{} {:?} taken={} skipped={}",
                name.escape_debug(),
                branch.line,
                branch.column,
                branch.kind,
                branch.taken,
                branch.skipped,
            );
        }
    }
    if let Some(report) = context.stop_sampling_profile() {
        let total = report
            .samples
            .iter()
            .map(|sample| sample.count)
            .sum::<u64>();
        eprintln!(
            "sampling every={} statements={} samples={total}",
            report.interval, report.observed_statements,
        );
        for (id, target) in report.targets.iter().enumerate() {
            eprintln!("sampling #{id} {}", profile_label(&name, target));
        }
        for sample in report.samples {
            let stack = sample
                .stack
                .iter()
                .map(|id| format!("#{id}"))
                .collect::<Vec<_>>()
                .join(",");
            eprintln!(
                "sample {}:{}:{} count={} stack={stack}",
                name.escape_debug(),
                sample.line,
                sample.column,
                sample.count,
            );
        }
    }
    if profile_graph {
        let graph = context.stop_call_graph_profile();
        for (index, entry) in graph.entries.iter().enumerate() {
            print_profile_entry(&name, Some(index), entry);
        }
        for edge in graph.edges {
            let caller = match edge.caller {
                ProfileCaller::Entry(index) => format!("#{index}"),
                ProfileCaller::External => "external".into(),
                ProfileCaller::AsyncResume => "async-resume".into(),
            };
            eprintln!(
                "profile edge {caller} -> #{} calls={} resumes={} inclusive_ms={:.3} self_ms={:.3}",
                edge.callee,
                edge.calls,
                edge.resumes,
                edge.inclusive.as_secs_f64() * 1_000.0,
                edge.self_time.as_secs_f64() * 1_000.0,
            );
        }
    } else if profile {
        let mut entries = context.stop_call_profile();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.self_time));
        for entry in &entries {
            print_profile_entry(&name, None, entry);
        }
    }
    let result = run?;
    if !matches!(result, Value::Undefined) {
        println!("{result}");
    }
    Ok(())
}

fn profile_label(name: &str, target: &ProfileTarget) -> String {
    match target {
        ProfileTarget::Script(_) => format!("{} <script>", name.escape_debug()),
        ProfileTarget::Function {
            name: function,
            script,
            location,
        } => {
            let function = function.as_deref().unwrap_or("<anonymous>").escape_debug();
            match (script, location) {
                (Some(_), Some((line, column))) => {
                    format!("{}:{line}:{column} {function}", name.escape_debug())
                }
                (Some(_), None) => format!("{} {function}", name.escape_debug()),
                _ => function.to_string(),
            }
        }
    }
}

fn print_profile_entry(name: &str, index: Option<usize>, entry: &ProfileEntry) {
    let label = profile_label(name, &entry.target);
    let entry_id = index.map_or_else(String::new, |index| format!("#{index} "));
    eprintln!(
        "profile {entry_id}{label} calls={} resumes={} inclusive_ms={:.3} self_ms={:.3}",
        entry.calls,
        entry.resumes,
        entry.inclusive.as_secs_f64() * 1_000.0,
        entry.self_time.as_secs_f64() * 1_000.0,
    );
}

struct InteractiveDebugger {
    name: String,
    watches: BTreeMap<String, DebugExpression>,
}

const COMMANDS: &str = "Commands: step (s), next (n), finish (f), continue (c), quit (q)
  backtrace (bt), async, frame <n>, up, down, scopes, vars [scope], print (p) <expression>
  break [line], delete <line>, exception [on|off], resume [on|off], watch [expression], unwatch <expression>";

impl InteractiveDebugger {
    fn pause(&mut self, frame: DebugFrame<'_>) -> DebugAction {
        let label = match &frame.reason {
            DebugReason::Step => "debug",
            DebugReason::Breakpoint => "breakpoint",
            DebugReason::Exception(_) => "exception",
            DebugReason::Resume => "resume",
        };
        eprintln!(
            "{label} {}:{}:{} {}",
            self.name.escape_debug(),
            frame.line,
            frame.column,
            frame.snippet.escape_debug()
        );
        if let DebugReason::Exception(reason) = frame.reason {
            print_binding("throw", Some(reason));
        }
        let mut selected = 0usize;
        for (query, expression) in &self.watches {
            print_expression(&frame.stack[selected], query, expression);
        }
        let mut input = String::new();
        loop {
            eprint!("(babyjs) ");
            let _ = io::stderr().flush();
            input.clear();
            match io::stdin().read_line(&mut input) {
                Ok(0) => return DebugAction::Continue,
                Ok(_) => {}
                Err(error) => {
                    eprintln!("debug: {error}");
                    return DebugAction::Quit;
                }
            }
            let current = &frame.stack[selected];
            let command_text = input.trim();
            if let Some((head, expression)) = command_text.split_once(char::is_whitespace)
                && self.expression_command(current, head, expression.trim())
            {
                continue;
            }
            let mut words = input.split_whitespace();
            let command = (words.next(), words.next(), words.next());
            match command {
                (None | Some("step" | "s"), None, None) => return DebugAction::Step,
                (Some("next" | "n"), None, None) => return DebugAction::Next,
                (Some("finish" | "f"), None, None) => return DebugAction::Finish,
                (Some("continue" | "c"), None, None) => return DebugAction::Run,
                (Some("quit" | "q"), None, None) => return DebugAction::Quit,
                (Some("backtrace" | "bt"), None, None) => {
                    for (index, call) in frame.stack.iter().enumerate() {
                        self.print_frame(index, call, index == selected);
                    }
                }
                (Some("async"), None, None) => {
                    if frame.async_stack.is_empty() {
                        eprintln!("no asynchronous scheduling sites");
                    }
                    for cause in frame.async_stack {
                        if let Some(at) = cause.location {
                            eprintln!(
                                "scheduled by {} {}:{}:{} {}",
                                cause.kind.label(),
                                self.name.escape_debug(),
                                at.line,
                                at.column,
                                at.snippet.escape_debug()
                            );
                        } else {
                            eprintln!(
                                "scheduled by {} (source location unavailable)",
                                cause.kind.label()
                            );
                        }
                    }
                }
                (Some("frame"), Some(index), None) => {
                    if let Ok(index) = index.parse::<usize>()
                        && index < frame.stack.len()
                    {
                        selected = index;
                        self.print_frame(selected, &frame.stack[selected], true);
                    } else {
                        eprintln!("frame {} is unavailable", index.escape_debug());
                    }
                }
                (Some("up" | "down"), None, None) => {
                    let next = if command.0 == Some("up") {
                        selected
                            .checked_add(1)
                            .filter(|index| *index < frame.stack.len())
                    } else {
                        selected.checked_sub(1)
                    };
                    if let Some(index) = next {
                        selected = index;
                        self.print_frame(selected, &frame.stack[selected], true);
                    } else {
                        eprintln!("no frame in that direction");
                    }
                }
                (Some("scopes"), None, None) => {
                    for (index, scope) in current.scopes.iter().enumerate() {
                        eprintln!("scope {index}, {} bindings", scope.len());
                    }
                }
                (Some("vars"), index, None) => {
                    let bindings = match index {
                        None => Some(&current.bindings),
                        Some(index) => index
                            .parse::<usize>()
                            .ok()
                            .and_then(|index| current.scopes.get(index)),
                    };
                    if let Some(bindings) = bindings {
                        for (name, value) in bindings {
                            print_binding(name, value.as_ref());
                        }
                    } else {
                        eprintln!("scope is unavailable");
                    }
                }
                (Some("break"), None, None) => {
                    for (script, line) in frame.options.breakpoints() {
                        eprintln!("breakpoint {script}:{line}");
                    }
                }
                (Some("break" | "delete"), Some(line), None) => {
                    let script = current
                        .location
                        .map_or(frame.script, |location| location.script);
                    if let Some((script, line)) = parse_breakpoint(script, line) {
                        if command.0 == Some("break") && frame.options.add_breakpoint(script, line)
                        {
                            eprintln!("breakpoint {script}:{line} added");
                        } else if command.0 == Some("delete")
                            && frame.options.remove_breakpoint(script, line)
                        {
                            eprintln!("breakpoint {script}:{line} removed");
                        } else {
                            eprintln!("breakpoint {script}:{line} unchanged");
                        }
                    } else {
                        eprintln!("breakpoint needs a positive line or script-ID:line");
                    }
                }
                (Some("resume"), enabled @ (None | Some("on" | "off")), None) => {
                    if let Some(enabled) = enabled {
                        frame.options.set_pause_on_resumes(enabled == "on");
                    }
                    let status = if frame.options.pause_on_resumes() {
                        "on"
                    } else {
                        "off"
                    };
                    eprintln!("resume pause {status}");
                }
                (Some("exception"), enabled @ (None | Some("on" | "off")), None) => {
                    if let Some(enabled) = enabled {
                        frame.options.set_pause_on_exceptions(enabled == "on");
                    }
                    let status = if frame.options.pause_on_exceptions() {
                        "on"
                    } else {
                        "off"
                    };
                    eprintln!("exception pause {status}");
                }
                (Some("watch"), None, None) => {
                    for (query, expression) in &self.watches {
                        print_expression(current, query, expression);
                    }
                }
                _ => eprintln!("{COMMANDS}"),
            }
        }
    }

    fn expression_command(
        &mut self,
        frame: &DebugStackFrame<'_>,
        head: &str,
        source: &str,
    ) -> bool {
        match head {
            "print" | "p" | "watch" => match DebugExpression::parse(source) {
                Ok(expression) => {
                    print_expression(frame, source, &expression);
                    if head == "watch" {
                        self.watches.insert(source.to_owned(), expression);
                    }
                }
                Err(error) => eprintln!("{}", error.escape_debug()),
            },
            "unwatch" => {
                self.watches.remove(source);
            }
            _ => return false,
        }
        true
    }

    fn print_frame(&self, index: usize, frame: &DebugStackFrame<'_>, selected: bool) {
        let marker = if selected { '*' } else { ' ' };
        if let Some(location) = frame.location {
            eprintln!(
                "{marker} #{index} {}:{}:{} {}",
                self.name.escape_debug(),
                location.line,
                location.column,
                location.snippet.escape_debug()
            );
        } else {
            eprintln!("{marker} #{index} <no source location>");
        }
    }
}

fn parse_breakpoint(current_script: u32, input: &str) -> Option<(u32, usize)> {
    let (script, line) = match input.split_once(':') {
        Some((script, line)) => (script.parse().ok()?, line),
        None => (current_script, input),
    };
    let line = line.parse().ok()?;
    (line > 0).then_some((script, line))
}

fn print_expression(frame: &DebugStackFrame<'_>, source: &str, expression: &DebugExpression) {
    match frame.evaluate(expression) {
        Ok(value) => print_binding(source, Some(&value)),
        Err(error) => eprintln!("{}", error.escape_debug()),
    }
}

fn print_binding(name: &str, value: Option<&Value>) {
    let name = name.escape_debug();
    match value {
        Some(Value::String(value)) => eprintln!("{name} = {value:?}"),
        Some(Value::Array(value)) => eprintln!("{name} = Array({})", value.len()),
        Some(value) => eprintln!("{name} = {}", value.to_string().escape_debug()),
        None => eprintln!("{name} = <uninitialized>"),
    }
}
