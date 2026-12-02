use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn slice_keeps_true_holes_and_materializes_inherited_elements() {
    check(
        r#"
        const values = [0, , 2, ,];
        const parent = Object.create(Array.prototype);
        const log = [];
        Object.defineProperty(parent, "1", {
          get() { log.push(this === values); return undefined; }
        });
        Object.setPrototypeOf(values, parent);
        const result = values.slice(1);
        result.length === 3 && Object.hasOwn(result, 0) &&
          result[0] === undefined && result[1] === 2 &&
          !Object.hasOwn(result, 2) && log.length === 1 && log[0]
        "#,
    );
}

#[test]
fn slice_observes_bounds_before_species_and_species_can_return_an_ordinary_object() {
    check(
        r#"
        const source = [1, 2, 3];
        let log = "";
        const custom = Object.create({ set length(n) { log += "L" + n; } });
        Object.defineProperty(custom, "0", {value: 123, configurable: true});
        Object.defineProperty(source, "constructor", {
          get() {
            log += "c";
            return {
              get [Symbol.species]() {
                log += "s";
                return function(length) { log += "C" + length; return custom; };
              }
            };
          }
        });
        const result = source.slice({ valueOf() { log += "a"; return -2; } },
                                    { valueOf() { log += "b"; return 2; } });
        const descriptor = Object.getOwnPropertyDescriptor(result, "0");
        result === custom && log === "abcsC1L1" && descriptor.value === 2 &&
          descriptor.enumerable && descriptor.writable && descriptor.configurable
        "#,
    );
}

#[test]
fn slice_supports_inherited_array_species_and_array_like_lengths() {
    check(
        r#"
        class Derived extends Array {}
        const subclass = new Derived(1, 2, 3);
        const derived = subclass.slice(1);
        const source = {
          get constructor() { throw "constructor only applies to arrays"; },
          length: 9007199254740992,
          "9007199254740989": "left",
          "9007199254740990": "right"
        };
        const generic = Array.prototype.slice.call(source, -2);
        const text = Array.prototype.slice.call("abc", 0, -1);
        Array[Symbol.species] === Array && Derived[Symbol.species] === Derived &&
          derived instanceof Derived && derived.length === 2 && derived[0] === 2 &&
          generic.length === 2 && generic[0] === "left" && generic[1] === "right" &&
          text.length === 2 && text[0] === "a" && text[1] === "b"
        "#,
    );
}

#[test]
fn slice_defines_configurable_array_indices_and_throws_for_locked_targets() {
    check(
        r#"
        const source = [42, 3];
        let target;
        source.constructor = { [Symbol.species]: function() { return target; } };
        target = [];
        Object.defineProperty(target, "0", {value: 0, configurable: true});
        const result = source.slice();
        const descriptor = Object.getOwnPropertyDescriptor(result, "0");
        const copied = result === target && descriptor.value === 42 &&
          descriptor.writable && descriptor.enumerable && descriptor.configurable;
        target = [];
        Object.defineProperty(target, "0", {value: 1});
        let lockedIndex;
        try { source.slice(); } catch (error) { lockedIndex = error instanceof TypeError; }
        target = [];
        Object.defineProperty(target, "length", {writable: false});
        let lockedLength;
        try { source.slice(); } catch (error) { lockedLength = error instanceof TypeError; }
        copied && lockedIndex && lockedLength && target.length === 0 && !Object.hasOwn(target, 0)
        "#,
    );
}

#[test]
fn slice_checks_each_index_after_preceding_getters() {
    check(
        r#"
        const source = new Array(4);
        Object.defineProperty(source, "1", {
          get() { source[2] = 5; delete source[3]; return 2; }
        });
        source[3] = 6;
        const result = source.slice();
        result.length === 4 && !Object.hasOwn(result, 0) &&
          result[1] === 2 && result[2] === 5 && !Object.hasOwn(result, 3)
        "#,
    );
}
