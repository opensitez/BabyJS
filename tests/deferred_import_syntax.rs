use baby_js::{SourceKind, Stmt, compile};

#[test]
fn deferred_imports_keep_their_phase_and_only_bind_the_namespace() {
    let body = compile(
        "import defer * as ns1 from 'first'; import defer * as ns2 from 'second'; import defer from 'third';",
        SourceKind::Module,
        None,
    )
    .unwrap();
    let [
        Stmt::ImportDeferred(first, ns1),
        Stmt::ImportDeferred(second, ns2),
        Stmt::Import(third, names),
    ] = body.as_slice()
    else {
        panic!("expected two deferred requests and an ordinary default import");
    };
    assert_eq!((&**first, &**ns1), ("first", "ns1"));
    assert_eq!((&**second, &**ns2), ("second", "ns2"));
    assert_eq!(&**third, "third");
    assert_eq!((&*names[0].0, &*names[0].1), ("default", "defer"));
}

#[test]
fn deferred_namespace_bindings_follow_module_early_errors() {
    for source in [
        "import defer * as x from 'lib'; let x;",
        "import defer * as x from 'lib'; import defer * as x from 'other';",
        "import defer * as arguments from 'lib';",
        "import defer * x from 'lib';",
        r"import d\u0065fer * as x from 'lib';",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
}
