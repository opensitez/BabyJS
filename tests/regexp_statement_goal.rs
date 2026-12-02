use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile_ecmascript};

#[test]
fn completed_statement_bodies_can_be_followed_by_regexp_literals() {
    for source in [
        "{}/abc/;",
        "{label: 1}/abc/g;",
        "function f() {}/abc/;",
        "async function* f() {}/abc/;",
        "class C {}/abc/;",
        "class C extends Foo({}) {}/abc/;",
        "if (p) {}/abc/.test('abc');",
        "try {} catch (e) {} finally {} /abc/.test('abc');",
        "switch (x) {} /abc/;",
        "function f() { {} /abc/.test('abc'); }",
        "function f() { throw /abc/; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    let program = compile_ecmascript("class C {}/a/g;", SourceKind::Script, None).unwrap();
    assert!(
        matches!(program.as_slice(), [Stmt::Var(..), Stmt::Expr(Expr::Regex(raw))]
        if raw.as_ref() == "/a/g")
    );
    assert!(compile_ecmascript("export default class {} /abc/;", SourceKind::Module, None).is_ok());
}

#[test]
fn slashes_keep_division_after_value_expressions_and_contextual_identifiers() {
    for source in [
        "const x = {} / 2;",
        "const x = class {} / 2;",
        "const x = function f() {} / 2;",
        "const x = (() => {}) / 2;",
        "const x = {method() { return {} / 2; }};",
        "for (; {} / 2; ) {}",
        "const xs = [{} / 2];",
        "obj.with({}) / 2;",
        "for (let x of /abc/) {}",
        "function* f() { yield /abc/; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    let result = Context::new().eval("var of = 6, yield = 12; 60/of/2 === 5 && yield / 3 === 4");
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");

    assert!(compile_ecmascript("let x = {}\n/abc/;", SourceKind::Script, None).is_err());
}

#[test]
fn asi_after_block_bodied_arrows_starts_regexp_statements() {
    for source in [
        "const f = async x => {x}\n/p/.test('p')",
        "const f = (x) => {} /*\r\n*/ /p/.test('p')",
        "const f = condition => x => {}\n/p/.test('p')",
        "const f = true ? () => {} : () => {}\n/p/.test('p')",
        "if (true) x => {}\n/p/.test('p')",
        "function f() { const g = x => {}\nreturn /p/.test('p') } f()",
        "function* g() { const f = x => async y => {}\n/p/.test('p')\nyield /p/ } g().next().value.test('p')",
    ] {
        let result = Context::new().eval_ecmascript(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn block_bodied_arrows_only_end_slash_statements_at_a_line_break() {
    for source in [
        "const f = (() => {})\n/ 2;",
        "const f = () => {}\n, g = /p/;",
        "const values = [() => {}, /p/];",
        "consume(() => {}, /p/);",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "const f = () => {} /p/;",
        "const f = () => {}\n/ 2;",
        "for (let f = () => {}\n/p/; false; ) {}",
        "const values = [() => {}\n/p/];",
        "consume(() => {}\n/p/);",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn asi_starts_a_declaration_or_block_before_a_regexp() {
    for source in [
        "let value = 1\nfunction empty() {} /x/.test('x')",
        "let value = 1/*\n*/async function empty() {} /x/.test('x')",
        "let value = {}\nclass Empty {} /x/.test('x')",
        "let value = 1\n{} /x/.test('x')",
        "let value = 1\n// A new statement follows.\n{} /x/.test('x')",
        "let value = 1; value++\n{} /x/.test('x')",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }

    for source in [
        "function f() { return\n{} /x/.test('x') }",
        "function f() { return\nfunction g() {} /x/.test('x') }",
        "function* f() { yield\n{} /x/.test('x') }",
        "while (flag) { break\n/x/.test('x') }",
        "outer: while (flag) { continue outer/*\n*/ /x/.test('x') }",
        "let\nfunction g() {} /x/.test('x')",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }

    for source in [
        "const value = 1\nexport function empty() {} /x/.test('x')",
        "const value = 1\nexport default\nclass Empty {} /x/.test('x')",
        "const value = 1\nexport default\n/x/.test('x')",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn line_breaks_do_not_turn_expression_bodies_into_statement_blocks() {
    for source in [
        "const value = function()\n{} / 2; typeof value === 'number'",
        "const value = function\nasync() {} / 2; typeof value === 'number'",
        "const value = class Inner\n{} / 2; typeof value === 'number'",
        "const value = class\nasync {} / 2; typeof value === 'number'",
        "const value = class extends\nclass {} {} / 2; typeof value === 'number'",
        "const source = { value: 6 }; let\n{ value } = source; value / 2 === 3",
        "const source = { break: 6 }; source.break\n/ 2 === 3",
        "const source = { default: 6 }; source.default\n/ 2 === 3",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn uninitialized_var_bindings_can_be_followed_by_regexp_statements() {
    for source in [
        "var local\n/x/.test('x')",
        "var first, second /*\r\n*/ /x/.test('x')",
        "var first = 1, second\u{2028}/x/.test('x')",
        "var { x = /x/ } = {}, [y = 1] = [], last\n/x/.test('x')",
        "var outer = function()\n{ var inner\n/x/.test('x') }, last\n/x/.test('x')",
        "var outer = class\nNamed\nextends\nObject\n{}, last\n/x/.test('x')",
        "if (true) var local\n/x/.test('x')",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }

    let module = "export var first = 1, second\n/x/.test('x')";
    assert!(compile_ecmascript(module, SourceKind::Module, None).is_ok());
}

#[test]
fn var_initializers_and_for_headers_keep_their_slash_grammar() {
    for source in [
        "var first, last = 12\n/ 2; last === 6",
        "var first = 1\nvalue, end\n/ 2",
        "var first = 1\nof, end\n/ 2",
        "var first = let\nasync, end\n/ 2",
        "var first = value++\n(1, end), value\n/ 2",
        "function* g() { var first = yield\nvalue, end\n/ 2; }",
        "function* g() { var first = flag ? yield\n: 0, last\n/x/.test('x'); }",
        "for (var first = 12\n/ 2; false;) {}",
        "for (var first\n; /x/.test('x');) {}",
        "for (var { first } of /x/) {}",
        "if (false) let\nvalue\n/ 2",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }

    for source in [
        "var local /x/.test('x')",
        "var local = 1\n/x/.test('x')",
        "var { local }\n/x/.test('x')",
        "for (var local\n/x/.test('x');;) {}",
        "for (var local = 1, last\n/x/.test('x');;) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn uninitialized_let_bindings_in_statement_lists_allow_a_regexp_statement() {
    for source in [
        "let local\n/x/.test('x')",
        "let first = 1\n, last\n/x/.test('x')",
        "let { value } = {}, last /*\n*/ /x/.test('x')",
        "1\nlet first, last\n/x/.test('x')",
        "let first = 1\nlet second\n/x/.test('x')",
        "let first = 12\n/ 2; first === 6",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }
    for source in [
        "switch (value) { case choose ? 1 : 2: let\nlast\n/x/.test('x'); }",
        "switch (value) { default: let\nlast\n/x/.test('x'); }",
        "function f() { let\nlast\n/x/.test('x'); }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    let export = "export let first = 1, last\n/x/.test('x')";
    assert!(compile_ecmascript(export, SourceKind::Module, None).is_ok());
}

#[test]
fn contextual_let_expressions_and_for_heads_keep_division() {
    for source in [
        "let / 2",
        "object.let\nvalue, last\n/ 2",
        "if (flag) let\nvalue, last\n/ 2",
        "if (flag) value; else let\nvalue, last\n/ 2",
        "while (flag) let\nvalue, last\n/ 2",
        "label: let\nvalue, last\n/ 2",
        "switch (value) { case 0: label: let\nvalue, last\n/ 2 }",
        "for (let first = 12\n/ 2; false;) {}",
        "for (let first\n; /x/.test('x');) {}",
        "for (let { first } of /x/) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "let local /x/.test('x')",
        "let { local }\n/x/.test('x')",
        "for (let local\n/x/.test('x');;) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn a_do_while_condition_ends_the_statement_before_a_let_declaration() {
    for source in [
        "do {} while (false)\nlet local\n/x/.test('x')",
        "do 0; while (false) let local\n/x/.test('x')",
        "do 0\nwhile (false)\nlet local\n/x/.test('x')",
        "do do {} while (false) while (false)\nlet local\n/x/.test('x')",
        "do while (false); while (false)\nlet local\n/x/.test('x')",
        "do label: while (false); while (false)\nlet local\n/x/.test('x')",
        "do if (false) while (false); else while (false); while (false)\nlet local\n/x/.test('x')",
        "do { do {} while (false) } while (false)\nlet local\n/x/.test('x')",
    ] {
        let result = Context::new().eval(source);
        assert!(
            matches!(result, Ok(Value::Bool(true))),
            "{source}: {result:?}"
        );
    }
    let module = "do {} while (false) export let local\n/x/.test('x')";
    assert!(compile_ecmascript(module, SourceKind::Module, None).is_ok());
}

#[test]
fn ordinary_while_headers_still_require_a_single_body_statement() {
    for source in [
        "while (false) let\nvalue, last\n/ 2",
        "do {} while (false) while (false) let\nvalue, last\n/ 2",
        "do while (false) let\nwhile (false)\nvalue, last\n/ 2",
        "object.do(); while (false) let\nvalue, last\n/ 2",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    assert!(
        compile_ecmascript(
            "while (false) let local\n/x/.test('x')",
            SourceKind::Script,
            None
        )
        .is_err()
    );
}
