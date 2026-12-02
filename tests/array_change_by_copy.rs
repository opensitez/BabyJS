use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn change_by_copy_throws_intrinsic_errors_in_its_own_realm() {
    let mut context = Context::new();
    let Ok(realm) = context.create_host_realm() else {
        panic!("create host realm");
    };
    context.set_global("realm", realm);
    let result = context.eval_ecmascript(
        r#"
        const foreign = realm.global;
        const getterError = new Error("original getter error");
        function thrown(f) { try { f(); } catch (error) { return error; } }
        foreign.rootWith = Array.prototype.with;
        const ownError = realm.evalScript('try { rootWith.call([], 0, 1); } catch (error) { error; }');
        Object.getPrototypeOf(foreign.TypeError) === foreign.Error &&
          Object.getPrototypeOf(foreign.RangeError) === foreign.Error &&
          foreign.Error !== Error && ownError.constructor === RangeError &&
          thrown(() => foreign.Array.prototype.toSorted.call([], 5)).constructor === foreign.TypeError &&
          thrown(() => foreign.Array.prototype.with.call([], 0, 1)).constructor === foreign.RangeError &&
          thrown(() => foreign.Array.prototype.toReversed.call({
            length: 1, get 0() { throw getterError; }
          })) === getterError
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn to_reversed_reads_in_reverse_order_and_materializes_holes() {
    check(
        r#"
        let log = "";
        const parent = { get 2() { log += "c"; return 3; } };
        const source = Object.create(parent);
        Object.defineProperties(source, {
          length: {value: 3},
          0: {get() { log += "a"; return 1; }}
        });
        const copy = Array.prototype.toReversed.call(source);
        log === "ca" && copy.length === 3 && copy[0] === 3 && copy[2] === 1 &&
          Object.hasOwn(copy, 1) && copy[1] === undefined && !Object.hasOwn(source, 1)
        "#,
    );
}

#[test]
fn to_spliced_skips_deleted_getters_and_returns_a_dense_intrinsic_array() {
    check(
        r#"
        class Derived extends Array {
          static get [Symbol.species]() { throw "unexpected species"; }
        }
        const source = new Derived(4);
        Object.defineProperty(source, 1, {get() { throw "deleted getter"; }});
        source[3] = 4;
        const copy = source.toSpliced(1, 1, 2, 3);
        Object.getPrototypeOf(copy) === Array.prototype && copy.length === 5 &&
          Object.hasOwn(copy, 0) && copy[0] === undefined && copy[1] === 2 &&
          copy[2] === 3 && Object.hasOwn(copy, 3) && copy[3] === undefined &&
          copy[4] === 4 && source.length === 4 && !Object.hasOwn(source, 0)
        "#,
    );
}

#[test]
fn with_replaces_the_selected_index_without_reading_it() {
    check(
        r#"
        const source = [1, , 3];
        Object.defineProperty(source, 2, {get() { throw "replaced getter"; }});
        const copy = source.with(-1, 4);
        let checked;
        try { source.with(Infinity, 5); }
        catch (error) { checked = error instanceof RangeError; }
        checked && copy.length === 3 && copy[0] === 1 && Object.hasOwn(copy, 1) &&
          copy[1] === undefined && copy[2] === 4 && !Object.hasOwn(source, 1)
        "#,
    );
}
