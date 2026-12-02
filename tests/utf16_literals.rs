use baby_js::{
    Expr, SourceKind, Stmt, Utf16LiteralKind, compile_ecmascript,
    compile_ecmascript_with_utf16_literals,
};

#[test]
fn isolated_surrogates_remain_distinct_from_replacement_and_astral_characters() {
    let source = r#"'😀'; '\uD800a\u{DC02}\uFFFD\uD83D\uDE00'; '\uD83D\
\uDE00'; '\u{DC00}\uD800';"#;
    let (_, literals) =
        compile_ecmascript_with_utf16_literals(source, SourceKind::Script, None).unwrap();
    assert_eq!(literals.len(), 2);
    assert_eq!(literals[0].kind, Utf16LiteralKind::String);
    assert_eq!(literals[0].start, 5);
    assert_eq!(
        literals[0].code_units.as_ref(),
        [0xd800, b'a' as u16, 0xdc02, 0xfffd, 0xd83d, 0xde00]
    );
    let spelling: String = source
        .chars()
        .skip(literals[0].start as usize)
        .take((literals[0].end - literals[0].start) as usize)
        .collect();
    assert_eq!(spelling, r#"'\uD800a\u{DC02}\uFFFD\uD83D\uDE00'"#);
    assert_eq!(literals[1].code_units.as_ref(), [0xdc00, 0xd800]);
}

#[test]
fn template_chunks_and_nested_literals_are_preserved_in_source_order() {
    let source = r"tag`a\uD800${'\uDC00' + `\u{D801}`}b\uDC01`; tag`\uD800\uX`;";
    let (body, literals) =
        compile_ecmascript_with_utf16_literals(source, SourceKind::Script, None).unwrap();
    assert_eq!(literals.len(), 4);
    use Utf16LiteralKind::{String, TemplateChunk};
    assert_eq!(
        literals
            .iter()
            .map(|literal| literal.kind)
            .collect::<Vec<_>>(),
        [TemplateChunk, String, TemplateChunk, TemplateChunk]
    );
    assert!(literals.windows(2).all(|pair| pair[0].end < pair[1].start));
    assert_eq!(literals[0].code_units.as_ref(), [b'a' as u16, 0xd800]);
    assert_eq!(literals[1].code_units.as_ref(), [0xdc00]);
    assert_eq!(literals[2].code_units.as_ref(), [0xd801]);
    assert_eq!(literals[3].code_units.as_ref(), [b'b' as u16, 0xdc01]);
    let [
        Stmt::Expr(Expr::TaggedTemplate { segments, .. }),
        Stmt::Expr(Expr::TaggedTemplate {
            segments: invalid, ..
        }),
    ] = body.as_slice()
    else {
        panic!("unexpected AST: {body:?}");
    };
    assert_eq!(segments[0].raw.as_ref(), r"a\uD800");
    assert_eq!(segments[1].raw.as_ref(), r"b\uDC01");
    assert!(invalid[0].cooked.is_none());
    assert_eq!(invalid[0].raw.as_ref(), r"\uD800\uX");
}

#[test]
fn module_requests_and_attributes_reference_their_ast_items() {
    use Utf16LiteralKind::{ModuleAttributeKey, ModuleAttributeValue, ModuleSpecifier};
    let source = r#"
        'directive';
        import '\uD800' with { "\uD801": "\uDC01", "\uD802": "\uDC02", "\uFFFD": "unchanged" };
        export * from '\uDC00';
        import source name from '\uD803';
    "#;
    let (_, literals) =
        compile_ecmascript_with_utf16_literals(source, SourceKind::Module, Some(3)).unwrap();
    assert_eq!(literals.len(), 7);
    assert_eq!(
        literals
            .iter()
            .map(|literal| (literal.kind, literal.code_units[0]))
            .collect::<Vec<_>>(),
        [
            (ModuleSpecifier { statement: 1 }, 0xd800),
            (
                ModuleAttributeKey {
                    statement: 1,
                    attribute: 0
                },
                0xd801
            ),
            (
                ModuleAttributeValue {
                    statement: 1,
                    attribute: 0
                },
                0xdc01
            ),
            (
                ModuleAttributeKey {
                    statement: 1,
                    attribute: 1
                },
                0xd802
            ),
            (
                ModuleAttributeValue {
                    statement: 1,
                    attribute: 1
                },
                0xdc02
            ),
            (ModuleSpecifier { statement: 2 }, 0xdc00),
            (ModuleSpecifier { statement: 3 }, 0xd803),
        ],
    );
    assert!(compile_ecmascript(source, SourceKind::Module, None).is_ok());
}

#[test]
fn attributes_and_quoted_module_names_follow_their_own_utf16_rules() {
    let duplicate = r#"import 'x' with { "\uD800": "first", "\u{D800}": "duplicate" };"#;
    assert!(compile_ecmascript(duplicate, SourceKind::Module, None).is_err());
    let quoted = r#"import { "\uD800" as value } from 'x';"#;
    assert!(compile_ecmascript_with_utf16_literals(quoted, SourceKind::Module, None).is_err());
    let paired = r#"import { "\uD83D\uDE00" as value } from 'x';"#;
    let (_, literals) =
        compile_ecmascript_with_utf16_literals(paired, SourceKind::Module, None).unwrap();
    assert!(literals.is_empty());
}
