use std::rc::Rc;

use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn data_views_share_buffer_identity_and_read_bytes_in_both_orders() {
    check(
        r#"
        class Custom extends DataView {}
        const buffer = new ArrayBuffer(12);
        const first = new Custom(buffer, 1);
        const second = new DataView(buffer);
        first.setUint32(0, 0x01020304);
        second.setBigInt64(4, -2n, true);
        first instanceof Custom && first instanceof DataView &&
          first.buffer === buffer && first.byteLength === 11 && first.byteOffset === 1 &&
          ArrayBuffer.isView(first) && !ArrayBuffer.isView(Object.create(DataView.prototype)) &&
          second.getUint16(1, true) === 0x0201 && first.getUint8(2) === 3 &&
          second.getBigUint64(4, true) === 18446744073709551614n &&
          Object.prototype.toString.call(first) === "[object DataView]"
        "#,
    );
}

#[test]
fn views_revalidate_after_resize_and_after_index_and_value_coercion() {
    check(
        r#"
        const buffer = new ArrayBuffer(8, {maxByteLength: 10});
        const tracking = new DataView(buffer, 2);
        const fixed = new DataView(buffer, 2, 4);
        buffer.resize(4);
        let fixedInvalid = false;
        try { fixed.getUint8(0); } catch (error) { fixedInvalid = error instanceof TypeError; }
        const shortTracking = tracking.byteLength === 2;
        buffer.resize(7);
        const restored = fixed.byteLength === 4 && tracking.byteLength === 5;
        let log = "";
        try {
          fixed.setUint16(
            { valueOf() { log += "i"; return 8; } },
            { valueOf() { log += "v"; buffer.transfer(); return 1; } }
          );
        } catch (error) { log += error instanceof TypeError ? "T" : "?"; }
        shortTracking && fixedInvalid && restored && log === "ivT" && fixed.buffer === buffer
        "#,
    );
}

#[test]
fn float16_rounds_ties_to_even_and_keeps_negative_zero() {
    check(
        r#"
        const view = new DataView(new ArrayBuffer(8));
        view.setFloat16(0, 1.00048828125);
        view.setFloat16(2, 1.00146484375, true);
        view.setFloat16(4, -0);
        view.setFloat16(6, 65520);
        view.getFloat16(0) === 1 && view.getUint16(2, true) === 0x3c02 &&
          Object.is(view.getFloat16(4), -0) && view.getFloat16(6) === Infinity
        "#,
    );
}

#[test]
fn a_live_view_keeps_its_buffer_and_unreachable_view_cycles_are_collected() {
    let mut context = Context::new();
    let view = context
        .eval_ecmascript(
            "(() => { const buffer = new ArrayBuffer(4); const view = new DataView(buffer); buffer.view = view; return view; })()",
        )
        .unwrap();
    let Value::Object(view) = view else {
        panic!("expected DataView");
    };
    let weak = Rc::downgrade(&view);
    assert_eq!(context.collect_cycles().reclaimed, 0);
    drop(view);
    assert_eq!(context.collect_cycles().reclaimed, 2);
    assert!(weak.upgrade().is_none());
}
