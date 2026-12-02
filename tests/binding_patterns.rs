use baby_js::{Context, EvalError, SourceKind, Value, compile};

#[test]
fn object_rest_bindings_exclude_computed_keys_and_keep_per_iteration_scope() {
    let value = Context::new()
        .eval(
            r#"
            let reads = 0;
            let first;
            let second;
            const input = { get item() { reads++; return 1; }, result: 40 };
            Object.defineProperty(input, "hidden", {value: 99});
            for (const { ["item"]: item, ...rest } of [input, { item: 2, result: 2 }]) {
                if (item === 1) first = () => rest;
                else second = () => rest;
            }
            reads + ":" + (first().result + second().result) + ":" +
                first().item + ":" + first().hidden
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if &*text == "1:42:undefined:undefined"));

    for source in [
        "const { ...rest, } = obj;",
        "const { ...rest = {} } = obj;",
        "const { ...obj.key } = obj;",
        "const { ...{x} } = obj;",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn nested_declarations_preserve_source_and_default_evaluation_order() {
    let mut context = Context::new();
    let value = context
        .eval(
            r#"
                let order = "";
                function mark(label, value) { order += label; return value; }
                function source() { return mark("s", {nested: [undefined, null, 11]}); }
                const {[mark("k", "nested")]: [first = mark("a", 3),
                    second = mark("x", 7), third = mark("y", 9), ...rest]} = source();
                const {missing: [row = mark("r", first + third)] = []} = {};
                order + ":" + first + ":" + second + ":" + third + ":" + row + ":" + rest.length
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::String(text) if text.as_ref() == "skar:3:null:11:14:0"));
}

#[test]
fn defaults_use_undefined_as_a_value_and_skip_null() {
    let mut context = Context::new();
    let value = context
        .eval(
            r#"
                function f(undefined, {inner: [a = 40, b = 2, c = 99]} = {inner: [, , null]}) {
                    return a + b + (c === null ? 0 : c);
                }
                f(77)
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}

#[test]
fn recursive_bindings_work_in_catch_and_loop_heads() {
    let mut context = Context::new();
    let value = context
        .eval(
            r#"
                let total = 0;
                for (let [{x}] = [{x: 0}]; x < 2; x++) { total += x; }
                for (var [{value}] of [[{value: 6}], [{value: 7}]]) { total += value; }
                try { throw {a: [12]}; } catch ({a: [n = 1]}) { total += n; }
                for (const [, ...[first, second]] of [[0, 4, 5]]) { total += first + second; }
                total + value
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}

#[test]
fn empty_patterns_validate_the_input_before_evaluating_keys() {
    for source in [
        "let [] = null;",
        "let [] = {0: 5};",
        "let {} = null;",
        "let {x: {}} = {};",
        "let {[missing()]: value} = null;",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Err(EvalError::Exception(Value::Object(ref error))) if matches!(error.get("name"), Some(Value::String(name)) if &*name == "TypeError")),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn binding_grammar_rejects_invalid_targets_and_rest_placement() {
    for source in [
        "let [a];",
        "let {[x]} = {};",
        "let {true} = {};",
        "let {a: obj.value} = {};",
        "let [a, {x: a}] = [];",
        "let [a] = [], a;",
        "let [a, ...tail,] = [];",
        "let [a, ...tail = []] = [];",
        "let [a, ...tail, b] = [];",
        "try {} catch ([a, a]) {}",
        "function duplicate({a}, a) {}",
        "function duplicate([a], {b: a}) {}",
        "function rest(...value, other) {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "unexpectedly accepted {source}"
        );
    }
    for source in [
        "var [a, {x: a}] = [1, {}];",
        "const {true: [valid = 6],} = {};",
        "let [head, , ...[first, second]] = [];",
        r"const { br\u0065ak: [[field] = []] } = {};",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "unexpectedly rejected {source}"
        );
    }
}

#[test]
fn array_bindings_observe_mutations_caused_by_earlier_defaults() {
    let value = Context::new()
        .eval("const input = [, 2]; const [a = (input[1] = 21), b] = input; a + b")
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}
