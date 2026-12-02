use std::{sync::mpsc, thread, time::Duration};

use baby_js::{Context, Value};

#[test]
fn same_agent_wait_async_resolves_in_notification_order() {
    let mut context = Context::new();
    let plan = context
        .eval_ecmascript(
            r#"
            const view = new Int32Array(new SharedArrayBuffer(8));
            const mismatch = Atomics.waitAsync(view, 0, 1, 0);
            const zero = Atomics.waitAsync(view, 0, 0, 0);
            const first = Atomics.waitAsync(view, 0, 0);
            const second = Atomics.waitAsync(view, 0, 0);
            let log = "";
            first.value.then(value => log += "first:" + value + ";");
            second.value.then(value => log += "second:" + value + ";");
            queueMicrotask(() => log += "before;");
            const wakeFirst = Atomics.notify(view, 0, 1);
            queueMicrotask(() => log += "between;");
            const wakeSecond = Atomics.notify(view, 0, 1);
            mismatch.async === false && mismatch.value === "not-equal"
                && zero.async === false && zero.value === "timed-out"
                && first.async === true && first.value instanceof Promise
                && second.async === true && wakeFirst === 1 && wakeSecond === 1
            "#,
        )
        .unwrap();
    assert!(matches!(plan, Value::Bool(true)));
    assert_eq!(context.run_jobs(8).unwrap(), 4);
    let log = context.eval_ecmascript("log").unwrap();
    assert!(matches!(log, Value::String(text) if &*text == "before;first:ok;between;second:ok;"));
}

#[test]
fn host_waiter_drives_timeouts_and_cross_thread_notifications() {
    let mut context = Context::new();
    let buffer = context
        .eval_ecmascript(
            r#"
            const buffer = new SharedArrayBuffer(8);
            const view = new Int32Array(buffer);
            let timed;
            Atomics.waitAsync(view, 1, 0, 5).value.then(result => timed = result);
            buffer
            "#,
        )
        .unwrap();
    let handle = context.export_shared_array_buffer(&buffer).unwrap();
    assert!(context.wait_for_job(Duration::from_secs(2)));
    assert_eq!(context.run_jobs(8).unwrap(), 2);
    let timed = context.eval_ecmascript("timed").unwrap();
    assert!(matches!(timed, Value::String(value) if &*value == "timed-out"));

    let (started, next) = mpsc::channel();
    let child = thread::spawn(move || {
        let mut context = Context::new();
        context.set_global("buffer", context.import_shared_array_buffer(handle));
        context
            .eval_ecmascript(
                r#"
                const view = new Int32Array(buffer);
                let awoken;
                Atomics.waitAsync(view, 0, 0).value.then(result => awoken = result);
                "#,
            )
            .unwrap();
        started.send(()).unwrap();
        assert!(context.wait_for_job(Duration::from_secs(4)));
        assert_eq!(context.run_jobs(8).unwrap(), 2);
        let awoken = context.eval_ecmascript("awoken").unwrap();
        assert!(matches!(awoken, Value::String(value) if &*value == "ok"));
        // Leaving a context releases queued waits and their promises.
        context
            .eval_ecmascript("Atomics.waitAsync(view, 1, 0);")
            .unwrap();
    });
    next.recv_timeout(Duration::from_secs(4)).unwrap();
    let result = context.eval_ecmascript("Atomics.notify(view, 0)").unwrap();
    assert!(matches!(result, Value::Number(1.0)));
    child.join().unwrap();
    let result = context.eval_ecmascript("Atomics.notify(view, 1)").unwrap();
    assert!(matches!(result, Value::Number(0.0)));
}
