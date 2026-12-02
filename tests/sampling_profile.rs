use std::{num::NonZeroUsize, process::Command};

use baby_js::{Context, ProfileTarget, SamplingProfile, Script, Value};

fn interval(count: usize) -> NonZeroUsize {
    NonZeroUsize::new(count).unwrap()
}

fn target(profile: &SamplingProfile, expected: &str) -> usize {
    profile.targets.iter()
        .position(|target| matches!(target, ProfileTarget::Function { name: Some(name), .. } if &**name == expected))
        .expect(expected)
}

#[test]
fn repeated_locations_are_grouped_by_their_active_stack() {
    let mut context = Context::new();
    context.start_sampling_profile(interval(1));
    assert!(matches!(context.eval("function leaf(x) {\n  return x + 1;\n}\nfunction outer(x) {\n  return leaf(leaf(x));\n}\nouter(2);"), Ok(Value::Number(4.0))));
    assert!(context.call_profile().is_empty());
    let profile = context.stop_sampling_profile().unwrap();
    assert_eq!(profile.observed_statements, 4);
    assert!(matches!(profile.targets[0], ProfileTarget::Script(0)));
    let expected = [0, target(&profile, "outer"), target(&profile, "leaf")];
    let leaf = profile
        .samples
        .iter()
        .find(|sample| sample.line == 2)
        .unwrap();
    assert_eq!(leaf.stack, expected);
    assert_eq!(leaf.count, 2);
}

#[test]
fn empty_loop_bodies_provide_sampling_safepoints() {
    let mut context = Context::new();
    context.start_sampling_profile(interval(1));
    assert!(matches!(
        context.eval("var cursor = 0;\nwhile (cursor++ < 4) {}\ncursor;"),
        Ok(Value::Number(5.0))
    ));
    let profile = context.stop_sampling_profile().unwrap();
    assert_eq!(profile.observed_statements, 7);
    let loop_entries = profile
        .samples
        .iter()
        .filter(|sample| sample.line == 2)
        .map(|sample| sample.count)
        .sum::<u64>();
    assert_eq!(loop_entries, 5);
}

#[test]
fn interval_and_compiled_source_identity_persist_between_host_runs() {
    let mut context = Context::new();
    let script = Script::parse("1;\n2;\n3;").unwrap();
    context.start_sampling_profile(interval(4));
    context.run(&script).unwrap();
    context.run(&script).unwrap();
    let profile = context.stop_sampling_profile().unwrap();
    assert_eq!(profile.observed_statements, 6);
    assert_eq!(profile.samples.len(), 1);
    assert_eq!(
        (
            profile.samples[0].script,
            profile.samples[0].line,
            profile.samples[0].count
        ),
        (0, 1, 1)
    );
}

#[test]
fn resumed_jobs_sample_the_active_async_function_and_its_callee() {
    let mut context = Context::new();
    context.start_sampling_profile(interval(1));
    context.eval(
        "function leaf(x) {\n  return x + 1;\n}\nasync function task() {\n  await 0;\n  return leaf(2);\n}\ntask();",
    ).unwrap();
    assert_eq!(context.run_jobs(1).unwrap(), 1);
    let profile = context.stop_sampling_profile().unwrap();
    let sample = profile
        .samples
        .iter()
        .find(|sample| sample.line == 2)
        .unwrap();
    assert_eq!(
        sample.stack,
        [target(&profile, "task"), target(&profile, "leaf")]
    );
    assert_eq!(sample.count, 1);
}

#[test]
fn cli_sampling_reports_statement_counts_without_using_stdout() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args(["--sample", "2", "-e", "1;\n2;\n3;"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"3\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("sampling every=2 statements=3 samples=1"),
        "{stderr}"
    );
    assert!(
        stderr.contains("sample <inline>:2:1 count=1 stack=#0"),
        "{stderr}"
    );
}

#[test]
fn sampling_and_branch_outcomes_share_an_instrumented_script() {
    use baby_js::BranchKind;

    let script = Script::parse("let n = 0;\nwhile (n++ < 3) {}\nn;").unwrap();
    let mut context = Context::new();
    context.start_branch_coverage();
    context.start_sampling_profile(interval(1));
    assert!(matches!(context.run(&script), Ok(Value::Number(4.0))));
    let report = context.stop_sampling_profile().unwrap();
    let branches = context.stop_branch_coverage();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].kind, BranchKind::While);
    assert_eq!((branches[0].taken, branches[0].skipped), (3, 1));
    assert_eq!(report.observed_statements, 6);
}
