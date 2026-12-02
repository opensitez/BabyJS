use baby_js::{Context, Control, SourceKind, Stmt, Vm, compile_ecmascript, execute};

#[test]
fn static_module_attributes_preserve_static_requests_and_literal_values() {
    let source = r#"
        import data from './sample.json' with { type: "json", mode: "test", };
        export { data };
        export * from './other.js' with {};
        import defer * as namespace from './deferred.js' with { 'data-kind': "text" };
    "#;
    let program = compile_ecmascript(source, SourceKind::Module, Some(11)).unwrap();
    let [
        Stmt::ModuleAttributes(import, attributes),
        Stmt::Export(_, _),
        Stmt::ModuleAttributes(reexport, empty),
        Stmt::ModuleAttributes(deferred, _),
    ] = program.as_slice()
    else {
        panic!("unexpected program {program:?}");
    };
    assert!(matches!(import.as_ref(), Stmt::Import(path, _) if path.as_ref() == "./sample.json"));
    assert!(matches!(reexport.as_ref(), Stmt::ExportFrom(..)));
    assert!(matches!(deferred.as_ref(), Stmt::ImportDeferred(..)));
    assert!(empty.is_empty());
    assert_eq!(attributes[0].0.as_ref(), "type");
    assert_eq!(attributes[0].1.as_ref(), "json");
    assert_eq!(attributes[1].0.as_ref(), "mode");
}

#[test]
fn static_module_attributes_require_unique_keys_and_string_values() {
    for source in [
        r#"import './a' with { type: "json", "type": "text" };"#,
        r#"export * from './a' with { ty\u0070e: "json", "type": "text" };"#,
        "import './a' with { type: true };",
        "import './a' with { type: 'json' + '' };",
        "import './a' with { #type: 'json' };",
        "import './a' with { 0: 'json' };",
        "import './a' with { , };",
        "let data; export {data} with { type: 'json' };",
        "import data from './a' with {}; let data;",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript("import './a' with {};", SourceKind::Script, None).is_err());
    assert!(
        compile_ecmascript(
            "export {thing as name} from './a' with {default: 'string'};",
            SourceKind::Module,
            None,
        )
        .is_ok()
    );
}

#[test]
fn static_import_attributes_need_a_module_host() {
    let program = compile_ecmascript("import './a' with {};", SourceKind::Module, None).unwrap();
    let mut context = Context::new();
    let global = Vm::global(&context).clone();
    let result = execute(&mut context, &program, &global);
    assert!(matches!(result, Err(Control::Bail(message))
        if message.contains("module host support")));
}
