use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn assignment_patterns_return_the_original_source_even_when_nested() {
    let result = Context::new()
        .eval(
            r#"
            let a, b;
            const output = {};
            const input = [undefined, { p: [2] }];
            const same = ([a = 40, { p: [output.value] }] = input);
            ({ absent: b = 3 } = {});
            same === input ? a + output.value + b : -1
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Number(45.0)));
}

#[test]
fn destructuring_assignment_is_right_associative_and_works_in_classic_for_init() {
    let result = Context::new()
        .eval(
            r#"
            let first, second, third;
            ([first] = [second] = [21]);
            for ([third] = [first + second]; false;) {}
            third
            "#,
        )
        .unwrap();
    assert!(matches!(result, Value::Number(42.0)));
}

#[test]
fn literal_cover_is_selected_only_for_a_simple_assignment() {
    for source in [
        "({a = 1} = source)",
        "({[computed()]: a = 1, ...r} = source)",
        "[a,,...b] = source",
        "[a][0] += 1",
        "({ p: value }).p = 1",
        "[{x: a = 1, y: [2, 3]}]",
        "f([{ a } = source], [b])",
        "([a] = source ? [2] : [3])",
        "`value: ${ {a} /* gap */ = source }`",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "({a = 1})",
        "({a}) = source",
        "([a]) = source",
        "[a] += source",
        "({m() {}} = source)",
        "({a: x?.p} = source)",
        "({__proto__: a, ...b,} = source)",
        "[...x = 1] = source",
        "([a] = source)++",
        "true || [a] = source",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
