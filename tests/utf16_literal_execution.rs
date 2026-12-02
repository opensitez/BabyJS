use std::process::Command;

use baby_js::{
    Context, Expr, Script, SourceKind, Stmt, Value, Vm, compile, compile_ecmascript,
    compile_ecmascript_with_utf16_literals, execute,
};

#[test]
fn opt_in_string_expressions_carry_exact_code_units() {
    let source = r#"'\uD800'; `${'\uDC00'}`; '\uFFFD';"#;
    let (body, literals) =
        compile_ecmascript_with_utf16_literals(source, SourceKind::Script, None).unwrap();
    let [
        Stmt::Expr(Expr::Utf16String(first)),
        Stmt::Expr(Expr::Tpl(_, substitutions)),
        Stmt::Expr(Expr::Str(replacement)),
    ] = body.as_slice()
    else {
        panic!("unexpected AST: {body:?}");
    };
    assert_eq!(first.as_ref(), [0xd800]);
    assert!(matches!(
        substitutions.as_slice(),
        [Expr::Utf16String(code_units)] if code_units.as_ref() == [0xdc00]
    ));
    assert_eq!(replacement.as_ref(), "\u{fffd}");
    assert_eq!(literals.len(), 2);

    let standard = compile_ecmascript(source, SourceKind::Script, None).unwrap();
    assert!(matches!(standard.first(), Some(Stmt::Expr(Expr::Str(_)))));
    let compatibility = compile(source, SourceKind::Script, None).unwrap();
    assert!(matches!(
        compatibility.first(),
        Some(Stmt::Expr(Expr::Str(_)))
    ));
}

#[test]
fn babyjs_evaluation_keeps_exact_literals_with_babyjs_grammar() {
    let source = r#"
        if (false) { await 1; return; }
        '\uD800';
    "#;
    let mut host = Context::new();
    assert!(matches!(
        host.eval(source).unwrap(), Value::Utf16String(units) if units.as_ref() == [0xd800]
    ));
    let script = Script::parse(source).unwrap();
    assert!(matches!(
        host.run(&script).unwrap(), Value::Utf16String(units) if units.as_ref() == [0xd800]
    ));
}

#[test]
fn babyjs_cli_preserves_surrogates_in_quoted_strings_and_templates() {
    let output = Command::new(env!("CARGO_BIN_EXE_babyjs"))
        .args([
            "-e",
            r#"
            const text = "α\uD800😀\uDC00";
            const tag = (chunks, value) => [chunks[0], value, chunks.raw[0], chunks[1]];
            const tagged = tag`\uD800${"\uDC00"}\uX`;
            const backtick = `\uD800${"\uDC00"}`;
            const property = {"\uD800": 1, "�": 2};
            text.charCodeAt(1) === 0xd800 && text.charCodeAt(4) === 0xdc00
                && text[1] !== "�" && backtick === "𐀀"
                && tagged[0] === text[1] && tagged[1] === text[4]
                && tagged[2] === "\\uD800" && tagged[3] === undefined
                && property[text[1]] === 1 && property["�"] === 2
                && text.replace("\uD800", "x") === "αx😀\uDC00"
            "#,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\n");
}

#[test]
fn standalone_vm_hook_constructs_the_exact_string() {
    let (body, _) =
        compile_ecmascript_with_utf16_literals(r#"'\uD800';"#, SourceKind::Script, None).unwrap();
    let mut host = Context::new();
    let scope = Vm::global(&host).clone();
    assert!(execute(&mut host, &body, &scope).is_ok());
    let value = host.eval_ecmascript(r#"'\uD800'"#).unwrap();
    assert!(matches!(value, Value::Utf16String(units) if units.as_ref() == [0xd800]));
}

#[test]
fn unicode_string_transforms_preserve_lone_surrogates() {
    let result = Context::new().eval_ecmascript(
        r#"
        "ΟΣ\uD800Я".toLowerCase() === "ος\uD800я" &&
            "ß\uDC00a".toUpperCase() === "SS\uDC00A" &&
            "e\u0301\uD800Å".normalize() === "é\uD800Å" &&
            "é\uD800Å".normalize("NFD") === "e\u0301\uD800A\u030A"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn exact_strings_preserve_equality_indexing_order_and_concatenation() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const first = '\uD83D';
        const second = '\uDE00';
        typeof first === 'string' &&
        first.length === 1 &&
        first === '\u{D83D}' &&
        first == '\uD83D' &&
        first !== '\uFFFD' &&
        first < second &&
        (first + second) === '😀' &&
        '😀'[0] === first &&
        '😀'[1] === second &&
        String(first) === first &&
        new String(first)[0] === first &&
        Number.isNaN(+first);
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn string_iteration_and_virtual_properties_preserve_isolated_code_units() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const value = '\uD800😀\uDC00';
        const parts = [...value];
        const copy = {...value};
        const descriptor = Object.getOwnPropertyDescriptor(value, '0');
        const map = new Map([[value, 42]]);
        parts.length === 3 &&
        parts[0] === '\uD800' &&
        parts[1] === '😀' &&
        parts[2] === '\uDC00' &&
        copy[0] === parts[0] &&
        copy[3] === parts[2] &&
        descriptor.value === parts[0] &&
        map.get('\u{D800}😀\u{DC00}') === 42;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn exact_strings_never_silently_become_replacement_character_keys() {
    let result = Context::new().eval_ecmascript(
        r#"
        const object = { '\uFFFD': 7 };
        const missing = object['\uD800'];
        object['\uD800'] = 8;
        missing === undefined && object['\uD800'] === 8 && object['\uFFFD'] === 7;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn an_exact_literal_can_precede_use_strict_in_a_directive_prologue() {
    let source = r#"'\uD800'; 'use strict'; var public;"#;
    assert!(compile_ecmascript_with_utf16_literals(source, SourceKind::Script, None).is_err());
    let parenthesized = r#"('\uD800'); 'use strict'; var public;"#;
    assert!(
        compile_ecmascript_with_utf16_literals(parenthesized, SourceKind::Script, None).is_ok()
    );
}

#[test]
fn quoted_property_names_are_retained_in_literal_metadata() {
    let source = r#"({ "\uD800": 1, "\uDC00"() {} });"#;
    let (_, literals) =
        compile_ecmascript_with_utf16_literals(source, SourceKind::Script, None).unwrap();
    assert_eq!(literals.len(), 2);
    assert_eq!(literals[0].code_units.as_ref(), [0xd800]);
    assert_eq!(literals[1].code_units.as_ref(), [0xdc00]);
}
