use std::process::Command;

use baby_js::{BranchCoverageEntry, BranchKind, Context, Script, Value};

fn counts(report: &[BranchCoverageEntry], kind: BranchKind) -> (u64, u64) {
    let branch = report.iter().find(|branch| branch.kind == kind).unwrap();
    (branch.taken, branch.skipped)
}

#[test]
fn branches_record_the_selected_decision_without_reevaluating_operands() {
    let mut context = Context::new();
    context.start_branch_coverage();
    let result = context.eval(
        "let hits = 0;
         function read(value) { hits++; return value; }
         function choose(value) {
           if (read(value)) { hits += 10; }
           read(value) ? (hits += 10) : (hits += 20);
           read(value) && (hits += 10);
           read(value) || (hits += 20);
           read(value) ?? (hits += 30);
         }
         choose(true);
         choose(false);
         choose(null);
         hits;",
    );
    assert!(matches!(result, Ok(Value::Number(155.0))));
    let report = context.stop_branch_coverage();
    assert_eq!(counts(&report, BranchKind::If), (1, 2));
    assert_eq!(counts(&report, BranchKind::Conditional), (1, 2));
    assert_eq!(counts(&report, BranchKind::And), (1, 2));
    assert_eq!(counts(&report, BranchKind::Or), (2, 1));
    assert_eq!(counts(&report, BranchKind::Nullish), (1, 2));
    assert_eq!(
        report.iter().map(|branch| branch.line).collect::<Vec<_>>(),
        [4, 5, 6, 7, 8]
    );
}

#[test]
fn records_loop_exits_unvisited_sites_and_compiled_script_reuse() {
    let mut context = Context::new();
    let script = Script::parse(
        "function execute() {
           let i = 0;
           while (i < 2) { i++; }
           do { i--; } while (i > 0);
           for (i = 0; i < 3; i++) { i; }
         }
         function unused(x) { return x ? 1 : 0; }
         execute();",
    )
    .unwrap();
    context.start_branch_coverage();
    context.run(&script).unwrap();
    context.run(&script).unwrap();
    let report = context.stop_branch_coverage();
    assert_eq!(counts(&report, BranchKind::While), (4, 2));
    assert_eq!(counts(&report, BranchKind::DoWhile), (2, 2));
    assert_eq!(counts(&report, BranchKind::For), (6, 2));
    assert_eq!(counts(&report, BranchKind::Conditional), (0, 0));
    assert!(report.iter().all(|branch| branch.script == 0));
    context.start_branch_coverage();
    context.run(&script).unwrap();
    let report = context.stop_branch_coverage();
    assert_eq!(counts(&report, BranchKind::While), (2, 1));
    assert!(report.iter().all(|branch| branch.script == 0));
}

#[test]
fn awaited_conditions_are_counted_when_resumed_and_rejections_have_no_outcome() {
    let mut context = Context::new();
    context.start_branch_coverage();
    let result = context
        .eval(
            "async function fail() {
           if (await Promise.reject('no')) { throw 'unexpected'; }
         }
         async function execute() {
           let i = 0;
           if (await false) { throw 'unexpected'; }
           while (await (i < 2)) { i++; }
           return i;
         }
         fail(); execute();",
        )
        .unwrap();
    assert!(
        context
            .branch_coverage()
            .iter()
            .all(|branch| branch.taken == 0 && branch.skipped == 0)
    );
    assert_eq!(context.run_jobs(10).unwrap(), 5);
    let Value::Promise(result) = result else {
        panic!("expected Promise")
    };
    assert!(matches!(result.result(), Some(Ok(Value::Number(2.0)))));
    let report = context.stop_branch_coverage();
    let outcomes: Vec<_> = report
        .iter()
        .map(|branch| (branch.line, branch.taken, branch.skipped))
        .collect();
    assert_eq!(outcomes, [(2, 0, 0), (6, 0, 1), (7, 2, 1)]);
}

#[test]
fn cli_reports_partial_coverage_while_preserving_the_script_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "--branch-coverage",
            "-e",
            "function fail() { throw 'stop'; }\ntrue && fail();\nfalse || 3;",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("branch <inline>:2:6 And taken=1 skipped=0"),
        "{stderr}"
    );
    assert!(
        stderr.contains("branch <inline>:3:7 Or taken=0 skipped=0"),
        "{stderr}"
    );
    assert!(stderr.contains("Uncaught stop"), "{stderr}");
}

#[test]
fn source_positions_include_accessor_bodies_and_template_interpolations() {
    let mut context = Context::new();
    context.start_branch_coverage();
    let result = context
        .eval(
            "const model = { get value() { return false ? 1 : 2; } };
         const message = `answer: ${model.value && 7}`;
         message;",
        )
        .unwrap();
    assert!(matches!(result, Value::String(s) if &*s == "answer: 7"));
    let report = context.stop_branch_coverage();
    assert_eq!(counts(&report, BranchKind::Conditional), (0, 1));
    assert_eq!(counts(&report, BranchKind::And), (1, 0));
    assert_eq!(
        report.iter().map(|entry| entry.line).collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn awaited_for_and_do_while_count_tests_rather_than_body_entries() {
    let mut context = Context::new();
    context.start_branch_coverage();
    let result = context
        .eval(
            "async function execute() {
           let i = 0;
           let j = 0;
           for (; await (i < 2); i++) { i; }
           do { j++; } while (await (j < 2));
           return i + j;
         }
         execute();",
        )
        .unwrap();
    assert_eq!(context.run_jobs(10).unwrap(), 5);
    let Value::Promise(result) = result else {
        panic!("expected Promise")
    };
    assert!(matches!(result.result(), Some(Ok(Value::Number(4.0)))));
    let report = context.stop_branch_coverage();
    assert_eq!(counts(&report, BranchKind::For), (2, 1));
    assert_eq!(counts(&report, BranchKind::DoWhile), (1, 1));
}
