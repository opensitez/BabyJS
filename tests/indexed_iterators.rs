use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn array_key_iteration_skips_property_reads_and_entries_read_live_indexed_values() {
    check(
        r#"
        const source = [1, ,];
        let reads = 0;
        Object.defineProperty(source, 0, {get() { reads++; return 8; }});
        const keys = source.keys();
        const entries = source.entries();
        const firstKey = keys.next();
        const noReads = reads === 0;
        const first = entries.next().value;
        const hole = entries.next().value;
        source.push(9);
        const appended = entries.next().value;
        const exhausted = entries.next().done;
        source.push(10);
        noReads && firstKey.value === 0 && reads === 1 && first[0] === 0 && first[1] === 8 &&
          hole[0] === 1 && hole[1] === undefined && appended[0] === 2 && appended[1] === 9 &&
          exhausted && entries.next().done && keys.next().value === 1
        "#,
    );
}

#[test]
fn typed_iterators_ignore_own_length_and_resume_after_resizable_bounds_recover() {
    check(
        r#"
        const buffer = new ArrayBuffer(4, {maxByteLength: 8});
        const view = new Uint8Array(buffer, 1, 2);
        view.set([5, 6]);
        Object.defineProperty(view, 'length', {value: 0});
        const keys = view.keys();
        const pairs = view.entries();
        const first = pairs.next().value;
        buffer.resize(2);
        let outOfBounds = false;
        try { pairs.next(); } catch (error) { outOfBounds = error instanceof TypeError; }
        buffer.resize(4);
        const restored = pairs.next().value;
        first[0] === 0 && first[1] === 5 && outOfBounds && restored[0] === 1 && restored[1] === 0 &&
          pairs.next().done && keys.next().value === 0 && keys.next().value === 1 && keys.next().done &&
          Object.getPrototypeOf(view.entries()) === Object.getPrototypeOf([].values()) &&
          view[Symbol.iterator] === view.values && view.entries !== Array.prototype.entries
        "#,
    );
}
