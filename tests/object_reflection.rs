use baby_js::{Context, EvalError, Value};

fn check(context: &mut Context, source: &str) {
    let result = context.eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn object_to_string_uses_proxy_prototype_tags_and_the_boxed_receiver() {
    check(
        &mut Context::new(),
        r#"
        const observed = [];
        const stringify = Object.prototype.toString;
        const proxy = new Proxy({}, {
          get(target, key, receiver) {
            if (key === Symbol.toStringTag) {
              observed.push(receiver);
              return 'Tagged';
            }
            return Reflect.get(target, key, receiver);
          }
        });
        const object = Object.create(proxy);
        const ordinaryTag = stringify.call(object);
        Object.setPrototypeOf(Number.prototype, proxy);
        const primitiveTag = stringify.call(17);
        ordinaryTag === '[object Tagged]' && primitiveTag === '[object Tagged]' &&
          observed.length === 2 && observed[0] === object && typeof observed[1] === 'object' &&
          Number.prototype.valueOf.call(observed[1]) === 17
        "#,
    );
}

#[test]
fn is_prototype_of_boxes_its_receiver_before_walking_a_proxy() {
    check(
        &mut Context::new(),
        r#"
        const by = Object.prototype.isPrototypeOf;
        const marker = {};
        let calls = 0;
        const target = new Proxy({}, {getPrototypeOf() { calls++; throw marker; }});
        const meaningful = by.call(null, 0) === false;
        let boxed = false;
        let rejected = false;
        try { by.call(42, target); } catch (error) { boxed = error === marker; }
        try { by.call(undefined, target); } catch (error) { rejected = error instanceof TypeError; }
        meaningful && boxed && rejected && calls === 1
        "#,
    );
}

#[test]
fn primitive_property_reads_keep_the_unboxed_proxy_receiver() {
    check(
        &mut Context::new(),
        r#"
        const symbol = Symbol('key');
        const lone = '\uD800';
        const seen = [];
        const proxy = new Proxy({}, {
          get(target, key, receiver) {
            seen.push([key, receiver]);
            return seen.length;
          }
        });
        Object.setPrototypeOf(Number.prototype, proxy);
        Object.setPrototypeOf(String.prototype, proxy);
        const named = (42).probe;
        const symbolic = (42)[symbol];
        const utf16 = (42)[lone];
        const indexed = 'ab'[0];
        const length = 'ab'.length;
        const missing = 'ab'[3];
        named === 1 && symbolic === 2 && utf16 === 3 && missing === 4 &&
          indexed === 'a' && length === 2 && seen.length === 4 &&
          seen[0][0] === 'probe' && seen[1][0] === symbol && seen[2][0] === lone && seen[3][0] === '3' &&
          seen[0][1] === 42 && seen[1][1] === 42 && seen[2][1] === 42 && seen[3][1] === 'ab'
        "#,
    );
}

#[test]
fn own_reflection_distinguishes_inherited_and_hidden_properties() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const parent = {shadow: 1, inherited: 2};
        const child = Object.create(parent);
        child.shadow = 3;
        child[6] = true;
        child[2] = undefined;
        child["04"] = 4;
        const data = Object.getOwnPropertyDescriptor(child, "shadow");
        Object.keys(child).join(",") === "2,6,shadow,04" &&
          Object.getOwnPropertyNames(child).join(",") === "2,6,shadow,04" &&
          Object.hasOwn(child, 2) && !Object.hasOwn(child, "inherited") &&
          Object.getOwnPropertyDescriptor(child, "inherited") === undefined &&
          data.value === 3 && data.writable && data.enumerable && data.configurable &&
          Object(child) === child && new Object(child) === child
        "#,
    );
}

#[test]
fn class_descriptors_report_accessors_without_executing_them() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        let calls = 0;
        class Example {
            get x() { calls++; return 1; }
            set x(v) { calls += v; }
            method() {}
        }
        const accessor = Object.getOwnPropertyDescriptor(Example.prototype, "x");
        const method = Object.getOwnPropertyDescriptor(Example.prototype, "method");
        const prototype = Object.getOwnPropertyDescriptor(Example, "prototype");
        calls === 0 && typeof accessor.get === "function" &&
          typeof accessor.set === "function" && !Object.hasOwn(accessor, "value") &&
          !accessor.enumerable && accessor.configurable &&
          method.writable && !method.enumerable && method.configurable &&
          !prototype.writable && !prototype.enumerable && !prototype.configurable &&
          Object.getOwnPropertyNames(Example).join(",") === "length,name,prototype" &&
          Object.getOwnPropertyNames(Example.prototype).join(",") === "constructor,x,method" &&
          Object.keys(Example.prototype).length === 0
        "#,
    );
}

#[test]
fn array_and_primitive_reflection_respects_exotic_own_keys() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const a = [, undefined, 7];
        a.note = 1;
        const length = Object.getOwnPropertyDescriptor(a, "length");
        const item = Object.getOwnPropertyDescriptor(a, "2");
        Object.keys(a).join(",") === "1,2,note" &&
          Object.getOwnPropertyNames(a).join(",") === "1,2,length,note" &&
          !Object.hasOwn(a, 0) && !Object.hasOwn(a, "join") &&
          length.value === 3 && length.writable && !length.enumerable && !length.configurable &&
          item.value === 7 && item.writable && item.enumerable && item.configurable &&
          Object.getOwnPropertyNames("🦀").join(",") === "0,1,length" &&
          Object.getOwnPropertyDescriptor("a", 0).value === "a" &&
          !Object.hasOwn(false, "toString") && Object.keys(123).length === 0 &&
          Object.is(NaN, NaN) && !Object.is(0, -0) && !Object.is(Object.keys, Object.is)
        "#,
    );
    assert!(matches!(
        context.eval("Object.keys(null)"),
        Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError")
    ));
}

#[test]
fn define_property_preserves_descriptor_defaults_and_enforces_redefinition() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const target = {};
        const result = Object.defineProperty(target, "locked", {value: -0});
        const initial = Object.getOwnPropertyDescriptor(target, "locked");
        Object.defineProperty(target, "locked", {value: -0});
        let denied = 0;
        try { Object.defineProperty(target, "locked", {value: 0}); } catch (error) { denied++; }
        try { Object.defineProperty(target, "locked", {writable: true}); } catch (error) { denied++; }
        try { Object.defineProperty(target, "locked", {enumerable: true}); } catch (error) { denied++; }
        try { Object.defineProperty(target, "mixed", {get: undefined, value: 1}); } catch (error) { denied++; }
        result === target && Object.is(initial.value, -0) &&
          !initial.writable && !initial.enumerable && !initial.configurable &&
          !Object.hasOwn(target, "mixed") && denied === 4
        "#,
    );
}

#[test]
fn define_property_evaluates_descriptor_fields_in_order_and_keeps_accessor_receiver() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        let order = "";
        class Attributes {
            get enumerable() { order += "e"; return true; }
            get configurable() { order += "c"; return true; }
            get get() { order += "g"; return function() { return this.backing; }; }
            get set() { order += "s"; return function(v) { this.backing = v; }; }
        }
        const target = {backing: 2};
        Object.defineProperty(target, "item", new Attributes());
        const original = target.item;
        target.item = 5;
        const received = target.item;
        Object.defineProperty(target, "item", {value: 7});
        const replaced = Object.getOwnPropertyDescriptor(target, "item");
        order === "ecgs" && original === 2 && received === 5 &&
          replaced.value === 7 && !replaced.writable &&
          replaced.enumerable && replaced.configurable && !Object.hasOwn(replaced, "get")
        "#,
    );
}

#[test]
fn seal_defines_configurability_without_reading_proxy_descriptors() {
    check(
        &mut Context::new(),
        r#"
        const marker = {};
        const log = [];
        function withTraps(target) {
            return new Proxy(target, {
                preventExtensions(object) {
                    log.push("prevent");
                    return Reflect.preventExtensions(object);
                },
                ownKeys(object) {
                    log.push("keys");
                    return Reflect.ownKeys(object);
                },
                getOwnPropertyDescriptor() {
                    log.push("get");
                    throw marker;
                },
                defineProperty(object, key, attributes) {
                    log.push("define:" + key + ":" + Reflect.ownKeys(attributes));
                    return Reflect.defineProperty(object, key, attributes);
                }
            });
        }

        const sealed = { field: 1 };
        const sealProxy = withTraps(sealed);
        const sealResult = Object.seal(sealProxy);
        const descriptor = Object.getOwnPropertyDescriptor(sealed, "field");
        const sealOrder = log.join(",");

        log.length = 0;
        const frozen = { field: 2 };
        let caught;
        try {
            Object.freeze(withTraps(frozen));
        } catch (error) {
            caught = error;
        }
        sealResult === sealProxy &&
            sealOrder === "prevent,keys,define:field:configurable" &&
            Object.isSealed(sealed) && descriptor.writable && descriptor.value === 1 &&
            caught === marker && log.join(",") === "prevent,keys,get" &&
            !Object.isExtensible(frozen) && !Object.isFrozen(frozen)
        "#,
    );
}

#[test]
fn define_property_seeds_cycle_collection_for_object_values() {
    let mut context = Context::new();
    let Value::Object(object) = context
        .eval("function createCycle() { let o = {}; Object.defineProperty(o, 'cycle', {value: o}); return o; } createCycle()")
        .unwrap()
    else {
        panic!("expected an object");
    };
    let weak = std::rc::Rc::downgrade(&object);
    drop(object);
    assert_eq!(context.collect_cycles().reclaimed, 1);
    assert!(weak.upgrade().is_none());
}

#[test]
fn ordinary_objects_share_their_contexts_object_prototype() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const root = Object.prototype;
        const ordinary = {own: 1};
        const explicit = Object.create(ordinary);
        const isolated = Object.create(null);
        function F() {}
        class Base {}
        class Child extends Base {}
        root.inherited = true;
        Object.getPrototypeOf(root) === null &&
          Object.getPrototypeOf(ordinary) === root &&
          Object.getPrototypeOf(Object()) === root &&
          Object.getPrototypeOf(explicit) === ordinary &&
          Object.getPrototypeOf(isolated) === null &&
          Object.getPrototypeOf(F.prototype) === root &&
          Object.getPrototypeOf(Base.prototype) === root &&
          Object.getPrototypeOf(Child.prototype) === Base.prototype &&
          ordinary.inherited && isolated.inherited === undefined &&
          root.constructor === Object && root.isPrototypeOf(explicit) &&
          ordinary.hasOwnProperty("own") && !ordinary.hasOwnProperty("inherited") &&
          ordinary.propertyIsEnumerable("own") && !root.propertyIsEnumerable("constructor") &&
          ordinary.toString() === "[object Object]" && ordinary.valueOf() === ordinary
        "#,
    );
    let Value::Object(root) = context.eval("Object.prototype").unwrap() else {
        panic!("expected an object");
    };
    let Value::Object(second_root) = Context::new().eval("Object.prototype").unwrap() else {
        panic!("expected an object");
    };
    assert!(!std::rc::Rc::ptr_eq(&root, &second_root));
}
