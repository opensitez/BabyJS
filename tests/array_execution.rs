use baby_js::{Array, Context, EvalError, Value};

fn check(context: &mut Context, source: &str) {
    let result = context.eval(source);
    assert!(
        matches!(result, Ok(Value::Bool(true))),
        "{source}: {result:?}"
    );
}

#[test]
fn constructors_create_dense_and_sparse_arrays() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const empty = new Array();
        const holes = Array(3);
        const dense = Array("3");
        Array.isArray(empty) && !Array.isArray({}) &&
          holes instanceof Array && typeof Array === "function" &&
          empty.constructor === Array && holes.length === 3 &&
          !(0 in holes) && dense.length === 1 && dense[0] === "3" &&
          new Array(5, 6).join("-") === "5-6"
    "#,
    );
}

#[test]
fn literals_and_spread_distinguish_holes_from_undefined() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const literal = [, undefined, 3, ,];
        const expanded = [...literal];
        let keys = "";
        for (const key in literal) keys += key;
        literal.length === 4 && keys === "12" &&
          !(0 in literal) && 1 in literal && !(3 in literal) &&
          literal[0] === undefined && 0 in expanded &&
          expanded[0] === undefined && 3 in expanded
    "#,
    );
    let Some(Value::Array(literal)) = context.get_global("literal") else {
        panic!("expected array")
    };
    assert!(literal.get(0).is_none());
    assert!(matches!(literal.get(1), Some(Value::Undefined)));
}

#[test]
fn sparse_methods_observe_proxy_prototype_properties_and_trap_order() {
    check(
        &mut Context::new(),
        r#"
        const source = [,,,];
        const log = [];
        const prototype = new Proxy(Object.create(Array.prototype), {
          has(target, key) {
            log.push("has:" + key);
            return key === "1" || Reflect.has(target, key);
          },
          get(target, key, receiver) {
            log.push("get:" + key);
            return key === "1" ? "middle" : Reflect.get(target, key, receiver);
          },
        });
        Object.setPrototypeOf(source, prototype);
        const mapped = Array.prototype.map.call(source, value => value.toUpperCase());
        const mapLog = log.splice(0).join(",");
        const joined = Array.prototype.join.call(source, "|");
        const joinLog = log.splice(0).join(",");

        const changing = [,,];
        Object.defineProperty(changing, "0", {
          get() { Object.setPrototypeOf(changing, prototype); },
        });
        const changingJoin = changing.join("|");
        mapped.length === 3 && !(0 in mapped) && mapped[1] === "MIDDLE" && !(2 in mapped)
          && mapLog === "get:constructor,has:0,has:1,get:1,has:2"
          && joined === "|middle|" && joinLog === "get:0,get:1,get:2"
          && changingJoin === "|middle" && log.join(",") === "get:1"
        "#,
    );
}

#[test]
fn array_callbacks_and_sort_comparators_accept_callable_proxies() {
    check(
        &mut Context::new(),
        r#"
        const map = new Proxy(value => value * 2, {});
        const test = new Proxy(value => value > 1, {});
        const compare = new Proxy((left, right) => left - right, {});
        [1, 2].map(map).join() === "2,4" && [1, 2, 3].filter(test).join() === "2,3"
          && [3, 1, 2].sort(compare).join() === "1,2,3"
          && [3, 1, 2].toSorted(compare).join() === "1,2,3"
        "#,
    );
}

#[test]
fn lengths_and_properties_mutate_shared_array_identity() {
    let mut context = Context::new();
    context.set_global(
        "host",
        Value::Array(Array::from_values(vec![Value::Number(1.0)])),
    );
    check(
        &mut context,
        r#"
        const copy = host;
        copy["03"] = "named";
        copy[3] = 9;
        const grew = host.length === 4 && host[3] === 9 && host["03"] === "named";
        copy.length = "2";
        copy.length = 4;
        grew && host === copy && host[0] === 1 && host.length === 4 &&
          !(3 in host) && "length" in host && "join" in host && host["03"] === "named"
    "#,
    );
}

#[test]
fn sparse_array_bounds_do_not_allocate_holes() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const huge = new Array(4294967295);
        huge[4294967294] = 2;
        huge[4294967295] = 5;
        const full = huge.length === 4294967295 && huge[4294967294] === 2 && !(0 in huge);
        let failed = false;
        try { huge.push(7); } catch (error) { failed = true; }
        const overflow = huge.length === 4294967295 && huge[4294967295] === 7;
        huge.length = 1;
        full && failed && overflow && huge.length === 1 && !(4294967294 in huge) &&
          huge[4294967295] === 7
    "#,
    );
    assert!(
        matches!(context.eval("new Array(-1)"), Err(EvalError::Exception(Value::Object(ref s))) if matches!(s.get("name"), Some(Value::String(name)) if &*name == "RangeError"))
    );
    assert!(
        matches!(context.eval("huge.length = 1.5"), Err(EvalError::Exception(Value::Object(ref s))) if matches!(s.get("name"), Some(Value::String(name)) if &*name == "RangeError"))
    );
    check(&mut context, "huge.length === 1");
}

#[test]
fn computed_keys_keep_non_index_names_and_reference_order() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const values = [4];
        let calls = 0;
        function index() { calls += 1; return -0; }
        function rhs() { calls += 10; return calls; }
        values[index()] += rhs();
        values["0"]++;
        values[1.25] = "fraction";
        values[-1] = "negative";
        values["-0"] = "named zero";
        values[NaN] = "nan";
        values[Infinity] = "infinite";
        values[4294967295] = "outside";
        const obj = {};
        obj["value"] = 7;
        calls === 11 && values.length === 1 &&
          values[0] === 16 && values[-0] === values["0"] &&
          values["-0"] === "named zero" && values["1.25"] === "fraction" &&
          values["-1"] === "negative" && values["NaN"] === "nan" &&
          values["Infinity"] === "infinite" && values["4294967295"] === "outside" &&
          obj["value"] === 7
        "#,
    );
}

#[test]
fn pop_handles_holes_and_for_of_observes_growth() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const values = [1, , 3];
        const popped = values.pop() === 3 && values.pop() === undefined && values.length === 1;
        let visited = "";
        for (const value of values) {
            visited += value;
            if (value === 1) values.push(2, 3);
        }
        popped && visited === "123" && values.length === 3 &&
          values.push(4) === 4 && values.join("-") === "1-2-3-4"
    "#,
    );
}

#[test]
fn for_in_skips_deleted_index_keys_after_truncation() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const values = [1, 2, 3];
        values.flag = true;
        let visited = "";
        for (const key in values) {
            visited += key;
            if (key === "0") values.length = 1;
        }
        visited === "0flag"
    "#,
    );
}

#[test]
fn joins_and_display_do_not_recurse_into_cyclic_arrays_indefinitely() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const cycle = [1];
        cycle[1] = cycle;
        cycle.join("-") === "1-" && [1, [2, 3], null, undefined, ,].join("/") === "1/2,3///"
    "#,
    );
    assert_eq!(context.get_global("cycle").unwrap().to_string(), "1,");
    context.eval("cycle.length = 0;").unwrap();
}

#[test]
fn sparse_join_keeps_separators_between_leading_nested_and_trailing_holes() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const values = Array(9);
        values[3] = "a";
        values[5] = [,"b",,];
        values[6] = null;
        values[7] = undefined;
        values.join("🦀") === "🦀🦀🦀a🦀🦀,b,🦀🦀🦀" &&
          values.join("") === "a,b," && Array(4).join("🦀") === "🦀🦀🦀" &&
          Array().join("🦀") === ""
        "#,
    );
    assert!(matches!(context.eval("Array(1000000).join('123456789')"),
            Err(EvalError::Unsupported(message)) if message.contains("output limit")));
    assert!(matches!(context.eval("Array(1000001).join('')"),
            Err(EvalError::Unsupported(message)) if message.contains("length or nesting limit")));
}

#[test]
fn join_formats_non_string_values_with_the_same_output_limit() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"[true, -0, NaN, Infinity, null, {}, 1.25].join("|") ===
            "true|0|NaN|Infinity||[object Object]|1.25""#,
    );
    let limit = 8 * 1024 * 1024;
    context.set_global("padding", Value::String("x".repeat(limit - 1).into()));
    assert!(matches!(
        context.eval("[padding, 1].join('')"),
        Ok(Value::String(value)) if value.len() == limit
    ));
    assert!(matches!(
        context.eval("[padding, true].join('')"),
        Err(EvalError::Unsupported(message)) if message.contains("output limit")
    ));
}

#[test]
fn dense_and_sparse_regions_keep_holes_and_key_order_when_they_meet() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const a = Array(20);
        a[5] = 50;
        a[6] = 61;
        a[18] = 18;
        for (let i=0;i<5;i++) a[i] = i;
        a[6] = 60;
        a[8] = undefined;
        a.note = 1;
        let keys = "";
        for (const i in a) keys += i + ",";
        const merged = keys === "0,1,2,3,4,5,6,8,18,note," &&
          a[5] === 50 && a[6] === 60 && !(7 in a) && 8 in a;
        a.length = 6;
        a.length = 20;
        merged && a[5] === 50 && !(6 in a) && !(8 in a) && !(18 in a) &&
          a.length === 20 && a.note === 1
        "#,
    );
}

#[test]
fn join_reads_length_separator_and_index_coercion_in_order() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        let log = '';
        const source = {
          get length() { log += 'l'; return 2; },
          get 0() { log += '0'; return {toString() { log += 'v'; return 'first'; }}; },
          get 1() { log += '1'; return 'second'; }
        };
        const separator = {toString() { log += 's'; return '\ud800'; }};
        const result = Array.prototype.join.call(source, separator);
        log === 'ls0v1' && result.length === 12 && result.charCodeAt(5) === 0xd800 &&
          Array.prototype.join.call('ab', '-') === 'a-b' &&
          Array(1000000).join('') === ''
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn join_observes_inherited_indices_and_releases_cycle_tracking_on_error() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        const values = [1, , 3];
        const prototype = Object.create(Array.prototype, {
          1: { get() { values[2] = 4; return 'inherited'; } }
        });
        Object.setPrototypeOf(values, prototype);
        const inherited = values.join('|');
        const retry = [{toString() { throw 'abort'; }}];
        let threw = false;
        try { retry.join(); } catch (error) { threw = error === 'abort'; }
        retry[0] = 'ready';
        inherited === '1|inherited|4' && threw && retry.join() === 'ready'
        "#,
    );
}

#[test]
fn at_snapshots_generic_length_before_index_coercion_and_observes_inherited_indices() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        let log = '';
        const source = Object.create({get 1() { log += 'g'; return 7; }}, {
          length: {get() { log += 'l'; return 3; }}
        });
        const found = Array.prototype.at.call(source, {valueOf() { log += 'i'; return -2.5; }});
        [2].at(-0.5) === 2 && found === 7 && log === 'lig' && [].at() === undefined
        "#,
    );
}

#[test]
fn fill_uses_setters_and_throws_after_earlier_successful_writes() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        let log = '';
        const value = {};
        const input = Object.create({set 0(v) { if (v === value) log += 'w'; }}, {
          length: {get() { log += 'l'; return 3; }},
          1: {value: 10, writable: false}
        });
        let threw = false;
        try { Array.prototype.fill.call(input, value,
          {valueOf() { log += 's'; return 0; }}, {valueOf() { log += 'e'; return 3; }}); }
        catch (error) { threw = error instanceof TypeError; }
        const array = Array(3);
        array.fill(value, -2) === array && !(0 in array) && array[1] === value &&
          array[2] === value && log === 'lsew' && threw && input[1] === 10 && !(2 in input)
        "#,
    );
}
