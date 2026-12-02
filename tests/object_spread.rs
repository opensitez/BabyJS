use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn spread_executes_in_source_order_and_replaces_accessors_with_data() {
    check(
        r#"
        let log = "";
        let setter = 0;
        const source = {
            get [2]() { log += "2"; return this.v; },
            get [1]() { log += "1"; return this.v + 1; },
            v: 4,
            get x() { log += "x"; return 9; },
        };
        const object = {
            before: (log += "a", 1),
            set x(value) { setter += value; },
            ...source,
            [(log += "b", "after")]: (log += "c", 2),
            before: 3,
        };
        const descriptor = Object.getOwnPropertyDescriptor(object, "x");
        log === "a12xbc" && setter === 0 && object.before === 3 &&
          Object.keys(object).join(",") === "1,2,before,x,v,after" &&
          object[1] === 5 && object[2] === 4 && descriptor.value === 9 &&
          descriptor.writable && descriptor.enumerable && descriptor.configurable &&
          !Object.hasOwn(descriptor, "get")
        "#,
    );
}

#[test]
fn spread_rechecks_snapshot_descriptors_after_getters_run() {
    check(
        r#"
        const source = {
            get trigger() {
                Object.defineProperty(this, "hidden", {enumerable: true});
                Object.defineProperty(this, "later", {enumerable: false});
                this.added = true;
                return 1;
            },
            later: 2,
        };
        Object.defineProperty(source, "hidden", {value: 3, configurable: true});
        const object = { ...source };
        const inherited = Object.create({ invisible: 1 });
        inherited.visible = 2;
        const ownOnly = { ...inherited };
        Object.keys(object).join(",") === "trigger,hidden" && object.hidden === 3 &&
          Object.keys(ownOnly).join(",") === "visible" && ownOnly.invisible === undefined &&
          !Object.hasOwn(object, "added")
        "#,
    );
}

#[test]
fn spread_supports_sparse_arrays_nullish_inputs_and_string_indices() {
    check(
        r#"
        const sparse = [, undefined, 3];
        sparse.flag = 5;
        const object = { ...null, ...undefined, ...false, ...7, ..."é漢", ...sparse };
        const ownProto = { ...{ ["__proto__"]: 6 } };
        Object.keys(object).join(",") === "0,1,2,flag" &&
          object[0] === "é" && Object.hasOwn(object, 1) && object[1] === undefined &&
          object[2] === 3 && object.flag === 5 && !Object.hasOwn(object, "length") &&
          Object.hasOwn(ownProto, "__proto__") && ownProto["__proto__"] === 6
        "#,
    );
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const crab = {...'🦀'};
        Object.keys(crab).join(',') === '0,1' &&
          crab[0] === '\uD83E' && crab[1] === '\uDD80';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn abrupt_spread_getter_stops_following_properties() {
    check(
        r#"
        let log = "";
        const source = { get value() { log += "g"; throw "stop"; } };
        try {
            ({ before: (log += "b"), ...source, after: (log += "a") });
        } catch (error) {
            log += error;
        }
        log === "bgstop"
        "#,
    );
}
