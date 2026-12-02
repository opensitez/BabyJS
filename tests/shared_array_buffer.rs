use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn growable_buffer_shares_bytes_and_updates_length_tracking_views() {
    check(
        r#"
        const bytes = new SharedArrayBuffer(4, { maxByteLength: 10 });
        const tracked = new Uint8Array(bytes);
        const fixed = new Uint8Array(bytes, 1, 2);
        const view = new DataView(bytes, 1);
        fixed[0] = 42;
        view.setUint8(1, 7);
        bytes.grow(8);
        const sub = tracked.subarray(2);
        bytes.grow(10);
        bytes.grow(10);
        sub[1] = 13;
        bytes.byteLength === 10 && bytes.maxByteLength === 10 && bytes.growable
            && tracked.length === 10 && fixed.length === 2 && view.byteLength === 9
            && sub.length === 8 && sub.buffer === bytes
            && view.getUint8(0) === 42 && tracked[2] === 7 && tracked[3] === 13
            && tracked[9] === 0 && ArrayBuffer.isView(tracked) && ArrayBuffer.isView(view)
            && Reflect.preventExtensions(fixed) && !Reflect.preventExtensions(tracked)
        "#,
    );
}

#[test]
fn shared_buffers_keep_distinct_brands_and_reject_detachment() {
    let mut context = Context::new();
    context.define_host_global("detachBuffer", context.host_detach_array_buffer_function());
    let result = context.eval_ecmascript(
        r#"
        const shared = new SharedArrayBuffer(2, { maxByteLength: 4 });
        const ordinary = new ArrayBuffer(2, { maxByteLength: 4 });
        let coerced = 0;
        const index = { valueOf() { coerced++; return 0; } };
        const immutable = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "immutable").get;
        let failures = 0;
        const attempts = [
          () => ArrayBuffer.prototype.transferToImmutable.call(shared, index),
          () => ArrayBuffer.prototype.sliceToImmutable.call(shared, index),
          () => immutable.call(shared),
          () => SharedArrayBuffer.prototype.grow.call(ordinary, index),
          () => detachBuffer(shared),
          () => new SharedArrayBuffer(2).grow(index)
        ];
        for (const attempt of attempts) {
            try { attempt(); } catch (e) { if (e instanceof TypeError) failures++; }
        }
        let invalid = 0;
        for (const sizes of [1, 5]) {
            try { shared.grow(sizes); } catch (e) { if (e instanceof RangeError) invalid++; }
        }
        failures === attempts.length && invalid === 2 && coerced === 0
            && shared.byteLength === 2 && !(shared instanceof ArrayBuffer)
            && shared instanceof SharedArrayBuffer
            && Object.prototype.toString.call(shared) === "[object SharedArrayBuffer]"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn shared_slice_copies_current_bytes_into_species_backing() {
    check(
        r#"
        class Child extends SharedArrayBuffer {}
        const source = new Child(3, { maxByteLength: 8 });
        const view = new Uint8Array(source);
        view.set([1, 2, 3]);
        const result = source.slice({
            valueOf() { source.grow(6); view[1] = 9; return 1; }
        });
        const target = new Uint8Array(result);
        const other = new Uint8Array(new SharedArrayBuffer(2));
        other.set(target);
        view[1] = 42;
        let failures = 0;
        const cases = [() => source, () => new ArrayBuffer(2), () => new SharedArrayBuffer(1)];
        for (const construct of cases) {
            source.constructor = { [Symbol.species]: function() { return construct(); } };
            try { source.slice(0, 2); } catch (e) { if (e instanceof TypeError) failures++; }
        }
        result instanceof Child && result !== source && !result.growable
            && target.join() === "9,3" && other.join() === "9,3" && failures === cases.length
        "#,
    );
}
