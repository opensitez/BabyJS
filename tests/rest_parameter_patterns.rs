use baby_js::{Context, SourceKind, Value, compile_ecmascript};

#[test]
fn rest_parameters_can_destructure_their_array_in_callable_bodies() {
    let source = r#"
        function sum(leading, ...[first, second = 10, ...tail]) {
          return leading + first + second + tail.length;
        }
        const inspect = (...{0: first, length}) => first + length;
        const method = { f(...[{value}]) { return value; } };
        function shadow(...[arguments]) { return arguments; }

        sum(1, 2, undefined, 4) === 14 &&
        inspect(3, 4, 5) === 6 &&
        method.f({value: 42}) === 42 &&
        shadow(9) === 9 &&
        sum.length === 1 && inspect.length === 0
    "#;
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn rest_pattern_defaults_run_after_earlier_parameter_defaults() {
    let source = r#"
        let log = '';
        function note(x) { log += x; return x; }
        function f(leading = note('L'), ...[second = note('S'), {third = note('T')} = {}]) {
          return leading + second + third;
        }
        f() === 'LST' && log === 'LST'
    "#;
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn rest_parameter_patterns_keep_parameter_early_errors() {
    for source in [
        "function f(...[a] = []) {}",
        "function f(...[a],) {}",
        "function f(...[a], b) {}",
        "function f(a, ...[a]) {}",
        "function f(...[a, a]) {}",
        "function f(...{a}) { let a; }",
        "function f(...[a]) { 'use strict'; }",
        "async function f(...[await]) {}",
        "function* f(...[yield]) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function f(...[]) {}",
        "function* f(...[a, ...[b]]) { yield a + b; }",
        "async function f(...{length}) { return length; }",
        "class C { method(...[x]) { return x; } }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
