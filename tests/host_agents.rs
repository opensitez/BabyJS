use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use baby_js::{Context, Value};

#[test]
fn host_threads_notify_aliases_by_backing_byte_offset() {
    let mut main = Context::new();
    let buffer = main
        .eval_ecmascript(
            r#"
            const buffer = new SharedArrayBuffer(12, {maxByteLength: 32});
            const view = new Int32Array(buffer);
            Atomics.store(view, 1, 41);
            buffer
            "#,
        )
        .unwrap();
    let handle = main.export_shared_array_buffer(&buffer).unwrap();
    let (started, wake_main) = mpsc::channel();
    let child = thread::spawn(move || {
        let mut context = Context::new();
        context.set_agent_can_suspend(true);
        context.set_global("buffer", context.import_shared_array_buffer(handle));
        context
            .eval_ecmascript("const view = new Int32Array(buffer, 4);")
            .unwrap();
        started.send(()).unwrap();
        let result = context
            .eval_ecmascript(
                r#"
                const result = Atomics.wait(view, 0, 41, 4000);
                result === "ok" && Atomics.add(view, 0, 2) === 41 && view.length === 3
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)), "{result:?}");
    });
    wake_main.recv_timeout(Duration::from_secs(4)).unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut notified = false;
    while Instant::now() < deadline {
        let result = main
            .eval_ecmascript(
                r#"
                if (Atomics.notify(view, 0) !== 0) throw Error("wrong offset notified a waiter");
                if (buffer.byteLength === 12) buffer.grow(16);
                Atomics.notify(view, 1, 1)
                "#,
            )
            .unwrap();
        if matches!(result, Value::Number(1.0)) {
            notified = true;
            break;
        }
        thread::yield_now();
    }
    child.join().unwrap();
    assert!(notified);
    assert!(matches!(
        main.eval_ecmascript("view[1]"),
        Ok(Value::Number(43.0))
    ));
}

#[test]
fn block_permission_and_timeout_keep_the_wait_queue_consistent() {
    let mut context = Context::new();
    let result = context
        .eval_ecmascript(
            r#"
            const view = new Int32Array(new SharedArrayBuffer(8));
            let log = "";
            let denied = false;
            try {
                Atomics.wait(view, 0,
                    { valueOf() { log += "v"; return 1; } },
                    { valueOf() { log += "t"; return 0; } });
            } catch (e) { denied = e instanceof TypeError; }
            denied && log === "vt"
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
    context.set_agent_can_suspend(true);
    let result = context
        .eval_ecmascript(
            r#"
            Atomics.wait(view, 0, 1, 10000) === "not-equal"
                && Atomics.wait(view, 1, 0, 0) === "timed-out"
                && Atomics.wait(view, 0, 0, 2) === "timed-out"
                && Atomics.notify(view, 0) === 0 && Atomics.notify(view, 1) === 0
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
}

#[test]
fn two_imports_use_the_same_backing_even_with_separate_wrappers() {
    let mut context = Context::new();
    let buffer = context
        .eval_ecmascript("const source = new SharedArrayBuffer(4); source")
        .unwrap();
    let handle = context.export_shared_array_buffer(&buffer).unwrap();
    context.set_global("alias", context.import_shared_array_buffer(handle));
    let result = context
        .eval_ecmascript(
            r#"
            const view = new Uint8Array(source);
            const other = new Uint8Array(alias);
            view.set([1, 2, 3, 4]);
            other.set(view.subarray(0, 3), 1);
            source.constructor = { [Symbol.species]: function() { return alias; } };
            let rejected = false;
            try { source.slice(); } catch (e) { rejected = e instanceof TypeError; }
            source !== alias && rejected && other.join() === "1,1,2,3"
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
}
