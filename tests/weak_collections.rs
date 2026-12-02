use std::rc::{Rc, Weak};

use baby_js::{Context, Object, Value};

fn weak_object(context: &Context, name: &str) -> Weak<Object> {
    let Some(Value::Object(object)) = context.get_global(name) else {
        panic!("{name} is not an object");
    };
    Rc::downgrade(&object)
}

#[test]
fn collections_preserve_identity_and_weak_map_reentrant_upserts() {
    let value = Context::new()
        .eval_ecmascript(
            r#"
            const obj = {}, other = {};
            const first = Symbol("same"), second = Symbol("same");
            const registered = Symbol.for("name");
            let inserted = 0;
            class Derived extends WeakMap {
                set(key, value) {
                    inserted++;
                    return super.set(key, value);
                }
            }
            const map = new Derived([[obj, 2], [first, 8]]);
            const set = new WeakSet([obj, first, Symbol.iterator]);
            const v = map.getOrInsertComputed(other, (key) => {
                map.set(key, 12);
                return 23;
            });
            let invalid = 0;
            try { set.add(registered); } catch (e) { if (e instanceof TypeError) invalid++; }
            try { map.set(registered, 1); } catch (e) { if (e instanceof TypeError) invalid++; }
            try { map.getOrInsertComputed(first, 1); } catch (e) { if (e instanceof TypeError) invalid++; }
            let called = false;
            map.set(other, undefined);
            map.getOrInsertComputed(other, () => { called = true; });
            map instanceof Derived && map instanceof WeakMap && inserted === 5
                && invalid === 3 && v === 23 && !called
                && map.get(first) === 8 && set.has(Symbol.iterator)
                && !map.has(second) && !set.has(registered) && !map.delete(registered)
                && set.delete(obj) && !set.has(obj)
                && Object.prototype.toString.call(map) === "[object WeakMap]"
                && Object.prototype.toString.call(set) === "[object WeakSet]"
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Bool(true)), "{value:?}");
}

#[test]
fn collector_reclaims_cycles_kept_alive_only_by_weak_map_values() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let objectKey = {}, arrayKey = [];
            let left = { objectKey, arrayKey }, right = { objectKey, arrayKey };
            map.set(objectKey, left);
            map.set(arrayKey, right);
            "#,
        )
        .unwrap();
    let object_key = weak_object(&context, "objectKey");
    let left = weak_object(&context, "left");
    let right = weak_object(&context, "right");
    context
        .eval_ecmascript("objectKey = arrayKey = left = right = null;")
        .unwrap();
    assert!(object_key.upgrade().is_some());
    assert!(context.collect_cycles().reclaimed >= 3);
    assert!(object_key.upgrade().is_none());
    assert!(left.upgrade().is_none());
    assert!(right.upgrade().is_none());
}

#[test]
fn ephemeron_marking_reaches_a_fixed_point_across_maps() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const main = new WeakMap();
            let root = {}, carrier = new WeakMap(), secondary = {}, leaf = { reached: true };
            main.set(root, carrier);
            carrier.set(root, secondary);
            main.set(secondary, leaf);
            "#,
        )
        .unwrap();
    let leaf = weak_object(&context, "leaf");
    context
        .eval_ecmascript("carrier = secondary = leaf = null;")
        .unwrap();
    context.collect_cycles();
    assert!(leaf.upgrade().is_some());
    let reached = context
        .eval_ecmascript("main.get(main.get(root).get(root)).reached")
        .unwrap();
    assert!(matches!(reached, Value::Bool(true)));
    context.eval_ecmascript("root = null;").unwrap();
    context.collect_cycles();
    assert!(leaf.upgrade().is_none());
}

#[test]
fn dropped_symbols_and_native_functions_release_values_after_collection() {
    let mut context = Context::new();
    let state = Rc::new(());
    let captured = Rc::downgrade(&state);
    let native = context.host_function("nativeKey", 0, move |_, _, _| {
        Ok(Value::Bool(Rc::strong_count(&state) != 0))
    });
    context.set_global("nativeKey", native);
    context
        .eval_ecmascript(
            r#"
            const map = new WeakMap();
            let unique = Symbol("unused");
            let payload = {}, second = {};
            map.set(unique, payload);
            map.set(nativeKey, second);
            "#,
        )
        .unwrap();
    let payload = weak_object(&context, "payload");
    let second = weak_object(&context, "second");
    context
        .eval_ecmascript("unique = payload = second = nativeKey = null;")
        .unwrap();
    assert!(captured.upgrade().is_none());
    context.collect_cycles();
    assert!(payload.upgrade().is_none());
    assert!(second.upgrade().is_none());
}
