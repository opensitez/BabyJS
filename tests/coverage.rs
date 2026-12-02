use std::process::Command;

use baby_js::{Context, LineCoverage, Script, ScriptCoverage, Value};

#[test]
fn reused_scripts_count_calls_and_register_unreached_lines() {
    let mut context = Context::new();
    let source = Script::parse(
        "function choose(flag) {\n  if (flag) {\n    return 3;\n  }\n  return 4;\n}\nchoose(true);",
    )
    .unwrap();
    context.set_statement_trace(|_, _, _, _| {});
    context.run(&source).unwrap();
    context.clear_statement_trace();

    context.start_line_coverage();
    context.run(&source).unwrap();
    context.run(&source).unwrap();
    assert_eq!(
        context.line_coverage(),
        [ScriptCoverage {
            script: 0,
            lines: vec![
                LineCoverage { line: 2, hits: 2 },
                LineCoverage { line: 3, hits: 2 },
                LineCoverage { line: 5, hits: 0 },
                LineCoverage { line: 7, hits: 2 },
            ],
        }]
    );
    context
        .call_global("choose", vec![Value::Bool(false)])
        .unwrap();
    let report = context.stop_line_coverage();
    assert_eq!(report[0].lines[2], LineCoverage { line: 5, hits: 1 });
    assert!(context.line_coverage().is_empty());
}

#[test]
fn deferred_statements_are_counted_when_the_host_pumps_jobs() {
    let mut context = Context::new();
    context.start_line_coverage();
    context
        .eval(
            "async function first() {\n  await 1;\n  return 2;\n}\nconst unused = [() => {\n  return 3;\n}];\nfirst();",
        )
        .unwrap();
    assert_eq!(
        context.line_coverage()[0].lines,
        [
            LineCoverage { line: 2, hits: 1 },
            LineCoverage { line: 3, hits: 0 },
            LineCoverage { line: 5, hits: 1 },
            LineCoverage { line: 6, hits: 0 },
            LineCoverage { line: 8, hits: 1 },
        ]
    );
    context.run_jobs(5).unwrap();
    assert_eq!(
        context.stop_line_coverage()[0].lines[1],
        LineCoverage { line: 3, hits: 1 }
    );
}

#[test]
fn cli_reports_partial_coverage_after_execution_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "--coverage",
            "-e",
            "let count = 0;\nthrow 'stop';\ncount++;",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("coverage <inline>: 2/3 lines\n"),
        "{stderr}"
    );
    assert!(stderr.contains("coverage <inline>:3 0\n"), "{stderr}");
    assert!(stderr.contains("Uncaught stop"), "{stderr}");
}

#[test]
fn debugger_quit_keeps_the_paused_line_uncovered() {
    use std::{io::Write, process::Stdio};

    let mut child = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args(["--debug", "--coverage", "-e", "let count = 0;\ncount++;"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"quit\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("coverage <inline>: 0/2 lines\n"),
        "{stderr}"
    );
    assert!(stderr.contains("execution stopped by debugger"), "{stderr}");
}
