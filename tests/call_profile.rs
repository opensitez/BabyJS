use std::process::Command;

use baby_js::{
    CallGraphProfile, Context, ProfileCaller, ProfileEdge, ProfileEntry, ProfileTarget, Script,
    Value,
};

fn function<'a>(profile: &'a [ProfileEntry], expected: &str) -> &'a ProfileEntry {
    profile
        .iter()
        .find(|entry| {
            matches!(&entry.target, ProfileTarget::Function { name: Some(name), .. } if &**name == expected)
        })
        .expect(expected)
}

#[test]
fn profiles_script_calls_and_exact_nested_self_time_accounting() {
    let mut context = Context::new();
    assert!(context.call_profile().is_empty());
    context.start_call_profile();
    let script = "function leaf(x) {\n  return x + 1;\n}\nfunction outer(x) {\n  return leaf(leaf(x));\n}\nouter(5);";
    assert!(matches!(context.eval(script), Ok(Value::Number(7.0))));
    let profile = context.stop_call_profile();
    assert!(context.call_profile().is_empty());
    assert!(matches!(profile[0].target, ProfileTarget::Script(0)));

    let outer = function(&profile, "outer");
    let leaf = function(&profile, "leaf");
    assert_eq!((outer.calls, outer.resumes, leaf.calls), (1, 0, 2));
    assert_eq!(outer.inclusive, outer.self_time + leaf.inclusive);
    assert_eq!(leaf.inclusive, leaf.self_time);
    assert_eq!(profile[0].inclusive, profile[0].self_time + outer.inclusive);
    assert!(matches!(
        &leaf.target,
        ProfileTarget::Function {
            script: Some(0),
            location: Some((2, 3)),
            ..
        }
    ));
}

#[test]
fn async_counts_each_resume_and_keeps_suspension_time_outside_the_frame() {
    let mut context = Context::new();
    context.start_call_profile();
    let value = context
        .eval("async function pending() {\n  await 1;\n  await 2;\n  return 3;\n}\npending();")
        .unwrap();
    let initial = function(context.call_profile(), "pending").inclusive;
    assert_eq!(function(context.call_profile(), "pending").resumes, 0);
    context.eval("let unrelated = 4 + 5;").unwrap();
    assert_eq!(
        function(context.call_profile(), "pending").inclusive,
        initial
    );
    assert_eq!(context.run_jobs(2).unwrap(), 2);

    let Value::Promise(value) = value else {
        panic!("expected Promise");
    };
    assert!(matches!(value.result(), Some(Ok(Value::Number(3.0)))));
    let profile = context.stop_call_profile();
    let pending = function(&profile, "pending");
    assert_eq!((pending.calls, pending.resumes), (1, 2));
    assert!(pending.inclusive >= initial);
    assert_eq!(pending.inclusive, pending.self_time);
}

#[test]
fn an_annotated_script_upgrades_function_metadata_after_a_host_call() {
    let mut context = Context::new();
    context.set_statement_trace(|_, _, _, _| {});
    let script = Script::parse("function fail() {\n  throw 'fail';\n}").unwrap();
    context.run(&script).unwrap();
    context.clear_statement_trace();
    context.start_call_profile();
    assert!(context.call_global("fail", Vec::new()).is_err());

    context.run(&script).unwrap();
    assert!(context.call_global("fail", Vec::new()).is_err());
    let profile = context.stop_call_profile();
    assert_eq!(profile.len(), 2);
    assert_eq!(function(&profile, "fail").calls, 2);
}

#[test]
fn cli_profiles_a_throwing_script_and_preserves_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "--profile",
            "-e",
            "function bad() {\n  throw 'no';\n}\nbad();",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("profile <inline>:2:3 bad calls=1 resumes=0"),
        "{stderr}"
    );
    assert!(
        stderr.contains("profile <inline> <script> calls=1 resumes=0"),
        "{stderr}"
    );
    assert!(stderr.contains("Uncaught no"), "{stderr}");
}

fn node(graph: &CallGraphProfile, name: &str) -> usize {
    graph.entries.iter()
        .position(|entry| matches!(&entry.target, ProfileTarget::Function { name: Some(function), .. } if &**function == name))
        .expect(name)
}

fn edge(graph: &CallGraphProfile, caller: ProfileCaller, callee: usize) -> &ProfileEdge {
    graph
        .edges
        .iter()
        .find(|edge| edge.caller == caller && edge.callee == callee)
        .expect("caller/callee edge")
}

#[test]
fn call_graph_aggregates_edges_without_merging_callers() {
    let mut context = Context::new();
    context.start_call_graph_profile();
    context
        .eval(
            "function leaf(x) { return x + 1; }
         function left(x) { return leaf(leaf(x)); }
         function right(x) { return leaf(x); }
         left(3); right(5);",
        )
        .unwrap();
    context
        .call_global("leaf", vec![Value::Number(8.0)])
        .unwrap();
    let graph = context.stop_call_graph_profile();
    let leaf = node(&graph, "leaf");
    let left = node(&graph, "left");
    let right = node(&graph, "right");

    assert_eq!(edge(&graph, ProfileCaller::External, 0).calls, 1);
    assert_eq!(edge(&graph, ProfileCaller::Entry(0), left).calls, 1);
    assert_eq!(edge(&graph, ProfileCaller::Entry(0), right).calls, 1);
    let from_left = edge(&graph, ProfileCaller::Entry(left), leaf);
    let from_right = edge(&graph, ProfileCaller::Entry(right), leaf);
    let from_host = edge(&graph, ProfileCaller::External, leaf);
    assert_eq!(
        (from_left.calls, from_right.calls, from_host.calls),
        (2, 1, 1)
    );
    let incoming = from_left.inclusive + from_right.inclusive + from_host.inclusive;
    assert_eq!(graph.entries[leaf].inclusive, incoming);
    assert_eq!(graph.entries[leaf].self_time, incoming);
}

#[test]
fn call_graph_preserves_recursive_edges_and_releases_the_stack_on_error() {
    let mut context = Context::new();
    context.start_call_graph_profile();
    assert!(
        context
            .eval(
                "function recurse(depth) {
           if (depth > 0) { return recurse(depth - 1); }
           throw 'stop';
         }
         recurse(2);",
            )
            .is_err()
    );
    assert!(
        context
            .call_global("recurse", vec![Value::Number(0.0)])
            .is_err()
    );
    let graph = context.stop_call_graph_profile();
    let recurse = node(&graph, "recurse");
    assert_eq!(
        edge(&graph, ProfileCaller::Entry(recurse), recurse).calls,
        2
    );
    assert_eq!(edge(&graph, ProfileCaller::External, recurse).calls, 1);
    assert_eq!(graph.entries[recurse].calls, 4);
}

#[test]
fn initial_async_calls_and_resumes_have_distinct_edges() {
    let mut context = Context::new();
    context.start_call_graph_profile();
    context
        .eval(
            "function next(x) { return x + 1; }
         async function waiting() {
           const first = await 1;
           return next(first);
         }
         waiting();",
        )
        .unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    let graph = context.stop_call_graph_profile();
    let waiting = node(&graph, "waiting");
    let next = node(&graph, "next");
    let initial = edge(&graph, ProfileCaller::Entry(0), waiting);
    let resumed = edge(&graph, ProfileCaller::AsyncResume, waiting);
    assert_eq!((initial.calls, initial.resumes), (1, 0));
    assert_eq!((resumed.calls, resumed.resumes), (0, 1));
    assert_eq!(edge(&graph, ProfileCaller::Entry(waiting), next).calls, 1);
    assert_eq!(
        graph.entries[waiting].self_time,
        initial.self_time + resumed.self_time
    );
}

#[test]
fn cli_call_graph_references_the_printed_profile_entry_ids() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "--profile-graph",
            "-e",
            "function twice(x) { return x * 2; } twice(7);",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"14\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("profile #0 <inline> <script>"), "{stderr}");
    assert!(stderr.contains("twice calls=1"), "{stderr}");
    assert!(
        stderr.contains("profile edge external -> #0 calls=1"),
        "{stderr}"
    );
    assert!(stderr.contains("profile edge #0 -> #1 calls=1"), "{stderr}");
}
