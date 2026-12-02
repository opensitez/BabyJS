use baby_js::{Context, Control, SourceKind, Stmt, Vm, compile_ecmascript, execute};

#[test]
fn imported_literal_star_and_namespace_have_distinct_ast_forms() {
    let source = r#"
        import main, {"*" as item, named as other} from 'named';
        import keep, * as space from 'namespace';
        import 'side-effects';
        import {} from 'empty';
        export {item as "*"};
    "#;
    let program = compile_ecmascript(source, SourceKind::Module, Some(13)).unwrap();
    let [
        Stmt::ImportWithStarName(named, names),
        Stmt::Import(namespace, namespace_bindings),
        Stmt::Import(side_effect, no_bindings),
        Stmt::Import(empty, empty_bindings),
        Stmt::Export(_, local_export),
    ] = program.as_slice()
    else {
        panic!("unexpected module AST: {program:?}");
    };
    assert_eq!((&**named, &**namespace), ("named", "namespace"));
    assert_eq!((&*names[0].0, &*names[0].1), ("default", "main"));
    assert_eq!((&*names[1].0, &*names[1].1), ("*", "item"));
    assert_eq!((&*names[2].0, &*names[2].1), ("named", "other"));
    assert_eq!(
        (&*namespace_bindings[1].0, &*namespace_bindings[1].1),
        ("*", "space")
    );
    assert_eq!((&**side_effect, &**empty), ("side-effects", "empty"));
    assert!(no_bindings.is_empty() && empty_bindings.is_empty());
    assert_eq!((&*local_export[0].0, &*local_export[0].1), ("item", "*"));
}

#[test]
fn literal_star_reexports_are_distinct_from_forwarding_all_names() {
    let source = r#"
        export {"\u002a" as namedStar, name as other} from 'named';
        export * from 'all';
        export * as "*" from 'namespace' with { type: "json" };
    "#;
    let program = compile_ecmascript(source, SourceKind::Module, Some(13)).unwrap();
    let [
        Stmt::ExportFromWithStarName(named, names),
        Stmt::ExportFrom(all, all_names),
        Stmt::ModuleAttributes(namespace, attributes),
    ] = program.as_slice()
    else {
        panic!("unexpected module AST: {program:?}");
    };
    assert_eq!((&**named, &**all), ("named", "all"));
    assert_eq!((&*names[0].0, &*names[0].1), ("*", "namedStar"));
    assert_eq!((&*names[1].0, &*names[1].1), ("name", "other"));
    assert_eq!((&*all_names[0].0, &*all_names[0].1), ("*", "*"));
    assert!(
        matches!(namespace.as_ref(), Stmt::ExportNamespaceAsStar(from) if from.as_ref() == "namespace")
    );
    assert_eq!((&*attributes[0].0, &*attributes[0].1), ("type", "json"));
}

#[test]
fn literal_star_bindings_and_export_names_still_get_early_errors() {
    for source in [
        r#"import {"*" as item} from 'named'; let item;"#,
        r#"import {"*" as item} from 'named' with {}; var item;"#,
        r#"const item = 1; export {item as "*"}; export * as "*" from 'namespace';"#,
        r#"export * as "*" from 'namespace'; export {"*"} from 'named';"#,
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn literal_star_requests_need_a_module_host_that_understands_their_names() {
    for source in [
        r#"import {"*" as item} from 'named';"#,
        r#"export {"*"} from 'named';"#,
        r#"export * as "*" from 'namespace';"#,
    ] {
        let body = compile_ecmascript(source, SourceKind::Module, None).unwrap();
        let mut context = Context::new();
        let global = Vm::global(&context).clone();
        assert!(
            matches!(execute(&mut context, &body, &global), Err(Control::Bail(message))
            if message.contains("literal '*' module name requires module host support"))
        );
    }
}
