use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn array_from_distinguishes_iterables_and_array_like_sources_and_closes_on_error() {
    check(
        r#"
        let argumentsSeen = '', stops = 0, caught;
        function Output(length) { argumentsSeen += arguments.length ? length : 'iterable'; }
        const mapped = Array.from.call(Output, new Set([2, 4]), (value, index) => value + index);
        const sparse = Array.from.call(Output, {0: 'first', length: 2});
        const source = {
          [Symbol.iterator]() {
            return {next() { return {value: 1, done: false}; }, return() { stops++; return {}; }};
          }
        };
        try { Array.from(source, () => { throw 'mapper'; }); } catch (error) { caught = error; }
        const of = Array.of.call(Output, 1, 2, 3);
        mapped[0] === 2 && mapped[1] === 5 && mapped.length === 2 &&
          sparse[0] === 'first' && Object.hasOwn(sparse, '1') && sparse[1] === undefined &&
          stops === 1 && caught === 'mapper' && argumentsSeen === 'iterable23' && of.length === 3;
        "#,
    );
}

#[test]
fn array_factories_use_constructors_from_their_own_realms() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            r#"
            const RootArray = [].constructor;
            const RootTypedArray = Uint8Array.prototype.constructor;
            const rootFrom = RootArray.from;
            "#,
        )
        .unwrap();
    let Ok(realm) = context.create_host_realm() else {
        panic!("create host realm");
    };
    context.set_global("realm", realm);
    let result = context.eval_ecmascript(
        r#"
        const foreign = realm.global;
        const foreignFrom = foreign.Array.from;
        const foreignTypedFrom = foreign.Uint8Array.from;
        foreign.rootFrom = rootFrom;
        const fromRoot = realm.evalScript('(0, rootFrom)([1])');
        RootArray === Array && RootTypedArray === Uint8Array &&
          Object.getPrototypeOf(fromRoot) === Array.prototype &&
          foreignFrom([1]) instanceof foreign.Array &&
          foreignFrom.call(RootArray, [1]) instanceof RootArray &&
          foreignFrom.apply(RootArray, [[1]]) instanceof RootArray &&
          foreignFrom.call(new Proxy(RootArray, {}), [1]) instanceof RootArray &&
          Array.from.call(foreign.Array, [1]) instanceof foreign.Array &&
          foreignTypedFrom.call(RootTypedArray, [1]) instanceof RootTypedArray &&
          foreign.Uint8Array.of.call(RootTypedArray, 1) instanceof RootTypedArray &&
          Uint8Array.from.call(foreign.Uint8Array, [1]) instanceof foreign.Uint8Array
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn search_methods_distinguish_holes_same_value_zero_and_optional_reverse_start() {
    check(
        r#"
        const list = [, NaN, 1, undefined, 1];
        let coerced = false;
        const last = list.lastIndexOf(1);
        const missing = [].includes(0, {valueOf() { coerced = true; }});
        list.includes(undefined) && list.includes(NaN) && list.indexOf(NaN) === -1 &&
          list.indexOf(undefined) === 3 && list.indexOf(1, -2) === 4 &&
          last === 4 && list.lastIndexOf(1, undefined) === -1 &&
          list.lastIndexOf(1, -2) === 2 && !missing && !coerced;
        "#,
    );
}
