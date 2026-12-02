use baby_js::{SourceKind, compile};

#[test]
fn unlabelled_continue_and_break_have_distinct_targets() {
    for source in [
        "while (true) { continue; }",
        "do { break; } while (true);",
        "for (;;) continue;",
        "for (const key in iterable) break;",
        "switch (1) { case 1: break; }",
        "for (const item of iterable) { switch (item) { case 1: continue; } }",
        "async function f() { for await (const item of iterable) break; }",
        "class C { static { while (true) break; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn unlabelled_control_cannot_cross_an_execution_boundary() {
    for source in [
        "break;",
        "continue;",
        "switch (1) { default: continue; }",
        "while (true) { function f() { break; } }",
        "for (;;) { async function f() { continue; } }",
        "while (true) { const f = () => { break; }; }",
        "switch (0) { case 0: class C { static { break; } } }",
        "while (true) { class C { static { continue; } } }",
        "while (true) { const o = { f() { continue; } }; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn labels_target_only_the_intended_loop_or_statement() {
    use baby_js::{Context, Value};

    let result = Context::new()
        .eval(
            r#"
            let order = "";
            outer: alias: for (let i = 0; i < 3; i++) {
                block: {
                    switch (i) {
                        case 0:
                            order += "b";
                            break block;
                        default:
                            for (const j of [1, 2]) {
                                try {
                                    order += i;
                                    if (i === 1) continue alias;
                                    break outer;
                                } finally {
                                    order += "f";
                                }
                            }
                    }
                    order += "unexpected";
                }
                order += ".";
            }
            order
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::String(text) if &*text == "b.1f2f"));
}

#[test]
fn async_labeled_continue_unwinds_inner_iterations_and_runs_finally() {
    use baby_js::{Context, Value};

    let mut context = Context::new();
    let result = context
        .eval(
            r#"
            async function run() {
                let order = "";
                outer: for (const i of [1, 2]) {
                    try {
                        for await (const entry of [Promise.resolve(i), 3]) {
                            const value = await entry;
                            order += value;
                            continue outer;
                        }
                    } finally {
                        order += "f";
                    }
                }
                done: {
                    while (true) {
                        await 0;
                        break done;
                    }
                }
                return order;
            }
            run()
            "#,
        )
        .unwrap();
    let Value::Promise(promise) = result else {
        panic!("expected Promise");
    };
    context.run_jobs(60).unwrap();
    assert!(matches!(promise.result(), Some(Ok(Value::String(text))) if &*text == "1f2f"));
}

#[test]
fn labels_are_unique_in_active_scopes_and_continue_requires_iteration() {
    for source in [
        "outer: while (true) { break outer; }",
        "outer: alias: while (true) { continue outer; }",
        "label: {}; label: {}",
        "label: let\n{}",
        "label: let\nname = 1;",
        "'use strict'; eval: { break eval; }",
        "label: while (true) { break\nlabel; }",
        "outer: { function f() { outer: while (true) break outer; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "missing: { break other; }",
        "label: let value = 1;",
        "label: let\n[value] = [1];",
        "'use strict'; label: let\n{}",
        "outer: { while (true) continue outer; }",
        "outer: while (true) { outer: {} }",
        "outer: outer: while (true) {}",
        "outer: while (true) { function f() { break outer; } }",
        "outer: while (true) { const f = () => { continue outer; }; }",
        "outer: { class C { static { break outer; } } }",
        "async function f() { await: {} }",
        "'use strict'; public: {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
