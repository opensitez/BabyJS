use baby_js::{Context, SourceKind, Value, compile_ecmascript};

#[test]
fn sloppy_labelled_declarations_use_the_statement_list_function_binding() {
    let source = r#"
        const early = top();
        lead: second: function top() { return 42; }

        let later;
        {
          function local() { return 1; }
          last: function local() { return 2; }
          later = local();
        }
        early === 42 && later === 2
    "#;
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn labelled_functions_keep_annex_b_early_errors() {
    for source in [
        "'use strict'; label: function f() {}",
        "label: function* f() {}",
        "label: async function f() {}",
        "if (p) label: function f() {}",
        "for (;;) label: function f() {}",
        "while (p) first: second: function f() {}",
        "with (obj) label: function f() {}",
        "label: function f() { break label; }",
        "label: label: function f() {}",
        "{ let f; label: function f() {} }",
    ] {
        assert!(
            compile_ecmascript(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(compile_ecmascript("label: function f() {}", SourceKind::Module, None).is_err());
}
