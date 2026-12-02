use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn atomic_updates_wrap_to_element_width_and_share_the_same_bytes() {
    check(
        r#"
        const buffer = new SharedArrayBuffer(16);
        const bytes = new Int8Array(buffer);
        const big = new BigUint64Array(buffer, 8);
        const data = new DataView(buffer);
        const stored = Atomics.store(bytes, 3, 255.5);
        const failed = Atomics.compareExchange(bytes, 3, 253, 7);
        const swapped = Atomics.compareExchange(bytes, 3, -1, 4);
        const old = Atomics.add(bytes, 3, 255);
        const bigStored = Atomics.store(big, 0, (1n << 64n) + 2n);
        const bigOld = Atomics.sub(big, 0, 3n);
        stored === 255 && failed === -1 && swapped === -1 && old === 4
            && Atomics.load(bytes, 3) === 3 && data.getInt8(3) === 3
            && bigStored === (1n << 64n) + 2n && bigOld === 2n
            && Atomics.load(big, 0) === (1n << 64n) - 1n
            && Atomics.isLockFree(4) && !Atomics.isLockFree(3)
        "#,
    );
}

#[test]
fn atomics_validates_immutable_buffers_before_coercion_and_rechecks_bounds_after() {
    check(
        r#"
        const buffer = new ArrayBuffer(8, { maxByteLength: 16 });
        const mutable = new Int32Array(buffer);
        const immutable = new Int32Array(buffer.sliceToImmutable());
        let events = "";
        let failures = 0;
        const poison = { valueOf() { events += "!"; return 0; } };
        try { Atomics.store(immutable, poison, poison); } catch (e) {
            if (e instanceof TypeError) failures++;
        }
        try { Atomics.compareExchange(immutable, poison, poison, poison); } catch (e) {
            if (e instanceof TypeError) failures++;
        }
        try {
            Atomics.compareExchange(
                mutable,
                { valueOf() { events += "i"; return 1; } },
                { valueOf() { events += "e"; buffer.resize(4); return 0; } },
                { valueOf() { events += "r"; return 7; } }
            );
        } catch (e) { if (e instanceof RangeError) failures++; }
        Atomics.notify(immutable, 0, { valueOf() { events += "n"; return 0; } }) === 0
            && Atomics.load(immutable, 1) === 0 && failures === 3 && events === "iern"
        "#,
    );
}

#[test]
fn pause_accepts_ignored_arguments_without_coercing_them() {
    check(
        r#"
        Atomics.pause.length === 0 && Atomics.pause() === undefined
            && Atomics.pause({ valueOf() { throw "unexpected coercion"; } }) === undefined
            && Atomics.pause(Symbol("unused")) === undefined
    "#,
    );
}
