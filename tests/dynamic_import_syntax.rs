use baby_js::{Context, Expr, SourceKind, Stmt, Value, compile_ecmascript};

#[test]
fn module_import_expressions_keep_their_distinct_syntax_trees() {
    let program = compile_ecmascript(
        "import('./regular'); import.defer('./deferred', {}); import.source('./source'); import.meta;",
        SourceKind::Module,
        None,
    )
    .unwrap();
    assert!(matches!(
        program.as_slice(),
        [
            Stmt::Expr(Expr::ImportCall(args)),
            Stmt::Expr(Expr::ImportDeferredCall(deferred_args)),
            Stmt::Expr(Expr::ImportSourceCall(_)),
            Stmt::Expr(Expr::ImportMeta),
        ] if args.len() == 1 && deferred_args.len() == 2
    ));
    for source in [
        "import.defer('', {},);",
        "import.source(('first', 'second'));",
        "const f = async () => await import.defer('');",
        "if (predicate) import.source('');",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    for source in [
        "new import.meta;",
        "import.meta.property = 1;",
        "function f() { return import.meta; }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn module_import_expressions_validate_their_goal_and_arguments() {
    for source in [
        "import.defer();",
        "import.defer(...sources);",
        "import.defer('', {}, {});",
        "new import.defer('');",
        "import.source();",
        "import.source('',);",
        "import.source('', {});",
        "import.source(...sources);",
        "new import.source('');",
        "import.source.unknown;",
        r"import.s\u006furce('');",
        r"import.d\u0065fer('');",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        r"import.m\u0065ta;",
        r"imp\u006frt.meta;",
        "import.meta = 1;",
        "for (import.meta of source) {}",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript("import.meta", SourceKind::Script, None).is_err());
}

#[test]
fn phase_execution_reports_that_a_module_host_is_required() {
    let mut context = Context::new();
    for source in ["import.defer('name')", "import.source('name')"] {
        let Value::Promise(import) = context.eval(source).unwrap() else {
            panic!("expected an import promise");
        };
        context.run_jobs(100).unwrap();
        assert!(matches!(
            import.result(),
            Some(Err(reason)) if reason.to_string().starts_with("TypeError:")
        ));
    }
}
