use baby_js::{Context, Control, SourceKind, Stmt, Vm, compile_ecmascript, execute};

#[test]
fn source_phase_import_preserves_its_distinct_request_and_local_binding() {
    let source = r"
        import source from 'evaluation';
        import source from from 'source-phase';
        import
        source
        sourced from 'newline';
        export {from as moduleSource, sourced};
    ";
    let body = compile_ecmascript(source, SourceKind::Module, Some(12)).unwrap();
    let [
        Stmt::Import(evaluation, ordinary),
        Stmt::ImportSource(source, from),
        Stmt::ImportSource(newline, sourced),
        Stmt::Export(_, exports),
    ] = body.as_slice()
    else {
        panic!("unexpected module AST: {body:?}");
    };
    assert_eq!(
        (&**evaluation, &*ordinary[0].0, &*ordinary[0].1),
        ("evaluation", "default", "source")
    );
    assert_eq!((&**source, &**from), ("source-phase", "from"));
    assert_eq!((&**newline, &**sourced), ("newline", "sourced"));
    assert_eq!((&*exports[0].0, &*exports[0].1), ("from", "moduleSource"));
}

#[test]
fn source_phase_import_enforces_module_binding_and_contextual_keyword_rules() {
    for source in [
        r"import sou\u0072ce x from 'source';",
        r"import source x fr\u006fm 'source';",
        "import source * as x from 'source';",
        "import source await from 'source';",
        "import source x from 'source'; let x;",
        "import source x from 'source'; function* x() {}",
        "import source x from 'source'; import x from 'evaluation';",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    let ordinary = r"import sou\u0072ce from 'evaluation'; import source \u0078 from 'source';";
    assert!(compile_ecmascript(ordinary, SourceKind::Module, None).is_ok());
    assert!(
        compile_ecmascript("import source x from 'source';", SourceKind::Script, None).is_err()
    );
}

#[test]
fn source_phase_import_needs_a_module_host() {
    let body =
        compile_ecmascript("import source x from 'source';", SourceKind::Module, None).unwrap();
    let mut context = Context::new();
    let global = Vm::global(&context).clone();
    assert!(
        matches!(execute(&mut context, &body, &global), Err(Control::Bail(message))
        if message.contains("source-phase import requires module host support"))
    );
}
