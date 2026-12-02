use baby_js::{Context, SourceKind, Value, compile_ecmascript};

#[test]
fn sloppy_call_assignment_targets_evaluate_the_call_then_throw_reference_error() {
    let source = r#"
        let calls = 0, rhs = 0, coercions = 0, errors = 0;
        function target() {
          calls += 1;
          return { valueOf() { coercions += 1; return 1; } };
        }
        function right() { rhs += 1; return 2; }

        try { target() = right(); } catch (error) { if (error instanceof ReferenceError) errors++; }
        try { target() += right(); } catch (error) { if (error instanceof ReferenceError) errors++; }
        try { target()++; } catch (error) { if (error instanceof ReferenceError) errors++; }
        try { for (target() in {key: 1}) {} } catch (error) { if (error instanceof ReferenceError) errors++; }
        try { for (target() of [1]) {} } catch (error) { if (error instanceof ReferenceError) errors++; }

        calls === 5 && rhs === 0 && coercions === 0 && errors === 5
    "#;
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn sloppy_for_in_initializer_runs_once_before_the_iterated_expression() {
    let source = r#"
        let effects = 0, before, iterations = 0;
        loop: for (var value = (++effects, 42) in (before = value, {one: 1, two: 2})) {
          iterations += 1;
          continue loop;
        }
        effects === 1 && before === 42 && iterations === 2
    "#;
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn annex_b_assignments_keep_strict_and_logical_assignment_early_errors() {
    for source in [
        "'use strict'; f() = value;",
        "'use strict'; for (f() of values) {}",
        "'use strict'; for (var key = 0 in values) {}",
        "f() &&= value;",
        "f() ||= value;",
        "f() ??= value;",
        "f?.() = value;",
        "({x: f()} = value);",
        "for (var {key} = value in other) {}",
        "for (var a = 1, b = 2 in other) {}",
        "for (var key = 0 of values) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
