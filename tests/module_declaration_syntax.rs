use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn module_imports_validate_the_local_binding() {
    for source in [
        "import {eval} from 'a';",
        "import {x as arguments} from 'a';",
        "import {x as default} from 'a';",
        "import {x as 'alias'} from 'a';",
        "import {'remote'} from 'a';",
        "import await from 'a';",
        "import * as let from 'a';",
        "import x {y} from 'a';",
        "import x, from 'a';",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "import x, {default as named, eval as evaluate} from 'a';",
        "import x, * as namespace from 'a';",
        "import {'two words' as value} from 'a';",
        r"import {cl\u0061ss as importedClass} from 'a';",
        "import {arguments as args} from 'a'; export {args};",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn module_exports_require_unique_names_and_resolvable_local_bindings() {
    for source in [
        "export {x};",
        "export {Number};",
        "export {x}; { let x = 1; }",
        "export {x}; function f() { var x; }",
        "export {'x' as y}; var x = 0;",
        "export {x}; export {x}; var x = 0;",
        "export {x as y}; export * as y from 'a'; var x = 0;",
        "export default 1; export * as default from 'a';",
        r#"export {x as "\u0061"}; export {x as a}; var x = 0;"#,
        "export default class Named {} let Named;",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "export {x}; { var x = 1; }",
        "export {x}; if (condition) { var x; }",
        "export {x}; for (var x of source) {}",
        "export {x}; let {key: x} = source;",
        "export {x}; export default class x {} if (condition) {}",
        "export default class {} if (condition) {}",
        "export {x as y} from 'a'; export * from 'b'; export * from 'c';",
        "export {'two words' as 'encoded'} from 'a';",
        "export * as 'Everything' from 'a';",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn module_export_names_must_be_well_formed_utf16() {
    for source in [
        r#"import {"\uD800" as x} from 'a';"#,
        r#"export {"\uDC00"} from 'a';"#,
        r#"export {"x" as "\uD800\u0061"} from 'a';"#,
        r#"export * as "\u{D800}" from 'a';"#,
        r#"var x; export {x as "\uDC00"};"#,
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        r#"import {"\uD83C\uDF19" as x} from 'a';"#,
        r#"export {"\u{D83C}\u{DF19}" as "🌙"} from 'a';"#,
        "export {'\\uD83C\\\n\\uDF19'} from 'a';",
        r#"var x; export {x as "\uFFFD"};"#,
        r#"let ordinary = "\uD800";"#,
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
    let result = Context::new().eval(
        r#"'\uD83C\uDF19' === '🌙' && '\u{D83C}\u{DF19}' === '🌙' &&
            '\uD83C\u0061' === String.fromCharCode(0xD83C, 0x61)"#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
