use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn legacy_literals_have_annex_b_values_in_sloppy_scripts() {
    let result = Context::new().eval(
        r#"
        012 === 10 && 09 === 9 &&
        '\377' === '\xff' && '\400' === ' 0' && '\0123' === '\n3' &&
        '\08' === '\x008' && '\09' === '\x009' && '\8\9' === '89' &&
        ({ 012: '\1', '\8': 9 })[10] === '\x01'
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn strict_code_rejects_legacy_literals_in_values_and_property_names() {
    for source in [
        r#"'use strict'; 012"#,
        r#"'use strict'; 08.5"#,
        r#"'use strict'; 09e1"#,
        r#"'use strict'; '\400'"#,
        r#"'use strict'; '\8'"#,
        r#"'use strict'; '\08'"#,
        r#"'use strict'; ({ 012: 1 })"#,
        r#"'use strict'; ({ '\9'() {} })"#,
        r#"'use strict'; let { 09: a } = x"#,
        r#"'use strict'; let f = () => '\3'"#,
        r#"'use strict'; function f() { return '\1'; }"#,
        r#"function f() { 'use strict'; return 012; }"#,
        r#"class A { '\8' = 1; }"#,
        r#"class A { 012() {} }"#,
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        r#"012"#,
        r#"'\8'"#,
        r#"import x from '\2';"#,
        r#"export * from '\9';"#,
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
}

#[test]
fn strict_directives_cover_their_whole_prologue_and_only_actual_directives() {
    for source in [
        r#"'\1'; 'use strict';"#,
        r#"'\9'; 'another directive'; "use strict";"#,
        r#"function f() { '\8'; 'use strict'; }"#,
    ] {
        let err = compile(source, SourceKind::Script, None).unwrap_err();
        assert!(
            format!("{err:?}").contains("strict directive prologue"),
            "{source}: {err:?}"
        );
    }
    for source in [
        r#"'use strict'; 0; 0.1; 0e1; 0o7; 0b01; 0x08; '\0'; '\x08'; '\u0038';"#,
        r#"'\0'; 'use strict'; 0;"#,
        r#"'\1' + ''; 'use strict'; '\8';"#,
        r#"'\1'; ('use strict'); 012;"#,
        r#"'\1'; 'use\x20strict'; 012;"#,
        r#"{ 'use strict'; '\1'; 012; }"#,
        r#"function f() { 'use strict'; } '\1'; 012;"#,
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}
