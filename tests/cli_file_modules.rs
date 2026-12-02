use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{self, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Project(PathBuf);

impl Project {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "babyjs-cli-modules-{}-{tick}-{index}",
            process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, relative: &str, source: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }

    fn babyjs(&self, args: &[&str], input: Option<&str>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_babyjs"))
            .current_dir(&self.0)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(input) = input {
            stdin.write_all(input.as_bytes()).unwrap();
        }
        drop(stdin);
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("babyjs {args:?} did not exit");
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_success(output: Output, stdout: &[u8]) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, stdout);
}

fn assert_failure(output: Output, diagnostic: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(diagnostic),
        "expected {diagnostic:?} in {stderr:?}"
    );
}

#[test]
fn mjs_resolves_nested_modules_and_shares_imports_and_live_bindings() {
    let project = Project::new();
    project.write(
        "nested/leaf.mjs",
        r#"
        globalThis.leafRuns = (globalThis.leafRuns ?? 0) + 1;
        export let count = await Promise.resolve(20);
        export function bump() { count++; }
        "#,
    );
    project.write(
        "nested/relay.js",
        r#"
        export { count, bump } from "./leaf.mjs";
        export function load() { return import("./leaf.mjs"); }
        "#,
    );
    project.write(
        "entry.mjs",
        r#"
        import * as relay from "./nested/relay.js";
        import * as leaf from "./nested/../nested/leaf.mjs";
        const imported = await relay.load();
        if (this !== undefined || imported !== leaf || globalThis.leafRuns !== 1 ||
            relay.count !== 20) throw new Error("module did not finish linking and awaiting");
        relay.bump();
        if (leaf.count !== 21 || imported.count !== 21 || relay.count !== 21) {
            throw new Error("imported bindings did not stay live");
        }
        123;
        "#,
    );
    assert_success(project.babyjs(&["entry.mjs"], None), b"");
}

#[test]
fn module_flag_accepts_js_files_inline_source_and_stdin() {
    let project = Project::new();
    project.write("value.mjs", "export const value = 42;");
    let source = r#"
        import { value } from "./value.mjs";
        if (await Promise.resolve(value) !== 42) throw new Error("value mismatch");
    "#;
    project.write("entry.js", source);
    assert_success(project.babyjs(&["--module", "entry.js"], None), b"");
    assert_success(project.babyjs(&["--module", "-e", source], None), b"");
    assert_success(project.babyjs(&["--module", "-"], Some(source)), b"");
}

#[test]
fn module_urls_escape_paths_and_keep_query_and_fragment_identity() {
    let project = Project::new();
    project.write("nested/a space.mjs", "export const url = import.meta.url;");
    project.write(
        "entry.mjs",
        r#"
        import * as first from "./nested/a%20space.mjs?one#alpha";
        import * as second from "./nested/a%20space.mjs?two#alpha";
        import * as third from "./nested/a%20space.mjs?one#beta";
        const again = await import("./nested/a%20space.mjs?one#alpha");
        if (first !== again || first === second || first === third || second === third) {
            throw new Error("incorrect module identity");
        }
        if (!import.meta.url.startsWith("file://") || !import.meta.url.endsWith("/entry.mjs") ||
            !first.url.startsWith("file://") ||
            !first.url.endsWith("/nested/a%20space.mjs?one#alpha") ||
            !second.url.endsWith("/nested/a%20space.mjs?two#alpha") ||
            !third.url.endsWith("/nested/a%20space.mjs?one#beta")) {
            throw new Error("incorrect per-module URL");
        }
        "#,
    );
    assert_success(project.babyjs(&["entry.mjs"], None), b"");
}

#[test]
fn json_import_attributes_work_for_static_and_dynamic_imports() {
    let project = Project::new();
    project.write("data.json", r#"{"items":[7,35]}"#);
    project.write(
        "entry.mjs",
        r#"
        import data from "./data.json" with { type: "json" };
        const imported = await import("./data.json", { with: { type: "json" } });
        if (imported.default !== data || data.items[0] + data.items[1] !== 42) {
            throw new Error("incorrect JSON module");
        }
        "#,
    );
    assert_success(project.babyjs(&["entry.mjs"], None), b"");
}

#[test]
fn missing_rejected_and_stalled_modules_fail_the_command() {
    let project = Project::new();
    project.write("missing.mjs", "import './not-present.mjs';");
    project.write("rejected.mjs", "import './nested/rejection.mjs';");
    project.write(
        "nested/rejection.mjs",
        "await Promise.reject('leaf module rejected');",
    );
    project.write("stalled.mjs", "await new Promise(() => {});");
    assert_failure(project.babyjs(&["missing.mjs"], None), "not-present.mjs");
    assert_failure(
        project.babyjs(&["rejected.mjs"], None),
        "leaf module rejected",
    );
    assert_failure(project.babyjs(&["stalled.mjs"], None), "pending");
}

#[test]
fn classic_files_print_expression_values_and_resolve_dynamic_imports_from_the_file() {
    let project = Project::new();
    project.write("calc.js", "6 * 7;");
    project.write(
        "nested/value.mjs",
        "export const value = await Promise.resolve(42);",
    );
    project.write(
        "nested/classic.js",
        r#"
        const output = [];
        import("./value.mjs").then(
            module => output.push(module.value),
            error => output.push(String(error))
        );
        output;
        "#,
    );
    assert_success(project.babyjs(&["calc.js"], None), b"42\n");
    assert_success(project.babyjs(&["nested/classic.js"], None), b"42\n");
}
