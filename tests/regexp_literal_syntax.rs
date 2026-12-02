use baby_js::{Context, SourceKind, Value, compile, compile_ecmascript, regex};

#[test]
fn contextual_identifiers_allow_division_in_ordinary_functions_and_templates() {
    for source in [
        "function f(await) { return await / 2; } f(8)",
        "function f(yield) { return yield / 2; } f(8)",
        "function f(await, x, g) { return await /x/g; } f(24,3,2)",
        "function* g() { function f(yield) { return yield / 2; } yield f(8); } g().next().value",
        "function f(await) { return Number(`${await / 2}`); } f(8)",
        "function f(yield) { return Number(`${`${yield / 2}`}`); } f(8)",
        "const o = { f(await = 8, x = await / 2) { return x; } }; o.f()",
        "const f = (await) => await / 2; f(8)",
        "const f = Function('await', 'return await / 2'); f(8)",
        "eval('function f(yield) { return yield / 2; } f(8)')",
        "const await = 8; await / 2",
        "let yield = 8; `foo${yield / 2}`; yield / 2",
    ] {
        let result = Context::new().eval_ecmascript(source);
        assert!(
            matches!(result, Ok(Value::Number(4.0))),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn contextual_operators_still_take_regexp_operands_in_their_own_functions() {
    for (source, kind) in [
        ("await /x/.test('x')", SourceKind::Module),
        ("function* f() { yield /[}]/; }", SourceKind::Script),
        (
            "async function f() { return `${await /[}]/}`; }",
            SourceKind::Module,
        ),
        (
            "function* f() { return `${yield /[}]/}`; }",
            SourceKind::Script,
        ),
        (
            "async function f() { let g = () => await / 2; await /x/; }",
            SourceKind::Script,
        ),
        (
            "async function f() { function g(await, x = await / 2) {} await /x/; }",
            SourceKind::Script,
        ),
        (
            "let f = async () => await /x/; let await = 8; await / 2;",
            SourceKind::Script,
        ),
        (
            "function f(await) { const x = true ? async a => await /x/ : await / 2; }",
            SourceKind::Script,
        ),
        (
            "function f(await) { const x = [async a => true ? await /x/ : await /y/, await / 2]; }",
            SourceKind::Script,
        ),
        (
            "function* f() { const x = () => yield / 2; yield /x/; }",
            SourceKind::Script,
        ),
        (
            "const o = { async *[key]() { yield /y/; await /x/; } };",
            SourceKind::Script,
        ),
        (
            "class C { static async [key]() { await /x/; } *f() { yield /x/; } }",
            SourceKind::Script,
        ),
        (
            "async function f(obj) { return obj.function(await /x/); }",
            SourceKind::Script,
        ),
        (
            "async function f() { return {v:\n foo(await /x/)}; }",
            SourceKind::Script,
        ),
    ] {
        compile_ecmascript(source, kind, None).unwrap_or_else(|error| panic!("{source}: {error}"));
    }
    for (source, kind) in [
        ("await / 2", SourceKind::Module),
        ("async function f() { await / 2; }", SourceKind::Script),
        ("function* f() { yield / 2; }", SourceKind::Script),
    ] {
        assert!(compile_ecmascript(source, kind, None).is_err(), "{source}");
    }
}

#[test]
fn class_fields_reset_contextual_operators_and_computed_names_inherit_them() {
    for source in [
        "async function outer() { class C { x = await / 2; [await /x/.source] = await / 4 } }",
        "async function outer() { class C { x = await / 2\n static [await /x/.source]() {} } }",
        "async function outer() { const C = class extends Object { field = `${await / 2}`; }; }",
        "async function outer() { let obj = { C: class extends factory() { [await /x/.source] = await / 2 } }; }",
        "async function outer() { let C = class extends class {} { field = () => await / 2 }; }",
        "async function outer() { let C = class extends function() {} { field = async() => await /x/ }; }",
        "async function outer() { class C { field = async () => await /x/; [await /x/.source] = await / 2 } }",
        "async function outer() { const { x = await /x/ } = {}; }",
        "function* outer() { class C { [yield /x/] = 1; method() { return 8 / 2 } } }",
    ] {
        compile_ecmascript(source, SourceKind::Script, None)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
    }
    let source = "let await = 8; class C { x = await / 2; } new C().x";
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Number(4.0))), "{result:?}");
}

#[test]
fn slash_after_blocks_distinguishes_statement_labels_from_conditional_expressions() {
    for source in [
        r#"outer: inner: {} /x/.test("x")"#,
        "let a = 1\nnext: {} /x/.test('x')",
        r#"let hit = false; if (true) label: {} /x/.test("x") && (hit = true); hit"#,
        r#"let hit; switch (1) { case true ? 1 : 2: {} /x/.test("x") && (hit = true); } hit"#,
        r#"let hit; switch (0) { default: {} /x/.test("x") && (hit = true); } hit"#,
        r#"const n = false ? 0 : {valueOf() { return 8 }} / 2; n === 4"#,
        r#"const n = true ? false ? 0 : {valueOf() { return 8 }} / 2 : 0; n === 4"#,
        r#"const o = {n: {valueOf() { return 8 }} / 2}; o.n === 4"#,
        r#"const n = true ? (() => { label: {} /x/; return 8 })() : {} / 2; n === 8"#,
    ] {
        compile_ecmascript(source, SourceKind::Module, None)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        let result = Context::new().eval_ecmascript(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn slash_after_an_update_operator_uses_the_prefix_or_postfix_goal() {
    for (source, expected) in [
        ("let x = 8; x++ / 2;", 4.0),
        (r"let x = 8; x-- / /2/.source;", 4.0),
        ("let x = 12, foo = 3, g = 2; x++ /foo/g;", 2.0),
        ("const obj = { value: 8 }; obj.value/**/++ / 2;", 4.0),
        (r"++/x/.lastIndex;", 1.0),
        (r"if (true) ++/x/.lastIndex;", 1.0),
        ("let x = 0; x\n++/x/.lastIndex;", 1.0),
        ("let x = 0; x/*\n*/++/x/.lastIndex;", 1.0),
    ] {
        compile_ecmascript(source, SourceKind::Module, None)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        let outcome = Context::new().eval_ecmascript(source);
        assert!(
            matches!(outcome, Ok(Value::Number(value)) if value == expected),
            "{source}: {outcome:?}"
        );
    }
}

#[test]
fn regexp_literal_grammar_stays_independent_of_matcher_support() {
    for source in [
        "/(?<word>a)\\k<word>/u",
        "/(?<=a)(?<!x)b/",
        "/(?im-s:abc)|(?:)/",
        "/(?-i:abc)(?m-:def)/",
        "/[[a-z]--[aeiou]]/v",
        "/[\\q{ab|cd}]/v",
        "/abc/dgy",
        "/(?=a){2}a/",
        "/^{two}/",
        "/a{18446744073709551616,18446744073709551617}?/",
        "/\\u{1f600}\\p{Script=Greek}\\cA\\x61/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    assert!(regex::parse_literal("/[[a-z]--[aeiou]]/v").is_err());
}

#[test]
fn regexp_flags_and_modifiers_reject_invalid_spelling_or_duplicates() {
    for source in [
        "/a/gg",
        "/a/uv",
        "/a/Ü",
        "/a/_",
        "/a/\\u0067",
        "/(?ii:a)/",
        "/(?i-i:a)/",
        "/(?-s-s:a)/",
        "/(?-:a)/",
        "/(?g:a)/",
        "/(?\\u{0069}:a)/",
        "/(?im)/",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn regexp_groups_and_quantifiers_are_structural_early_errors() {
    for source in [
        "/(a/",
        "/a)/",
        "/a++/",
        "/{3}/",
        "/a{22,2}/",
        "/a{18446744073709551617,18446744073709551616}/",
        "/^+/",
        "/\\b*/",
        "/(?=a)?/u",
        "/(?<!a){2,3}/",
        "/{not-a-count}/u",
        "/\\a/u",
        "/\\01/u",
        "/\\xEQ/u",
        "/\\u{110000}/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(
        compile(
            "let n = 12 / 3; if (n) /a/.test('a');",
            SourceKind::Script,
            None
        )
        .is_ok()
    );
}

#[test]
fn regexp_capture_names_are_decoded_and_disjoint_alternatives_can_reuse_them() {
    for source in [
        r"/(?<x>a)|(?<x>b)/u",
        r"/(?<x>a)|(?:b(?<x>c))\k<x>/",
        r"/\k<\u{61}>(?<a>a)/",
        r"/(?<\u0061>a)\k<a>/u",
        r"/(?<\uD835\uDC9C>a)\k<𝒜>/u",
        r"/(?<π>aa)\k<π>/",
        r"/\k<literal>/",
        r"/[\k]/",
        r"/\2(a)(b)/u",
        r"/\123/",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn regexp_capture_references_and_names_are_validated() {
    for source in [
        r"/(?<>a)/u",
        r"/(?<1name>a)/",
        r"/(?<name-2>a)/",
        r"/(?<\u0061>a)(?<a>b)/u",
        r"/(?<x>(?<x>a)|b)/",
        r"/(?:(?<x>a)|(?<x>b))(?<x>c)/",
        r"/(?<x>a)\k<unknown>/",
        r"/\k<name>(?<other>a)/",
        r"/\k<unknown>/u",
        r"/(?<x>a)\k<>/u",
        r"/(?<x>a)\k/",
        r"/(?<a>a)[\k]/",
        r"/[\k]/u",
        r"/[\01]/u",
        r"/\2(a)/u",
        r"/\18446744073709551616(a)/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn unicode_class_ranges_require_ordered_codepoint_endpoints() {
    for source in [
        r"/[a-z\d]/u",
        r"/[-a\-]/u",
        r"/[^\b-\t]/u",
        r"/[\uD83D\uDE00-\u{1F602}]/u",
        r"/[\u{10400}-\u{10427}]/u",
        r"/[\p{Script=Greek}\W]/u",
        r"/[a-\d]/",
        r"/[\d-\w]/",
        r"/[[a-z]&&[^aeiou]]/v",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        r"/[a-\d]/u",
        r"/[\p{Letter}-z]/u",
        r"/[\d-\W]/u",
        r"/[z-a]/u",
        r"/[\u{1F602}-\uD83D\uDE00]/u",
        r"/[\xZZ]/u",
        r"/[\u{110000}]/u",
        r"/[\B]/u",
        r"/[\c0]/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn unicode_sets_allow_nested_operations_and_strings_without_matcher_support() {
    for source in [
        r"/[a&&b&&c]/v",
        r"/[a--b--c]/v",
        r"/[[a-z]&&[a--b]]/v",
        r"/[\q{ab|}a-z]/v",
        r"/[\q{ab}&&\q{ab|c}]/v",
        r"/[^\q{a|b}]/v",
        r"/[^\q{ab}&&\w]/v",
        r"/[^\w--\q{ab}]/v",
        r"/[\p{RGI_Emoji}&&\p{Basic_Emoji}]/v",
        r"/[\!\!\-\&()]/",
        r"/[\!\!\-\&\(\)]/v",
        r"/[a&&b]/",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn unicode_sets_validate_operator_shape_punctuation_and_string_complements() {
    for source in [
        r"/[&&a]/v",
        r"/[a&&]/v",
        r"/[a&&&b]/v",
        r"/[a&&b--c]/v",
        r"/[ab&&c]/v",
        r"/[a&&bc]/v",
        r"/[a-z&&b]/v",
        r"/[a&&b-z]/v",
        r"/[z-a]/v",
        r"/[a-]/v",
        r"/[()-]/v",
        r"/[!!]/v",
        r"/[\q{a!!}]/v",
        r"/[\q{\w}]/v",
        r"/[^\q{ab}--\w]/v",
        r"/[^\q{}]/v",
        r"/[^\p{RGI_Emoji}]/v",
        r"/\P{RGI_Emoji}/v",
        r"/\p{RGI_Emoji}/u",
        r"/\p{Script=}/v",
        r"/\p{1Script=Latin}/u",
        r"/\p{Script=Old-Italic}/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn property_escapes_use_ecmascript_names_and_exact_unicode_aliases() {
    for source in [
        r"/\p{Script=Greek}/u",
        r"/\P{scx=Grek}/v",
        r"/\p{gc=LC}/u",
        r"/\p{Cased_Letter}/u",
        r"/[\p{ASCII}\p{AHex}\p{space}]/u",
        r"/\p{RGI_Emoji}/v",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        r"/\p{Script=greek}/u",
        r"/\p{script=Latin}/u",
        r"/\p{General_Category=UppercaseLetter}/u",
        r"/\p{Script}/u",
        r"/\p{sc=Invalid}/v",
        r"/\p{NotAProperty}/u",
        r"/\p{Block=Basic_Latin}/v",
        r"/\p{ASCII=Yes}/u",
        r"/\p{Other_Alphabetic}/u",
        r"/\p{Script=Latin=Grek}/v",
        r"/\p{L&}/u",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}
