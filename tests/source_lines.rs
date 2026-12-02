use baby_js::{Context, SourceKind, Value, compile};

#[test]
fn each_line_terminator_ends_single_line_comments_and_counts_for_asi() {
    for line in ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"] {
        let source = format!(
            "'first'/* long comment{line}*/'second'\n\
             var total = 1; // line comment{line}\
             total += 2; total"
        );
        let result = Context::new().eval(&source);
        assert!(
            matches!(result, Ok(Value::Number(3.0))),
            "{line:?}: {result:?}"
        );

        assert!(
            compile(&format!("// comment{line}@"), SourceKind::Script, None).is_err(),
            "{line:?}"
        );
    }
}

#[test]
fn strings_and_regexp_literals_follow_their_line_terminator_rules() {
    for line in ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"] {
        let source = format!("'a\\{line}b'");
        let result = Context::new().eval(&source);
        assert!(
            matches!(result, Ok(Value::String(ref value)) if value.as_ref() == "ab"),
            "{line:?}: {result:?}"
        );
        let source = format!("'a{line}b'");
        assert_eq!(
            compile(&source, SourceKind::Script, None).is_ok(),
            matches!(line, "\u{2028}" | "\u{2029}"),
            "{line:?}"
        );
        for regexp in [
            format!("/a{line}b/"),
            format!("/a\\{line}b/"),
            format!("/[a{line}b]/"),
            format!("/[a\\{line}b]/"),
        ] {
            assert!(
                compile(&regexp, SourceKind::Script, None).is_err(),
                "{regexp:?}"
            );
        }
    }
}

#[test]
fn hashbang_is_restricted_to_the_start_of_script_and_module_text() {
    for kind in [SourceKind::Script, SourceKind::Module] {
        for source in [
            "#!",
            "#! /usr/bin/env babyjs",
            "#! /usr/bin/env babyjs\nconst value = 1;",
            "#!comment\rconst value = 1;",
            "#!comment\u{2028}const value = 1;",
            "#!comment\u{2029}const value = 1;",
        ] {
            assert!(compile(source, kind, None).is_ok(), "{kind:?} {source:?}");
        }
        for source in [
            " #!",
            "\n#!comment",
            "\u{feff}#!",
            "/* preceding */#!",
            "#! first\n#! second",
            "const text = `${#! excluded\n0}`;",
        ] {
            assert!(compile(source, kind, None).is_err(), "{kind:?} {source:?}");
        }
    }
}

#[test]
fn html_like_comments_apply_to_scripts_only() {
    for source in [
        "<!-- opens\rconst value = 1;",
        "\u{2028} --> closing comment",
        "/*\u{2029}*/ --> closing comment",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source:?}"
        );
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source:?}"
        );
    }
    assert!(compile("const value = 0<!--counter;", SourceKind::Module, None).is_ok());
}
