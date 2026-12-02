use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn array_buffer_constructor_coerces_length_and_options_and_uses_new_target() {
    check(
        r#"
        let log = "";
        class Derived extends ArrayBuffer {}
        const buffer = new Derived({ valueOf() { log += "n"; return 2.9; } }, {
          get maxByteLength() { log += "g"; return {valueOf() { log += "m"; return 8; }}; }
        });
        let calledAsFunction = false;
        try { ArrayBuffer(); } catch (error) { calledAsFunction = error instanceof TypeError; }
        log === "ngm" && calledAsFunction && buffer instanceof Derived &&
          buffer instanceof ArrayBuffer && buffer.byteLength === 2 && buffer.maxByteLength === 8 &&
          buffer.resizable && !buffer.detached && !ArrayBuffer.isView(buffer) &&
          ArrayBuffer[Symbol.species] === ArrayBuffer && Derived[Symbol.species] === Derived &&
          Object.prototype.toString.call(buffer) === "[object ArrayBuffer]"
        "#,
    );
}

#[test]
fn array_buffer_resize_and_transfer_preserve_the_right_state_on_errors() {
    check(
        r#"
        const original = new ArrayBuffer(2, {maxByteLength: 5});
        original.resize(4);
        let oversized = false;
        try { original.transfer(6); } catch (error) { oversized = error instanceof RangeError; }
        const untouched = !original.detached && original.byteLength === 4;
        const transferred = original.transfer(3);
        const fixed = transferred.transferToFixedLength(6);
        let fixedCannotResize = false;
        try { fixed.resize({valueOf() { throw "must not coerce"; }}); }
        catch (error) { fixedCannotResize = error instanceof TypeError; }
        oversized && untouched && original.detached && original.byteLength === 0 &&
          original.maxByteLength === 0 && original.resizable && transferred.detached &&
          !fixed.resizable && fixedCannotResize && fixed.maxByteLength === 6 && fixed.byteLength === 6
        "#,
    );
}

#[test]
fn array_buffer_slice_uses_species_and_rechecks_detachment_after_construction() {
    check(
        r#"
        class Derived extends ArrayBuffer {}
        const derived = new Derived(4);
        const sliced = derived.slice(1, -1);
        let log = "";
        derived.constructor = {
          [Symbol.species]: function(length) {
            log += length;
            derived.transfer();
            return new ArrayBuffer(length);
          }
        };
        let detached = false;
        try { derived.slice({valueOf() { log += "s"; return 1; }}); }
        catch (error) { detached = error instanceof TypeError; }
        sliced instanceof Derived && sliced.byteLength === 2 && log === "s3" && detached
        "#,
    );
}
