mod regexp_literal;
mod source_text;

use source_text::{DefinitionSpan, ParsedDefinition};
pub(crate) use source_text::{ParsedSource, parsed_class_source, parsed_function_source};

pub(crate) use regexp_literal::{
    LegacyClassItem, PatternAnalysis, REGEXP_I, REGEXP_M, REGEXP_S, RuntimeUnicodeProperty,
    SetClass, SetOperand, SetOperation, UnicodeSetSource, read_legacy_class, read_legacy_octal,
    read_regexp_modifiers, runtime_unicode_property,
};

use std::{collections::HashSet, rc::Rc};

use icu_properties::{
    CodePointSetData,
    props::{IdContinue, IdStart},
};

use num_bigint::BigUint;

use crate::num_to_str;

/// The input grammar used to compile source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    Script,
    Module,
}

/// Compile source text with BabyJS's top-level return and classic await extensions.
/// The optional embedder-assigned ID is used for diagnostics.
pub fn compile(
    source: &str,
    kind: SourceKind,
    source_id: Option<u32>,
) -> Result<Vec<Stmt>, String> {
    compile_source(
        source,
        kind,
        source_id,
        Instrumentation::default(),
        Grammar::BabyJs,
        LiteralMode::Compatibility,
    )
}

/// Compile source text using the ECMAScript Script or Module grammar goal.
pub fn compile_ecmascript(
    source: &str,
    kind: SourceKind,
    source_id: Option<u32>,
) -> Result<Vec<Stmt>, String> {
    compile_source(
        source,
        kind,
        source_id,
        Instrumentation::default(),
        Grammar::EcmaScript,
        LiteralMode::Compatibility,
    )
}

/// The parsed role of a string containing isolated UTF-16 surrogates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Utf16LiteralKind {
    String,
    TemplateChunk,
    ModuleSpecifier { statement: usize },
    ModuleAttributeKey { statement: usize, attribute: usize },
    ModuleAttributeValue { statement: usize, attribute: usize },
}

/// Exact cooked UTF-16 for a literal that cannot be represented in Rust UTF-8.
/// Source offsets count characters, with an exclusive end. String ranges
/// include their quotes, and template chunk ranges exclude their delimiters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utf16Literal {
    pub start: u32,
    pub end: u32,
    pub kind: Utf16LiteralKind,
    pub code_units: Rc<[u16]>,
}

/// Compile standard ECMAScript and return sparse metadata for string literals
/// or cooked template chunks that cannot be stored losslessly in the AST's
/// UTF-8 strings. Ordinary text and template raw text already preserve all
/// their code units. An invalid tagged escape has no cooked value.
///
/// Ordinary string expressions with isolated surrogates use
/// [Expr::Utf16String], which allows the VM host to construct exact strings.
/// Cooked template chunks and quoted property names also carry exact code
/// units through the AST.
///
/// Module metadata indexes the returned top-level statements and their
/// attribute lists. Literal metadata is returned in source order.
pub fn compile_ecmascript_with_utf16_literals(
    source: &str,
    kind: SourceKind,
    source_id: Option<u32>,
) -> Result<(Vec<Stmt>, Vec<Utf16Literal>), String> {
    let mut literals = Vec::new();
    let body = compile_source(
        source,
        kind,
        source_id,
        Instrumentation::default(),
        Grammar::EcmaScript,
        LiteralMode::Metadata(&mut literals, None),
    )?;
    Ok((body, literals))
}

pub(crate) fn compile_module(source: &str) -> Result<(Vec<Stmt>, Vec<Utf16Literal>, bool), String> {
    let mut literals = Vec::new();
    let mut has_await = false;
    let body = compile_source(
        source,
        SourceKind::Module,
        None,
        Instrumentation::default(),
        Grammar::EcmaScript,
        LiteralMode::Metadata(&mut literals, Some(&mut has_await)),
    )?;
    Ok((body, literals, has_await))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grammar {
    BabyJs,
    EcmaScript,
}

#[derive(Default)]
pub(crate) struct EvalGrammar {
    pub strict: bool,
    pub new_target: bool,
    pub super_property: bool,
    pub super_call: bool,
    pub forbid_arguments: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum EvalSource<'a> {
    Utf8(&'a str),
    Utf16(&'a [u16]),
}

pub(crate) fn compile_eval(
    source: EvalSource<'_>,
    source_id: Option<u32>,
    mut instrumentation: Instrumentation,
    context: EvalGrammar,
) -> Result<(Vec<Stmt>, Vec<Rc<str>>), String> {
    let mut literals = Vec::new();
    let lexed = match source {
        EvalSource::Utf8(source) => lex_with_utf16(
            source,
            SourceKind::Script,
            SlashKeywords::default(),
            Some(&mut literals),
        )?,
        EvalSource::Utf16(source) => lex_utf16_source(source, SourceKind::Script, &mut literals)?,
    };
    let mut parser = Parser::new(lexed);
    if !literals.is_empty() {
        parser.utf16_literals = Some(Box::new(Utf16Literals {
            literals,
            module_statement: 0,
            exact: true,
        }));
    }
    instrumentation.strict_directives = true;
    parser.instrumentation = instrumentation;
    parser.script = source_id.unwrap_or(u32::MAX);
    parser.await_context = AwaitContext::Identifier;
    parser.directive_strict = context.strict;
    parser.new_target_allowed = context.new_target;
    parser.super_property_allowed = context.super_property;
    parser.super_call_allowed = context.super_call;
    parser.forbid_arguments = context.forbid_arguments;
    parser.private_references.push(Vec::new());
    let body = parser.program()?;
    source_text::retain(source, 0, parser.definition_spans);
    Ok((body, parser.private_references.pop().unwrap()))
}

pub(crate) fn compile_dynamic_function(
    parameters: &str,
    body: &str,
    is_async: bool,
    is_generator: bool,
    source_id: Option<u32>,
    mut instrumentation: Instrumentation,
) -> Result<(Rc<FuncDef>, Rc<str>), String> {
    let prefix = match (is_async, is_generator) {
        (false, false) => "function anonymous",
        (false, true) => "function* anonymous",
        (true, false) => "async function anonymous",
        (true, true) => "async function* anonymous",
    };
    let parameter_source = format!("({parameters}\n)");
    let body_source = format!("{{\n{body}\n}}");
    instrumentation.strict_directives = true;
    let parser = |source: &str, offset: usize, keywords| -> PR<Parser> {
        let mut tokens = lex_with_utf16(source, SourceKind::Script, keywords, None)?;
        if source_id.is_some() {
            tokens.offset_positions(offset as u32);
        }
        let mut parser = Parser::new(tokens);
        parser.script = source_id.unwrap_or(u32::MAX);
        parser.instrumentation = instrumentation;
        parser.new_target_allowed = true;
        Ok(parser)
    };

    // Parse the two regions independently so neither can consume tokens
    // supplied by the other or by its synthetic delimiters.
    let mut formals = parser(&parameter_source, prefix.len(), SlashKeywords::default())?;
    formals.await_context = if is_async {
        AwaitContext::Reserved
    } else {
        AwaitContext::Identifier
    };
    formals.yield_context = if is_generator {
        YieldContext::Reserved
    } else {
        YieldContext::Identifier
    };
    let (params, rest, prelude) = formals.params()?;
    if !formals.at_end() {
        return Err("unexpected token after dynamic function parameters".into());
    }

    let offset = prefix.len() + parameter_source.chars().count() + 1;
    let mut parser = parser(
        &body_source,
        offset,
        SlashKeywords {
            await_expr: is_async,
            yield_expr: is_generator,
        },
    )?;
    parser.await_context = if is_async {
        AwaitContext::Expression
    } else {
        AwaitContext::Identifier
    };
    parser.yield_context = if is_generator {
        YieldContext::Expression
    } else {
        YieldContext::Identifier
    };
    let (body, strict) = parser.function_block(&params, rest.as_ref(), &prelude)?;
    if !parser.at_end() {
        return Err("unexpected token after dynamic function body".into());
    }
    if strict && params.len() > 1 {
        Parser::check_unique_binding_names(params.iter(), std::iter::empty())?;
    }
    let source_offset = |offset: usize| {
        if source_id.is_some() {
            offset as u32
        } else {
            0
        }
    };
    source_text::retain(
        EvalSource::Utf8(&parameter_source),
        source_offset(prefix.len()),
        formals.definition_spans,
    );
    source_text::retain(
        EvalSource::Utf8(&body_source),
        source_offset(offset),
        parser.definition_spans,
    );
    Ok((
        Rc::new(FuncDef {
            params,
            rest,
            body: Parser::with_prelude(prelude, body),
            arrow: false,
            is_async,
            is_generator,
        }),
        format!("{prefix}{parameter_source} {body_source}").into(),
    ))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Instrumentation {
    pub branches: bool,
    pub sampling: bool,
    pub strict_directives: bool,
}

pub(crate) fn compile_standalone(
    source: &str,
    source_id: Option<u32>,
    mut instrumentation: Instrumentation,
    grammar: Grammar,
) -> Result<Vec<Stmt>, String> {
    instrumentation.strict_directives = true;
    compile_source(
        source,
        SourceKind::Script,
        source_id,
        instrumentation,
        grammar,
        LiteralMode::Exact,
    )
}

enum LiteralMode<'a> {
    Compatibility,
    Exact,
    Metadata(&'a mut Vec<Utf16Literal>, Option<&'a mut bool>),
}

fn compile_source(
    source: &str,
    kind: SourceKind,
    source_id: Option<u32>,
    instrumentation: Instrumentation,
    grammar: Grammar,
    literal_mode: LiteralMode<'_>,
) -> Result<Vec<Stmt>, String> {
    let mut literals = Vec::new();
    let exact = !matches!(literal_mode, LiteralMode::Compatibility);
    let capture = (exact || kind == SourceKind::Module).then_some(&mut literals);
    let keywords = SlashKeywords {
        await_expr: kind == SourceKind::Module || grammar == Grammar::BabyJs,
        yield_expr: false,
    };
    let mut parser = Parser::new(lex_with_utf16(source, kind, keywords, capture)?);
    if !literals.is_empty() {
        parser.utf16_literals = Some(Box::new(Utf16Literals {
            literals,
            module_statement: 0,
            exact,
        }));
    }
    parser.module = kind == SourceKind::Module;
    parser.using_allowed = parser.module;
    parser.abrupt.can_return = grammar == Grammar::BabyJs;
    parser.await_context = match (kind, grammar) {
        (SourceKind::Module, _) => AwaitContext::ModuleExpression,
        (SourceKind::Script, Grammar::BabyJs) => AwaitContext::Script,
        (SourceKind::Script, Grammar::EcmaScript) => AwaitContext::Identifier,
    };
    parser.script = source_id.unwrap_or(u32::MAX);
    parser.instrumentation = instrumentation;
    let body = parser.program()?;
    source_text::retain(EvalSource::Utf8(source), 0, parser.definition_spans);
    if let LiteralMode::Metadata(output, has_await) = literal_mode {
        if let Some(parsed) = parser.utf16_literals {
            *output = parsed.literals;
        }
        if let Some(output) = has_await {
            *output = parser.has_top_level_await;
        }
    }
    Ok(body)
}

// ─── Lexer ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum Tok {
    Num(f64),
    BigInt(Rc<BigUint>),
    Str(Rc<str>),
    /// Keep the uncommon large payload out of ordinary token storage.
    Tpl(Box<TemplateToken>),
    Id(Rc<str>),
    /// An escaped spelling that would otherwise be mistaken for syntax.
    EscapedWord(Rc<str>),
    P(&'static str),
    /// A regular expression literal, including its flags.
    Regex(Rc<str>),
    RegexUtf16(Rc<[u16]>),
    Eof,
}

#[derive(Clone, Debug)]
struct TemplateToken {
    // A template contains one more segment than substitutions.
    segments: Vec<TemplateSegment>,
    parts: Vec<Lexed>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LexemeDetail {
    Plain,
    EscapedIdentifier,
    UnpairedSurrogate,
}

#[derive(Clone, Debug)]
struct Token {
    t: Tok,
    /// A line break precedes the token (automatic semicolon insertion).
    nl: bool,
    /// This string's unescaped source spelling is a Use Strict Directive.
    use_strict: bool,
    detail: LexemeDetail,
    /// A literal form allowed only in non-strict scripts.
    legacy_literal: bool,
    /// The token's start, in chars of the source.
    at: u32,
}

fn punctuation(input: &[char]) -> Option<&'static str> {
    let (first, tail) = input.split_first()?;
    // Only look ahead among punctuators that start with `first`, longest first.
    Some(match first {
        '@' => "@",
        '{' => "{",
        '}' => "}",
        '(' => "(",
        ')' => ")",
        '[' => "[",
        ']' => "]",
        ';' => ";",
        ',' => ",",
        ':' => ":",
        '~' => "~",
        '<' => match tail {
            ['<', '=', ..] => "<<=",
            ['<', ..] => "<<",
            ['=', ..] => "<=",
            _ => "<",
        },
        '>' => match tail {
            ['>', '>', '=', ..] => ">>>=",
            ['>', '>', ..] => ">>>",
            ['>', '=', ..] => ">>=",
            ['>', ..] => ">>",
            ['=', ..] => ">=",
            _ => ">",
        },
        '+' => match tail {
            ['+', ..] => "++",
            ['=', ..] => "+=",
            _ => "+",
        },
        '-' => match tail {
            ['-', ..] => "--",
            ['=', ..] => "-=",
            _ => "-",
        },
        '*' => match tail {
            ['*', '=', ..] => "**=",
            ['*', ..] => "**",
            ['=', ..] => "*=",
            _ => "*",
        },
        '/' if tail.first() == Some(&'=') => "/=",
        '/' => "/",
        '%' if tail.first() == Some(&'=') => "%=",
        '%' => "%",
        '!' => match tail {
            ['=', '=', ..] => "!==",
            ['=', ..] => "!=",
            _ => "!",
        },
        '?' => match tail {
            ['?', '=', ..] => "??=",
            ['?', ..] => "??",
            // `a ?.5 : b` is a conditional with a fractional literal.
            ['.', rest @ ..] if !rest.first().is_some_and(char::is_ascii_digit) => "?.",
            _ => "?",
        },
        '=' => match tail {
            ['=', '=', ..] => "===",
            ['=', ..] => "==",
            ['>', ..] => "=>",
            _ => "=",
        },
        '.' => match tail {
            ['.', '.', ..] => "...",
            _ => ".",
        },
        '&' => match tail {
            ['&', '=', ..] => "&&=",
            ['&', ..] => "&&",
            ['=', ..] => "&=",
            _ => "&",
        },
        '|' => match tail {
            ['|', '=', ..] => "||=",
            ['|', ..] => "||",
            ['=', ..] => "|=",
            _ => "|",
        },
        '^' if tail.first() == Some(&'=') => "^=",
        '^' => "^",
        _ => return None,
    })
}

#[cfg(test)]
#[test]
fn punctuation_matches_the_longest_token_and_respects_optional_decimal() {
    for (input, expected) in [
        (">>>=2", ">>>="),
        (">>>2", ">>>"),
        (">>=2", ">>="),
        ("<<=2", "<<="),
        ("**=2", "**="),
        ("??=2", "??="),
        ("?.x", "?."),
        ("?.5", "?"),
        ("...xs", "..."),
    ] {
        let input: Vec<_> = input.chars().collect();
        assert_eq!(punctuation(&input), Some(expected), "{input:?}");
    }
}

fn starts(c: &[char], i: usize, s: &str) -> bool {
    let mut k = i;
    for ch in s.chars() {
        if c.get(k) != Some(&ch) {
            return false;
        }
        k += 1;
    }
    true
}

fn escape(
    c: &[char],
    mut i: usize,
    out: &mut String,
    detail: &mut LexemeDetail,
    surrogates: &mut LiteralSurrogates<'_>,
    source_surrogates: SourceSurrogates<'_>,
) -> Option<usize> {
    let d = *c.get(i)?;
    i += 1;
    match d {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        '0' => out.push('\0'),
        'b' => out.push('\u{8}'),
        'f' => out.push('\u{c}'),
        'v' => out.push('\u{b}'),
        '\n' | '\u{2028}' | '\u{2029}' => {}
        '\r' => {
            if c.get(i) == Some(&'\n') {
                i += 1;
            }
        }
        'x' | 'u' => {
            let (mut code, next) = if d == 'x' {
                fixed_hex_escape(c, i, 2)
            } else {
                unicode_escape(c, i)
            }?;
            i = next;
            if (0xd800..0xdc00).contains(&code)
                && let Some((value, next)) = surrogate_pair(c, i, code)
            {
                code = value;
                i = next;
            }
            if let Some(value) = char::from_u32(code) {
                out.push(value);
            } else {
                *detail = LexemeDetail::UnpairedSurrogate;
                surrogates.record(out.len(), code as u16);
                out.push('\u{fffd}');
            }
        }
        d => source_surrogates.push(d, i - 1, out, detail, surrogates),
    }
    Some(i)
}

// Annex B permits these escapes in non-strict quoted strings only. A single
// zero is an ordinary escape unless followed by another decimal digit.
fn legacy_string_escape(c: &[char], i: &mut usize) -> Option<char> {
    let first = *c.get(*i)?;
    if !first.is_ascii_digit() || (first == '0' && !c.get(*i + 1).is_some_and(char::is_ascii_digit))
    {
        return None;
    }
    *i += 1;
    if first > '7' {
        return Some(first);
    }
    let mut value = first as u8 - b'0';
    let extra_digits = if first <= '3' { 2 } else { 1 };
    for _ in 0..extra_digits {
        let Some(&d @ '0'..='7') = c.get(*i) else {
            break;
        };
        *i += 1;
        value = value * 8 + (d as u8 - b'0');
    }
    Some(char::from(value))
}

fn is_identifier_start(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphabetic() || matches!(ch, '_' | '$')
    } else {
        CodePointSetData::new::<IdStart>().contains(ch)
    }
}

fn is_identifier_continue(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')
    } else {
        matches!(ch, '\u{200c}' | '\u{200d}') || CodePointSetData::new::<IdContinue>().contains(ch)
    }
}

fn identifier_escape(c: &[char], i: &mut usize) -> Result<char, String> {
    if c.get(*i + 1) != Some(&'u') {
        return Err("identifier escape must use Unicode syntax".into());
    }
    *i += 2;
    let braced = c.get(*i) == Some(&'{');
    if braced {
        *i += 1;
    }
    let begin = *i;
    let mut code = 0u32;
    while (braced || *i - begin < 4)
        && let Some(digit) = c.get(*i).and_then(|ch| ch.to_digit(16))
    {
        code = code * 16 + digit;
        if code > 0x10ffff {
            return Err("identifier escape exceeds the Unicode range".into());
        }
        *i += 1;
    }
    if braced {
        if *i == begin || c.get(*i) != Some(&'}') {
            return Err("malformed braced Unicode escape in identifier".into());
        }
        *i += 1;
    } else if *i - begin != 4 {
        return Err("identifier escape requires four hexadecimal digits".into());
    }
    char::from_u32(code).ok_or_else(|| "identifier escape is not a Unicode scalar".into())
}

fn escaped_keyword(name: &str) -> bool {
    matches!(
        name,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "from"
            | "function"
            | "get"
            | "if"
            | "implements"
            | "import"
            | "in"
            | "instanceof"
            | "interface"
            | "let"
            | "new"
            | "null"
            | "of"
            | "package"
            | "private"
            | "protected"
            | "public"
            | "return"
            | "set"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "yield"
    )
}

fn is_member_punctuator(token: Option<&Token>) -> bool {
    matches!(
        token,
        Some(Token {
            t: Tok::P("." | "?."),
            ..
        })
    )
}

struct IdentifierCache {
    slots: [Option<Rc<str>>; 64],
    misses_until_disabled: u8,
}

impl IdentifierCache {
    fn new() -> Self {
        Self {
            slots: [const { None }; 64],
            misses_until_disabled: 64,
        }
    }

    fn allocate(bytes: &[u8]) -> Rc<str> {
        std::str::from_utf8(bytes)
            .expect("identifier buffer is ASCII")
            .into()
    }

    #[inline]
    fn ascii(cache: &mut Option<&mut Self>, bytes: &[u8]) -> Rc<str> {
        let Some(state) = cache.as_deref_mut() else {
            return Self::allocate(bytes);
        };
        let first = usize::from(bytes[0]);
        let last = usize::from(bytes[bytes.len() - 1]);
        let middle = usize::from(bytes[bytes.len() / 2]);
        let hash = first ^ (last * 7) ^ (middle * 31) ^ (bytes.len() * 13);
        let index = hash & (state.slots.len() - 1);
        let slot = &mut state.slots[index];
        if let Some(name) = slot
            && name.as_bytes() == bytes
        {
            state.misses_until_disabled = 0;
            return name.clone();
        }
        let name = Self::allocate(bytes);
        // Stop probing when the first names demonstrate no reuse. A hit ends
        // this check while keeping the fixed-size cache enabled.
        if state.misses_until_disabled == 1 {
            *cache = None;
        } else {
            state.misses_until_disabled = state.misses_until_disabled.saturating_sub(1);
            *slot = Some(name.clone());
        }
        name
    }
}

fn identifier(
    c: &[char],
    i: &mut usize,
    detail: &mut LexemeDetail,
    identifiers: &mut Option<&mut IdentifierCache>,
) -> Result<Tok, String> {
    let begin = *i;
    let private = c[*i] == '#';
    *i += usize::from(private);
    let first = *i;
    if c[*i] != '\\' {
        // The lexer has already checked the first character. Keep the common
        // unescaped path free of a per-character escaped-name branch.
        *i += 1;
        while c.get(*i).is_some_and(|&ch| is_identifier_continue(ch)) {
            *i += 1;
        }
    }
    if c.get(*i) != Some(&'\\') {
        let literal = &c[begin..*i];
        // Keep short ASCII names out of an intermediate heap-allocated String.
        let mut buffer = [0; 32];
        if literal.len() <= buffer.len() {
            for (dest, &ch) in buffer.iter_mut().zip(literal) {
                if !ch.is_ascii() {
                    return Ok(Tok::Id(literal.iter().collect::<String>().into()));
                }
                *dest = ch as u8;
            }
            return Ok(Tok::Id(IdentifierCache::ascii(
                identifiers,
                &buffer[..literal.len()],
            )));
        }
        return Ok(Tok::Id(literal.iter().collect::<String>().into()));
    }
    let mut name: String = c[begin..*i].iter().collect();
    *detail = LexemeDetail::EscapedIdentifier;
    while let Some(&ch) = c.get(*i) {
        if ch == '\\' {
            let is_start = *i == first;
            let decoded = identifier_escape(c, i)?;
            let valid = if is_start {
                is_identifier_start(decoded)
            } else {
                is_identifier_continue(decoded)
            };
            if !valid {
                return Err("Unicode escape is not valid in this identifier position".into());
            }
            name.push(decoded);
        } else if is_identifier_continue(ch) {
            name.push(ch);
            *i += 1;
        } else {
            break;
        }
    }
    // IdentifierName permits reserved names in property positions. Preserve
    // whether this was escaped so it cannot act as a grammar terminal.
    if !private && escaped_keyword(&name) {
        return Ok(Tok::EscapedWord(name.into()));
    }
    Ok(Tok::Id(name.into()))
}

/// Consumes one or more digits with optional separators between digits.
fn digits(c: &[char], i: &mut usize, radix: u32, separators: bool) -> Result<bool, String> {
    let begin = *i;
    let is_digit = |i| c.get(i).is_some_and(|ch: &char| ch.is_digit(radix));
    while is_digit(*i) {
        *i += 1;
        if separators && c.get(*i) == Some(&'_') {
            *i += 1;
            if !is_digit(*i) {
                return Err("numeric separator must be between digits".into());
            }
        }
    }
    Ok(*i != begin)
}

fn numeric_suffix(c: &[char], mut i: usize, bigint_allowed: bool) -> Result<bool, String> {
    let bigint = bigint_allowed && c.get(i) == Some(&'n');
    if bigint {
        i += 1;
    }
    if c.get(i)
        .is_some_and(|&ch| ch.is_ascii_digit() || is_identifier_start(ch) || ch == '\\')
    {
        return Err("invalid character after numeric literal".into());
    }
    Ok(bigint)
}

fn bigint_token(chars: &[char], begin: usize, end: &mut usize, radix: u32) -> Result<Tok, String> {
    let digits: Vec<_> = chars[begin..*end].iter().map(|&ch| ch as u8).collect();
    *end += 1; // Skip the n suffix.
    BigUint::parse_bytes(&digits, radix)
        .map(|value| Tok::BigInt(Rc::new(value)))
        .ok_or_else(|| "invalid BigInt digits".into())
}

pub(crate) fn radix_integer(digits: &[char], radix: u32) -> f64 {
    let values = || digits.iter().filter_map(|ch| ch.to_digit(radix));
    let exact = values().try_fold(0u64, |n, digit| {
        n.checked_mul(u64::from(radix))?
            .checked_add(u64::from(digit))
    });
    if let Some(n) = exact {
        return n as f64;
    }

    // For integers outside u64, collect the first 53 significant bits, the
    // next bit, and whether any subsequent bit is set. Round once, to even.
    let mut significant = 0;
    let mut length = 0;
    let mut guard = 0;
    let mut sticky = 0;
    for digit in values() {
        for shift in (0..radix.trailing_zeros()).rev() {
            let bit = (digit >> shift) & 1;
            if length == 0 && bit == 0 {
                continue;
            }
            length += 1;
            match length {
                1..=53 => significant = (significant << 1) | u64::from(bit),
                54 => guard = bit,
                55..=1024 => sticky |= bit,
                _ => return f64::INFINITY,
            }
        }
    }
    if guard != 0 && (sticky != 0 || significant & 1 != 0) {
        significant += 1;
    }
    significant as f64 * 2.0_f64.powi(length - 53)
}

fn number(
    c: &[char],
    i: &mut usize,
    kind: SourceKind,
    legacy_literal: &mut bool,
) -> Result<Tok, String> {
    let begin = *i;
    let leading_zero = c[begin] == '0';
    if leading_zero {
        let radix = match c.get(begin + 1) {
            Some('b' | 'B') => Some(2),
            Some('o' | 'O') => Some(8),
            Some('x' | 'X') => Some(16),
            _ => None,
        };
        if let Some(radix) = radix {
            *i += 2;
            let start = *i;
            if !digits(c, i, radix, true)? {
                return Err("numeric prefix requires digits".into());
            }
            if numeric_suffix(c, *i, true)? {
                return bigint_token(c, start, i, radix);
            }
            return Ok(Tok::Num(radix_integer(&c[start..*i], radix)));
        }
    }

    digits(c, i, 10, !leading_zero)?;
    let legacy_integer = leading_zero && *i > begin + 1;
    if legacy_integer {
        *legacy_literal = true;
        if kind == SourceKind::Module {
            return Err("legacy numeric literal in a module".into());
        }
        // Annex B permits classic leading-zero integers. Those with only
        // octal digits are octal, and a following dot is a member punctuator.
        if c[begin..*i].iter().all(|ch| ch.is_digit(8)) {
            numeric_suffix(c, *i, false)?;
            return Ok(Tok::Num(radix_integer(&c[begin..*i], 8)));
        }
    }
    let integer_end = *i;
    if c.get(*i) == Some(&'.') {
        *i += 1;
        digits(c, i, 10, true)?;
    }
    if matches!(c.get(*i), Some('e' | 'E')) {
        *i += 1;
        if matches!(c.get(*i), Some('+' | '-')) {
            *i += 1;
        }
        if !digits(c, i, 10, true)? {
            return Err("numeric exponent requires digits".into());
        }
    }
    if numeric_suffix(c, *i, !legacy_integer && *i == integer_end)? {
        return bigint_token(c, begin, i, 10);
    }
    let literal = &c[begin..*i];
    if *i == integer_end && literal.len() <= 19 {
        // Nineteen decimal digits fit in u64. Cast the complete integer so
        // conversion rounds once, even when it exceeds the f64 mantissa.
        let mut value = 0u64;
        for &ch in literal {
            if ch != '_' {
                value = value * 10 + u64::from(ch as u8 - b'0');
            }
        }
        return Ok(Tok::Num(value as f64));
    }
    let mut buffer = [0; 64];
    if literal.len() <= buffer.len() {
        let mut length = 0;
        for &ch in literal {
            if ch != '_' {
                buffer[length] = ch as u8;
                length += 1;
            }
        }
        let text = std::str::from_utf8(&buffer[..length]).expect("decimal literal is ASCII");
        return text
            .parse()
            .map(Tok::Num)
            .map_err(|_| format!("number {text}"));
    }
    let text: String = literal.iter().copied().filter(|&ch| ch != '_').collect();
    text.parse()
        .map(Tok::Num)
        .map_err(|_| format!("number {text}"))
}

/// Extra parenthesis roles needed to select the lexical goal after a close.
#[derive(Clone, Copy)]
enum LexicalParenthesis {
    Control {
        for_head: bool,
    },
    DoWhileCondition,
    Function {
        declaration: bool,
        keywords: SlashKeywords,
    },
    PossibleAsyncArrow,
}

/// Whether these contextual words introduce operands in the current function.
#[derive(Clone, Copy, Default)]
struct SlashKeywords {
    await_expr: bool,
    yield_expr: bool,
}

#[derive(Clone, Copy)]
struct OpenParen {
    depth: usize,
    role: LexicalParenthesis,
    outer_keywords: SlashKeywords,
}

type LexicalNesting = (usize, usize, usize);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassElementGoal {
    Key,
    Initializer,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VarGoal {
    Binding,
    Pattern,
    Name,
    Initializer,
}

struct ConciseArrow {
    nesting: LexicalNesting,
    outer_keywords: SlashKeywords,
    conditionals: usize,
}

struct LexicalBrace {
    paren_depth: usize,
    bracket_depth: usize,
    statement_list: bool,
    ends_statement: bool,
    arrow_body: bool,
    enclosing_statement_start: Option<usize>,
    enclosing_conditionals: usize,
    enclosing_case_test: bool,
    enclosing_keywords: SlashKeywords,
    class_element: Option<ClassElementGoal>,
    enclosing_var: Option<VarGoal>,
}

struct LexicalGoals {
    special_parens: Vec<OpenParen>,
    keywords: SlashKeywords,
    arrows: Vec<ConciseArrow>,
    class_heads: Vec<(LexicalNesting, usize)>,
    pending_do: Vec<LexicalNesting>,
    interpolation: bool,
    paren_depth: usize,
    bracket_depth: usize,
    closed_paren: Option<(usize, LexicalParenthesis)>,
    braces: Vec<LexicalBrace>,
    statement_start: Option<usize>,
    // A control body or a label takes a Statement, not a StatementListItem.
    single_statement_start: Option<usize>,
    statement_level_conditionals: usize,
    case_test: bool,
    after_postfix_update: bool,
    after_arrow_body: bool,
    var_goal: Option<VarGoal>,
}

impl LexicalGoals {
    fn new(interpolation: bool, keywords: SlashKeywords) -> Self {
        Self {
            interpolation,
            paren_depth: 0,
            bracket_depth: 0,
            special_parens: Vec::new(),
            keywords,
            arrows: Vec::new(),
            class_heads: Vec::new(),
            pending_do: Vec::new(),
            closed_paren: None,
            braces: Vec::new(),
            statement_start: (!interpolation).then_some(0),
            single_statement_start: None,
            statement_level_conditionals: 0,
            case_test: false,
            after_postfix_update: false,
            after_arrow_body: false,
            var_goal: None,
        }
    }

    fn at_statement_level(&self) -> bool {
        match self.braces.last() {
            Some(brace) => {
                brace.statement_list
                    && brace.paren_depth == self.paren_depth
                    && brace.bracket_depth == self.bracket_depth
            }
            None => !self.interpolation && self.paren_depth == 0 && self.bracket_depth == 0,
        }
    }

    fn declaration_start(&self, tokens: &[Token]) -> Option<usize> {
        let mut start = self.statement_start?;
        if lex_keyword(tokens.get(start), "export") {
            start += 1;
            if lex_keyword(tokens.get(start), "default") {
                start += 1;
            }
        }
        if lex_keyword(tokens.get(start), "async") && lex_keyword(tokens.get(start + 1), "function")
        {
            start += 1;
        }
        Some(start)
    }

    fn regular_expression_allowed(&self, tokens: &[Token]) -> bool {
        if self.after_postfix_update {
            return false;
        }
        if self.statement_start == Some(tokens.len()) {
            return true;
        }
        let mut preceding = tokens.iter().rev();
        match preceding.next().map(|token| &token.t) {
            Some(Tok::Id(name)) if !is_member_punctuator(preceding.next()) => match name.as_ref() {
                "of" => self.special_parens.last().is_some_and(|paren| {
                    paren.depth == self.paren_depth
                        && matches!(paren.role, LexicalParenthesis::Control { for_head: true })
                }),
                "yield" => self.keywords.yield_expr,
                "await" => self.keywords.await_expr,
                "default" => lex_keyword(tokens.iter().rev().nth(1), "export"),
                "return" | "throw" | "typeof" | "case" | "in" | "void" | "delete" | "new"
                | "else" | "do" | "instanceof" => true,
                _ => false,
            },
            Some(Tok::P(p)) => !matches!(*p, ")" | "]" | "}"),
            None | Some(Tok::Eof) => true,
            _ => false,
        }
    }

    fn regexp_starts_after_jump(&self, tokens: &[Token]) -> bool {
        let mut preceding = tokens.iter().rev();
        let Some(last) = preceding.next() else {
            return false;
        };
        let jump = |token| lex_keyword(token, "break") || lex_keyword(token, "continue");
        let keyword = if !jump(Some(last))
            && !last.nl
            && matches!(last.t, Tok::Id(_) | Tok::EscapedWord(_))
        {
            preceding.next()
        } else {
            Some(last)
        };
        jump(keyword) && !is_member_punctuator(preceding.next()) && self.at_statement_level()
    }

    fn regexp_starts_after_uninitialized_binding(&self) -> bool {
        self.var_goal == Some(VarGoal::Name) && self.at_statement_level()
    }

    fn regexp_starts_after_arrow_body(&self) -> bool {
        // A bare arrow expression cannot take a binary operator. After a
        // line break at statement depth, the slash starts a new statement.
        self.after_arrow_body && self.at_statement_level()
    }

    fn nesting(&self) -> LexicalNesting {
        (self.braces.len(), self.paren_depth, self.bracket_depth)
    }

    fn control_parenthesis(&mut self, tokens: &[Token]) -> Option<LexicalParenthesis> {
        let for_head = opens_control_header(tokens)?;
        // At the do body's level, a while at the start of a required
        // statement is a nested loop. Any other while ends the do.
        if lex_keyword(tokens.last(), "while")
            && self.pending_do.last() == Some(&self.nesting())
            && self.single_statement_start != tokens.len().checked_sub(1)
        {
            self.pending_do.pop();
            Some(LexicalParenthesis::DoWhileCondition)
        } else {
            Some(LexicalParenthesis::Control { for_head })
        }
    }

    fn starts_after_asi(&self, token: &Tok, previous: &[Token], newline: bool) -> bool {
        let starts_operand = match token {
            Tok::Id(name) => !matches!(name.as_ref(), "in" | "instanceof" | "of"),
            Tok::Num(_)
            | Tok::BigInt(_)
            | Tok::Str(_)
            | Tok::EscapedWord(_)
            | Tok::P("{" | "!" | "~" | "++" | "--") => true,
            Tok::Regex(_) | Tok::RegexUtf16(_) => self.regexp_starts_after_arrow_body(),
            _ => false,
        };
        newline && starts_operand && !self.regular_expression_allowed(previous)
    }

    fn starts_statement_after_asi(&self, token: &Tok, previous: &[Token], newline: bool) -> bool {
        if !newline || !self.at_statement_level() {
            return false;
        }
        let mut preceding = previous.iter().rev();
        if let Some(Tok::Id(name)) = preceding.next().map(|token| &token.t) {
            if !is_member_punctuator(preceding.next()) {
                match name.as_ref() {
                    // These prefixes can still be waiting for a name or body.
                    "class" | "const" | "default" | "export" | "extends" | "function"
                    | "import" | "var" | "with" => return false,
                    "let"
                        if self.var_goal != Some(VarGoal::Initializer)
                            && (matches!(token, Tok::P("{"))
                                || matches!(token, Tok::Id(name) if name.as_ref() == "async")) =>
                    {
                        return false;
                    }
                    // A line break ends these productions before the next statement.
                    "return" => return true,
                    "yield" if self.keywords.yield_expr => return true,
                    _ => {}
                }
            }
        }
        self.starts_after_asi(token, previous, newline)
    }

    fn starts_variable_declaration(&self, token: &Tok, previous: &[Token], newline: bool) -> bool {
        let Tok::Id(name) = token else { return false };
        match name.as_ref() {
            "var" => !is_member_punctuator(previous.last()),
            // Like the parser, only treat contextual let as a declaration
            // at a statement-list item, including a module export.
            "let" => {
                self.single_statement_start != Some(previous.len())
                    && (self.statement_start == Some(previous.len())
                        || (self.statement_start == previous.len().checked_sub(1)
                            && lex_keyword(previous.last(), "export"))
                        || self.starts_statement_after_asi(token, previous, newline))
            }
            _ => false,
        }
    }

    fn update_var_goal(&mut self, token: &Tok, previous: &[Token], newline: bool) {
        let starts_declaration = self.starts_variable_declaration(token, previous, newline);
        if (self.var_goal.is_none() && !starts_declaration) || !self.at_statement_level() {
            return;
        }
        self.var_goal = match (self.var_goal, token) {
            _ if starts_declaration => Some(VarGoal::Binding),
            (Some(VarGoal::Binding), Tok::Id(_) | Tok::EscapedWord(_)) => Some(VarGoal::Name),
            (Some(VarGoal::Binding), Tok::P("{" | "[")) => Some(VarGoal::Pattern),
            (Some(VarGoal::Name | VarGoal::Pattern), Tok::P("=")) => Some(VarGoal::Initializer),
            (Some(VarGoal::Name | VarGoal::Initializer), Tok::P(",")) => Some(VarGoal::Binding),
            (Some(VarGoal::Initializer), Tok::P(";" | "}")) => None,
            (Some(VarGoal::Initializer), _)
                if !newline || !self.var_initializer_ended_before(token, previous) =>
            {
                Some(VarGoal::Initializer)
            }
            _ => None,
        };
    }

    fn var_initializer_ended_before(&self, token: &Tok, previous: &[Token]) -> bool {
        // A later statement's comma expression must stay outside the declaration.
        // Braces are handled when their block or expression role is known.
        match token {
            Tok::P("(" | "[") | Tok::Tpl(_) if self.after_postfix_update => true,
            Tok::Id(name) if name.as_ref() == "extends" => false,
            Tok::Id(name) if name.as_ref() == "of" => !self.regular_expression_allowed(previous),
            Tok::Id(_)
            | Tok::EscapedWord(_)
            | Tok::Num(_)
            | Tok::BigInt(_)
            | Tok::Str(_)
            | Tok::Regex(_)
            | Tok::RegexUtf16(_)
            | Tok::Tpl(_)
            | Tok::P("(" | "[" | "+" | "-" | "!" | "~" | "++" | "--") => {
                self.starts_statement_after_asi(token, previous, true)
            }
            _ => false,
        }
    }

    fn end_concise_arrows(&mut self, token: &Tok, previous: &[Token], newline: bool) {
        if self.arrows.is_empty() {
            return;
        }
        let nesting = self.nesting();
        let after_asi = self.starts_after_asi(token, previous, newline);
        while let Some(arrow) = self
            .arrows
            .last_mut()
            .filter(|arrow| arrow.nesting == nesting)
        {
            match token {
                Tok::P("?") => {
                    arrow.conditionals += 1;
                    break;
                }
                Tok::P(":") if arrow.conditionals > 0 => {
                    arrow.conditionals -= 1;
                    break;
                }
                Tok::P(";" | "," | ")" | "]" | "}" | ":") => {}
                _ if after_asi => {}
                _ => break,
            }
            self.keywords = self.arrows.pop().unwrap().outer_keywords;
        }
    }

    fn update_class_goal(&mut self, token: &Tok, previous: &[Token], newline: bool) {
        if matches!(token, Tok::Id(name) if name.as_ref() == "class")
            && !is_member_punctuator(previous.last())
        {
            self.class_heads.push((self.nesting(), previous.len()));
        } else if !self.class_heads.is_empty()
            && matches!(token, Tok::P("," | ";" | ")" | "]" | "}" | ":" | "="))
        {
            let nesting = self.nesting();
            while self
                .class_heads
                .last()
                .is_some_and(|&(depth, _)| depth == nesting)
            {
                self.class_heads.pop();
            }
        }

        let Some(brace) = self.braces.last() else {
            return;
        };
        let Some(element) = brace.class_element else {
            return;
        };
        if brace.paren_depth != self.paren_depth || brace.bracket_depth != self.bracket_depth {
            return;
        }
        let next = match (element, token) {
            (ClassElementGoal::Key, Tok::P("=")) => ClassElementGoal::Initializer,
            (ClassElementGoal::Initializer, Tok::P(";")) => ClassElementGoal::Key,
            (
                ClassElementGoal::Initializer,
                Tok::Id(_) | Tok::EscapedWord(_) | Tok::Num(_) | Tok::BigInt(_) | Tok::Str(_),
            ) if self.starts_after_asi(token, previous, newline)
                && !lex_keyword(previous.last(), "class")
                && !lex_keyword(previous.last(), "function") =>
            {
                ClassElementGoal::Key
            }
            _ => return,
        };
        self.keywords = match next {
            ClassElementGoal::Initializer => SlashKeywords::default(),
            ClassElementGoal::Key => brace.enclosing_keywords,
        };
        self.braces.last_mut().unwrap().class_element = Some(next);
    }

    fn take_class_head(&mut self, tokens: &[Token]) -> Option<usize> {
        let &(nesting, index) = self.class_heads.last()?;
        if nesting != self.nesting() {
            return None;
        }
        let mut after_name = index + 1;
        if matches!(
            tokens.get(after_name).map(|t| &t.t),
            Some(Tok::Id(_) | Tok::EscapedWord(_))
        ) && !lex_keyword(tokens.get(after_name), "extends")
        {
            after_name += 1;
        }
        let has_base = lex_keyword(tokens.get(after_name), "extends")
            && after_name + 1 < tokens.len()
            && !self.regular_expression_allowed(tokens);
        if after_name == tokens.len() || has_base {
            self.class_heads.pop();
            Some(index)
        } else {
            None
        }
    }

    fn method_parameters(&self, tokens: &[Token]) -> Option<LexicalParenthesis> {
        let brace = self.braces.last()?;
        if brace.statement_list
            || brace.paren_depth != self.paren_depth
            || brace.bracket_depth != self.bracket_depth
        {
            return None;
        }
        let mut name = tokens.len().checked_sub(1)?;
        match &tokens[name].t {
            Tok::P("]") => {
                let mut depth = 1;
                while depth > 0 {
                    name = name.checked_sub(1)?;
                    match tokens[name].t {
                        Tok::P("[") => depth -= 1,
                        Tok::P("]") => depth += 1,
                        _ => {}
                    }
                }
            }
            Tok::Id(_) | Tok::EscapedWord(_) | Tok::Str(_) | Tok::Num(_) | Tok::BigInt(_) => {}
            _ => return None,
        }
        let mut head = name;
        let generator = head > 0 && matches!(tokens[head - 1].t, Tok::P("*"));
        if generator {
            head -= 1;
        }
        let is_async = head > 0 && !tokens[head].nl && lex_keyword(tokens.get(head - 1), "async");
        if is_async
            || head > 0
                && (lex_keyword(tokens.get(head - 1), "get")
                    || lex_keyword(tokens.get(head - 1), "set"))
        {
            head -= 1;
        }
        if head > 0 && lex_keyword(tokens.get(head - 1), "static") {
            head -= 1;
        }
        if head == 0
            || !(tokens[head].nl && !self.regular_expression_allowed(&tokens[..head])
                || matches!(tokens[head - 1].t, Tok::P("{" | "}" | "," | ";")))
        {
            return None;
        }
        Some(LexicalParenthesis::Function {
            declaration: false,
            keywords: SlashKeywords {
                await_expr: is_async,
                yield_expr: generator,
            },
        })
    }

    fn token(
        &mut self,
        token: &Tok,
        previous: &[Token],
        newline: bool,
        last_cover_assignment: &mut usize,
    ) {
        let starts_after_asi = newline
            && (matches!(token, Tok::P("{"))
                || matches!(token, Tok::Id(name)
                    if matches!(name.as_ref(), "async" | "class" | "export" | "function")))
            && self.starts_statement_after_asi(token, previous, newline);
        self.update_var_goal(token, previous, newline);
        self.end_concise_arrows(token, previous, newline);
        if starts_after_asi && !matches!(token, Tok::P("{")) {
            self.statement_start = Some(previous.len());
        }
        self.update_class_goal(token, previous, newline);
        self.after_postfix_update = matches!(token, Tok::P("++" | "--"))
            && !newline
            && !self.regular_expression_allowed(previous);
        self.after_arrow_body = false;
        match token {
            Tok::P("(") => {
                let role = self
                    .method_parameters(previous)
                    .or_else(|| self.control_parenthesis(previous))
                    .or_else(|| {
                        let function = function_keyword_before_parameters(previous)?;
                        if function > 0 && is_member_punctuator(previous.get(function - 1)) {
                            return None;
                        }
                        let keywords = SlashKeywords {
                            await_expr: function > 0
                                && lex_keyword(previous.get(function - 1), "async")
                                && !previous[function].nl,
                            yield_expr: matches!(
                                previous.get(function + 1).map(|t| &t.t),
                                Some(Tok::P("*"))
                            ),
                        };
                        Some(LexicalParenthesis::Function {
                            declaration: self.declaration_start(previous) == Some(function),
                            keywords,
                        })
                    })
                    .or_else(|| {
                        (!newline && lex_keyword(previous.last(), "async"))
                            .then_some(LexicalParenthesis::PossibleAsyncArrow)
                    });
                self.paren_depth += 1;
                if let Some(role) = role {
                    self.special_parens.push(OpenParen {
                        depth: self.paren_depth,
                        role,
                        outer_keywords: self.keywords,
                    });
                    if matches!(role, LexicalParenthesis::Function { .. }) {
                        self.keywords = SlashKeywords::default();
                    }
                }
            }
            Tok::P(")") => {
                if self
                    .special_parens
                    .last()
                    .is_some_and(|paren| paren.depth == self.paren_depth)
                {
                    let paren = self
                        .special_parens
                        .pop()
                        .expect("matched special parenthesis");
                    self.closed_paren = Some((previous.len() + 1, paren.role));
                    self.keywords = paren.outer_keywords;
                    match paren.role {
                        LexicalParenthesis::Control { .. } => {
                            self.statement_start = Some(previous.len() + 1);
                            self.single_statement_start = self.statement_start;
                        }
                        LexicalParenthesis::DoWhileCondition => {
                            self.statement_start = Some(previous.len() + 1);
                        }
                        _ => {}
                    }
                }
                self.paren_depth = self.paren_depth.saturating_sub(1);
            }
            Tok::P("=>") => {
                let is_async = match previous.last() {
                    Some(Token { t: Tok::P(")"), .. }) => {
                        self.closed_paren.is_some_and(|(next, role)| {
                            next == previous.len()
                                && matches!(role, LexicalParenthesis::PossibleAsyncArrow)
                        })
                    }
                    Some(name) => !name.nl && lex_keyword(previous.iter().rev().nth(1), "async"),
                    None => false,
                };
                self.arrows.push(ConciseArrow {
                    nesting: self.nesting(),
                    outer_keywords: self.keywords,
                    conditionals: 0,
                });
                self.keywords = SlashKeywords {
                    await_expr: is_async,
                    yield_expr: false,
                };
            }
            Tok::P("[") => self.bracket_depth += 1,
            Tok::P("]") => self.bracket_depth = self.bracket_depth.saturating_sub(1),
            Tok::P("{") => {
                let previous_kind = previous.last().map(|token| &token.t);
                let block = self.statement_start == Some(previous.len())
                    || (matches!(previous_kind, Some(Tok::Id(name))
                                if matches!(name.as_ref(), "else" | "do" | "try" | "catch" | "finally"))
                        && self.at_statement_level()
                        && !is_member_punctuator(previous.iter().rev().nth(1)));
                let closed_paren = self
                    .closed_paren
                    .filter(|(next, _)| *next == previous.len())
                    .map(|(_, role)| role);
                let function_body =
                    matches!(closed_paren, Some(LexicalParenthesis::Function { .. }));
                let function_declaration = matches!(
                    closed_paren,
                    Some(LexicalParenthesis::Function {
                        declaration: true,
                        ..
                    })
                );
                let method_body =
                    matches!(previous.last().map(|token| &token.t), Some(Tok::P(")")))
                        && self.braces.last().is_some_and(|brace| {
                            !brace.statement_list
                                && brace.paren_depth == self.paren_depth
                                && brace.bracket_depth == self.bracket_depth
                        });
                let arrow_body =
                    matches!(previous.last().map(|token| &token.t), Some(Tok::P("=>")));
                let class_head = if function_body || arrow_body {
                    None
                } else {
                    self.take_class_head(previous)
                };
                let class_declaration =
                    class_head.is_some() && self.declaration_start(previous) == class_head;
                // The same brace can begin a new statement after ASI or complete
                // an expression body whose next slash still means division.
                let block = block
                    || (!function_body
                        && !method_body
                        && !arrow_body
                        && class_head.is_none()
                        && starts_after_asi);
                let statement_list =
                    class_head.is_none() && (block || function_body || method_body || arrow_body);
                let ends_statement = block || class_declaration || function_declaration;
                let enclosing_keywords = if arrow_body {
                    self.arrows
                        .pop()
                        .expect("arrow before block")
                        .outer_keywords
                } else {
                    self.keywords
                };
                if let Some(LexicalParenthesis::Function { keywords, .. }) = closed_paren {
                    self.keywords = keywords;
                }
                self.braces.push(LexicalBrace {
                    enclosing_keywords,
                    class_element: class_head.map(|_| ClassElementGoal::Key),
                    paren_depth: self.paren_depth,
                    bracket_depth: self.bracket_depth,
                    statement_list,
                    ends_statement,
                    arrow_body,
                    enclosing_statement_start: self.statement_start,
                    enclosing_conditionals: std::mem::take(&mut self.statement_level_conditionals),
                    enclosing_case_test: std::mem::take(&mut self.case_test),
                    enclosing_var: self.var_goal.take().filter(|_| !ends_statement),
                });
                self.statement_start = statement_list.then_some(previous.len() + 1);
            }
            Tok::P("}") => {
                if let Some(brace) = self.braces.pop() {
                    self.after_arrow_body = brace.arrow_body;
                    self.keywords = brace.enclosing_keywords;
                    self.var_goal = brace.enclosing_var;
                    self.statement_level_conditionals = brace.enclosing_conditionals;
                    self.case_test = brace.enclosing_case_test;
                    self.statement_start = if brace.ends_statement {
                        Some(previous.len() + 1)
                    } else {
                        brace.enclosing_statement_start
                    };
                }
            }
            Tok::P(";") if self.at_statement_level() => {
                self.statement_start = Some(previous.len() + 1);
            }
            Tok::P("?") if self.at_statement_level() => {
                self.statement_level_conditionals += 1;
            }
            Tok::Id(name)
                if matches!(name.as_ref(), "do" | "else")
                    && self.at_statement_level()
                    && !is_member_punctuator(previous.last()) =>
            {
                if name.as_ref() == "do" {
                    let mut preceding = previous.iter().rev();
                    // A namespace re-export can use the reserved name `do`.
                    if lex_keyword(preceding.next(), "as")
                        && matches!(preceding.next().map(|token| &token.t), Some(Tok::P("*")))
                        && lex_keyword(preceding.next(), "export")
                    {
                        return;
                    }
                    self.pending_do.push(self.nesting());
                }
                self.single_statement_start = Some(previous.len() + 1);
            }
            Tok::Id(name)
                if name.as_ref() == "case"
                    && self.at_statement_level()
                    && !is_member_punctuator(previous.last()) =>
            {
                self.case_test = true;
            }
            Tok::P(":") if self.at_statement_level() => {
                // At this depth a colon either completes a conditional or begins
                // a statement after a label, case expression, or default clause.
                if self.statement_level_conditionals > 0 {
                    self.statement_level_conditionals -= 1;
                } else {
                    self.statement_start = Some(previous.len() + 1);
                    if !std::mem::take(&mut self.case_test)
                        && !lex_keyword(previous.last(), "default")
                    {
                        self.single_statement_start = self.statement_start;
                    }
                }
            }
            Tok::P("=")
                if matches!(
                    previous.last().map(|token| &token.t),
                    Some(Tok::P("]" | "}"))
                ) =>
            {
                *last_cover_assignment = previous.len() - 1;
            }
            _ => {}
        }
    }
}

fn lex_keyword(token: Option<&Token>, keyword: &str) -> bool {
    matches!(token.map(|token| &token.t), Some(Tok::Id(name)) if name.as_ref() == keyword)
}

fn function_keyword_before_parameters(tokens: &[Token]) -> Option<usize> {
    let mut index = tokens.len().checked_sub(1)?;
    if lex_keyword(tokens.get(index), "function") {
        return Some(index);
    }
    if matches!(tokens[index].t, Tok::Id(_) | Tok::EscapedWord(_)) {
        index = index.checked_sub(1)?;
    }
    if matches!(tokens[index].t, Tok::P("*")) {
        index = index.checked_sub(1)?;
    }
    lex_keyword(tokens.get(index), "function").then_some(index)
}

fn opens_control_header(tokens: &[Token]) -> Option<bool> {
    let mut preceding = tokens.iter().rev();
    let for_head = match preceding.next().map(|token| &token.t) {
        Some(Tok::Id(name))
            if matches!(name.as_ref(), "if" | "while" | "with" | "switch" | "catch") =>
        {
            false
        }
        Some(Tok::Id(name)) if name.as_ref() == "for" => true,
        Some(Tok::Id(name)) if name.as_ref() == "await" && lex_keyword(preceding.next(), "for") => {
            true
        }
        _ => return None,
    };
    (!is_member_punctuator(preceding.next())).then_some(for_head)
}

thread_local! {
    static TOKEN_STORAGE: std::cell::Cell<Vec<Token>> =
        const { std::cell::Cell::new(Vec::new()) };
}

#[derive(Clone, Debug)]
struct TokenBuffer(Vec<Token>);

impl TokenBuffer {
    const MAX_CAPACITY: usize = 32 * 1024;

    fn new(source_chars: usize, interpolation: bool) -> Self {
        let reusable = !interpolation && (512..=256 * 1024).contains(&source_chars);
        Self(if reusable {
            TOKEN_STORAGE.try_with(std::cell::Cell::take).unwrap_or_default()
        } else {
            Vec::new()
        })
    }
}

impl std::ops::Deref for TokenBuffer {
    type Target = Vec<Token>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for TokenBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for TokenBuffer {
    fn drop(&mut self) {
        if (64..=Self::MAX_CAPACITY).contains(&self.0.capacity()) {
            self.0.clear();
            let _ = TOKEN_STORAGE.try_with(|storage| {
                let previous = storage.take();
                if previous.capacity() < self.0.capacity() {
                    storage.set(std::mem::take(&mut self.0));
                } else {
                    storage.set(previous);
                }
            });
        }
    }
}

#[derive(Clone, Debug)]
struct Lexed {
    tokens: TokenBuffer,
    token_ends: Vec<u32>,
    last_cover_assignment: usize,
}

impl Lexed {
    fn offset_positions(&mut self, offset: u32) {
        for end in &mut self.token_ends {
            *end = end.saturating_add(offset);
        }
        for token in self.tokens.iter_mut() {
            token.at = token.at.saturating_add(offset);
            if let Tok::Tpl(template) = &mut token.t {
                for part in &mut template.parts {
                    part.offset_positions(offset);
                }
            }
        }
    }
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

// An isolated surrogate has no Rust char representation. Keep its code unit
// at its original source position while the scalar lexer classifies the
// replacement marker as a non-identifier and non-punctuator.
#[derive(Clone, Copy)]
struct SourceSurrogates<'a>(&'a [(usize, u16)]);

impl SourceSurrogates<'_> {
    fn get(self, index: usize) -> Option<u16> {
        let found = self
            .0
            .binary_search_by_key(&index, |&(offset, _)| offset)
            .ok()?;
        Some(self.0[found].1)
    }

    fn push(
        self,
        character: char,
        index: usize,
        text: &mut String,
        detail: &mut LexemeDetail,
        surrogates: &mut LiteralSurrogates<'_>,
    ) {
        if character == char::REPLACEMENT_CHARACTER
            && let Some(unit) = self.get(index)
        {
            *detail = LexemeDetail::UnpairedSurrogate;
            surrogates.record(text.len(), unit);
        }
        text.push(character);
    }

    fn literal_units(
        self,
        source: &[char],
        start: usize,
        end: usize,
        normalize_newlines: bool,
    ) -> Option<Rc<[u16]>> {
        let first = self.0.partition_point(|&(offset, _)| offset < start);
        if self.0.get(first).is_none_or(|&(offset, _)| offset >= end) {
            return None;
        }
        let mut surrogates = self.0[first..].iter().copied().peekable();
        let mut units = Vec::new();
        let mut index = start;
        while index < end {
            if let Some((_, unit)) = surrogates.next_if(|&(offset, _)| offset == index) {
                units.push(unit);
            } else if normalize_newlines && source[index] == '\r' {
                units.push(u16::from(b'\n'));
                if index + 1 < end && source[index + 1] == '\n' {
                    index += 1;
                }
            } else {
                units.extend_from_slice(source[index].encode_utf16(&mut [0; 2]));
            }
            index += 1;
        }
        Some(units.into())
    }
}

fn single_line_comment_end(c: &[char], mut i: usize) -> usize {
    while i < c.len() && !is_line_terminator(c[i]) {
        i += 1;
    }
    i
}

fn lex_with_utf16(
    src: &str,
    kind: SourceKind,
    keywords: SlashKeywords,
    utf16_literals: Option<&mut Vec<Utf16Literal>>,
) -> Result<Lexed, String> {
    let ascii_source = src.is_ascii().then_some(src);
    let c: Vec<char> = if ascii_source.is_some() {
        src.bytes().map(char::from).collect()
    } else {
        src.chars().collect()
    };
    lex_source_chars(
        &c,
        ascii_source,
        SourceSurrogates(&[]),
        kind,
        keywords,
        utf16_literals,
    )
}

pub(crate) fn validate_regexp_pattern_utf16(
    pattern: &[u16],
    flags: &str,
) -> Result<(), &'static str> {
    analyze_regexp_pattern_utf16(pattern, flags).map(|_| ())
}

pub(crate) fn analyze_regexp_pattern_utf16(
    pattern: &[u16],
    flags: &str,
) -> Result<PatternAnalysis, &'static str> {
    let (chars, surrogates) = decode_source_utf16(pattern);
    let flags: Vec<_> = flags.chars().collect();
    regexp_literal::analyze(&chars, &flags, SourceSurrogates(&surrogates), 0)
}

pub(crate) fn regexp_group_name(points: &[u32]) -> Result<String, &'static str> {
    let mut encoded = Vec::with_capacity(points.len());
    for &point in points {
        if let Ok(unit) = u16::try_from(point) {
            encoded.push(unit);
        } else {
            let character = char::from_u32(point).ok_or("invalid regular expression group name")?;
            encoded.extend_from_slice(character.encode_utf16(&mut [0; 2]));
        }
    }
    let text = String::from_utf16(&encoded).map_err(|_| "invalid regular expression group name")?;
    regexp_literal::group_name(&text.chars().collect::<Vec<_>>())
}

fn decode_source_utf16(src: &[u16]) -> (Vec<char>, Vec<(usize, u16)>) {
    let mut chars = Vec::with_capacity(src.len());
    let mut surrogates = Vec::new();
    for decoded in char::decode_utf16(src.iter().copied()) {
        match decoded {
            Ok(character) => chars.push(character),
            Err(error) => {
                surrogates.push((chars.len(), error.unpaired_surrogate()));
                chars.push(char::REPLACEMENT_CHARACTER);
            }
        }
    }
    (chars, surrogates)
}

fn lex_utf16_source(
    src: &[u16],
    kind: SourceKind,
    utf16_literals: &mut Vec<Utf16Literal>,
) -> Result<Lexed, String> {
    let (chars, surrogates) = decode_source_utf16(src);
    lex_source_chars(
        &chars,
        None,
        SourceSurrogates(&surrogates),
        kind,
        SlashKeywords::default(),
        Some(utf16_literals),
    )
}

fn lex_source_chars(
    c: &[char],
    ascii_source: Option<&str>,
    source_surrogates: SourceSurrogates<'_>,
    kind: SourceKind,
    keywords: SlashKeywords,
    utf16_literals: Option<&mut Vec<Utf16Literal>>,
) -> Result<Lexed, String> {
    let first_token = if starts(c, 0, "#!") {
        single_line_comment_end(c, 2)
    } else {
        0
    };
    let mut cache;
    let mut identifiers = if c.len() >= 512 {
        cache = IdentifierCache::new();
        Some(&mut cache)
    } else {
        None
    };
    lex_tokens(
        c,
        first_token,
        false,
        ascii_source,
        kind,
        keywords,
        utf16_literals,
        source_surrogates,
        &mut identifiers,
    )
    .map(|(tokens, _)| tokens)
}

#[inline]
fn quoted_string_span(chars: &[char], quote: char, has_source_surrogates: bool) -> usize {
    chars
        .iter()
        .position(|&character| {
            character == quote
                || matches!(character, '\n' | '\r' | '\\')
                || (has_source_surrogates && character == char::REPLACEMENT_CHARACTER)
        })
        .unwrap_or(chars.len())
}

// Inside a template interpolation, stop at the first unmatched closing brace.
fn lex_tokens(
    c: &[char],
    mut i: usize,
    interpolation: bool,
    ascii_source: Option<&str>,
    kind: SourceKind,
    keywords: SlashKeywords,
    utf16_literals: Option<&mut Vec<Utf16Literal>>,
    source_surrogates: SourceSurrogates<'_>,
    identifiers: &mut Option<&mut IdentifierCache>,
) -> Result<(Lexed, usize), String> {
    let mut out = TokenBuffer::new(c.len() - i, interpolation);
    let mut token_ends = Vec::new();
    let mut surrogates = LiteralSurrogates::new(utf16_literals);
    let mut last_cover_assignment = 0;
    let mut nl = true;
    let mut goals = LexicalGoals::new(interpolation, keywords);
    while i < c.len() {
        let ch = c[i];
        if is_line_terminator(ch) {
            nl = true;
            i += 1;
            continue;
        }
        if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
            continue;
        }
        match ch {
            '/' => match c.get(i + 1) {
                Some('/') => {
                    i = single_line_comment_end(c, i + 2);
                    continue;
                }
                Some('*') => {
                    let mut k = i + 2;
                    while let Some(&comment) = c.get(k) {
                        if comment == '*' && c.get(k + 1) == Some(&'/') {
                            break;
                        }
                        nl |= is_line_terminator(comment);
                        k += 1;
                    }
                    if k == c.len() {
                        return Err("unterminated comment".into());
                    }
                    i = k + 2;
                    continue;
                }
                _ => {}
            },
            // Annex B HTML-like comments are only available in classic scripts.
            '<' if kind == SourceKind::Script && c[i + 1..].starts_with(&['!', '-', '-']) => {
                i = single_line_comment_end(c, i + 4);
                continue;
            }
            '-' if nl && kind == SourceKind::Script && c[i + 1..].starts_with(&['-', '>']) => {
                i = single_line_comment_end(c, i + 3);
                continue;
            }
            _ => {}
        }
        let at = i as u32;
        let mut detail = LexemeDetail::Plain;
        let mut legacy_literal = false;
        let t = if ch.is_ascii_digit()
            || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            number(c, &mut i, kind, &mut legacy_literal)?
        } else if ch == '"' || ch == '\'' {
            i += 1;
            let has_source_surrogates = !source_surrogates.0.is_empty();
            let span = quoted_string_span(&c[i..], ch, has_source_surrogates);
            if let Some(ascii_source) = ascii_source
                && c.get(i + span) == Some(&ch)
            {
                // ASCII source byte indices equal the scanner's character indices.
                let end = i + span;
                let text = Rc::<str>::from(&ascii_source[i..end]);
                i = end + 1;
                Tok::Str(text)
            } else {
                let mut s = String::new();
                let mut span = span;
                loop {
                    s.extend(c[i..i + span].iter().copied());
                    i += span;
                    let Some(&d) = c.get(i) else {
                        return Err("unterminated string".into());
                    };
                    i += 1;
                    if d == ch {
                        break;
                    }
                    if matches!(d, '\n' | '\r') {
                        return Err("line break in a string".into());
                    }
                    if d == '\\' {
                        if let Some(escaped) = legacy_string_escape(c, &mut i) {
                            legacy_literal = true;
                            s.push(escaped);
                        } else {
                            i = escape(
                                c,
                                i,
                                &mut s,
                                &mut detail,
                                &mut surrogates,
                                source_surrogates,
                            )
                            .ok_or("bad escape")?;
                        }
                    } else {
                        source_surrogates.push(d, i - 1, &mut s, &mut detail, &mut surrogates);
                    }
                    span = quoted_string_span(&c[i..], ch, has_source_surrogates);
                }
                if legacy_literal && kind == SourceKind::Module {
                    return Err("legacy string escape in a module".into());
                }
                if detail == LexemeDetail::UnpairedSurrogate {
                    let _ = surrogates.finish(&s, at, i as u32, Utf16LiteralKind::String);
                }
                Tok::Str(s.into())
            }
        } else if ch == '`' {
            let (segments, expressions, next) = lex_template(
                c,
                i + 1,
                ascii_source,
                kind,
                goals.keywords,
                surrogates.output.as_deref_mut(),
                source_surrogates,
                identifiers,
            )?;
            i = next;
            Tok::Tpl(Box::new(TemplateToken {
                segments,
                parts: expressions,
            }))
        } else if is_identifier_start(ch) || ch == '\\'
            // ECMA-262 §15.7 PrivateIdentifier `#name`: one token, so a
            // private member is a property under a name no string-keyed
            // access from outside the class body can spell by accident.
            || (ch == '#' && c.get(i + 1).is_some_and(|&d| is_identifier_start(d) || d == '\\'))
        {
            identifier(c, &mut i, &mut detail, identifiers)?
        } else if ch == '/'
            && (goals.regular_expression_allowed(&out)
                || nl
                    && (goals.regexp_starts_after_jump(&out)
                        || goals.regexp_starts_after_uninitialized_binding()
                        || goals.regexp_starts_after_arrow_body()))
        {
            let start = i;
            i += 1;
            let mut class = false;
            loop {
                let Some(ch) = c.get(i).copied().filter(|&ch| !is_line_terminator(ch)) else {
                    let near: String = c[start.saturating_sub(24)..(start + 24).min(c.len())]
                        .iter()
                        .collect();
                    return Err(format!("unterminated regular expression near {near:?}"));
                };
                match ch {
                    '\\' => {
                        if !c.get(i + 1).is_some_and(|&ch| !is_line_terminator(ch)) {
                            return Err("unterminated regular expression escape".into());
                        }
                        i += 1;
                    }
                    '[' => class = true,
                    ']' => class = false,
                    '/' if !class => break,
                    _ => {}
                }
                i += 1;
            }
            let end = i;
            i += 1;
            while i < c.len() && is_identifier_continue(c[i]) {
                i += 1;
            }
            if c.get(i) == Some(&'\\') {
                return Err("escaped regular expression flag".into());
            }
            regexp_literal::validate(
                &c[start + 1..end],
                &c[end + 1..i],
                source_surrogates,
                start + 1,
            )?;
            match source_surrogates.literal_units(c, start, i, false) {
                Some(units) => Tok::RegexUtf16(units),
                None => Tok::Regex(c[start..i].iter().collect::<String>().into()),
            }
        } else if let Some(p) = punctuation(&c[i..]) {
            i += p.len();
            Tok::P(p)
        } else {
            return Err(format!("character {ch:?}"));
        };
        if interpolation && goals.braces.is_empty() && matches!(t, Tok::P("}")) {
            out.push(Token {
                t: Tok::Eof,
                nl: true,
                use_strict: false,
                detail: LexemeDetail::Plain,
                legacy_literal: false,
                at,
            });
            return Ok((
                Lexed {
                    tokens: out,
                    token_ends,
                    last_cover_assignment,
                },
                i,
            ));
        }
        goals.token(&t, &out, nl, &mut last_cover_assignment);
        let use_strict = matches!(&t, Tok::Str(s) if &**s == "use strict" && i - at as usize == 12);
        out.push(Token {
            t,
            nl,
            use_strict,
            detail,
            legacy_literal,
            at,
        });
        token_ends.push(i as u32);
        nl = false;
    }
    if interpolation {
        return Err("unterminated template interpolation".into());
    }
    out.push(Token {
        t: Tok::Eof,
        nl: true,
        use_strict: false,
        detail: LexemeDetail::Plain,
        legacy_literal: false,
        at: i as u32,
    });
    Ok((
        Lexed {
            tokens: out,
            token_ends,
            last_cover_assignment,
        },
        i,
    ))
}

struct LiteralSurrogates<'a> {
    output: Option<&'a mut Vec<Utf16Literal>>,
    unpaired: Vec<(usize, u16)>,
}

impl<'a> LiteralSurrogates<'a> {
    fn new(output: Option<&'a mut Vec<Utf16Literal>>) -> Self {
        Self {
            output,
            unpaired: Vec::new(),
        }
    }

    fn record(&mut self, offset: usize, code_unit: u16) {
        if self.output.is_some() {
            self.unpaired.push((offset, code_unit));
        }
    }

    fn finish(
        &mut self,
        text: &str,
        start: u32,
        end: u32,
        kind: Utf16LiteralKind,
    ) -> Option<Rc<[u16]>> {
        if self.unpaired.is_empty() {
            return None;
        }
        // Rebuild the actual code units from scalar runs and the offsets
        // where the compatibility text stores a replacement character.
        let mut code_units = Vec::new();
        let mut copied = 0;
        for (offset, surrogate) in self.unpaired.drain(..) {
            code_units.extend(text[copied..offset].encode_utf16());
            code_units.push(surrogate);
            copied = offset + '\u{fffd}'.len_utf8();
        }
        code_units.extend(text[copied..].encode_utf16());
        let code_units: Rc<[u16]> = code_units.into();
        if let Some(output) = self.output.as_deref_mut() {
            output.push(Utf16Literal {
                start,
                end,
                kind,
                code_units: code_units.clone(),
            });
        }
        Some(code_units)
    }
}

fn lex_template(
    chars: &[char],
    mut index: usize,
    ascii_source: Option<&str>,
    kind: SourceKind,
    keywords: SlashKeywords,
    utf16_literals: Option<&mut Vec<Utf16Literal>>,
    source_surrogates: SourceSurrogates<'_>,
    identifiers: &mut Option<&mut IdentifierCache>,
) -> Result<(Vec<TemplateSegment>, Vec<Lexed>, usize), String> {
    let mut segments = Vec::new();
    let mut expressions = Vec::new();
    let mut cooked = String::new();
    let mut surrogates = LiteralSurrogates::new(utf16_literals);
    let mut valid = true;
    let mut escaped = false;
    let mut start = index;
    loop {
        let ch = *chars.get(index).ok_or("unterminated template")?;
        index += 1;
        match ch {
            '`' | '$' if ch == '`' || chars.get(index) == Some(&'{') => {
                let cooked_utf16 = if valid {
                    surrogates.finish(
                        &cooked,
                        start as u32,
                        (index - 1) as u32,
                        Utf16LiteralKind::TemplateChunk,
                    )
                } else {
                    None
                };
                let cooked_text = valid.then(|| Rc::<str>::from(std::mem::take(&mut cooked)));
                let raw = if escaped {
                    template_raw(&chars[start..index - 1]).into()
                } else {
                    cooked_text
                        .as_ref()
                        .expect("unescaped template is valid")
                        .clone()
                };
                segments.push(TemplateSegment {
                    cooked: cooked_text,
                    cooked_utf16,
                    raw,
                    raw_utf16: source_surrogates.literal_units(chars, start, index - 1, true),
                });
                if ch == '`' {
                    return Ok((segments, expressions, index));
                }
                let (expression, next) = lex_tokens(
                    chars,
                    index + 1,
                    true,
                    ascii_source,
                    kind,
                    keywords,
                    surrogates.output.as_deref_mut(),
                    source_surrogates,
                    identifiers,
                )?;
                expressions.push(expression);
                index = next;
                start = next;
                escaped = false;
                valid = true;
                cooked.clear();
                surrogates.unpaired.clear();
            }
            '\\' => {
                escaped = true;
                if let Some(next) = template_escape(
                    chars,
                    index,
                    &mut cooked,
                    &mut surrogates,
                    source_surrogates,
                ) {
                    index = next;
                } else {
                    // Leave the rest of the source available to recognize the
                    // next interpolation or closing backtick.
                    valid = false;
                    index += 1;
                }
            }
            '\r' => {
                if chars.get(index) == Some(&'\n') {
                    index += 1;
                }
                cooked.push('\n');
            }
            ch => source_surrogates.push(
                ch,
                index - 1,
                &mut cooked,
                &mut LexemeDetail::Plain,
                &mut surrogates,
            ),
        }
    }
}

fn template_raw(chars: &[char]) -> String {
    let mut result = String::new();
    let mut chars = chars.iter().copied().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            chars.next_if_eq(&'\n');
            result.push('\n');
        } else {
            result.push(ch);
        }
    }
    result
}

fn fixed_hex_escape(chars: &[char], mut index: usize, digits: usize) -> Option<(u32, usize)> {
    let mut code = 0u32;
    for _ in 0..digits {
        code = code * 16 + chars.get(index)?.to_digit(16)?;
        index += 1;
    }
    Some((code, index))
}

fn unicode_escape(chars: &[char], mut index: usize) -> Option<(u32, usize)> {
    if chars.get(index) != Some(&'{') {
        return fixed_hex_escape(chars, index, 4);
    }
    index += 1;
    let first = index;
    let mut code = 0u32;
    while let Some(digit) = chars.get(index).and_then(|ch| ch.to_digit(16)) {
        code = code.saturating_mul(16).saturating_add(digit);
        index += 1;
    }
    (index != first && code <= 0x10ffff && chars.get(index) == Some(&'}'))
        .then_some((code, index + 1))
}

// A line continuation emits no UTF-16 units and can separate the two
// escaped units of a surrogate pair.
fn surrogate_pair(chars: &[char], mut index: usize, high: u32) -> Option<(u32, usize)> {
    while chars.get(index) == Some(&'\\')
        && let Some(&line) = chars.get(index + 1)
        && is_line_terminator(line)
    {
        index += 2;
        if line == '\r' && chars.get(index) == Some(&'\n') {
            index += 1;
        }
    }
    if !starts(chars, index, "\\u") {
        return None;
    }
    let (low, end) = unicode_escape(chars, index + 2)?;
    (0xdc00..0xe000)
        .contains(&low)
        .then(|| (0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00), end))
}

fn template_escape(
    chars: &[char],
    index: usize,
    cooked: &mut String,
    surrogates: &mut LiteralSurrogates<'_>,
    source_surrogates: SourceSurrogates<'_>,
) -> Option<usize> {
    let escaped = *chars.get(index)?;
    if escaped.is_ascii_digit()
        && (escaped != '0' || chars.get(index + 1).is_some_and(char::is_ascii_digit))
    {
        return None;
    }
    escape(
        chars,
        index,
        cooked,
        &mut LexemeDetail::Plain,
        surrogates,
        source_surrogates,
    )
}

// ─── Parser ─────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct FuncDef {
    pub params: Vec<Rc<str>>,
    pub rest: Option<Rc<str>>,
    pub body: Vec<Stmt>,
    pub arrow: bool,
    /// Set for asynchronous functions, including asynchronous generators.
    pub is_async: bool,
    /// Set for both synchronous and asynchronous generators.
    pub is_generator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VarKind {
    Var,
    Let,
    Const,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsingMode {
    Sync,
    Async,
}

#[derive(Debug)]
pub enum Stmt {
    Expr(Expr),
    Var(VarKind, Vec<(BindingPattern, Option<Expr>)>),
    Using(UsingMode, Vec<(BindingPattern, Option<Expr>)>),
    Func(Rc<str>, Rc<FuncDef>),
    Ret(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    /// The bool indicates a `for … in` loop.
    ForOf(Option<VarKind>, BindingPattern, Expr, Box<Stmt>, bool),
    /// Async iteration is kept distinct until the runtime supports the protocol.
    ForAwaitOf(Option<VarKind>, BindingPattern, Expr, Box<Stmt>),
    ForUsingOf {
        mode: UsingMode,
        await_iteration: bool,
        binding: BindingPattern,
        iterable: Expr,
        body: Box<Stmt>,
    },
    While(Expr, Box<Stmt>),
    With(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    /// `switch (x) { case a: … default: … }`; `None` is `default`.
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Block(Vec<Stmt>),
    Break,
    Continue,
    Labeled(Vec<Rc<str>>, Box<Stmt>),
    BreakTo(Rc<str>),
    /// The number of intervening iteration statements to leave.
    ContinueTo(usize),
    Throw(Expr),
    Try(
        Vec<Stmt>,
        Option<(Option<BindingPattern>, Vec<Stmt>)>,
        Option<Vec<Stmt>>,
    ),
    Empty,
    Debugger,
    /// A statement and where it starts (source ID and character offset).
    At(u64, Box<Stmt>),
    /// `import … from "specifier"` (ECMA-262 §16.2.2): (imported name,
    /// local name) pairs; the imported name is `*` for a namespace import
    /// and `default` for a default one. Bound before the module body runs.
    Import(Rc<str>, Vec<(Rc<str>, Rc<str>)>),
    /// Evaluation-phase named bindings including the literal module export
    /// name `"*"`. Every pair is a named binding, even the literal star.
    ImportWithStarName(Rc<str>, Vec<(Rc<str>, Rc<str>)>),
    /// A deferred namespace import and its local binding.
    ImportDeferred(Rc<str>, Rc<str>),
    /// A source-phase import and its local binding.
    ImportSource(Rc<str>, Rc<str>),
    /// Static module request and its string-valued import attributes.
    ModuleAttributes(Box<Stmt>, Vec<(Rc<str>, Rc<str>)>),
    /// `export` of a declaration or a local list (§16.2.3): the statement
    /// runs as written, then each (local, exported) pair is exported.
    Export(Box<Stmt>, Vec<(Rc<str>, Rc<str>)>),
    /// `export {a as b} from "x"` / `export * from "x"`: (imported,
    /// exported) pairs, `*` for all of the module's names.
    ExportFrom(Rc<str>, Vec<(Rc<str>, Rc<str>)>),
    /// Named re-export entries including the literal module export name
    /// `"*"`. Every pair names one exported binding.
    ExportFromWithStarName(Rc<str>, Vec<(Rc<str>, Rc<str>)>),
    /// `export * as "*" from "specifier"` exports the namespace under the
    /// literal name `"*"`, distinct from a star re-export.
    ExportNamespaceAsStar(Rc<str>),
}

impl Stmt {
    pub(crate) fn is_module_request(&self) -> bool {
        matches!(
            self,
            Self::Import(..)
                | Self::ImportWithStarName(..)
                | Self::ImportDeferred(..)
                | Self::ImportSource(..)
                | Self::ExportFrom(..)
                | Self::ExportFromWithStarName(..)
                | Self::ExportNamespaceAsStar(..)
                | Self::ModuleAttributes(..)
        )
    }

    pub(crate) fn bare(&self) -> &Self {
        let mut statement = self;
        while let Stmt::At(_, inner) | Stmt::Export(inner, _) | Stmt::ModuleAttributes(inner, _) =
            statement
        {
            statement = inner;
        }
        statement
    }

    /// Collect var bindings without entering nested function or class bodies.
    pub(crate) fn visit_var_declarations(&self, declare: &mut impl FnMut(&Rc<str>)) {
        match self.bare() {
            Stmt::Var(VarKind::Var, declarations) => {
                for (binding, _) in declarations {
                    binding.visit_names(declare);
                }
            }
            Stmt::Block(body) => {
                for statement in body {
                    statement.visit_var_declarations(declare);
                }
            }
            Stmt::If(_, yes, no) => {
                yes.visit_var_declarations(declare);
                if let Some(no) = no {
                    no.visit_var_declarations(declare);
                }
            }
            Stmt::For(init, _, _, body) => {
                if let Some(init) = init {
                    init.visit_var_declarations(declare);
                }
                body.visit_var_declarations(declare);
            }
            Stmt::ForOf(kind, binding, _, body, _) | Stmt::ForAwaitOf(kind, binding, _, body) => {
                if *kind == Some(VarKind::Var) {
                    binding.visit_names(declare);
                }
                body.visit_var_declarations(declare);
            }
            Stmt::While(_, body)
            | Stmt::ForUsingOf { body, .. }
            | Stmt::With(_, body)
            | Stmt::DoWhile(body, _)
            | Stmt::Labeled(_, body) => {
                body.visit_var_declarations(declare);
            }
            Stmt::Switch(_, cases) => {
                for (_, body) in cases {
                    for statement in body {
                        statement.visit_var_declarations(declare);
                    }
                }
            }
            Stmt::Try(body, catch, finally) => {
                for statement in body
                    .iter()
                    .chain(catch.iter().flat_map(|(_, body)| body))
                    .chain(finally.iter().flatten())
                {
                    statement.visit_var_declarations(declare);
                }
            }
            _ => {}
        }
    }
}

/// A declaration's binding target, with nested patterns preserved until execution.
#[derive(Debug)]
pub enum BindingPattern {
    Name(Rc<str>),
    Object(Vec<(Expr, BindingElement)>, Option<Rc<str>>),
    Array(Vec<Option<BindingElement>>, Option<Box<BindingPattern>>),
}

#[derive(Debug)]
pub struct BindingElement {
    pub pattern: BindingPattern,
    pub default: Option<Expr>,
}

/// An assignment target nested in an iteration destructuring pattern.
#[derive(Clone, Debug)]
pub enum AssignmentPattern {
    Reference(Expr),
    Object(Vec<(Expr, AssignmentElement)>, Option<Expr>),
    Array(
        Vec<Option<AssignmentElement>>,
        Option<Box<AssignmentPattern>>,
    ),
}

#[derive(Clone, Debug)]
pub struct AssignmentElement {
    pub pattern: AssignmentPattern,
    pub default: Option<Expr>,
}

impl BindingPattern {
    pub(crate) fn visit_names<'a>(&'a self, visitor: &mut impl FnMut(&'a Rc<str>)) {
        match self {
            Self::Name(name) => visitor(name),
            Self::Object(properties, rest) => {
                for (_, element) in properties {
                    element.pattern.visit_names(visitor);
                }
                if let Some(rest) = rest {
                    visitor(rest);
                }
            }
            Self::Array(elements, rest) => {
                for element in elements.iter().flatten() {
                    element.pattern.visit_names(visitor);
                }
                if let Some(rest) = rest {
                    rest.visit_names(visitor);
                }
            }
        }
    }
}

/// The local name `export default <expression>` binds (unreachable from code).
pub(crate) const DEFAULT_EXPORT_LOCAL: &str = "*default*";

/// A conditional or short-circuit decision at a source location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BranchKind {
    If,
    While,
    DoWhile,
    For,
    Conditional,
    And,
    Or,
    Nullish,
}

/// The two values of one template literal segment.
#[derive(Clone, Debug)]
pub struct TemplateSegment {
    /// Undefined cooked text represents an invalid escape in a tagged template.
    pub cooked: Option<Rc<str>>,
    /// Exact cooked text when isolated surrogates cannot fit in the UTF-8
    /// form. This field takes precedence over the compatibility text above.
    pub cooked_utf16: Option<Rc<[u16]>>,
    pub raw: Rc<str>,
    /// Raw code units when the source text contains an isolated surrogate.
    /// This field takes precedence over the compatibility text above.
    pub raw_utf16: Option<Rc<[u16]>>,
}

#[derive(Clone, Debug)]
pub enum Expr {
    /// An instrumented predicate. Evaluation returns the original value.
    Branch(u64, BranchKind, Box<Expr>),
    Num(f64),
    BigInt(Rc<BigUint>),
    Str(Rc<str>),
    /// An exact string literal containing isolated UTF-16 surrogates.
    Utf16String(Rc<[u16]>),
    /// A standalone script's unescaped `use strict` directive.
    StrictDirective(Rc<str>),
    Tpl(Vec<Rc<str>>, Vec<Expr>),
    /// Untagged template with at least one cooked chunk containing isolated
    /// UTF-16 surrogates.
    TplUtf16(Rc<[TemplateSegment]>, Vec<Expr>),
    TaggedTemplate {
        tag: Box<Expr>,
        segments: Rc<[TemplateSegment]>,
        expressions: Vec<Expr>,
    },
    Id(Rc<str>),
    /// A grouped identifier used as an assignment target. It resolves like an
    /// identifier but does not supply an inferred name for the right operand.
    ParenthesizedAssignmentIdentifier(Rc<str>),
    This,
    Arr(Vec<Expr>),
    Obj(Vec<(Rc<str>, Expr)>),
    /// An object literal with a computed property name (`{[k]: v}`): every
    /// key as an expression, in source order.
    ObjComputed(Vec<(Expr, Expr)>),
    ObjWithAccessors {
        properties: Vec<(Expr, ObjectProperty)>,
        has_prototype_setter: bool,
    },
    ObjWithSpread {
        parts: Vec<ObjectLiteralPart>,
        has_prototype_setter: bool,
    },
    Func(Rc<FuncDef>),
    ObjectMethod(Rc<FuncDef>),
    /// A named function expression: its name is bound, in a scope of its
    /// own, to the function itself (ECMA-262 §15.2.5
    /// InstantiateOrdinaryFunctionExpression).
    NamedFunc(Rc<str>, Rc<FuncDef>),
    Member(Box<Expr>, Rc<str>),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    New(Box<Expr>, Vec<Expr>),
    ImportCall(Vec<Expr>),
    ImportDeferredCall(Vec<Expr>),
    ImportSourceCall(Box<Expr>),
    ImportMeta,
    Unary(&'static str, Box<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    DefaultValue(Box<Expr>, Box<Expr>),
    Assign(&'static str, Box<Expr>, Box<Expr>),
    AssignPattern(Box<AssignmentPattern>, Box<Expr>),
    /// `++`/`--`; the bool is prefix.
    Update(&'static str, bool, Box<Expr>),
    Seq(Vec<Expr>),
    Spread(Box<Expr>),
    Hole,
    Regex(Rc<str>),
    /// A regular expression literal with an isolated surrogate in source.
    RegexUtf16(Rc<[u16]>),
    /// An uninterrupted chain. Grouping ends the short-circuiting region.
    OptionalChain(Box<Expr>, Vec<OptionalChainStep>),
    /// `await e`: see the runtime’s promise handling.
    Await(Box<Expr>),
    /// `yield e` / `yield* e` (the bool) in a generator body.
    Yield(Option<Box<Expr>>, bool),
    /// A class declaration's or expression's definition (ECMA-262 §15.7).
    Class(Rc<ClassDef>),
    ExtendedClass(Box<ExtendedClass>),
    /// `super(args)` in a derived class constructor.
    SuperCall(Vec<Expr>),
    SuperProperty(Box<Expr>),
    NewTarget,
    PrivateName(Rc<str>),
}

#[derive(Clone, Debug)]
pub struct OptionalChainStep {
    pub optional: bool,
    pub operation: OptionalChainOperation,
}

#[derive(Clone, Debug)]
pub enum OptionalChainOperation {
    Member(Rc<str>),
    Index(Expr),
    Call(Vec<Expr>),
}

/// The descriptor created by an object-literal property definition.
#[derive(Clone, Debug)]
pub enum ObjectProperty {
    Data(Expr),
    Prototype(Expr),
    Getter(Rc<FuncDef>),
    Setter(Rc<FuncDef>),
}

/// A property definition or spread source, in object-literal evaluation order.
#[derive(Clone, Debug)]
pub enum ObjectLiteralPart {
    Property {
        name: Expr,
        property: ObjectProperty,
    },
    Spread(Expr),
}

enum ObjectProperties {
    Literal(Vec<(Rc<str>, Expr)>),
    Computed(Vec<(Expr, Expr)>),
    Descriptors(Vec<(Expr, ObjectProperty)>),
    Ordered(Vec<ObjectLiteralPart>),
}

enum LiteralName {
    Scalar(Rc<str>),
    Utf16(Rc<[u16]>),
}

impl LiteralName {
    fn into_expression(self) -> Expr {
        match self {
            Self::Scalar(text) => Expr::Str(text),
            Self::Utf16(units) => Expr::Utf16String(units),
        }
    }
}

impl ObjectProperties {
    fn named(&mut self, name: Rc<str>, value: Expr) {
        match self {
            Self::Literal(properties) => properties.push((name, value)),
            Self::Computed(properties) => properties.push((Expr::Str(name), value)),
            Self::Descriptors(properties) => {
                properties.push((Expr::Str(name), ObjectProperty::Data(value)));
            }
            Self::Ordered(parts) => parts.push(ObjectLiteralPart::Property {
                name: Expr::Str(name),
                property: ObjectProperty::Data(value),
            }),
        }
    }

    fn computed(&mut self, name: Expr, value: Expr) {
        match self {
            Self::Literal(properties) => {
                let mut computed: Vec<_> = properties
                    .drain(..)
                    .map(|(key, value)| (Expr::Str(key), value))
                    .collect();
                computed.push((name, value));
                *self = Self::Computed(computed);
            }
            Self::Computed(properties) => properties.push((name, value)),
            Self::Descriptors(properties) => properties.push((name, ObjectProperty::Data(value))),
            Self::Ordered(parts) => parts.push(ObjectLiteralPart::Property {
                name,
                property: ObjectProperty::Data(value),
            }),
        }
    }

    fn accessor(&mut self, name: Expr, property: ObjectProperty) {
        let mut descriptors: Vec<_> = match self {
            Self::Literal(properties) => properties
                .drain(..)
                .map(|(key, value)| (Expr::Str(key), ObjectProperty::Data(value)))
                .collect(),
            Self::Computed(properties) => properties
                .drain(..)
                .map(|(key, value)| (key, ObjectProperty::Data(value)))
                .collect(),
            Self::Descriptors(properties) => {
                properties.push((name, property));
                return;
            }
            Self::Ordered(parts) => {
                parts.push(ObjectLiteralPart::Property { name, property });
                return;
            }
        };
        descriptors.push((name, property));
        *self = Self::Descriptors(descriptors);
    }

    fn spread(&mut self, source: Expr) {
        let mut parts: Vec<_> = match self {
            Self::Literal(properties) => properties
                .drain(..)
                .map(|(name, value)| ObjectLiteralPart::Property {
                    name: Expr::Str(name),
                    property: ObjectProperty::Data(value),
                })
                .collect(),
            Self::Computed(properties) => properties
                .drain(..)
                .map(|(name, value)| ObjectLiteralPart::Property {
                    name,
                    property: ObjectProperty::Data(value),
                })
                .collect(),
            Self::Descriptors(properties) => properties
                .drain(..)
                .map(|(name, property)| ObjectLiteralPart::Property { name, property })
                .collect(),
            Self::Ordered(parts) => {
                parts.push(ObjectLiteralPart::Spread(source));
                return;
            }
        };
        parts.push(ObjectLiteralPart::Spread(source));
        *self = Self::Ordered(parts);
    }
}

/// A parsed class with its elements in source order.
#[derive(Debug)]
pub struct ClassDef {
    pub name: Option<Rc<str>>,
    pub extends: Option<Expr>,
    pub ctor: Option<Rc<FuncDef>>,
    pub elements: Vec<ClassElement>,
}

/// A class using syntax from the decorators proposal.
#[derive(Clone, Debug)]
pub struct ExtendedClass {
    pub definition: Rc<ClassDef>,
    pub decorators: Vec<Expr>,
    pub element_extensions: Vec<ClassElementExtension>,
}

/// Decorators or auto-accessor semantics for an element in the base class.
#[derive(Clone, Debug)]
pub struct ClassElementExtension {
    pub index: usize,
    pub decorators: Vec<Expr>,
    pub is_auto_accessor: bool,
}

#[derive(Debug)]
pub enum ClassElementName {
    Literal(Rc<str>),
    Private(Rc<str>),
    Computed(Expr),
}

#[derive(Debug)]
pub enum ClassElement {
    Method {
        name: ClassElementName,
        function: Rc<FuncDef>,
        kind: ClassMethodKind,
        is_static: bool,
    },
    Field {
        name: ClassElementName,
        initializer: Option<Rc<FuncDef>>,
        is_static: bool,
    },
    StaticBlock(Rc<FuncDef>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassMethodKind {
    Method,
    Getter,
    Setter,
}

type PR<T> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AwaitContext {
    // BabyJS supports top-level await expressions in classic scripts.
    Script,
    Identifier,
    Expression,
    ModuleExpression,
    Reserved,
    ClassStaticBlock,
}

impl AwaitContext {
    fn reserves_identifier(self) -> bool {
        !matches!(self, Self::Script | Self::Identifier)
    }

    fn parses_expression(self) -> bool {
        self == Self::Script || self.permits_async_statements()
    }

    fn permits_async_statements(self) -> bool {
        matches!(self, Self::Expression | Self::ModuleExpression)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum YieldContext {
    Identifier,
    Expression,
    Reserved,
}

#[derive(Clone, Copy, Default)]
struct AbruptContext {
    can_return: bool,
    can_break: bool,
    loop_depth: usize,
    label_floor: usize,
}

struct LabelTarget {
    name: Rc<str>,
    loop_depth: Option<usize>,
}

#[derive(Clone, Copy, Default)]
struct BlockDeclarations {
    lexical: usize,
    variables: usize,
}

/// Most declaration scopes contain only a few distinct lexical names.
struct LexicalNames<'a> {
    inline: [(&'a str, bool); 8],
    len: usize,
    table: Option<std::collections::HashMap<&'a str, bool>>,
}

impl<'a> LexicalNames<'a> {
    fn new() -> Self {
        Self {
            inline: [("", false); 8],
            len: 0,
            table: None,
        }
    }

    fn insert(
        &mut self,
        name: &'a str,
        legacy_function: bool,
        reserve_hint: usize,
    ) -> Option<bool> {
        if let Some(table) = &mut self.table {
            return table.insert(name, legacy_function);
        }
        if let Some((_, previous)) = self.inline[..self.len]
            .iter_mut()
            .find(|(existing, _)| *existing == name)
        {
            return Some(std::mem::replace(previous, legacy_function));
        }
        if self.len < self.inline.len() {
            self.inline[self.len] = (name, legacy_function);
            self.len += 1;
        } else {
            let mut table = std::collections::HashMap::with_capacity(reserve_hint);
            table.extend(self.inline);
            table.insert(name, legacy_function);
            self.table = Some(table);
        }
        None
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn contains(&self, name: &str) -> bool {
        if let Some(table) = &self.table {
            return table.contains_key(name);
        }
        self.inline[..self.len]
            .iter()
            .any(|(existing, _)| *existing == name)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatementPosition {
    List,
    ModuleItem,
    Single,
}

enum DeclarationScope<'a> {
    Block,
    Script,
    Module,
    Function {
        parameters: &'a [Rc<str>],
        rest: Option<&'a Rc<str>>,
        prelude: &'a [Stmt],
    },
}

#[derive(Default)]
struct ModuleExports {
    names: HashSet<Rc<str>>,
    pending_local_bindings: HashSet<Rc<str>>,
}

struct Utf16Literals {
    literals: Vec<Utf16Literal>,
    module_statement: usize,
    exact: bool,
}

impl Utf16Literals {
    fn literal_index(&self, offset: u32) -> Option<usize> {
        self.literals
            .binary_search_by_key(&offset, |literal| literal.start)
            .ok()
    }
}

struct Parser {
    t: TokenBuffer,
    token_ends: Vec<u32>,
    definition_spans: Vec<DefinitionSpan>,
    p: usize,
    abrupt: AbruptContext,
    labels: Vec<LabelTarget>,
    /// The last long parenthesized region scanned by arrow lookahead.
    arrow_region: std::ops::Range<usize>,
    /// Offsets of opening parens that start arrow parameters in that region.
    arrow_opens: Vec<usize>,
    /// Matching delimiters in the last array/object cover grammar region.
    cover_region: std::ops::Range<usize>,
    cover_closes: Vec<usize>,
    cover_stack: Vec<usize>,
    last_cover_assignment: usize,
    /// Temporaries minted for destructuring declarations.
    tmp: usize,
    /// Parsing a module (ECMA-262 §16.2): `import`/`export` declarations.
    module: bool,
    module_exports: Option<Box<ModuleExports>>,
    utf16_literals: Option<Box<Utf16Literals>>,
    using_allowed: bool,
    yield_context: YieldContext,
    await_context: AwaitContext,
    has_top_level_await: bool,
    /// Monotonic count used to skip collision checks in ordinary statement lists.
    generator_declarations: usize,
    /// Skip scope validation passes where there are no relevant declarations.
    block_declarations: BlockDeclarations,
    class_strict: bool,
    directive_strict: bool,
    super_call_allowed: bool,
    super_property_allowed: bool,
    new_target_allowed: bool,
    forbid_arguments: bool,
    /// Each class resolves its own uses, then forwards outer-name uses.
    private_references: Vec<Vec<Rc<str>>>,
    /// The registered script id statements are marked with
    /// (`u32::MAX`: none).
    script: u32,
    instrumentation: Instrumentation,
}

impl Parser {
    fn new(lexed: Lexed) -> Self {
        Parser {
            t: lexed.tokens,
            token_ends: lexed.token_ends,
            definition_spans: Vec::new(),
            p: 0,
            abrupt: AbruptContext::default(),
            labels: Vec::new(),
            arrow_region: 0..0,
            arrow_opens: Vec::new(),
            cover_region: 0..0,
            cover_closes: Vec::new(),
            cover_stack: Vec::new(),
            last_cover_assignment: lexed.last_cover_assignment,
            tmp: 0,
            module: false,
            module_exports: None,
            utf16_literals: None,
            using_allowed: false,
            yield_context: YieldContext::Identifier,
            await_context: AwaitContext::Script,
            has_top_level_await: false,
            generator_declarations: 0,
            block_declarations: BlockDeclarations::default(),
            class_strict: false,
            directive_strict: false,
            super_call_allowed: false,
            super_property_allowed: false,
            new_target_allowed: false,
            forbid_arguments: false,
            private_references: Vec::new(),
            script: u32::MAX,
            instrumentation: Instrumentation::default(),
        }
    }
    fn record_definition(&mut self, start: usize, definition: ParsedDefinition) {
        self.definition_spans
            .push((definition, self.t[start].at..self.token_ends[self.p - 1]));
    }
    /// A line break precedes the token `k` ahead.
    fn tokens_nl(&self, k: usize) -> bool {
        self.t.get(self.p + k).is_some_and(|t| t.nl)
    }
    fn pos_for_backtrack(&self) -> usize {
        self.p
    }
    fn restore_backtrack(&mut self, p: usize) {
        self.p = p;
    }
    fn peek(&self) -> &Tok {
        &self.t[self.p].t
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.t[(self.p + k).min(self.t.len() - 1)].t
    }
    fn nl(&self) -> bool {
        self.t[self.p].nl
    }
    fn at_end(&self) -> bool {
        matches!(self.peek(), Tok::Eof)
    }
    fn is(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::P(p) if *p == s)
    }
    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Id(n) if &**n == s)
    }
    fn bump(&mut self) {
        if self.p + 1 < self.t.len() {
            self.p += 1;
        }
    }
    // Move payloads after the parser commits to consuming a token.
    fn take(&mut self) -> Tok {
        let tok = std::mem::replace(&mut self.t[self.p].t, Tok::Eof);
        self.bump();
        tok
    }
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.is(s);
        if hit {
            self.bump();
        }
        hit
    }
    fn eat_kw(&mut self, s: &str) -> bool {
        let hit = self.is_kw(s);
        if hit {
            self.bump();
        }
        hit
    }
    fn expect(&mut self, s: &str) -> PR<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected `{s}`, found {}", self.describe()))
        }
    }
    fn describe(&self) -> String {
        Self::describe_token(self.peek())
    }
    #[cold]
    fn describe_token(token: &Tok) -> String {
        match token {
            Tok::Num(n) => format!("number {n}"),
            Tok::BigInt(n) => format!("BigInt {n}n"),
            Tok::Str(_) => "a string".into(),
            Tok::Tpl(..) => "a template".into(),
            Tok::Id(n) | Tok::EscapedWord(n) => format!("`{n}`"),
            Tok::P(p) => format!("`{p}`"),
            Tok::Regex(_) | Tok::RegexUtf16(_) => "a regular expression".into(),
            Tok::Eof => "the end".into(),
        }
    }
    // These contextual words are valid ordinary identifier references when
    // escaped. Their unescaped spellings alone can trigger grammar rules.
    fn escaped_identifier(&self, name: &str) -> bool {
        matches!(name, "as" | "async" | "from" | "get" | "of" | "set")
            || (name == "await" && self.await_is_identifier())
            || (name == "yield" && self.yield_is_identifier())
            || (name != "yield" && Self::strict_reserved_word(name) && !self.strict_code())
    }

    fn yield_is_identifier(&self) -> bool {
        self.yield_context == YieldContext::Identifier && !self.strict_code()
    }

    fn await_is_identifier(&self) -> bool {
        !self.await_context.reserves_identifier()
    }

    fn can_parse_identifier(&self, t: &Tok) -> bool {
        matches!(t, Tok::Id(_)) || matches!(t, Tok::EscapedWord(n) if self.escaped_identifier(n))
    }

    fn can_bind_identifier(&self, token: &Tok) -> bool {
        self.can_parse_identifier(token)
            && matches!(token, Tok::Id(name) | Tok::EscapedWord(name)
                if self.valid_binding_name(name))
    }

    fn lexical_let_head(&self) -> bool {
        let binding = self.peek_at(1);
        matches!(binding, Tok::P("[" | "{"))
            || matches!(binding, Tok::Id(name) if matches!(name.as_ref(), "await" | "yield"))
            || self.can_bind_identifier(binding)
    }

    fn ident(&mut self) -> PR<Rc<str>> {
        if !self.can_parse_identifier(self.peek()) {
            return Err(format!("expected a name, found {}", self.describe()));
        }
        match self.take() {
            Tok::Id(n) | Tok::EscapedWord(n) => Ok(n),
            _ => unreachable!(),
        }
    }

    fn identifier_name(&mut self) -> PR<Rc<str>> {
        match self.take() {
            Tok::Id(n) | Tok::EscapedWord(n) => Ok(n),
            other => Err(format!(
                "member name, found {}",
                Self::describe_token(&other)
            )),
        }
    }

    fn check_legacy_literal(&self) -> PR<()> {
        if self.t[self.p].legacy_literal && self.strict_code() {
            return Err("legacy literal in strict code".into());
        }
        Ok(())
    }

    /// Returns a literal property key and whether it can also act as a
    /// shorthand identifier in the supported grammar.
    fn literal_property_name(&mut self) -> PR<(LiteralName, bool)> {
        self.check_legacy_literal()?;
        let position = self.p;
        Ok(match self.take() {
            Tok::Id(n) if !n.starts_with('#') => (LiteralName::Scalar(n), true),
            Tok::EscapedWord(n) => {
                let shorthand = self.escaped_identifier(&n);
                (LiteralName::Scalar(n), shorthand)
            }
            Tok::Str(n) => {
                let name = match self.exact_string_literal(position) {
                    Some(units) => LiteralName::Utf16(units),
                    None => LiteralName::Scalar(n),
                };
                (name, false)
            }
            Tok::Num(n) => (LiteralName::Scalar(num_to_str(n).into()), false),
            Tok::BigInt(n) => (LiteralName::Scalar(n.to_string().into()), false),
            other => {
                return Err(format!(
                    "expected a property name, found {}",
                    Self::describe_token(&other)
                ));
            }
        })
    }

    fn exact_string_literal(&self, position: usize) -> Option<Rc<[u16]>> {
        let metadata = self.utf16_literals.as_ref()?;
        let token = &self.t[position];
        if !metadata.exact || token.detail != LexemeDetail::UnpairedSurrogate {
            return None;
        }
        let index = metadata.literal_index(token.at)?;
        Some(metadata.literals[index].code_units.clone())
    }
    fn semi(&mut self) -> PR<()> {
        if self.eat(";") || self.is("}") || self.at_end() || self.nl() {
            Ok(())
        } else {
            Err(format!("expected `;`, found {}", self.describe()))
        }
    }

    fn program(&mut self) -> PR<Vec<Stmt>> {
        let declarations = self.block_declarations;
        let mut out = Vec::new();
        self.directive_prologue(&mut out, true)?;
        let position = if self.module {
            StatementPosition::ModuleItem
        } else {
            StatementPosition::List
        };
        while !self.at_end() {
            if self.module
                && let Some(metadata) = &mut self.utf16_literals
            {
                metadata.module_statement = out.len();
            }
            out.push(self.stmt_in_context(position)?);
        }
        let scope = if self.module {
            DeclarationScope::Module
        } else {
            DeclarationScope::Script
        };
        self.validate_declarations(out.iter(), declarations, scope)?;
        if let Some(exports) = self.module_exports.as_mut() {
            Self::validate_local_exports(&out, &mut exports.pending_local_bindings)?;
        }
        Ok(out)
    }

    fn directive_prologue(&mut self, statements: &mut Vec<Stmt>, allow_strict: bool) -> PR<()> {
        let mut legacy_directive = false;
        while matches!(self.peek(), Tok::Str(_)) {
            let token = &self.t[self.p];
            let (use_strict, legacy_literal) = (token.use_strict, token.legacy_literal);
            let mut statement = self.stmt()?;
            if !matches!(
                statement.bare(),
                Stmt::Expr(Expr::Str(_) | Expr::Utf16String(_))
            ) {
                statements.push(statement);
                break;
            }
            legacy_directive |= legacy_literal;
            if use_strict {
                if legacy_directive {
                    return Err("legacy string escape in a strict directive prologue".into());
                }
                if !allow_strict {
                    return Err("use strict with non-simple parameters".into());
                }
                self.directive_strict = true;
                if self.instrumentation.strict_directives {
                    let bare = match &mut statement {
                        Stmt::At(_, inner) => inner.as_mut(),
                        statement => statement,
                    };
                    let Stmt::Expr(expression) = bare else {
                        unreachable!("directive prologue expression");
                    };
                    let Expr::Str(text) = expression else {
                        unreachable!("directive prologue string");
                    };
                    *expression = Expr::StrictDirective(text.clone());
                }
            }
            statements.push(statement);
        }
        Ok(())
    }

    fn block(&mut self) -> PR<Vec<Stmt>> {
        self.expect("{")?;
        let declarations = self.block_declarations;
        let statements = self.block_tail(Vec::new())?;
        self.validate_declarations(statements.iter(), declarations, DeclarationScope::Block)?;
        Ok(statements)
    }

    fn function_block(
        &mut self,
        params: &[Rc<str>],
        rest: Option<&Rc<str>>,
        prelude: &[Stmt],
    ) -> PR<(Vec<Stmt>, bool)> {
        self.expect("{")?;
        let declarations = self.block_declarations;
        let mut statements = Vec::new();
        let outer_strict = self.directive_strict;
        let simple_parameters = prelude.is_empty() && rest.is_none();
        let result = self
            .directive_prologue(&mut statements, simple_parameters)
            .and_then(|()| {
                if self.strict_code()
                    && let Some(name) = params
                        .iter()
                        .chain(rest)
                        .find(|name| Self::invalid_strict_binding_name(name))
                {
                    return Err(format!("invalid strict parameter `{name}`"));
                }
                let statements = self
                    .in_abrupt_context(self.independent_abrupt_context(true), |parser| {
                        parser.block_tail(statements)
                    })?;
                let scope = DeclarationScope::Function {
                    parameters: params,
                    rest,
                    prelude,
                };
                self.validate_declarations(statements.iter(), declarations, scope)?;
                Ok((statements, self.strict_code()))
            });
        self.directive_strict = outer_strict;
        result
    }

    fn block_tail(&mut self, mut statements: Vec<Stmt>) -> PR<Vec<Stmt>> {
        let outer_using = std::mem::replace(&mut self.using_allowed, true);
        let result = (|| {
            while !self.eat("}") {
                if self.at_end() {
                    return Err("unterminated block".into());
                }
                statements.push(self.stmt()?);
            }
            Ok(statements)
        })();
        self.using_allowed = outer_using;
        result
    }

    fn strict_code(&self) -> bool {
        self.module || self.class_strict || self.directive_strict
    }

    fn strict_reserved_word(name: &str) -> bool {
        matches!(
            name,
            "implements"
                | "interface"
                | "let"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "static"
                | "yield"
        )
    }

    fn invalid_strict_binding_name(name: &str) -> bool {
        Self::strict_reserved_word(name) || matches!(name, "arguments" | "eval")
    }

    /// A statement, marked with its position when the script is registered.
    fn stmt(&mut self) -> PR<Stmt> {
        self.stmt_in_context(StatementPosition::List)
    }

    fn stmt_in_context(&mut self, position: StatementPosition) -> PR<Stmt> {
        let at = self.t[self.p].at;
        let s = self.stmt_unmarked(position)?;
        Ok(self.mark_statement(at, s))
    }

    fn mark_statement(&self, at: u32, statement: Stmt) -> Stmt {
        if self.script == u32::MAX {
            return statement;
        }
        match statement {
            Stmt::Func(..)
            | Stmt::Import(..)
            | Stmt::ImportWithStarName(..)
            | Stmt::ImportDeferred(..)
            | Stmt::ImportSource(..)
            | Stmt::ModuleAttributes(..)
            | Stmt::Export(..)
            | Stmt::ExportFrom(..)
            | Stmt::ExportFromWithStarName(..)
            | Stmt::ExportNamespaceAsStar(..) => statement,
            Stmt::Empty
            | Stmt::Block(_)
            | Stmt::Break
            | Stmt::Continue
            | Stmt::BreakTo(_)
            | Stmt::ContinueTo(_)
            | Stmt::Expr(Expr::Str(_) | Expr::Utf16String(_))
                if !self.instrumentation.sampling =>
            {
                statement
            }
            s => Stmt::At((u64::from(self.script) << 32) | u64::from(at), Box::new(s)),
        }
    }

    fn mark_branch(&self, at: u32, kind: BranchKind, predicate: Expr) -> Expr {
        if self.instrumentation.branches {
            let position = (u64::from(self.script) << 32) | u64::from(at);
            Expr::Branch(position, kind, Box::new(predicate))
        } else {
            predicate
        }
    }

    fn in_abrupt_context<T>(
        &mut self,
        context: AbruptContext,
        parse: impl FnOnce(&mut Self) -> PR<T>,
    ) -> PR<T> {
        let outer = std::mem::replace(&mut self.abrupt, context);
        let result = parse(self);
        self.abrupt = outer;
        result
    }

    fn iteration_abrupt_context(&self) -> AbruptContext {
        AbruptContext {
            can_break: true,
            loop_depth: self.abrupt.loop_depth + 1,
            ..self.abrupt
        }
    }

    fn independent_abrupt_context(&self, can_return: bool) -> AbruptContext {
        AbruptContext {
            can_return,
            label_floor: self.labels.len(),
            ..AbruptContext::default()
        }
    }

    fn is_label_start(&self) -> bool {
        matches!(self.peek(), Tok::Id(_) | Tok::EscapedWord(_))
            && matches!(self.peek_at(1), Tok::P(":"))
    }

    fn label_name(&mut self) -> PR<Rc<str>> {
        let name = self.identifier_name()?;
        if matches!(name.as_ref(), "eval" | "arguments") || self.valid_binding_name(&name) {
            Ok(name)
        } else {
            Err(format!("invalid statement label `{name}`"))
        }
    }

    fn labeled_statement(&mut self, position: StatementPosition) -> PR<Stmt> {
        let start = self.labels.len();
        let mut names = Vec::new();
        while self.is_label_start() {
            let name = self.label_name()?;
            self.expect(":")?;
            if names.contains(&name)
                || self.labels[self.abrupt.label_floor..]
                    .iter()
                    .any(|label| label.name == name)
            {
                return Err(format!("duplicate statement label `{name}`"));
            }
            names.push(name);
        }
        let loop_depth =
            matches!(self.peek(), Tok::Id(word) if matches!(word.as_ref(), "do" | "for" | "while"))
                .then_some(self.abrupt.loop_depth + 1);
        if self.is_kw("function") {
            if position == StatementPosition::Single
                || self.strict_code()
                || matches!(self.peek_at(1), Tok::P("*"))
            {
                return Err("labeled function declaration in this context".into());
            }
            // Annex B labels on ordinary functions do not introduce
            // break targets inside the separate function body.
            return self.stmt_unmarked(StatementPosition::List);
        }
        self.labels.extend(names.iter().map(|name| LabelTarget {
            name: name.clone(),
            loop_depth,
        }));
        let body = self.nondeclaration_statement();
        self.labels.truncate(start);
        Ok(Stmt::Labeled(names, Box::new(body?)))
    }

    fn abrupt_statement(&mut self, is_break: bool) -> PR<Stmt> {
        self.bump();
        if !self.nl() && matches!(self.peek(), Tok::Id(_) | Tok::EscapedWord(_)) {
            let name = self.label_name()?;
            self.semi()?;
            let Some(label) = self.labels[self.abrupt.label_floor..]
                .iter()
                .find(|label| label.name == name)
            else {
                return Err(format!("undefined statement label `{name}`"));
            };
            if is_break {
                return Ok(Stmt::BreakTo(name));
            }
            let Some(depth) = label.loop_depth else {
                return Err(format!("continue requires an iteration label `{name}`"));
            };
            return Ok(Stmt::ContinueTo(self.abrupt.loop_depth - depth));
        }
        self.semi()?;
        if is_break && self.abrupt.can_break {
            Ok(Stmt::Break)
        } else if !is_break && self.abrupt.loop_depth != 0 {
            Ok(Stmt::Continue)
        } else if is_break {
            Err("break outside a loop or switch".into())
        } else {
            Err("continue outside a loop".into())
        }
    }

    fn stmt_unmarked(&mut self, position: StatementPosition) -> PR<Stmt> {
        if self.is_label_start() {
            return self.labeled_statement(position);
        }
        let module_item = position == StatementPosition::ModuleItem;
        let start = self.p;
        if self.is("{") {
            return Ok(Stmt::Block(self.block()?));
        }
        if self.eat(";") {
            return Ok(Stmt::Empty);
        }
        if self.is("@") {
            let decorators = self.decorators(Vec::new())?;
            let exported = module_item && self.eat_kw("export");
            let default = exported && self.eat_kw("default");
            let declaration = self.class_declaration(default, decorators)?;
            return if exported && !default {
                self.export_declared_bindings(declaration)
            } else {
                Ok(declaration)
            };
        }
        if let Some(mode) = self.using_declaration_head() {
            if !self.using_allowed {
                return Err("using declaration outside a block, function, or module".into());
            }
            let binding = self.using_binding(mode)?;
            let declaration = self.using_declaration(mode, binding, true)?;
            self.semi()?;
            self.block_declarations.lexical += 1;
            return Ok(declaration);
        }
        let kw: Rc<str> = match self.peek() {
            Tok::Id(n) => n.clone(),
            _ => "".into(),
        };
        match &*kw {
            "var" | "let" | "const" if kw.as_ref() != "let" || self.lexical_let_head() => {
                let s = self.var_decl()?;
                self.semi()?;
                Ok(s)
            }
            "function" => {
                self.bump();
                self.block_declarations.lexical += 1;
                let generator = self.eat("*");
                let name = self.declaration_name()?;
                if generator {
                    self.generator_declarations += 1;
                }
                let definition =
                    self.func_body(start, Some(&name), false, generator, false, false)?;
                Ok(Stmt::Func(name, definition))
            }
            "switch" => {
                self.bump();
                self.expect("(")?;
                let discriminant = self.expr()?;
                self.expect(")")?;
                self.expect("{")?;
                let declarations = self.block_declarations;
                let mut cases: Vec<(Option<Expr>, Vec<Stmt>)> = Vec::new();
                let mut has_default = false;
                while !self.eat("}") {
                    if self.at_end() {
                        return Err("unterminated switch".into());
                    }
                    if self.eat_kw("case") {
                        let test = self.expr()?;
                        self.expect(":")?;
                        cases.push((Some(test), Vec::new()));
                    } else if self.eat_kw("default") {
                        if std::mem::replace(&mut has_default, true) {
                            return Err("multiple default clauses in a switch".into());
                        }
                        self.expect(":")?;
                        cases.push((None, Vec::new()));
                    } else {
                        if self.using_declaration_head().is_some() {
                            return Err("using declaration directly inside a switch clause".into());
                        }
                        let context = AbruptContext {
                            can_break: true,
                            ..self.abrupt
                        };
                        let statement = self.in_abrupt_context(context, Self::stmt)?;
                        let Some(case) = cases.last_mut() else {
                            return Err("statement before `case`".into());
                        };
                        case.1.push(statement);
                    }
                }
                self.validate_declarations(
                    cases.iter().flat_map(|(_, body)| body),
                    declarations,
                    DeclarationScope::Block,
                )?;
                Ok(Stmt::Switch(discriminant, cases))
            }
            "async"
                if matches!(self.peek_at(1), Tok::Id(n) if &**n == "function")
                    && !self.tokens_nl(1) =>
            {
                self.bump();
                self.bump();
                self.block_declarations.lexical += 1;
                let generator = self.eat("*");
                let name = if generator {
                    self.generator_declarations += 1;
                    self.async_generator_declaration_name()?
                } else {
                    self.declaration_name()?
                };
                let definition =
                    self.func_body(start, Some(&name), true, generator, false, false)?;
                Ok(Stmt::Func(name, definition))
            }
            "import" if module_item && !matches!(self.peek_at(1), Tok::P("(" | ".")) => {
                self.import_decl()
            }
            "export" if module_item => self.export_decl(),
            "class" => self.class_declaration(false, Vec::new()),
            "import" => {
                let expr = self.expr()?;
                self.semi()?;
                Ok(Stmt::Expr(expr))
            }
            "export" => Err(format!("`{kw}`")),
            "debugger" => {
                self.bump();
                self.semi()?;
                Ok(Stmt::Debugger)
            }
            "if" => {
                self.bump();
                self.expect("(")?;
                let at = self.t[self.p].at;
                let c = self.expr()?;
                let c = self.mark_branch(at, BranchKind::If, c);
                self.expect(")")?;
                let a = Box::new(self.if_branch()?);
                let b = if self.eat_kw("else") {
                    Some(Box::new(self.if_branch()?))
                } else {
                    None
                };
                Ok(Stmt::If(c, a, b))
            }
            "with" => {
                if self.strict_code() {
                    return Err("with statement in strict code".into());
                }
                self.bump();
                self.expect("(")?;
                let object = self.expr()?;
                self.expect(")")?;
                let body = self.nondeclaration_statement()?;
                Ok(Stmt::With(object, Box::new(body)))
            }
            "while" => {
                self.bump();
                self.expect("(")?;
                let at = self.t[self.p].at;
                let c = self.expr()?;
                let c = self.mark_branch(at, BranchKind::While, c);
                self.expect(")")?;
                let body = self.in_abrupt_context(
                    self.iteration_abrupt_context(),
                    Self::nondeclaration_statement,
                )?;
                Ok(Stmt::While(c, Box::new(body)))
            }
            "do" => {
                self.bump();
                let body = self.in_abrupt_context(
                    self.iteration_abrupt_context(),
                    Self::nondeclaration_statement,
                )?;
                if !self.eat_kw("while") {
                    return Err("expected `while`".into());
                }
                self.expect("(")?;
                let at = self.t[self.p].at;
                let c = self.expr()?;
                let c = self.mark_branch(at, BranchKind::DoWhile, c);
                self.expect(")")?;
                self.eat(";");
                Ok(Stmt::DoWhile(Box::new(body), c))
            }
            "for" => self.for_stmt(),
            "return" => {
                if !self.abrupt.can_return {
                    let message = if self.await_context == AwaitContext::ClassStaticBlock {
                        "return in a class static block"
                    } else {
                        "return outside a function body"
                    };
                    return Err(message.into());
                }
                self.bump();
                let v = if self.is(";") || self.is("}") || self.at_end() || self.nl() {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.semi()?;
                Ok(Stmt::Ret(v))
            }
            "break" | "continue" => self.abrupt_statement(kw.as_ref() == "break"),
            "throw" => {
                self.bump();
                if self.nl() {
                    return Err("line terminator after throw".into());
                }
                let e = self.expr()?;
                self.semi()?;
                Ok(Stmt::Throw(e))
            }
            "try" => {
                self.bump();
                let body = self.block()?;
                let catch = if self.eat_kw("catch") {
                    let name = if self.eat("(") {
                        let target = self.binding_pattern()?;
                        Self::check_unique_bindings(std::iter::once(&target))?;
                        self.expect(")")?;
                        Some(target)
                    } else {
                        None
                    };
                    let declarations = self.block_declarations;
                    let body = self.block()?;
                    if let Some(parameter) = &name {
                        self.validate_catch_binding(parameter, &body, declarations)?;
                    }
                    Some((name, body))
                } else {
                    None
                };
                let finally = if self.eat_kw("finally") {
                    Some(self.block()?)
                } else {
                    None
                };
                if catch.is_none() && finally.is_none() {
                    return Err("try requires a catch or finally block".into());
                }
                Ok(Stmt::Try(body, catch, finally))
            }
            _ => {
                let e = self.expr()?;
                self.semi()?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    fn if_branch(&mut self) -> PR<Stmt> {
        // Annex B permits an ordinary FunctionDeclaration in a sloppy if
        // branch. It does not extend other declaration forms.
        if self.is_kw("function") && !self.strict_code() && !matches!(self.peek_at(1), Tok::P("*"))
        {
            self.stmt()
        } else {
            self.nondeclaration_statement()
        }
    }

    fn var_kind(&mut self) -> VarKind {
        if self.eat_kw("var") {
            self.block_declarations.variables += 1;
            return VarKind::Var;
        }
        self.block_declarations.lexical += 1;
        if self.eat_kw("const") {
            VarKind::Const
        } else {
            self.bump();
            VarKind::Let
        }
    }

    fn binding_pattern(&mut self) -> PR<BindingPattern> {
        if self.eat("[") {
            let mut elements = Vec::new();
            let mut rest = None;
            while !self.eat("]") {
                if self.eat("...") {
                    rest = Some(Box::new(self.binding_pattern()?));
                    self.expect("]")?;
                    break;
                }
                if self.eat(",") {
                    elements.push(None);
                    continue;
                }
                let pattern = self.binding_pattern()?;
                elements.push(Some(self.binding_element(pattern)?));
                if !self.eat(",") {
                    self.expect("]")?;
                    break;
                }
            }
            Ok(BindingPattern::Array(elements, rest))
        } else if self.eat("{") {
            let mut properties = Vec::new();
            while !self.eat("}") {
                if self.eat("...") {
                    let name = self.ident()?;
                    if !self.valid_binding_name(&name) {
                        return Err(format!("invalid object rest binding name `{name}`"));
                    }
                    self.expect("}")?;
                    return Ok(BindingPattern::Object(properties, Some(name)));
                }
                let (key, pattern) = if self.eat("[") {
                    let key = self.assign()?;
                    self.expect("]")?;
                    self.expect(":")?;
                    // A computed property counts as a parameter expression
                    // even when its key is a string literal.
                    let key = if matches!(key, Expr::Str(_) | Expr::Utf16String(_)) {
                        Expr::Seq(vec![key])
                    } else {
                        key
                    };
                    (key, self.binding_pattern()?)
                } else {
                    let (key, shorthand) = self.literal_property_name()?;
                    let pattern = if self.eat(":") {
                        self.binding_pattern()?
                    } else if shorthand
                        && let LiteralName::Scalar(name) = &key
                        && self.valid_binding_name(name)
                    {
                        BindingPattern::Name(name.clone())
                    } else {
                        return Err("a destructuring property name needs a binding target".into());
                    };
                    (key.into_expression(), pattern)
                };
                properties.push((key, self.binding_element(pattern)?));
                if !self.eat(",") {
                    self.expect("}")?;
                    break;
                }
            }
            Ok(BindingPattern::Object(properties, None))
        } else {
            let name = self.ident()?;
            if self.valid_binding_name(&name) {
                Ok(BindingPattern::Name(name))
            } else {
                Err(format!("invalid binding name `{name}`"))
            }
        }
    }

    fn valid_binding_name(&self, name: &str) -> bool {
        !name.starts_with('#')
            && !matches!(
                name,
                "break"
                    | "case"
                    | "catch"
                    | "class"
                    | "const"
                    | "continue"
                    | "debugger"
                    | "default"
                    | "delete"
                    | "do"
                    | "else"
                    | "enum"
                    | "export"
                    | "extends"
                    | "false"
                    | "finally"
                    | "for"
                    | "function"
                    | "if"
                    | "import"
                    | "in"
                    | "instanceof"
                    | "new"
                    | "null"
                    | "return"
                    | "super"
                    | "switch"
                    | "this"
                    | "throw"
                    | "true"
                    | "try"
                    | "typeof"
                    | "var"
                    | "void"
                    | "while"
                    | "with"
            )
            && !(name == "yield" && self.yield_context != YieldContext::Identifier)
            && !(self.strict_code() && Self::invalid_strict_binding_name(name))
            && !(name == "await" && !self.await_is_identifier())
    }

    fn declaration_name(&mut self) -> PR<Rc<str>> {
        let name = self.ident()?;
        if self.valid_binding_name(&name) {
            Ok(name)
        } else {
            Err(format!("invalid declaration name `{name}`"))
        }
    }

    fn async_generator_declaration_name(&mut self) -> PR<Rc<str>> {
        // Unlike function expressions, a declaration names a binding in the
        // surrounding grammar context, where await or yield may be identifiers.
        let name = if matches!(self.peek(), Tok::EscapedWord(name) if matches!(name.as_ref(), "await" | "yield"))
        {
            let Tok::EscapedWord(name) = self.take() else {
                unreachable!()
            };
            name
        } else {
            self.declaration_name()?
        };
        if !self.valid_binding_name(&name) {
            return Err(format!("invalid async generator declaration name `{name}`"));
        }
        Ok(name)
    }

    fn class_declaration(&mut self, export_default: bool, decorators: Vec<Expr>) -> PR<Stmt> {
        let start = self.p;
        if !self.eat_kw("class") {
            return Err("decorators require a class declaration".into());
        }
        self.block_declarations.lexical += 1;
        let name = if export_default && (self.is_kw("extends") || self.is("{")) {
            None
        } else {
            Some(self.class_name()?)
        };
        let binding: Rc<str> = name.clone().unwrap_or_else(|| DEFAULT_EXPORT_LOCAL.into());
        let definition = self.class_tail(start, name, decorators)?;
        let exported = export_default.then(|| vec![(binding.clone(), "default".into())]);
        let declaration = Stmt::Var(
            VarKind::Let,
            vec![(BindingPattern::Name(binding), Some(definition))],
        );
        match exported {
            Some(names) => self.local_module_export(declaration, names),
            None => Ok(declaration),
        }
    }

    fn class_name(&mut self) -> PR<Rc<str>> {
        let name = if matches!(self.peek(), Tok::EscapedWord(word) if word.as_ref() == "await") {
            let Tok::EscapedWord(name) = self.take() else {
                unreachable!()
            };
            name
        } else {
            self.ident()?
        };
        if self.valid_binding_name(&name)
            && !matches!(
                name.as_ref(),
                "arguments"
                    | "eval"
                    | "implements"
                    | "interface"
                    | "let"
                    | "package"
                    | "private"
                    | "protected"
                    | "public"
                    | "static"
                    | "yield"
            )
        {
            Ok(name)
        } else {
            Err(format!("invalid class name `{name}`"))
        }
    }

    fn check_unique_bindings<'a>(bindings: impl IntoIterator<Item = &'a BindingPattern>) -> PR<()> {
        Self::check_unique_binding_names(std::iter::empty(), bindings)
    }

    fn check_unique_binding_names<'a>(
        names: impl IntoIterator<Item = &'a Rc<str>>,
        bindings: impl IntoIterator<Item = &'a BindingPattern>,
    ) -> PR<()> {
        // Most parameter lists and binding patterns fit without a hash table.
        let mut inline = [""; 8];
        let mut used = 0;
        let mut seen = None::<std::collections::HashSet<&str>>;
        let mut duplicate = None;
        let mut visit = |name: &'a Rc<str>| {
            let text = name.as_ref();
            let already_seen = if let Some(seen) = &mut seen {
                !seen.insert(text)
            } else if inline[..used].contains(&text) {
                true
            } else if used < inline.len() {
                inline[used] = text;
                used += 1;
                false
            } else {
                let mut names = std::collections::HashSet::with_capacity(inline.len() * 2);
                names.extend(inline);
                names.insert(text);
                seen = Some(names);
                false
            };
            if already_seen {
                duplicate = Some(name);
            }
        };
        for name in names {
            visit(name);
        }
        for binding in bindings {
            binding.visit_names(&mut visit);
        }
        match duplicate {
            Some(name) => Err(format!("duplicate binding `{name}`")),
            None => Ok(()),
        }
    }

    fn binding_element(&mut self, pattern: BindingPattern) -> PR<BindingElement> {
        let default = if self.eat("=") {
            Some(self.assign()?)
        } else {
            None
        };
        Ok(BindingElement { pattern, default })
    }

    fn pattern_argument(&mut self) -> Rc<str> {
        self.tmp += 1;
        format!("\u{1}destructure{}", self.tmp).into()
    }

    fn defaulted(read: Expr, fallback: Expr) -> Expr {
        Expr::DefaultValue(Box::new(read), Box::new(fallback))
    }

    /// A module specifier string.
    fn specifier(&mut self) -> PR<Rc<str>> {
        self.module_literal(|statement| Utf16LiteralKind::ModuleSpecifier { statement });
        match self.take() {
            Tok::Str(s) => Ok(s),
            _ => Err("expected a module specifier".into()),
        }
    }

    fn module_literal(
        &mut self,
        kind: impl FnOnce(usize) -> Utf16LiteralKind,
    ) -> Option<Rc<[u16]>> {
        let token = &self.t[self.p];
        if token.detail != LexemeDetail::UnpairedSurrogate {
            return None;
        }
        let metadata = self.utf16_literals.as_mut()?;
        let index = metadata.literal_index(token.at)?;
        let literal = &mut metadata.literals[index];
        literal.kind = kind(metadata.module_statement);
        Some(literal.code_units.clone())
    }

    fn module_export_name(&mut self) -> PR<(Rc<str>, bool)> {
        if self.t[self.p].detail == LexemeDetail::UnpairedSurrogate {
            return Err("unpaired surrogate in a module import/export name".into());
        }
        match self.take() {
            Tok::Id(name) | Tok::EscapedWord(name) if !name.starts_with('#') => Ok((name, false)),
            Tok::Str(name) => Ok((name, true)),
            _ => Err("expected a module import/export name".into()),
        }
    }

    fn import_binding(&mut self) -> PR<Rc<str>> {
        let name = self.ident()?;
        if !self.valid_binding_name(&name) {
            return Err(format!("invalid import binding {name}"));
        }
        Ok(name)
    }

    fn eat_module_keyword(&mut self, keyword: &str) -> bool {
        self.t[self.p].detail != LexemeDetail::EscapedIdentifier && self.eat_kw(keyword)
    }

    /// Parse named imports or exports. The latter may refer to module entries
    /// or to local bindings, depending on whether a from-clause follows.
    fn named_bindings(&mut self, importing: bool) -> PR<(Vec<(Rc<str>, Rc<str>)>, bool)> {
        self.expect("{")?;
        let mut bindings = Vec::new();
        let mut valid_local_references = true;
        while !self.eat("}") {
            let (name, is_string) = self.module_export_name()?;
            let alias = if self.eat_module_keyword("as") {
                if importing {
                    self.import_binding()?
                } else {
                    self.module_export_name()?.0
                }
            } else {
                if importing && (is_string || !self.valid_binding_name(&name)) {
                    return Err(format!("invalid unaliased import binding {name}"));
                }
                name.clone()
            };
            valid_local_references &= !is_string
                && (matches!(name.as_ref(), "eval" | "arguments")
                    || self.valid_binding_name(&name));
            bindings.push((name, alias));
            if !self.eat(",") {
                self.expect("}")?;
                break;
            }
        }
        Ok((bindings, valid_local_references))
    }

    fn finish_module_request(&mut self, declaration: Stmt) -> PR<Stmt> {
        #[derive(PartialEq, Eq, Hash)]
        enum AttributeName {
            Scalar(Rc<str>),
            Utf16(Rc<[u16]>),
        }

        let declaration = if self.eat_kw("with") {
            self.expect("{")?;
            let mut attributes = Vec::new();
            let mut keys = HashSet::new();
            while !self.eat("}") {
                let attribute = attributes.len();
                let exact_key =
                    self.module_literal(|statement| Utf16LiteralKind::ModuleAttributeKey {
                        statement,
                        attribute,
                    });
                let key = match self.take() {
                    Tok::Id(name) | Tok::EscapedWord(name) if !name.starts_with('#') => name,
                    Tok::Str(name) => name,
                    _ => return Err("expected an import attribute key".into()),
                };
                self.expect(":")?;
                self.module_literal(|statement| Utf16LiteralKind::ModuleAttributeValue {
                    statement,
                    attribute,
                });
                let value = match self.take() {
                    Tok::Str(value) => value,
                    _ => return Err("import attribute values must be string literals".into()),
                };
                let name = match exact_key {
                    Some(text) => AttributeName::Utf16(text),
                    None => AttributeName::Scalar(key.clone()),
                };
                if !keys.insert(name) {
                    return Err(format!("duplicate import attribute {key}"));
                }
                attributes.push((key, value));
                if !self.eat(",") {
                    self.expect("}")?;
                    break;
                }
            }
            Stmt::ModuleAttributes(Box::new(declaration), attributes)
        } else {
            declaration
        };
        self.semi()?;
        Ok(declaration)
    }

    /// ECMA-262 §16.2.2 ImportDeclaration.
    fn import_decl(&mut self) -> PR<Stmt> {
        self.bump();
        if self.is_kw("source")
            && matches!(self.peek_at(2), Tok::Id(name) if name.as_ref() == "from")
        {
            if self.t[self.p].detail == LexemeDetail::EscapedIdentifier {
                return Err("escaped source in a source-phase import".into());
            }
            self.bump();
            let local = self.import_binding()?;
            if !self.eat_module_keyword("from") {
                return Err("expected `from` in a source-phase import".into());
            }
            let from = self.specifier()?;
            self.semi()?;
            self.block_declarations.lexical += 1;
            return Ok(Stmt::ImportSource(from, local));
        }
        if self.is_kw("defer") && matches!(self.peek_at(1), Tok::P("*")) {
            if self.t[self.p].detail == LexemeDetail::EscapedIdentifier {
                return Err("escaped defer in a deferred namespace import".into());
            }
            self.bump();
            self.bump();
            if !self.eat_module_keyword("as") {
                return Err("expected `as` in a deferred namespace import".into());
            }
            let local = self.import_binding()?;
            if !self.eat_module_keyword("from") {
                return Err("expected `from` in a deferred namespace import".into());
            }
            let from = self.specifier()?;
            self.block_declarations.lexical += 1;
            return self.finish_module_request(Stmt::ImportDeferred(from, local));
        }
        let mut names = Vec::new();
        let mut literal_star = false;
        if !matches!(self.peek(), Tok::Str(_)) {
            let named_or_namespace = if self.is("{") || self.is("*") {
                true
            } else {
                names.push(("default".into(), self.import_binding()?));
                self.eat(",")
            };
            if named_or_namespace {
                if self.eat("*") {
                    if !self.eat_module_keyword("as") {
                        return Err("expected a namespace import alias".into());
                    }
                    names.push(("*".into(), self.import_binding()?));
                } else {
                    let (named, _) = self.named_bindings(true)?;
                    literal_star = named.iter().any(|(name, _)| name.as_ref() == "*");
                    names.extend(named);
                }
            }
            if !self.eat_module_keyword("from") {
                return Err(format!("expected from, found {}", self.describe()));
            }
        }
        let from = self.specifier()?;
        if !names.is_empty() {
            self.block_declarations.lexical += 1;
        }
        self.finish_module_request(if literal_star {
            Stmt::ImportWithStarName(from, names)
        } else {
            Stmt::Import(from, names)
        })
    }

    fn record_module_exports(
        &mut self,
        names: &[(Rc<str>, Rc<str>)],
        local_references: bool,
    ) -> PR<()> {
        if names.is_empty() {
            return Ok(());
        }
        let exports = self.module_exports.get_or_insert_with(Box::default);
        for (local, name) in names {
            if !exports.names.insert(name.clone()) {
                return Err(format!("duplicate module export {name}"));
            }
            if local_references {
                exports.pending_local_bindings.insert(local.clone());
            }
        }
        Ok(())
    }

    fn validate_local_exports(statements: &[Stmt], required: &mut HashSet<Rc<str>>) -> PR<()> {
        for statement in statements {
            if required.is_empty() {
                return Ok(());
            }
            let mut declare = |name: &Rc<str>| {
                required.remove(name);
            };
            match statement.bare() {
                Stmt::Func(name, _)
                | Stmt::ImportDeferred(_, name)
                | Stmt::ImportSource(_, name) => declare(name),
                Stmt::Import(_, names) | Stmt::ImportWithStarName(_, names) => {
                    for (_, local) in names {
                        declare(local);
                    }
                }
                Stmt::Var(_, declarations) | Stmt::Using(_, declarations) => {
                    for (pattern, _) in declarations {
                        pattern.visit_names(&mut declare);
                    }
                }
                _ => statement.visit_var_declarations(&mut declare),
            }
        }
        if let Some(name) = required.iter().next() {
            return Err(format!("unbound local module export {name}"));
        }
        Ok(())
    }

    fn local_module_export(
        &mut self,
        declaration: Stmt,
        names: Vec<(Rc<str>, Rc<str>)>,
    ) -> PR<Stmt> {
        self.record_module_exports(&names, matches!(declaration, Stmt::Empty))?;
        Ok(Stmt::Export(Box::new(declaration), names))
    }

    /// ECMA-262 §16.2.3 ExportDeclaration.
    fn export_decl(&mut self) -> PR<Stmt> {
        self.bump();
        if self.eat_kw("default") {
            if self.is_kw("class") || self.is("@") {
                let decorators = self.decorators(Vec::new())?;
                return self.class_declaration(true, decorators);
            }
            self.block_declarations.lexical += 1;
            let is_func = self.is_kw("function")
                || (self.is_kw("async")
                    && !self.tokens_nl(1)
                    && matches!(self.peek_at(1), Tok::Id(n) if &**n == "function"));
            if is_func {
                let start = self.p;
                let is_async = self.eat_kw("async");
                self.bump();
                let generator = self.eat("*");
                if generator {
                    self.generator_declarations += 1;
                }
                let name: Rc<str> = if self.is("(") {
                    DEFAULT_EXPORT_LOCAL.into()
                } else if is_async && generator {
                    self.async_generator_declaration_name()?
                } else {
                    self.declaration_name()?
                };
                let def = self.func_body(start, Some(&name), is_async, generator, false, false)?;
                return self.local_module_export(
                    Stmt::Func(name.clone(), def),
                    vec![(name, "default".into())],
                );
            }
            let e = self.assign()?;
            self.semi()?;
            return self.local_module_export(
                Stmt::Var(
                    VarKind::Let,
                    vec![(BindingPattern::Name(DEFAULT_EXPORT_LOCAL.into()), Some(e))],
                ),
                vec![(DEFAULT_EXPORT_LOCAL.into(), "default".into())],
            );
        }
        if self.eat("*") {
            let namespace_name = if self.eat_module_keyword("as") {
                let (name, _) = self.module_export_name()?;
                self.record_module_exports(&[("*".into(), name.clone())], false)?;
                Some(name)
            } else {
                None
            };
            if !self.eat_module_keyword("from") {
                return Err("expected `from`".into());
            }
            let from = self.specifier()?;
            return self.finish_module_request(match namespace_name {
                Some(name) if name.as_ref() == "*" => Stmt::ExportNamespaceAsStar(from),
                Some(name) => Stmt::ExportFrom(from, vec![("*".into(), name)]),
                None => Stmt::ExportFrom(from, vec![("*".into(), "*".into())]),
            });
        }
        if self.is("{") {
            let (names, valid_local_references) = self.named_bindings(false)?;
            if self.eat_module_keyword("from") {
                let from = self.specifier()?;
                self.record_module_exports(&names, false)?;
                return self.finish_module_request(
                    if names.iter().any(|(name, _)| name.as_ref() == "*") {
                        Stmt::ExportFromWithStarName(from, names)
                    } else {
                        Stmt::ExportFrom(from, names)
                    },
                );
            }
            if !valid_local_references {
                return Err("invalid local binding reference in an export".into());
            }
            self.semi()?;
            return self.local_module_export(Stmt::Empty, names);
        }
        let decl = self.stmt_unmarked(StatementPosition::List)?;
        self.export_declared_bindings(decl)
    }

    fn export_declared_bindings(&mut self, decl: Stmt) -> PR<Stmt> {
        let names: Vec<Rc<str>> = match &decl {
            Stmt::Var(_, decls) => {
                let mut names = Vec::new();
                for (binding, _) in decls {
                    binding.visit_names(&mut |name| names.push(name.clone()));
                }
                names
            }
            Stmt::Func(name, _) => vec![name.clone()],
            _ => return Err("unsupported export".into()),
        };
        self.local_module_export(decl, names.into_iter().map(|n| (n.clone(), n)).collect())
    }

    fn using_declaration_head(&self) -> Option<UsingMode> {
        let keyword = match self.peek() {
            Tok::Id(name) if name.as_ref() == "using" => 0,
            Tok::Id(name)
                if name.as_ref() == "await"
                    && self.await_context.permits_async_statements()
                    && !self.tokens_nl(1) =>
            {
                1
            }
            _ => return None,
        };
        if !matches!(self.peek_at(keyword), Tok::Id(name) if name.as_ref() == "using")
            || self.t[self.p + keyword].detail == LexemeDetail::EscapedIdentifier
            || self.tokens_nl(keyword + 1)
        {
            return None;
        }
        if !self.can_bind_identifier(self.peek_at(keyword + 1)) {
            return None;
        }
        Some(if keyword == 0 {
            UsingMode::Sync
        } else {
            UsingMode::Async
        })
    }

    fn using_binding(&mut self, mode: UsingMode) -> PR<BindingPattern> {
        self.bump();
        if mode == UsingMode::Async {
            self.has_top_level_await |= self.await_context == AwaitContext::ModuleExpression;
            self.bump();
        }
        Ok(BindingPattern::Name(self.ident()?))
    }

    fn using_declaration(
        &mut self,
        mode: UsingMode,
        binding: BindingPattern,
        allow_in: bool,
    ) -> PR<Stmt> {
        let Stmt::Var(_, declarations) =
            self.var_declarations(VarKind::Const, binding, allow_in)?
        else {
            unreachable!("var_declarations returns a variable declaration")
        };
        if declarations
            .iter()
            .any(|(binding, _)| !matches!(binding, BindingPattern::Name(_)))
        {
            return Err("using declarations require individual binding identifiers".into());
        }
        Ok(Stmt::Using(mode, declarations))
    }

    fn var_decl(&mut self) -> PR<Stmt> {
        let kind = self.var_kind();
        let binding = self.binding_pattern()?;
        self.var_declarations(kind, binding, true)
    }

    fn var_declarations(
        &mut self,
        kind: VarKind,
        mut binding: BindingPattern,
        allow_in: bool,
    ) -> PR<Stmt> {
        let mut decls = Vec::new();
        loop {
            if kind != VarKind::Var {
                let mut binds_let = false;
                binding.visit_names(&mut |name| {
                    binds_let |= name.as_ref() == "let";
                });
                if binds_let {
                    return Err("lexical declaration cannot bind let".into());
                }
            }
            let init = if self.eat("=") {
                Some(self.assign_with_in(allow_in)?)
            } else if !matches!(binding, BindingPattern::Name(_)) || kind == VarKind::Const {
                return Err("binding pattern or const requires an initializer".into());
            } else {
                None
            };
            decls.push((binding, init));
            if !self.eat(",") {
                break;
            }
            binding = self.binding_pattern()?;
        }
        // Only destructuring's redeclaration checks are handled here. The full
        // statement-list early-error checks belong at the scope boundary.
        if kind != VarKind::Var
            && allow_in
            && decls
                .iter()
                .any(|(p, _)| !matches!(p, BindingPattern::Name(_)))
        {
            Self::check_unique_bindings(decls.iter().map(|(binding, _)| binding))?;
        }
        Ok(Stmt::Var(kind, decls))
    }

    fn for_using_declaration_head(&self) -> Option<UsingMode> {
        let mode = self.using_declaration_head()?;
        // A plain "for (using of ..." starts an ordinary for-of head.
        // "for (using of = ...; ..." can declare a resource named "of".
        if mode == UsingMode::Sync
            && matches!(self.peek_at(1), Tok::Id(name) if name.as_ref() == "of")
            && !matches!(self.peek_at(2), Tok::P("="))
        {
            return None;
        }
        Some(mode)
    }

    fn for_stmt(&mut self) -> PR<Stmt> {
        self.bump();
        let await_iteration = self.eat_kw("await");
        if await_iteration && !self.await_context.permits_async_statements() {
            return Err("for await outside an async function or module body".into());
        }
        self.has_top_level_await |=
            await_iteration && self.await_context == AwaitContext::ModuleExpression;
        self.expect("(")?;
        let decl = matches!(self.peek(), Tok::Id(n) if matches!(n.as_ref(), "var" | "const"))
            || (self.is_kw("let") && self.lexical_let_head());
        let init = if self.is(";") {
            None
        } else if decl {
            let kind = self.var_kind();
            let binding = self.binding_pattern()?;
            if let Some(is_in) = self.for_iteration_separator() {
                return self.for_iteration(Some(kind), binding, None, is_in, await_iteration);
            }
            let declaration = self.var_declarations(kind, binding, false)?;
            if kind == VarKind::Var && !self.strict_code() && self.eat_kw("in") {
                let Stmt::Var(_, bindings) = &declaration else {
                    unreachable!("var_declarations returns a variable declaration")
                };
                let [(BindingPattern::Name(name), Some(_))] = bindings.as_slice() else {
                    return Err("for-in initializer requires one var binding identifier".into());
                };
                let iteration = self.for_iteration(
                    Some(VarKind::Var),
                    BindingPattern::Name(name.clone()),
                    None,
                    true,
                    await_iteration,
                )?;
                // Annex B evaluates the initializer once before the source.
                return Ok(Stmt::Block(vec![declaration, iteration]));
            }
            Some(Box::new(declaration))
        } else if let Some(mode) = self.for_using_declaration_head() {
            let binding = self.using_binding(mode)?;
            if let Some(is_in) = self.for_iteration_separator() {
                if is_in {
                    return Err("using is only valid in of iteration".into());
                }
                let (iterable, body) = self.for_iteration_body(false)?;
                Self::validate_for_lexical_names(std::iter::once(&binding), &body)?;
                return Ok(Stmt::ForUsingOf {
                    mode,
                    await_iteration,
                    binding,
                    iterable,
                    body: Box::new(body),
                });
            }
            Some(Box::new(self.using_declaration(mode, binding, false)?))
        } else if self.composite_pattern_followed_by(
            |t| matches!(t, Tok::Id(word) if matches!(word.as_ref(), "in" | "of")),
        ) {
            let pattern = self.assignment_pattern()?;
            let is_in = self
                .for_iteration_separator()
                .ok_or_else(|| "expected a destructuring iteration separator".to_owned())?;
            let item = self.pattern_argument();
            let assignment =
                Expr::AssignPattern(Box::new(pattern), Box::new(Expr::Id(item.clone())));
            return self.for_iteration(
                Some(VarKind::Let),
                BindingPattern::Name(item),
                Some(assignment),
                is_in,
                await_iteration,
            );
        } else {
            let bare_async = self.is_kw("async");
            let starts_with_let = self.is_kw("let");
            let expression = self.expr_with_in(false)?;
            if let Some(is_in) = self.for_iteration_separator() {
                if !is_in && starts_with_let {
                    return Err("a for-of assignment target cannot start with let".into());
                }
                return match expression {
                    Expr::Id(name) => {
                        if !self.valid_binding_name(&name)
                            || (!is_in && !await_iteration && bare_async)
                        {
                            return Err("invalid for-in or for-of assignment target".into());
                        }
                        self.for_iteration(
                            None,
                            BindingPattern::Name(name),
                            None,
                            is_in,
                            await_iteration,
                        )
                    }
                    target @ (Expr::Member(..)
                    | Expr::Index(..)
                    | Expr::SuperProperty(_)
                    | Expr::Call(..)) => {
                        if matches!(target, Expr::Call(..)) && self.strict_code() {
                            return Err("call expression is not a strict iteration target".into());
                        }
                        let item = self.pattern_argument();
                        let assignment =
                            Expr::Assign("=", Box::new(target), Box::new(Expr::Id(item.clone())));
                        self.for_iteration(
                            Some(VarKind::Let),
                            BindingPattern::Name(item),
                            Some(assignment),
                            is_in,
                            await_iteration,
                        )
                    }
                    _ => Err("unsupported for-in or for-of assignment target".into()),
                };
            }
            Some(Box::new(Stmt::Expr(expression)))
        };
        if await_iteration {
            return Err("for await requires an of iteration head".into());
        }
        self.expect(";")?;
        let cond = if self.is(";") {
            None
        } else {
            let at = self.t[self.p].at;
            let predicate = self.expr()?;
            Some(self.mark_branch(at, BranchKind::For, predicate))
        };
        self.expect(";")?;
        let update = if self.is(")") {
            None
        } else {
            Some(self.expr()?)
        };
        self.expect(")")?;
        let body = self.in_abrupt_context(
            self.iteration_abrupt_context(),
            Self::nondeclaration_statement,
        )?;
        if let Some(
            Stmt::Var(VarKind::Let | VarKind::Const, declarations) | Stmt::Using(_, declarations),
        ) = init.as_deref()
        {
            Self::validate_for_lexical_names(
                declarations.iter().map(|(binding, _)| binding),
                &body,
            )?;
        }
        Ok(Stmt::For(init, cond, update, Box::new(body)))
    }

    // Locate a cover pattern before committing to its grammar. Every matched
    // delimiter in the region is saved so nested composite expressions need
    // no repeated token scans.
    fn composite_pattern_followed_by(&mut self, is_follow: impl FnOnce(&Tok) -> bool) -> bool {
        if !matches!(self.peek(), Tok::P("[" | "{")) {
            return false;
        }
        if !self.cover_region.contains(&self.p) {
            self.scan_cover_region();
        }
        self.cover_region.contains(&self.p)
            && self.cover_closes[self.p - self.cover_region.start] != 0
            && is_follow(&self.t[self.cover_closes[self.p - self.cover_region.start] + 1].t)
    }

    fn scan_cover_region(&mut self) {
        self.cover_closes.clear();
        self.cover_stack.clear();
        for index in self.p..self.t.len() {
            self.cover_closes.push(0);
            match self.t[index].t {
                Tok::P("[" | "{" | "(") => self.cover_stack.push(index),
                Tok::P(close @ ("]" | "}" | ")")) => {
                    let Some(open) = self.cover_stack.pop() else {
                        break;
                    };
                    if !matches!(
                        (&self.t[open].t, close),
                        (Tok::P("["), "]") | (Tok::P("{"), "}") | (Tok::P("("), ")")
                    ) {
                        break;
                    }
                    self.cover_closes[open - self.p] = index;
                    if self.cover_stack.is_empty() {
                        break;
                    }
                }
                Tok::Eof => break,
                _ => {}
            }
        }
        self.cover_region = self.p..self.p + self.cover_closes.len();
    }

    fn assignment_pattern(&mut self) -> PR<AssignmentPattern> {
        if self.eat("[") {
            let mut elements = Vec::new();
            while !self.eat("]") {
                if self.eat(",") {
                    elements.push(None);
                    continue;
                }
                if self.eat("...") {
                    let rest = self.assignment_target()?;
                    self.expect("]")?;
                    return Ok(AssignmentPattern::Array(elements, Some(Box::new(rest))));
                }
                let pattern = self.assignment_target()?;
                elements.push(Some(self.assignment_element(pattern)?));
                if !self.is("]") {
                    self.expect(",")?;
                }
            }
            Ok(AssignmentPattern::Array(elements, None))
        } else {
            self.expect("{")?;
            let mut properties = Vec::new();
            while !self.eat("}") {
                if self.eat("...") {
                    let target = self.assignment_reference()?;
                    self.expect("}")?;
                    return Ok(AssignmentPattern::Object(properties, Some(target)));
                }
                let (key, pattern) = if self.eat("[") {
                    let key = self.assign()?;
                    self.expect("]")?;
                    self.expect(":")?;
                    (key, self.assignment_target()?)
                } else {
                    let (name, shorthand) = self.literal_property_name()?;
                    if shorthand
                        && matches!(&name, LiteralName::Scalar(name) if name.starts_with('#'))
                    {
                        return Err("private name in an assignment pattern".into());
                    }
                    let target = if self.eat(":") {
                        self.assignment_target()?
                    } else if shorthand
                        && let LiteralName::Scalar(name) = &name
                        && self.valid_binding_name(name)
                    {
                        AssignmentPattern::Reference(Expr::Id(name.clone()))
                    } else {
                        return Err("expected an assignment property with a target".into());
                    };
                    (name.into_expression(), target)
                };
                properties.push((key, self.assignment_element(pattern)?));
                if !self.is("}") {
                    self.expect(",")?;
                }
            }
            Ok(AssignmentPattern::Object(properties, None))
        }
    }

    fn assignment_target(&mut self) -> PR<AssignmentPattern> {
        if self.composite_pattern_followed_by(|t| matches!(t, Tok::P("," | "}" | "]" | "="))) {
            self.assignment_pattern()
        } else {
            self.assignment_reference()
                .map(AssignmentPattern::Reference)
        }
    }

    fn assignment_reference(&mut self) -> PR<Expr> {
        let target = self.call_member()?;
        let valid = match &target {
            Expr::Id(name) => self.valid_binding_name(name),
            Expr::Member(..) | Expr::Index(..) | Expr::SuperProperty(_) => true,
            _ => false,
        };
        if valid {
            Ok(target)
        } else {
            Err("invalid destructuring assignment target".into())
        }
    }

    fn assignment_element(&mut self, pattern: AssignmentPattern) -> PR<AssignmentElement> {
        let default = if self.eat("=") {
            Some(self.assign()?)
        } else {
            None
        };
        Ok(AssignmentElement { pattern, default })
    }

    fn for_iteration_separator(&mut self) -> Option<bool> {
        if self.eat_kw("in") {
            Some(true)
        } else if self.eat_kw("of") {
            Some(false)
        } else {
            None
        }
    }

    fn for_iteration(
        &mut self,
        kind: Option<VarKind>,
        binding: BindingPattern,
        assignment: Option<Expr>,
        is_in: bool,
        await_iteration: bool,
    ) -> PR<Stmt> {
        if await_iteration {
            if is_in {
                return Err("for await requires an of iteration head".into());
            }
            let mut binds_await = false;
            binding.visit_names(&mut |name| {
                binds_await |= name.as_ref() == "await";
            });
            if binds_await {
                return Err("await cannot be a for await binding".into());
            }
        }
        let (rhs, body) = self.for_iteration_body(is_in)?;
        if matches!(kind, Some(VarKind::Let | VarKind::Const)) {
            Self::validate_for_lexical_names(std::iter::once(&binding), &body)?;
        }
        // A property reference is evaluated for each item, before entering
        // the user body. The temporary name cannot occur in source text.
        let body = match assignment {
            Some(assignment) => Stmt::Block(vec![Stmt::Expr(assignment), body]),
            None => body,
        };
        let body = Box::new(body);
        Ok(if await_iteration {
            Stmt::ForAwaitOf(kind, binding, rhs, body)
        } else {
            Stmt::ForOf(kind, binding, rhs, body, is_in)
        })
    }

    fn for_iteration_body(&mut self, is_in: bool) -> PR<(Expr, Stmt)> {
        let iterable = if is_in { self.expr()? } else { self.assign()? };
        self.expect(")")?;
        let body = self.in_abrupt_context(
            self.iteration_abrupt_context(),
            Self::nondeclaration_statement,
        )?;
        Ok((iterable, body))
    }

    fn nondeclaration_statement(&mut self) -> PR<Stmt> {
        if self.is_kw("let") {
            // A sloppy body can be an expression starting with `let`, with
            // ASI before a following identifier. Only a statement-list item
            // can be a lexical declaration.
            if self.strict_code() || matches!(self.peek_at(1), Tok::P("[")) {
                return Err("a declaration requires a statement list".into());
            }
            let at = self.t[self.p].at;
            let expression = self.expr()?;
            self.semi()?;
            return Ok(self.mark_statement(at, Stmt::Expr(expression)));
        }
        let declaration = matches!(self.peek(), Tok::Id(n) if matches!(n.as_ref(), "const" | "class" | "function"))
            || (self.is_kw("async")
                && !self.tokens_nl(1)
                && matches!(self.peek_at(1), Tok::Id(n) if n.as_ref() == "function"))
            || self.using_declaration_head().is_some()
            || self.is("@");
        if declaration {
            return Err("a declaration requires a statement list".into());
        }
        self.stmt_in_context(StatementPosition::Single)
    }

    fn validate_for_lexical_names<'a>(
        bindings: impl IntoIterator<Item = &'a BindingPattern>,
        body: &Stmt,
    ) -> PR<()> {
        let mut names = std::collections::HashSet::new();
        let mut duplicate = None;
        for binding in bindings {
            binding.visit_names(&mut |name| {
                if !names.insert(name.clone()) {
                    duplicate = Some(name.clone());
                }
            });
        }
        if let Some(name) = duplicate {
            return Err(format!("duplicate for binding `{name}`"));
        }
        if names.contains("let") {
            return Err("let cannot be bound by a lexical for declaration".into());
        }
        let mut conflict = None;
        body.visit_var_declarations(&mut |name| {
            if names.contains(name) {
                conflict = Some(name.clone());
            }
        });
        match conflict {
            Some(name) => Err(format!(
                "var declaration conflicts with for binding `{name}`"
            )),
            None => Ok(()),
        }
    }

    /// A parameter list. A destructuring parameter binds a temporary and a
    /// default (`b = 1`) is applied at entry; both become statements that
    /// `with_prelude` puts before the body (css-text
    /// `text-group-align/support/test-helpers.js` takes an options object).
    fn params(&mut self) -> PR<(Vec<Rc<str>>, Option<Rc<str>>, Vec<Stmt>)> {
        self.expect("(")?;
        let (mut params, mut rest, mut prelude) = (Vec::new(), None, Vec::new());
        while !self.eat(")") {
            if self.eat("...") {
                let binding = self.binding_pattern()?;
                let name = match binding {
                    BindingPattern::Name(name) => name,
                    pattern => {
                        let temporary = self.pattern_argument();
                        prelude.push(Stmt::Var(
                            VarKind::Let,
                            vec![(pattern, Some(Expr::Id(temporary.clone())))],
                        ));
                        temporary
                    }
                };
                rest = Some(name);
                self.expect(")")?;
                break;
            }
            if self.is("{") || self.is("[") {
                let pattern = self.binding_pattern()?;
                let tmp = self.pattern_argument();
                params.push(tmp.clone());
                let mut value = Expr::Id(tmp);
                if self.eat("=") {
                    value = Self::defaulted(value, self.assign()?);
                }
                prelude.push(Stmt::Var(VarKind::Let, vec![(pattern, Some(value))]));
            } else {
                if !self.can_parse_identifier(self.peek()) {
                    return Err("parameter pattern".into());
                }
                let name = self.ident()?;
                if !self.valid_binding_name(&name) {
                    return Err(format!("invalid parameter `{name}`"));
                }
                if self.eat("=") {
                    let fallback = self.assign()?;
                    prelude.push(Stmt::Expr(Expr::Assign(
                        "=",
                        Box::new(Expr::Id(name.clone())),
                        Box::new(Self::defaulted(Expr::Id(name.clone()), fallback)),
                    )));
                }
                params.push(name);
            }
            if !self.is(")") {
                self.expect(",")?;
            }
        }
        if !prelude.is_empty() || rest.is_some() {
            let patterns = prelude
                .iter()
                .filter_map(|statement| match statement {
                    Stmt::Var(_, declarations) => Some(declarations),
                    _ => None,
                })
                .flatten()
                .map(|(pattern, _)| pattern);
            Self::check_unique_binding_names(params.iter().chain(rest.iter()), patterns)?;
        }
        Ok((params, rest, prelude))
    }

    fn with_prelude(mut prelude: Vec<Stmt>, body: Vec<Stmt>) -> Vec<Stmt> {
        if prelude.is_empty() {
            body
        } else {
            prelude.extend(body);
            prelude
        }
    }

    fn ordinary_function_await_context(&self) -> AwaitContext {
        if self.module {
            AwaitContext::Reserved
        } else {
            AwaitContext::Identifier
        }
    }

    fn function_expression_name(
        &mut self,
        is_async: bool,
        is_generator: bool,
    ) -> PR<Option<Rc<str>>> {
        if self.is("(") {
            return Ok(None);
        }
        let outer_await = self.await_context;
        let outer_yield = self.yield_context;
        self.await_context = if is_async {
            AwaitContext::Reserved
        } else {
            self.ordinary_function_await_context()
        };
        self.yield_context = if is_generator {
            YieldContext::Reserved
        } else {
            YieldContext::Identifier
        };
        let parsed = self.ident().and_then(|name| {
            if self.valid_binding_name(&name) {
                Ok(name)
            } else {
                Err(format!("invalid function expression name {name}"))
            }
        });
        self.await_context = outer_await;
        self.yield_context = outer_yield;
        parsed.map(Some)
    }

    fn func_body(
        &mut self,
        start: usize,
        name: Option<&str>,
        is_async: bool,
        is_generator: bool,
        super_call_allowed: bool,
        super_property_allowed: bool,
    ) -> PR<Rc<FuncDef>> {
        let outer_await = self.await_context;
        let outer_yield = self.yield_context;
        let ordinary_await = self.ordinary_function_await_context();
        self.await_context = if is_async {
            AwaitContext::Reserved
        } else {
            ordinary_await
        };
        self.yield_context = if is_generator {
            YieldContext::Reserved
        } else {
            YieldContext::Identifier
        };
        let outer_super_call = std::mem::replace(&mut self.super_call_allowed, super_call_allowed);
        let outer_super_property =
            std::mem::replace(&mut self.super_property_allowed, super_property_allowed);
        let outer_new_target = self.new_target_allowed;
        self.new_target_allowed = true;
        let outer_arguments = std::mem::replace(&mut self.forbid_arguments, false);
        let parameters = self.params();
        self.await_context = if is_async {
            AwaitContext::Expression
        } else {
            ordinary_await
        };
        if is_generator {
            self.yield_context = YieldContext::Expression;
        }
        let parsed = parameters.and_then(|(params, rest, prelude)| {
            let (block, strict) = self.function_block(&params, rest.as_ref(), &prelude)?;
            Ok((params, rest, prelude, block, strict))
        });
        self.await_context = outer_await;
        self.yield_context = outer_yield;
        self.super_call_allowed = outer_super_call;
        self.super_property_allowed = outer_super_property;
        self.new_target_allowed = outer_new_target;
        self.forbid_arguments = outer_arguments;
        let (params, rest, prelude, block, strict) = parsed?;
        if strict {
            if let Some(name) = name.filter(|name| Self::invalid_strict_binding_name(name)) {
                return Err(format!("invalid strict function name `{name}`"));
            }
            if prelude.is_empty() && rest.is_none() && params.len() > 1 {
                Self::check_unique_binding_names(params.iter(), std::iter::empty())?;
            }
        }
        let body = Self::with_prelude(prelude, block);
        let definition = Rc::new(FuncDef {
            params,
            rest,
            body,
            arrow: false,
            is_async,
            is_generator,
        });
        self.record_definition(
            start,
            ParsedDefinition::Function(Rc::downgrade(&definition)),
        );
        Ok(definition)
    }

    fn expr(&mut self) -> PR<Expr> {
        self.expr_with_in(true)
    }

    fn expr_with_in(&mut self, allow_in: bool) -> PR<Expr> {
        let first = self.assign_with_in(allow_in)?;
        if !self.is(",") {
            return Ok(first);
        }
        let mut all = vec![first];
        while self.eat(",") {
            all.push(self.assign_with_in(allow_in)?);
        }
        Ok(Expr::Seq(all))
    }

    fn assign(&mut self) -> PR<Expr> {
        self.assign_with_in(true)
    }

    fn assign_with_in(&mut self, allow_in: bool) -> PR<Expr> {
        // ECMA-262 §15.5 YieldExpression: `yield`, `yield e`, `yield* e`.
        if self.yield_context != YieldContext::Identifier && self.is_kw("yield") {
            if self.yield_context == YieldContext::Reserved {
                return Err("yield in function parameters".into());
            }
            self.bump();
            let delegate = !self.nl() && self.eat("*");
            let ends = self.nl()
                || self.at_end()
                || matches!(self.peek(), Tok::P(")" | "]" | "}" | "," | ";" | ":"));
            let arg = if delegate || !ends {
                Some(Box::new(self.assign_with_in(allow_in)?))
            } else {
                None
            };
            return Ok(Expr::Yield(arg, delegate));
        }
        if let Some(f) = self.arrow(allow_in)? {
            return Ok(Expr::Func(f));
        }
        if self.p < self.last_cover_assignment
            && self.composite_pattern_followed_by(|t| matches!(t, Tok::P("=")))
        {
            let pattern = self.assignment_pattern()?;
            self.expect("=")?;
            let source = self.assign_with_in(allow_in)?;
            return Ok(Expr::AssignPattern(Box::new(pattern), Box::new(source)));
        }
        let grouped_lhs = self.is("(");
        let lhs = self.cond(allow_in)?;
        let op = match self.peek() {
            Tok::P(op)
                if matches!(
                    *op,
                    "=" | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "**="
                        | "||="
                        | "&&="
                        | "??="
                        | "&="
                        | "|="
                        | "^="
                        | "<<="
                        | ">>="
                        | ">>>="
                ) =>
            {
                Some(*op)
            }
            _ => None,
        };
        if let Some(op) = op {
            let valid = match &lhs {
                Expr::Id(name) => self.valid_binding_name(name),
                Expr::Member(..) | Expr::Index(..) | Expr::SuperProperty(_) => true,
                Expr::Call(..) => !matches!(op, "&&=" | "||=" | "??=") && !self.strict_code(),
                _ => false,
            };
            if !valid {
                return Err("assignment target".into());
            }
            let lhs = match lhs {
                Expr::Id(name) if grouped_lhs => Expr::ParenthesizedAssignmentIdentifier(name),
                other => other,
            };
            self.bump();
            let rhs = self.assign_with_in(allow_in)?;
            return Ok(Expr::Assign(op, Box::new(lhs), Box::new(rhs)));
        }
        Ok(lhs)
    }

    fn parenthesized_arrow(&mut self) -> bool {
        if self.arrow_region.contains(&self.p) {
            return self.arrow_opens.binary_search(&self.p).is_ok();
        }
        // Short lists need only a bounded lookahead, with no allocation.
        const LOOKAHEAD: usize = 64;
        let mut depth = 1;
        for index in self.p + 1..(self.p + LOOKAHEAD).min(self.t.len()) {
            match self.t[index].t {
                Tok::P("(") => depth += 1,
                Tok::P(")") => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(self.t[index + 1].t, Tok::P("=>"));
                    }
                }
                Tok::Eof => return false,
                _ => {}
            }
        }
        self.classify_nested_parens()
    }

    // Long function expressions and nested groups can make repeated probes
    // quadratic. Classify their nested parentheses in a single pass.
    #[cold]
    fn classify_nested_parens(&mut self) -> bool {
        self.arrow_region = 0..0;
        self.arrow_opens.clear();
        let mut opens = Vec::new();
        for index in self.p + 1..self.t.len() {
            match self.t[index].t {
                Tok::P("(") => opens.push(index),
                Tok::P(")") => {
                    let is_arrow = matches!(self.t[index + 1].t, Tok::P("=>"));
                    if let Some(open) = opens.pop() {
                        if is_arrow {
                            self.arrow_opens.push(open);
                        }
                    } else {
                        if is_arrow {
                            self.arrow_opens.push(self.p);
                        }
                        self.arrow_opens.sort_unstable();
                        self.arrow_region = self.p..index + 1;
                        return is_arrow;
                    }
                }
                Tok::Eof => break,
                _ => {}
            }
        }
        false
    }

    fn arrow(&mut self, allow_in: bool) -> PR<Option<Rc<FuncDef>>> {
        let start = self.p;
        if self.is_kw("async")
            && !self.tokens_nl(1)
            && (self.can_parse_identifier(self.peek_at(1))
                && !matches!(self.peek_at(1), Tok::Id(n) if &**n == "function")
                || matches!(self.peek_at(1), Tok::P("(")))
        {
            let save = self.pos_for_backtrack();
            self.bump();
            if let Some(function) = self.arrow_form(start, true, allow_in)? {
                return Ok(Some(function));
            }
            self.restore_backtrack(save);
        }
        self.arrow_form(start, false, allow_in)
    }

    #[inline]
    fn arrow_form(
        &mut self,
        start: usize,
        is_async: bool,
        allow_in: bool,
    ) -> PR<Option<Rc<FuncDef>>> {
        let single = match self.peek() {
            Tok::P("(") => {
                if !self.parenthesized_arrow() {
                    return Ok(None);
                }
                false
            }
            Tok::Id(_) | Tok::EscapedWord(_)
                if matches!(self.peek_at(1), Tok::P("=>"))
                    && self.can_parse_identifier(self.peek()) =>
            {
                true
            }
            _ => return Ok(None),
        };
        self.parse_arrow_form(start, is_async, allow_in, single)
    }

    fn parse_arrow_form(
        &mut self,
        start: usize,
        is_async: bool,
        allow_in: bool,
        single: bool,
    ) -> PR<Option<Rc<FuncDef>>> {
        let outer_await = self.await_context;
        let outer_yield = self.yield_context;
        let ordinary_await = self.ordinary_function_await_context();
        self.await_context = if is_async || outer_await.reserves_identifier() {
            AwaitContext::Reserved
        } else {
            ordinary_await
        };
        if outer_yield != YieldContext::Identifier {
            self.yield_context = YieldContext::Reserved;
        }
        let parsed = (|| {
            let (params, rest, prelude) = if single {
                let name = self.declaration_name()?;
                (vec![name], None, Vec::new())
            } else {
                self.params()?
            };
            if self.nl() {
                return Err("line terminator before arrow".into());
            }
            self.expect("=>")?;
            if prelude.is_empty() && rest.is_none() && params.len() > 1 {
                Self::check_unique_binding_names(params.iter(), std::iter::empty())?;
            }
            self.await_context = if is_async {
                AwaitContext::Expression
            } else {
                ordinary_await
            };
            self.yield_context = YieldContext::Identifier;
            let body = if self.is("{") {
                self.function_block(&params, rest.as_ref(), &prelude)?.0
            } else {
                vec![Stmt::Ret(Some(self.assign_with_in(allow_in)?))]
            };
            let body = Self::with_prelude(prelude, body);
            Ok::<_, String>((params, rest, body))
        })();
        self.await_context = outer_await;
        self.yield_context = outer_yield;
        let (params, rest, body) = parsed?;
        let definition = Rc::new(FuncDef {
            params,
            rest,
            body,
            arrow: true,
            is_async,
            is_generator: false,
        });
        self.record_definition(
            start,
            ParsedDefinition::Function(Rc::downgrade(&definition)),
        );
        Ok(Some(definition))
    }

    fn cond(&mut self, allow_in: bool) -> PR<Expr> {
        let c = self.binary(1, allow_in)?;
        if !self.eat("?") {
            return Ok(c);
        }
        let c = self.mark_branch(self.t[self.p - 1].at, BranchKind::Conditional, c);
        // The consequent is always [+In], even in a classic for initializer.
        let a = self.assign()?;
        self.expect(":")?;
        let b = self.assign_with_in(allow_in)?;
        Ok(Expr::Cond(Box::new(c), Box::new(a), Box::new(b)))
    }

    fn bin_op(&self, allow_in: bool) -> Option<(&'static str, u8, u8)> {
        let op: &'static str = match self.peek() {
            Tok::P(p) => *p,
            Tok::Id(n) if &**n == "instanceof" => "instanceof",
            Tok::Id(n) if allow_in && &**n == "in" => "in",
            _ => return None,
        };
        let (left, right) = match op {
            // A coalescing operand is a BitwiseORExpression. Leave any
            // logical operators for the enclosing level to reject the mix.
            "??" => (1, 4),
            "||" => (2, 3),
            "&&" => (3, 4),
            "|" => (4, 5),
            "^" => (5, 6),
            "&" => (6, 7),
            "==" | "!=" | "===" | "!==" => (7, 8),
            "<" | ">" | "<=" | ">=" | "instanceof" | "in" => (8, 9),
            "<<" | ">>" | ">>>" => (9, 10),
            "+" | "-" => (10, 11),
            "*" | "/" | "%" => (11, 12),
            "**" => (12, 12),
            _ => return None,
        };
        Some((op, left, right))
    }

    fn binary(&mut self, min: u8, allow_in: bool) -> PR<Expr> {
        let starts_with_group = self.is("(");
        let mut left = if min <= 8
            && allow_in
            && matches!(self.peek(), Tok::Id(name) if name.starts_with('#'))
            && matches!(self.peek_at(1), Tok::Id(name) if name.as_ref() == "in")
        {
            // PrivateIdentifier in ShiftExpression is a relational expression.
            let name = self.identifier_name()?;
            self.reference_private(&name)?;
            Expr::PrivateName(name)
        } else {
            self.unary()?
        };
        let mut short_circuit_coalesces = None;
        while let Some((op, left_power, right_power)) = self.bin_op(allow_in) {
            if left_power < min {
                break;
            }
            if left_power <= 3 {
                let coalesces = left_power == 1;
                if short_circuit_coalesces.is_some_and(|previous| previous != coalesces) {
                    return Err("cannot mix ?? with && or || without parentheses".into());
                }
                short_circuit_coalesces = Some(coalesces);
                if self.instrumentation.branches {
                    let kind = match op {
                        "&&" => BranchKind::And,
                        "||" => BranchKind::Or,
                        _ => BranchKind::Nullish,
                    };
                    left = self.mark_branch(self.t[self.p].at, kind, left);
                }
            }
            if op == "**" && !starts_with_group && matches!(left, Expr::Unary(..) | Expr::Await(_))
            {
                return Err("unparenthesized unary expression before **".into());
            }
            self.bump();
            let right = self.binary(right_power, allow_in)?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> PR<Expr> {
        let op: Option<&'static str> = match self.peek() {
            Tok::P(p) if matches!(*p, "!" | "-" | "+" | "~") => Some(*p),
            Tok::Id(n) if &**n == "typeof" => Some("typeof"),
            Tok::Id(n) if &**n == "void" => Some("void"),
            Tok::Id(n) if &**n == "delete" => Some("delete"),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let e = self.unary()?;
            if op == "delete" {
                if Self::is_private_reference(&e) {
                    return Err("cannot delete a private member".into());
                }
                if self.strict_code()
                    && matches!(&e, Expr::Id(name) if !matches!(name.as_ref(), "true" | "false" | "null"))
                {
                    return Err("cannot delete an unqualified identifier in strict code".into());
                }
            }
            return Ok(Expr::Unary(op, Box::new(e)));
        }
        if self.is("++") || self.is("--") {
            let op = if self.eat("++") {
                "++"
            } else {
                self.bump();
                "--"
            };
            let e = self.unary()?;
            return self.update(op, true, e);
        }
        if self.await_context.parses_expression() && self.eat_kw("await") {
            self.has_top_level_await |= self.await_context == AwaitContext::ModuleExpression;
            let e = self.unary()?;
            return Ok(Expr::Await(Box::new(e)));
        }
        let e = self.call_member()?;
        if (self.is("++") || self.is("--")) && !self.nl() {
            let op = if self.eat("++") {
                "++"
            } else {
                self.bump();
                "--"
            };
            return self.update(op, false, e);
        }
        Ok(e)
    }

    fn is_private_reference(expression: &Expr) -> bool {
        match expression {
            Expr::Member(_, name) => name.starts_with('#'),
            Expr::OptionalChain(_, steps) => matches!(
                steps.last().map(|step| &step.operation),
                Some(OptionalChainOperation::Member(name)) if name.starts_with('#')
            ),
            _ => false,
        }
    }

    fn update(&self, operator: &'static str, prefix: bool, target: Expr) -> PR<Expr> {
        let valid = match &target {
            // BabyJS stores boolean and null literals as intrinsic identifiers.
            Expr::Id(name) => self.valid_binding_name(name),
            Expr::Member(..) | Expr::Index(..) | Expr::SuperProperty(_) => true,
            // A call can have a web-compatible assignment target type in sloppy code.
            Expr::Call(..) => !self.strict_code(),
            _ => false,
        };
        if valid {
            Ok(Expr::Update(operator, prefix, Box::new(target)))
        } else {
            Err("invalid update target".into())
        }
    }

    fn decorator_expression(&mut self) -> PR<Expr> {
        if self.eat("(") {
            let expression = self.expr()?;
            self.expect(")")?;
            return Ok(expression);
        }
        let name = self.ident()?;
        if !self.valid_binding_name(&name)
            && !(name.as_ref() == "eval"
                || (name.as_ref() == "arguments" && !self.forbid_arguments))
        {
            return Err(format!("invalid decorator identifier {name}"));
        }
        let mut expression = Expr::Id(name);
        while self.eat(".") {
            let name = self.identifier_name()?;
            if name.starts_with('#') {
                self.reference_private(&name)?;
            }
            expression = Expr::Member(Box::new(expression), name);
        }
        if self.is("(") {
            expression = Expr::Call(Box::new(expression), self.args()?);
        }
        Ok(expression)
    }

    fn decorators(&mut self, mut decorators: Vec<Expr>) -> PR<Vec<Expr>> {
        while self.eat("@") {
            decorators.push(self.decorator_expression()?);
        }
        Ok(decorators)
    }

    /// The rest of a class after its name: `extends` and the body.
    fn class_tail(
        &mut self,
        start: usize,
        name: Option<Rc<str>>,
        decorators: Vec<Expr>,
    ) -> PR<Expr> {
        let outer_strict = std::mem::replace(&mut self.class_strict, true);
        let parsed = self.class_definition(start, name, decorators);
        self.class_strict = outer_strict;
        parsed
    }

    fn class_definition(
        &mut self,
        start: usize,
        name: Option<Rc<str>>,
        decorators: Vec<Expr>,
    ) -> PR<Expr> {
        let extends = if self.eat_kw("extends") {
            Some(self.call_member()?)
        } else {
            None
        };
        self.expect("{")?;
        let mut def = ClassDef {
            name,
            extends,
            ctor: None,
            elements: Vec::new(),
        };
        let mut element_extensions = Vec::new();
        self.private_references.push(Vec::new());
        let names = self.class_elements(&mut def, &mut element_extensions);
        let references = self
            .private_references
            .pop()
            .expect("class private references");
        let names = names?;
        for name in references {
            if !names.contains_key(&name) {
                self.reference_private(&name)?;
            }
        }
        let definition = Rc::new(def);
        self.record_definition(start, ParsedDefinition::Class(Rc::downgrade(&definition)));
        if decorators.is_empty() && element_extensions.is_empty() {
            Ok(Expr::Class(definition))
        } else {
            Ok(Expr::ExtendedClass(Box::new(ExtendedClass {
                definition,
                decorators,
                element_extensions,
            })))
        }
    }

    fn reference_private(&mut self, name: &Rc<str>) -> PR<()> {
        if let Some(references) = self.private_references.last_mut() {
            references.push(name.clone());
            Ok(())
        } else {
            Err(format!("undeclared private name `{name}`"))
        }
    }

    fn class_elements(
        &mut self,
        def: &mut ClassDef,
        element_extensions: &mut Vec<ClassElementExtension>,
    ) -> PR<std::collections::HashMap<Rc<str>, (bool, Option<bool>)>> {
        let mut private_names = std::collections::HashMap::new();
        while !self.eat("}") {
            if self.at_end() {
                return Err("unterminated class body".into());
            }
            if self.eat(";") {
                continue;
            }
            let decorators = self.decorators(Vec::new())?;
            let is_static =
                self.is_kw("static") && !matches!(self.peek_at(1), Tok::P("(" | "=" | ";" | "}"));
            if is_static {
                self.bump();
            }
            let method_start = self.p;
            let auto_accessor = self.is_kw("accessor")
                && self.t[self.p].detail == LexemeDetail::Plain
                && !self.tokens_nl(1)
                && matches!(
                    self.peek_at(1),
                    Tok::Id(_)
                        | Tok::EscapedWord(_)
                        | Tok::Str(_)
                        | Tok::Num(_)
                        | Tok::BigInt(_)
                        | Tok::P("[")
                );
            if auto_accessor {
                self.bump();
            }
            let accessor = !auto_accessor
                && matches!(self.peek(), Tok::Id(n) if matches!(&**n, "get" | "set"))
                && matches!(
                    self.peek_at(1),
                    Tok::Id(_)
                        | Tok::EscapedWord(_)
                        | Tok::Str(_)
                        | Tok::Num(_)
                        | Tok::BigInt(_)
                        | Tok::P("[")
                );
            let getter = accessor && self.is_kw("get");
            if accessor {
                self.bump();
            }
            // A line break ends an `async` field before a following method.
            let is_async = !accessor
                && !auto_accessor
                && self.is_kw("async")
                && !self.tokens_nl(1)
                && (matches!(self.peek_at(1), Tok::P("*" | "["))
                    || matches!(
                        self.peek_at(1),
                        Tok::Id(_)
                            | Tok::EscapedWord(_)
                            | Tok::Str(_)
                            | Tok::Num(_)
                            | Tok::BigInt(_)
                    ) && matches!(self.peek_at(2), Tok::P("(")));
            if is_async {
                self.bump();
            }
            let generator = !accessor && !auto_accessor && self.eat("*");
            if is_static && !accessor && !auto_accessor && !is_async && !generator && self.is("{") {
                if !decorators.is_empty() {
                    return Err("a class static block cannot be decorated".into());
                }
                let outer_super_call = std::mem::replace(&mut self.super_call_allowed, false);
                let outer_super_property =
                    std::mem::replace(&mut self.super_property_allowed, true);
                let outer_new_target = std::mem::replace(&mut self.new_target_allowed, true);
                let outer_arguments = std::mem::replace(&mut self.forbid_arguments, true);
                let outer_yield =
                    std::mem::replace(&mut self.yield_context, YieldContext::Identifier);
                let outer_await =
                    std::mem::replace(&mut self.await_context, AwaitContext::ClassStaticBlock);
                let prior_generators = self.generator_declarations;
                let body =
                    self.in_abrupt_context(self.independent_abrupt_context(false), |parser| {
                        parser.expect("{")?;
                        parser.block_tail(Vec::new())
                    });
                self.await_context = outer_await;
                self.yield_context = outer_yield;
                self.super_call_allowed = outer_super_call;
                self.super_property_allowed = outer_super_property;
                self.new_target_allowed = outer_new_target;
                self.forbid_arguments = outer_arguments;
                let body = body?;
                Self::validate_static_block_declarations(&body)?;
                if self.generator_declarations != prior_generators {
                    Self::validate_generator_scope(body.iter(), false)?;
                }
                def.elements
                    .push(ClassElement::StaticBlock(Rc::new(FuncDef {
                        params: Vec::new(),
                        rest: None,
                        body,
                        arrow: false,
                        is_async: false,
                        is_generator: false,
                    })));
                continue;
            }

            let name = if self.eat("[") {
                let key = self.assign()?;
                self.expect("]")?;
                ClassElementName::Computed(key)
            } else if matches!(self.peek(), Tok::Id(name) if name.starts_with('#')) {
                let key = self.identifier_name()?;
                if &*key == "#constructor" {
                    return Err("private name #constructor".into());
                }
                let kind = accessor.then_some(getter);
                if let Some((prior_static, prior_kind)) = private_names.get_mut(&key) {
                    if *prior_static != is_static
                        || !matches!((*prior_kind, kind), (Some(a), Some(b)) if a != b)
                    {
                        return Err(format!("duplicate private name `{key}`"));
                    }
                    *prior_kind = None;
                } else {
                    private_names.insert(key.clone(), (is_static, kind));
                }
                ClassElementName::Private(key)
            } else {
                match self.literal_property_name()?.0 {
                    LiteralName::Scalar(key) => {
                        if is_static && &*key == "prototype" {
                            return Err("class cannot define a static prototype member".into());
                        }
                        ClassElementName::Literal(key)
                    }
                    key => ClassElementName::Computed(key.into_expression()),
                }
            };
            let is_constructor =
                matches!(&name, ClassElementName::Literal(key) if &**key == "constructor");
            if (!decorators.is_empty() && !is_static && is_constructor)
                || (auto_accessor && self.is("("))
            {
                return Err("invalid class decorator or auto-accessor placement".into());
            }
            if !decorators.is_empty() || auto_accessor {
                element_extensions.push(ClassElementExtension {
                    index: def.elements.len(),
                    decorators,
                    is_auto_accessor: auto_accessor,
                });
            }
            if !self.is("(") {
                if accessor || is_async || generator || is_constructor {
                    return Err("class field".into());
                }
                let initializer = if self.eat("=") {
                    let outer_super_call = std::mem::replace(&mut self.super_call_allowed, false);
                    let outer_super_property =
                        std::mem::replace(&mut self.super_property_allowed, true);
                    let outer_new_target = std::mem::replace(&mut self.new_target_allowed, true);
                    let outer_arguments = std::mem::replace(&mut self.forbid_arguments, true);
                    // The initializer uses [~Await, ~Yield]. Computed field
                    // keys above use the surrounding expression context.
                    let await_context = self.ordinary_function_await_context();
                    let outer_await = std::mem::replace(&mut self.await_context, await_context);
                    let outer_yield =
                        std::mem::replace(&mut self.yield_context, YieldContext::Identifier);
                    let value = self.assign();
                    self.await_context = outer_await;
                    self.yield_context = outer_yield;
                    self.super_call_allowed = outer_super_call;
                    self.super_property_allowed = outer_super_property;
                    self.new_target_allowed = outer_new_target;
                    self.forbid_arguments = outer_arguments;
                    Some(Rc::new(FuncDef {
                        params: Vec::new(),
                        rest: None,
                        body: vec![Stmt::Ret(Some(value?))],
                        arrow: false,
                        is_async: false,
                        is_generator: false,
                    }))
                } else {
                    None
                };
                if !(self.eat(";") || self.is("}") || self.nl()) {
                    return Err("class field".into());
                }
                def.elements.push(ClassElement::Field {
                    name,
                    initializer,
                    is_static,
                });
                continue;
            }
            if (accessor || is_async || generator) && !is_static && is_constructor {
                return Err("invalid class constructor definition".into());
            }
            let constructor = !is_static && is_constructor;
            let function = self.func_body(
                method_start,
                None,
                is_async,
                generator,
                constructor && def.extends.is_some(),
                true,
            )?;
            if constructor {
                if def.ctor.replace(function).is_some() {
                    return Err("duplicate class constructor".into());
                }
                continue;
            }
            let kind = if getter {
                if !function.params.is_empty() || function.rest.is_some() {
                    return Err("getter parameters".into());
                }
                ClassMethodKind::Getter
            } else if accessor {
                if function.params.len() != 1 || function.rest.is_some() {
                    return Err("setter parameters".into());
                }
                ClassMethodKind::Setter
            } else {
                ClassMethodKind::Method
            };
            def.elements.push(ClassElement::Method {
                name,
                function,
                kind,
                is_static,
            });
        }
        Ok(private_names)
    }

    fn validate_static_block_declarations(body: &[Stmt]) -> PR<()> {
        let mut lexical_names = std::collections::HashSet::new();
        let mut duplicate = None;
        for statement in body {
            if let Stmt::Var(VarKind::Let | VarKind::Const, declarations)
            | Stmt::Using(_, declarations) = statement.bare()
            {
                for (binding, _) in declarations {
                    binding.visit_names(&mut |name| {
                        if !lexical_names.insert(name.clone()) {
                            duplicate = Some(name.clone());
                        }
                    });
                }
            }
        }
        if let Some(name) = duplicate {
            return Err(format!(
                "duplicate lexical binding `{name}` in a class static block"
            ));
        }
        if lexical_names.is_empty() {
            return Ok(());
        }

        // TopLevelVarDeclaredNames includes top-level function declarations
        // and var declarations in nested statements of this static block.
        let mut conflict = None;
        let mut check_var = |name: &Rc<str>| {
            if lexical_names.contains(name) {
                conflict = Some(name.clone());
            }
        };
        for statement in body {
            match statement.bare() {
                Stmt::Func(name, _) => check_var(name),
                _ => statement.visit_var_declarations(&mut check_var),
            }
        }
        match conflict {
            Some(name) => Err(format!(
                "lexical and var bindings for `{name}` in a class static block"
            )),
            None => Ok(()),
        }
    }

    fn validate_catch_binding(
        &self,
        parameter: &BindingPattern,
        body: &[Stmt],
        starting: BlockDeclarations,
    ) -> PR<()> {
        let check_lexical = self.block_declarations.lexical != starting.lexical;
        // The Annex B var redeclaration exception applies only to a simple
        // identifier catch parameter, including in strict code.
        let simple = matches!(parameter, BindingPattern::Name(_));
        let check_vars = !simple && self.block_declarations.variables != starting.variables;
        if !check_lexical && !check_vars {
            return Ok(());
        }
        let mut names = std::collections::HashSet::<&str>::new();
        if !simple {
            parameter.visit_names(&mut |name| {
                names.insert(name);
            });
        }
        for statement in body {
            let mut conflict = None;
            let mut check = |name: &Rc<str>| {
                let matches = match parameter {
                    BindingPattern::Name(single) => name == single,
                    _ => names.contains(name.as_ref()),
                };
                if matches {
                    conflict = Some(name.clone());
                }
            };
            if check_lexical {
                match statement.bare() {
                    Stmt::Func(name, _) => check(name),
                    Stmt::Var(VarKind::Let | VarKind::Const, declarations)
                    | Stmt::Using(_, declarations) => {
                        for (binding, _) in declarations {
                            binding.visit_names(&mut check);
                        }
                    }
                    _ => {}
                }
            }
            if check_vars {
                statement.visit_var_declarations(&mut check);
            }
            if let Some(name) = conflict {
                return Err(format!(
                    "catch parameter conflicts with declaration `{name}`"
                ));
            }
        }
        Ok(())
    }

    fn validate_declarations<'a>(
        &self,
        statements: impl Iterator<Item = &'a Stmt> + Clone,
        starting: BlockDeclarations,
        scope: DeclarationScope<'_>,
    ) -> PR<()> {
        if self.block_declarations.lexical == starting.lexical {
            return Ok(());
        }
        let reserve_hint = (self.block_declarations.lexical - starting.lexical)
            .min(statements.size_hint().0)
            .clamp(16, 512);
        let mut lexical = LexicalNames::new();
        let mut duplicate = None;
        let mut declare = |name: &'a Rc<str>, legacy_function| {
            if let Some(previous_function) = lexical.insert(name, legacy_function, reserve_hint)
                && !(previous_function && legacy_function)
            {
                duplicate = Some(name.as_ref());
            }
        };
        let lexical_functions = matches!(scope, DeclarationScope::Block | DeclarationScope::Module);
        let legacy_functions = matches!(scope, DeclarationScope::Block) && !self.strict_code();
        for statement in statements.clone() {
            match statement.bare() {
                Stmt::Func(name, definition) if lexical_functions => {
                    // Annex B permits duplicate ordinary function declarations
                    // in sloppy blocks and case blocks.
                    let legacy =
                        legacy_functions && !definition.is_async && !definition.is_generator;
                    declare(name, legacy);
                }
                Stmt::Var(VarKind::Let | VarKind::Const, declarations)
                | Stmt::Using(_, declarations) => {
                    for (binding, _) in declarations {
                        binding.visit_names(&mut |name| declare(name, false));
                    }
                }
                Stmt::Import(_, bindings) | Stmt::ImportWithStarName(_, bindings)
                    if matches!(scope, DeclarationScope::Module) =>
                {
                    for (_, local) in bindings {
                        declare(local, false);
                    }
                }
                Stmt::ImportDeferred(_, local) | Stmt::ImportSource(_, local)
                    if matches!(scope, DeclarationScope::Module) =>
                {
                    declare(local, false);
                }
                _ => {}
            }
        }
        if let Some(name) = duplicate {
            return Err(format!("duplicate lexical binding `{name}`"));
        }
        if lexical.is_empty() {
            return Ok(());
        }
        let mut conflict = None;
        let check = |conflict: &mut Option<Rc<str>>, name: &Rc<str>| {
            if lexical.contains(name) {
                *conflict = Some(name.clone());
            }
        };
        if let DeclarationScope::Function {
            parameters,
            rest,
            prelude,
        } = scope
        {
            for name in parameters.iter().chain(rest) {
                check(&mut conflict, name);
            }
            for statement in prelude {
                if let Stmt::Var(_, declarations) = statement.bare() {
                    for (binding, _) in declarations {
                        binding.visit_names(&mut |name| check(&mut conflict, name));
                    }
                }
            }
            if let Some(name) = conflict.take() {
                return Err(format!("lexical binding conflicts with parameter `{name}`"));
            }
        }
        let check_vars = self.block_declarations.variables != starting.variables;
        if check_vars || !lexical_functions {
            for statement in statements {
                match statement.bare() {
                    Stmt::Func(name, _) if !lexical_functions => check(&mut conflict, name),
                    _ if check_vars => {
                        statement.visit_var_declarations(&mut |name| check(&mut conflict, name))
                    }
                    _ => {}
                }
            }
            if let Some(name) = conflict {
                return Err(format!("lexical and var declarations for `{name}`"));
            }
        }
        Ok(())
    }

    fn validate_generator_scope<'a>(
        statements: impl Iterator<Item = &'a Stmt> + Clone,
        lexical_functions: bool,
    ) -> PR<()> {
        let mut bindings = std::collections::HashMap::new();
        for statement in statements.clone() {
            if let Stmt::Func(name, definition) = statement.bare()
                && definition.is_generator
            {
                bindings.insert(name.clone(), (false, false));
            }
        }
        if bindings.is_empty() {
            return Ok(());
        }

        let mut conflict = None;
        let mut check = |name: &Rc<str>, lexical: bool| {
            if let Some((lexical_seen, var_seen)) = bindings.get_mut(name) {
                if *lexical_seen || (lexical && *var_seen) {
                    conflict = Some(name.clone());
                }
                if lexical {
                    *lexical_seen = true;
                } else {
                    *var_seen = true;
                }
            }
        };
        for statement in statements {
            match statement.bare() {
                Stmt::Func(name, _) => check(name, lexical_functions),
                Stmt::Import(_, bindings) | Stmt::ImportWithStarName(_, bindings) => {
                    for (_, local) in bindings {
                        check(local, true);
                    }
                }
                Stmt::ImportDeferred(_, local) | Stmt::ImportSource(_, local) => check(local, true),
                Stmt::Var(VarKind::Let | VarKind::Const, declarations)
                | Stmt::Using(_, declarations) => {
                    for (binding, _) in declarations {
                        binding.visit_names(&mut |name| check(name, true));
                    }
                }
                _ => statement.visit_var_declarations(&mut |name| check(name, false)),
            }
        }
        match conflict {
            Some(name) => Err(format!(
                "duplicate binding `{name}` for generator declaration"
            )),
            None => Ok(()),
        }
    }

    fn call_member(&mut self) -> PR<Expr> {
        let expression = if self.eat_kw("new") {
            self.new_expression()?
        } else {
            self.primary()?
        };
        self.member_chain(expression, true)
    }

    // The first "new" has already been consumed. Resolve constructor
    // operands from the innermost prefix outward, before parsing calls.
    fn new_expression(&mut self) -> PR<Expr> {
        let mut constructors = 0usize;
        let mut expression = loop {
            if self.eat(".") {
                if !self.new_target_allowed {
                    return Err("new.target outside a function or class initializer".into());
                }
                if self.t[self.p].detail == LexemeDetail::EscapedIdentifier
                    || !self.eat_kw("target")
                {
                    return Err("expected unescaped `target` in new.target".into());
                }
                if constructors == 0 {
                    return Ok(Expr::NewTarget);
                }
                break self.member_chain(Expr::NewTarget, false)?;
            }
            constructors += 1;
            if !self.eat_kw("new") {
                if self.is_kw("super") && matches!(self.peek_at(1), Tok::P("(")) {
                    return Err("a super call cannot be the direct operand of new".into());
                }
                if self.is_kw("import")
                    && !(matches!(self.peek_at(1), Tok::P("."))
                        && matches!(self.peek_at(2), Tok::Id(name) if name.as_ref() == "meta"))
                {
                    return Err("an import call cannot be the direct operand of new".into());
                }
                let base = self.primary()?;
                break self.member_chain(base, false)?;
            }
        };
        for remaining in (0..constructors).rev() {
            let has_arguments = self.is("(");
            let arguments = if has_arguments {
                self.args()?
            } else {
                Vec::new()
            };
            expression = Expr::New(Box::new(expression), arguments);
            if has_arguments && remaining > 0 {
                // "new MemberExpression Arguments" is itself a member
                // expression, unlike the argument-free "new NewExpression".
                expression = self.member_chain(expression, false)?;
            }
        }
        Ok(expression)
    }

    fn member_chain(&mut self, mut e: Expr, calls: bool) -> PR<Expr> {
        loop {
            if self.eat(".") {
                let name = self.identifier_name()?;
                if name.starts_with('#') {
                    self.reference_private(&name)?;
                }
                e = Expr::Member(Box::new(e), name);
            } else if self.eat("?.") {
                if !calls {
                    return Err("optional chain cannot be the direct operand of new".into());
                }
                return self.optional_chain(e);
            } else if self.eat("[") {
                let i = self.expr()?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else if calls && self.is("(") {
                let a = self.args()?;
                e = Expr::Call(Box::new(e), a);
            } else if matches!(self.peek(), Tok::Tpl(..)) {
                let Tok::Tpl(template) = self.take() else {
                    unreachable!();
                };
                let TemplateToken { segments, parts } = *template;
                e = Expr::TaggedTemplate {
                    tag: Box::new(e),
                    segments: segments.into(),
                    expressions: self.template_substitutions(parts)?,
                };
            } else {
                return Ok(e);
            }
        }
    }

    fn optional_chain(&mut self, base: Expr) -> PR<Expr> {
        let mut steps = Vec::new();
        let mut optional = true;
        loop {
            if matches!(self.peek(), Tok::Tpl(..)) {
                return Err("optional chain cannot be a template tag".into());
            }
            let operation = if self.eat("[") {
                let key = self.expr()?;
                self.expect("]")?;
                OptionalChainOperation::Index(key)
            } else if self.is("(") {
                OptionalChainOperation::Call(self.args()?)
            } else if optional || self.eat(".") {
                let name = self.identifier_name()?;
                if name.starts_with('#') {
                    self.reference_private(&name)?;
                }
                OptionalChainOperation::Member(name)
            } else {
                break;
            };
            steps.push(OptionalChainStep {
                optional,
                operation,
            });
            optional = self.eat("?.");
        }
        Ok(Expr::OptionalChain(Box::new(base), steps))
    }

    fn args(&mut self) -> PR<Vec<Expr>> {
        self.expect("(")?;
        let mut out = Vec::new();
        while !self.eat(")") {
            if self.at_end() {
                return Err("unterminated call".into());
            }
            if self.eat("...") {
                out.push(Expr::Spread(Box::new(self.assign()?)));
            } else {
                out.push(self.assign()?);
            }
            if !self.is(")") {
                self.expect(",")?;
            }
        }
        Ok(out)
    }

    fn object_method(&mut self, start: usize, is_async: bool, generator: bool) -> PR<Expr> {
        let method = self.func_body(start, None, is_async, generator, false, true)?;
        // Non-simple parameter lists have already checked their bound names.
        // Concise methods also require unique names in a simple list.
        if method.params.len() > 1 {
            let mut names = std::collections::HashSet::new();
            for name in &method.params {
                if !names.insert(name) {
                    return Err(format!("duplicate object method parameter `{name}`"));
                }
            }
        }
        Ok(Expr::ObjectMethod(method))
    }

    fn object_accessor(&mut self) -> PR<(Expr, ObjectProperty)> {
        let start = self.p;
        let getter = self.eat_kw("get");
        if !getter {
            self.bump();
        }
        let name = if self.eat("[") {
            let key = self.assign()?;
            self.expect("]")?;
            key
        } else {
            if matches!(self.peek(), Tok::Id(name) if name.starts_with('#')) {
                return Err("private name in an object literal".into());
            }
            self.literal_property_name()?.0.into_expression()
        };
        let function = self.func_body(start, None, false, false, false, true)?;
        if function.params.len() != usize::from(!getter) || function.rest.is_some() {
            return Err(if getter {
                "getter parameters"
            } else {
                "setter parameters"
            }
            .into());
        }
        Ok((
            name,
            if getter {
                ObjectProperty::Getter(function)
            } else {
                ObjectProperty::Setter(function)
            },
        ))
    }

    fn template_substitutions(&mut self, parts: Vec<Lexed>) -> PR<Vec<Expr>> {
        let mut exprs = Vec::new();
        for toks in parts {
            let mut sub = Parser::new(toks);
            sub.yield_context = self.yield_context;
            sub.await_context = self.await_context;
            sub.class_strict = self.class_strict;
            sub.directive_strict = self.directive_strict;
            sub.super_call_allowed = self.super_call_allowed;
            sub.super_property_allowed = self.super_property_allowed;
            sub.new_target_allowed = self.new_target_allowed;
            sub.forbid_arguments = self.forbid_arguments;
            sub.module = self.module;
            if self.instrumentation != Instrumentation::default() {
                sub.instrumentation = self.instrumentation;
                sub.script = self.script;
            }
            if !self.private_references.is_empty() {
                sub.private_references.push(Vec::new());
            }
            sub.utf16_literals = self.utf16_literals.take();
            let expression = sub.expr();
            self.definition_spans.extend(sub.definition_spans.drain(..));
            self.has_top_level_await |= sub.has_top_level_await;
            self.utf16_literals = sub.utf16_literals.take();
            exprs.push(expression?);
            if let (Some(references), Some(nested)) = (
                self.private_references.last_mut(),
                sub.private_references.pop(),
            ) {
                references.extend(nested);
            }
            if !sub.at_end() {
                return Err("template expression".into());
            }
        }
        Ok(exprs)
    }

    fn import_call_arguments(&mut self) -> PR<Vec<Expr>> {
        let args = self.args()?;
        if !(1..=2).contains(&args.len()) || args.iter().any(|arg| matches!(arg, Expr::Spread(_))) {
            return Err("an import call expects a specifier and optional options".into());
        }
        Ok(args)
    }

    fn import_expression(&mut self) -> PR<Expr> {
        if self.is("(") {
            return self.import_call_arguments().map(Expr::ImportCall);
        }
        self.expect(".")?;
        if self.t[self.p].detail == LexemeDetail::EscapedIdentifier {
            return Err("escaped import expression name".into());
        }
        if self.eat_kw("meta") {
            if !self.module {
                return Err("import.meta outside module code".into());
            }
            return Ok(Expr::ImportMeta);
        }
        if self.eat_kw("defer") {
            return self.import_call_arguments().map(Expr::ImportDeferredCall);
        }
        if self.eat_kw("source") {
            self.expect("(")?;
            let specifier = self.assign()?;
            self.expect(")")?;
            return Ok(Expr::ImportSourceCall(Box::new(specifier)));
        }
        Err("expected an import expression name".into())
    }

    fn class_expression(&mut self, decorators: Vec<Expr>) -> PR<Expr> {
        let start = self.p - 1;
        let name =
            if !self.is_kw("extends") && matches!(self.peek(), Tok::Id(_) | Tok::EscapedWord(_)) {
                Some(self.class_name()?)
            } else {
                None
            };
        self.class_tail(start, name, decorators)
    }

    fn primary(&mut self) -> PR<Expr> {
        self.check_legacy_literal()?;
        let position = self.p;
        match self.take() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::BigInt(n) => Ok(Expr::BigInt(n)),
            Tok::Str(s) => Ok(match self.exact_string_literal(position) {
                Some(units) => Expr::Utf16String(units),
                None => Expr::Str(s),
            }),
            Tok::Tpl(template) => {
                let TemplateToken { segments, parts } = *template;
                if self
                    .utf16_literals
                    .as_ref()
                    .is_some_and(|metadata| metadata.exact)
                    && segments
                        .iter()
                        .any(|segment| segment.cooked_utf16.is_some())
                {
                    if segments.iter().any(|segment| segment.cooked.is_none()) {
                        return Err("invalid escape in an untagged template".into());
                    }
                    return Ok(Expr::TplUtf16(
                        segments.into(),
                        self.template_substitutions(parts)?,
                    ));
                }
                let strings = segments
                    .into_iter()
                    .map(|segment| {
                        segment
                            .cooked
                            .ok_or("invalid escape in an untagged template")
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Expr::Tpl(strings, self.template_substitutions(parts)?))
            }
            Tok::P("@") => {
                let first = self.decorator_expression()?;
                let decorators = self.decorators(vec![first])?;
                if !self.eat_kw("class") {
                    return Err("decorators require a class expression".into());
                }
                self.class_expression(decorators)
            }
            Tok::P("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::P("[") => {
                let mut items = Vec::new();
                while !self.eat("]") {
                    if self.at_end() {
                        return Err("unterminated array".into());
                    }
                    if self.eat(",") {
                        items.push(Expr::Hole);
                        continue;
                    }
                    if self.eat("...") {
                        items.push(Expr::Spread(Box::new(self.assign()?)));
                    } else {
                        items.push(self.assign()?);
                    }
                    if !self.is("]") {
                        self.expect(",")?;
                    }
                }
                Ok(Expr::Arr(items))
            }
            Tok::P("{") => {
                let mut properties = ObjectProperties::Literal(Vec::new());
                let mut has_prototype_setter = false;
                while !self.eat("}") {
                    if self.eat("...") {
                        properties.spread(self.assign()?);
                        if !self.is("}") {
                            self.expect(",")?;
                        }
                        continue;
                    }
                    let method_start = self.p;
                    let is_async = self.is_kw("async")
                        && !self.tokens_nl(1)
                        && (matches!(self.peek_at(1), Tok::P("*" | "["))
                            || matches!(
                                self.peek_at(1),
                                Tok::Id(_)
                                    | Tok::EscapedWord(_)
                                    | Tok::Str(_)
                                    | Tok::Num(_)
                                    | Tok::BigInt(_)
                            ) && matches!(self.peek_at(2), Tok::P("(")));
                    if is_async {
                        self.bump();
                    }
                    let generator = self.eat("*");

                    if self.eat("[") {
                        let key = self.assign()?;
                        self.expect("]")?;
                        let value = if self.is("(") {
                            self.object_method(method_start, is_async, generator)?
                        } else {
                            if is_async || generator {
                                return Err("expected a computed object method".into());
                            }
                            self.expect(":")?;
                            self.assign()?
                        };
                        properties.computed(key, value);
                        if !self.is("}") {
                            self.expect(",")?;
                        }
                        continue;
                    }
                    let accessor = !is_async
                        && !generator
                        && (self.is_kw("get") || self.is_kw("set"))
                        && (matches!(self.peek_at(1), Tok::P("["))
                            || matches!(
                                self.peek_at(1),
                                Tok::Id(_)
                                    | Tok::EscapedWord(_)
                                    | Tok::Str(_)
                                    | Tok::Num(_)
                                    | Tok::BigInt(_)
                            ) && matches!(self.peek_at(2), Tok::P("(")));
                    if accessor {
                        let (name, property) = self.object_accessor()?;
                        properties.accessor(name, property);
                        if !self.is("}") {
                            self.expect(",")?;
                        }
                        continue;
                    }
                    let (key, shorthand) = self.literal_property_name()?;
                    let value = if self.is("(") {
                        self.object_method(method_start, is_async, generator)?
                    } else if is_async || generator {
                        return Err("expected an object method".into());
                    } else if self.eat(":") {
                        if matches!(&key, LiteralName::Scalar(name) if name.as_ref() == "__proto__")
                        {
                            if std::mem::replace(&mut has_prototype_setter, true) {
                                return Err("duplicate prototype setter in object literal".into());
                            }
                            properties.accessor(
                                key.into_expression(),
                                ObjectProperty::Prototype(self.assign()?),
                            );
                            if !self.is("}") {
                                self.expect(",")?;
                            }
                            continue;
                        }
                        self.assign()?
                    } else if shorthand && let LiteralName::Scalar(name) = &key {
                        if !matches!(name.as_ref(), "eval" | "arguments")
                            && !self.valid_binding_name(name)
                        {
                            return Err(format!("invalid shorthand property {name}"));
                        }
                        if self.forbid_arguments && name.as_ref() == "arguments" {
                            return Err("arguments in a class field or static block".into());
                        }
                        Expr::Id(name.clone())
                    } else {
                        return Err("a literal property name needs a value".into());
                    };
                    match key {
                        LiteralName::Scalar(name) => properties.named(name, value),
                        key => properties.computed(key.into_expression(), value),
                    }
                    if !self.is("}") {
                        self.expect(",")?;
                    }
                }
                Ok(match properties {
                    ObjectProperties::Literal(properties) => Expr::Obj(properties),
                    ObjectProperties::Computed(properties) => Expr::ObjComputed(properties),
                    ObjectProperties::Descriptors(properties) => Expr::ObjWithAccessors {
                        properties,
                        has_prototype_setter,
                    },
                    ObjectProperties::Ordered(parts) => Expr::ObjWithSpread {
                        parts,
                        has_prototype_setter,
                    },
                })
            }
            Tok::Id(n) => match &*n {
                "function" => {
                    let generator = self.eat("*");
                    let name = self.function_expression_name(false, generator)?;
                    let def =
                        self.func_body(position, name.as_deref(), false, generator, false, false)?;
                    Ok(match name {
                        Some(name) => Expr::NamedFunc(name, def),
                        None => Expr::Func(def),
                    })
                }
                "this" => Ok(Expr::This),
                "async" if self.is_kw("function") && !self.nl() => {
                    self.bump();
                    let generator = self.eat("*");
                    let name = self.function_expression_name(true, generator)?;
                    let def =
                        self.func_body(position, name.as_deref(), true, generator, false, false)?;
                    Ok(match name {
                        Some(name) => Expr::NamedFunc(name, def),
                        None => Expr::Func(def),
                    })
                }
                "class" => self.class_expression(Vec::new()),
                "super" if self.is("(") && self.super_call_allowed => {
                    Ok(Expr::SuperCall(self.args()?))
                }
                "super" if self.is("(") => Err("super() outside a derived constructor".into()),
                "super" if self.super_property_allowed && self.eat(".") => {
                    let name = self.identifier_name()?;
                    if name.starts_with('#') {
                        return Err("super cannot access a private name".into());
                    }
                    Ok(Expr::SuperProperty(Box::new(Expr::Str(name))))
                }
                "super" if self.super_property_allowed && self.eat("[") => {
                    let property = self.expr()?;
                    self.expect("]")?;
                    Ok(Expr::SuperProperty(Box::new(property)))
                }
                "import" => self.import_expression(),
                "arguments" if self.forbid_arguments => {
                    Err("arguments in a class field or static block".into())
                }
                n if n.starts_with('#') => Err("a private name outside a member access".into()),
                "await" if self.await_is_identifier() => Ok(Expr::Id(n)),
                "yield" if self.yield_is_identifier() => Ok(Expr::Id(n)),
                "await" | "yield" | "super" | "catch" | "finally" | "debugger" => {
                    Err(format!("`{n}`"))
                }
                _ if self.strict_code() && Self::strict_reserved_word(&n) => {
                    Err(format!("reserved strict identifier `{n}`"))
                }
                _ => Ok(Expr::Id(n.clone())),
            },
            Tok::EscapedWord(n) if self.escaped_identifier(&n) => Ok(Expr::Id(n)),
            Tok::Regex(r) => Ok(Expr::Regex(r)),
            Tok::RegexUtf16(r) => Ok(Expr::RegexUtf16(r)),
            token => Err(format!("unexpected {}", Self::describe_token(&token))),
        }
    }
}

#[cfg(test)]
#[test]
fn async_generator_declarations_and_expressions_keep_both_flags() {
    let statements = compile(
        "async function* named() { yield await task(); } (async function* () { yield* task(); });",
        SourceKind::Script,
        None,
    )
    .unwrap();
    let [Stmt::Func(name, decl), Stmt::Expr(Expr::Func(expression))] = statements.as_slice() else {
        panic!("expected declaration and expression");
    };
    assert_eq!(name.as_ref(), "named");
    for definition in [decl, expression] {
        assert!(definition.is_async && definition.is_generator);
    }
    for source in [
        "async function* await() {}",
        "async function* yield() {}",
        r"async function* aw\u0061it() {}",
        "{ function h() {} function h() {} async function* g() {} }",
        "var f; async function* f() {} function f() {}",
        "class C { static { var f; async function* f() {} } }",
        "async function* f(x) { var x; { let x; } }",
        "async function* f() { await new (import('example'))(); }",
        "export default async function* gen() { yield 1; }",
        "export default async function* () { yield 1; }",
    ] {
        let kind = if source.starts_with("export") {
            SourceKind::Module
        } else {
            SourceKind::Script
        };
        assert!(compile(source, kind, None).is_ok(), "{source}");
    }
    for source in [
        "(async function* await() {})",
        "(async function* yield() {})",
        "async function* f(await) {}",
        "async function* f(p = yield 1) {}",
        "async function* f() { const nested = () => { yield 1; }; }",
        "async function* f(p) { const p = 1; }",
        "async function* f({p}) { let p; }",
        "if (false) async function* f() {}",
        "while (false) async function* f() {}",
        "{ async function* f() {} if (false) { var f; } }",
        "switch (0) { case 0: async function* f() {} default: const f = 0; }",
        r#""use strict"; (async function* eval() {});"#,
        r#""use strict"; (async function* (arguments) {});"#,
        "async function* f() { await new import('example'); }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "async function* await() {}",
        "function f() {} async function* f() {}",
        "class G {} export default function* G() {}",
        "class G {} export default async function* G() {}",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
}

#[cfg(test)]
#[test]
fn computed_object_methods_preserve_function_kinds_and_order() {
    let source = r#"
        ({
            first: 1,
            [key()]() {},
            *[next()]() { yield 1; },
            async [later()]() { await task(); },
            async *[last()]() { yield await task(); },
            async *named() { yield* task(); },
            async 7() { return 7; },
            tail: 9,
        })
    "#;
    let statements = compile(source, SourceKind::Script, None).unwrap();
    let [Stmt::Expr(Expr::ObjComputed(properties))] = statements.as_slice() else {
        panic!("expected computed object");
    };
    assert!(
        matches!(&properties[0], (Expr::Str(name), Expr::Num(1.0)) if name.as_ref() == "first")
    );
    assert!(matches!(&properties[7], (Expr::Str(name), Expr::Num(9.0)) if name.as_ref() == "tail"));
    for ((_, value), flags) in properties[1..7].iter().zip([
        (false, false),
        (false, true),
        (true, false),
        (true, true),
        (true, true),
        (true, false),
    ]) {
        let Expr::ObjectMethod(method) = value else {
            panic!("expected object method");
        };
        assert_eq!((method.is_async, method.is_generator), flags);
    }
    for source in [
        "({ [key](x, x) {} })",
        "({ async *[key](x, x) {} })",
        "({ async *[key](x = await task()) {} })",
        "({ async *[key]: 1 })",
        "({ async *#private() {} })",
        "class C { x = { async *#private() {} }; }",
        r#""use strict"; ({ async *m() { (function() { var yield; })(); } })"#,
        r#"function f() { "prior"; "use strict"; ({ async *m() { (function() { var yield; })(); } }); }"#,
        "({ *[key]: 1 })",
        "({ async\n*[key]() {} })",
        r"({ \u0061sync *[key]() {} })",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "({ async *m() { (function() { var yield; })(); } })",
        r#"function f() { "use strict"; } ({ async *m() { (function() { var yield; })(); } })"#,
        r#"("use strict"); ({ async *m() { (function() { var yield; })(); } })"#,
        r#""use stri\u0063t"; ({ async *m() { (function() { var yield; })(); } })"#,
        r#"{ "use strict"; } ({ async *m() { (function() { var yield; })(); } })"#,
        r##"({ async *"#public"() {} })"##,
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[cfg(test)]
#[test]
fn for_await_keeps_async_iteration_and_checks_its_context() {
    for (source, kind) in [
        (
            "for await (const [x] of values) { consume(x); }",
            SourceKind::Module,
        ),
        (
            "async function f() { for await (var x of values) {} }",
            SourceKind::Script,
        ),
        (
            "async function* f() { for await (const {x} of values) { yield x; } }",
            SourceKind::Script,
        ),
        (
            "const f = async () => { for await (async of values) {} };",
            SourceKind::Script,
        ),
        (
            "class C { async f() { for\nawait (x of values) {} } }",
            SourceKind::Script,
        ),
        (
            "async function f() { for await (x of values) /name/.test(x); }",
            SourceKind::Script,
        ),
        (
            "async function f() { return await(value) / 2; }",
            SourceKind::Script,
        ),
    ] {
        compile(source, kind, None).unwrap_or_else(|error| panic!("{source}: {error}"));
    }
    for source in [
        "for await (const x of values) {}",
        "function f() { for await (const x of values) {} }",
        "async function f() { function g() { for await (x of values) {} } }",
        "async function f() { const g = () => { for await (x of values) {} }; }",
        "async function f() { class C { static { for await (x of values) {} } } }",
        "async function f() { for await (const x in values) {} }",
        "async function f() { for await (let x;;) {} }",
        "async function f() { for await (let x = 1 of values) {} }",
        "async function f() { for await (var await of values) {} }",
        "async function f() { for await (const {x: await} of values) {} }",
        "async function f() { for await (let x of values, other) {} }",
        "async function f() { for await (let x of values) { var x; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    assert!(
        compile(
            "function f() { for await (x of values) {} }",
            SourceKind::Module,
            None
        )
        .is_err()
    );
    assert!(matches!(
        compile("for await (x of values) {}", SourceKind::Module, None)
            .unwrap()
            .as_slice(),
        [Stmt::ForAwaitOf(None, BindingPattern::Name(_), _, _)]
    ));
}

#[cfg(test)]
#[test]
fn for_heads_obey_in_and_check_their_statement() {
    for source in [
        "for ('x' in obj ? 0 : 0; false;) {}",
        "for (true ? 0 : 'x' in obj; false;) {}",
        "for (const test = () => 'x' in obj; false;) {}",
        "for (const value = predicate ? 0 : 'x' in obj; false;) {}",
        "for (value of [1], [2]) {}",
        "for (const value of [1], [2]) {}",
        "for (async of []) {}",
        "for (let.value of []) {}",
        "for (let(value).x of []) {}",
        "async function f() { for await (let.value of []) {} }",
        "for (let a, a; false;) {}",
        "for (let [a, a] of []) {}",
        "for (const [let] of []) {}",
        "for (let value = 0; false;) { if (true) { var value; } }",
        "for (let value in obj) { for (var value of []) {} }",
        "for (const value of []) { try {} finally { var value; } }",
        "for (;;) const value = 0;",
        "for (var value of []) async function f() {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "for (true ? 'x' in obj : 0; false;) {}",
        "for (const test = () => ('x' in obj); false;) {}",
        "for (let test = (x = 'x' in obj) => x; false;) {}",
        "for (var {x = 'x' in obj} = {}; false;) {}",
        "for (const value = ['x' in obj]; false;) {}",
        "for (const value = fn('x' in obj); false;) {}",
        "for (value in first, second) {}",
        "for (value of ([1], [2])) {}",
        "for ((value) of []) {}",
        "for ((async) of []) {}",
        "for ((let).value of []) {}",
        r"for (l\u0065t.value of []) {}",
        "for (let.value in {}) {}",
        "async function f() { for await ((let).value of []) {} }",
        r"for (\u0061sync of []) {}",
        "for (; false;) let\nx = 1;",
        "for (var item of []) let\nx = 1;",
        "for (let value of []) { function f() { var value; } }",
        "for (let value = 0; 'x' in obj; 'x' in obj) { }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[cfg(test)]
#[test]
fn duplicate_binding_diagnostics_keep_the_last_conflict() {
    for (source, name) in [
        ("function f(a=0,b,{a},{b}) {}", "b"),
        ("const f=(a=0,b,c,d,e,f,g,h,i,j,{a},{j})=>0;", "j"),
        ("let [a,b,a,b]=source;", "b"),
    ] {
        assert_eq!(
            compile(source, SourceKind::Script, None).unwrap_err(),
            format!("duplicate binding `{name}`"),
            "{source}"
        );
    }
}

#[test]
fn binary_operator_binding_and_early_errors() {
    for source in [
        "-2 ** 2",
        "2 ** -3 ** 4",
        "typeof x ** 2",
        "async function f() { await value ** 2; }",
        "a ?? b || c",
        "a || b ?? c",
        "a ?? b && c",
        "a && b ?? c",
        "a ?? b | c && d",
        "a || b && c ?? d",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for (source, expected) in [
        ("2 ** 3 ** 2", 512.0),
        ("(-2) ** 2", 4.0),
        ("2 ** -2", 0.25),
        ("20 - 6 - 3", 11.0),
        ("2 + 3 * 4", 14.0),
        ("null ?? undefined ?? 9", 9.0),
        ("null ?? (false || 4)", 4.0),
        ("(true && null) ?? 5", 5.0),
        ("(null ?? 7) && 8", 8.0),
        ("null ?? 0 ? 9 : 6", 6.0),
    ] {
        let value = crate::Context::new().eval(source);
        assert!(
            matches!(value, Ok(crate::Value::Number(actual)) if actual == expected),
            "{source}: {value:?}"
        );
    }
    let statements = compile("null ?? 2 | 4", SourceKind::Script, None).unwrap();
    assert!(
        matches!(statements.as_slice(), [Stmt::Expr(Expr::Bin("??", _, right))]
            if matches!(right.as_ref(), Expr::Bin("|", _, _)))
    );
    compile(
        "async function f() { (await value) ** 2; }",
        SourceKind::Script,
        None,
    )
    .unwrap();
    compile("let a = 2; ++a ** 2; a++ ** 2;", SourceKind::Script, None).unwrap();
}

#[cfg(test)]
#[test]
fn arrow_lookahead_handles_deep_groups_and_nested_arrow_defaults() {
    let opens = "(".repeat(96);
    let closes = ")".repeat(96);
    let source = format!("const f = (cb = {opens}(x) => x{closes}) => cb(2); f();");
    compile(&source, SourceKind::Script, None).unwrap();

    let missing_close = format!("{opens}42{}", ")".repeat(95));
    assert_eq!(
        compile(&missing_close, SourceKind::Script, None).unwrap_err(),
        "expected `)`, found the end"
    );
}

#[cfg(test)]
#[test]
fn new_target_is_unescaped_and_not_an_update_target() {
    for source in [
        r"function f() { new.t\u0061rget; }",
        r"function f() { new.\u0074arget; }",
        "function f() { ++new.target; }",
        "function f() { --(new.target); }",
        "function f() { (new.target)++; }",
        "function f() { new.target--; }",
        "let x = 0; (0, x)++;",
        "++42;",
        "true++;",
        "class C { f() { arguments++; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function f() { return new.target; }",
        "function f() { ++(new.target).count; new.target[0]--; }",
        r"function f() { return new.target.t\u0061rget; }",
        r"const fn = function t\u0061rget() {};",
        "f()++; --f();",
        "class C extends B { f() { ++super.x; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[cfg(test)]
mod class_static_block_context_tests {
    use super::{SourceKind, compile};

    #[test]
    fn reserved_words_in_the_static_block_do_not_leak_into_nested_functions() {
        for source in [
            "class C { static { ({await: 1}); const obj = {}; obj.await; } }",
            "class C { static { (function await(await) { return await; }); } }",
            "class C { static { (function* await(await) { yield await; }); } }",
            "class C { static { (() => { class await {} ; return await; }); } }",
            "class C { static { (async () => { return await 1; }); } }",
            "class C { static { const f = async function (x) { return await x; }; } }",
            "class C { static { class D { constructor(x = await) {} } } }",
            "class C { static { const f = async (x = async () => await 1) => x; } }",
            r"class aw\u0061it {}",
            r"const C = class aw\u0061it {};",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }

        let source = r#"
            var await = 40;
            let result = 0;
            class Example {
                static {
                    function read(first = await) { return first; }
                    const second = () => { const await = 2; return await; };
                    result = read() + second();
                }
            }
            result
        "#;
        let value = crate::Context::new().eval(source).unwrap();
        assert!(matches!(value, crate::Value::Number(42.0)));
    }

    #[test]
    fn static_blocks_validate_top_level_declarations() {
        for source in [
            "class C { static { let x; let x; } }",
            "class C { static { let x; var x; } }",
            "class C { static { var x; let x; } }",
            "class C { static { let x; function x() {} } }",
            "class C { static { let x; class x {} } }",
            "class C { static { let [x] = []; if (true) { var {x} = {}; } } }",
            "class C { static { const x = 0; for (var x of []) {} } }",
            "class C { static { class x {} try {} finally { var x; } } }",
        ] {
            assert!(
                compile(source, SourceKind::Script, Some(7)).is_err(),
                "{source}"
            );
        }
        for source in [
            "class C { static { let x; { let x; } } }",
            "class C { static { const x = 0; { function x() {} } } }",
            "class C { static { var x; function x() {} } }",
            "class C { static { let x; function f() { var x; } } }",
            "class C { static { let x; } static { var x; } }",
            "class C { static { let x; class Inner { static { var x; } } } }",
        ] {
            assert!(
                compile(source, SourceKind::Script, Some(7)).is_ok(),
                "{source}"
            );
        }
    }

    #[test]
    fn static_block_names_expressions_and_returns_are_validated_at_parse_time() {
        for source in [
            "function f() { class C { static { if (true) { return; } } } }",
            "async function f() { class C { static { await 0; } } }",
            "function* g() { class C { static { yield; } } }",
            "class C { static { var [await] = []; } }",
            "class C { static { var {await} = {}; } }",
            "class C { static { function await() {} } }",
            "class C { static { (class await {}); } }",
            "class C { static { (await => 0); } }",
            "class C { static { ((x = await) => 0); } }",
            "class C { static { ({await}); } }",
            "class C { static { (async (x = await 1) => 0); } }",
            "class C { static { (async function (x = await 1) {}); } }",
            "class C { static { for (await of items) {} } }",
            r"class C { static { `${await 1}`; } }",
            "class yield {}",
            "class static {}",
            "const C = class eval {};",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source}"
            );
        }
        for source in ["class await {}", r"class aw\u0061it {}"] {
            assert!(
                compile(source, SourceKind::Module, None).is_err(),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
mod computed_class_tests {
    use super::{ClassElement, ClassElementName, ClassMethodKind, Expr, SourceKind, Stmt, compile};

    #[test]
    fn computed_elements_are_kept_in_source_order() {
        let src = r#"
            class Example {
                [field()] = 1;
                [method()]() {}
                static [uninitialized()];
                static {}
                get [accessor()]() {}
                set [accessor()](value) {}
            }
        "#;
        let statements = compile(src, SourceKind::Script, None).unwrap();
        let Stmt::Var(_, declarations) = &statements[0] else {
            panic!("expected class declaration")
        };
        let Some(Expr::Class(class)) = &declarations[0].1 else {
            panic!("expected class definition")
        };
        assert!(matches!(
            class.elements.as_slice(),
            [
                ClassElement::Field {
                    name: ClassElementName::Computed(_),
                    initializer: Some(_),
                    is_static: false
                },
                ClassElement::Method {
                    name: ClassElementName::Computed(_),
                    kind: ClassMethodKind::Method,
                    ..
                },
                ClassElement::Field {
                    name: ClassElementName::Computed(_),
                    initializer: None,
                    is_static: true
                },
                ClassElement::StaticBlock(_),
                ClassElement::Method {
                    name: ClassElementName::Computed(_),
                    kind: ClassMethodKind::Getter,
                    ..
                },
                ClassElement::Method {
                    name: ClassElementName::Computed(_),
                    kind: ClassMethodKind::Setter,
                    ..
                },
            ]
        ));
    }

    #[test]
    fn computed_class_members_validate_initializers_and_private_names() {
        for source in [
            "class C { [this.#missing] = 1; }",
            "class C { [#missing in obj]; }",
            "class C { [#x]; #x; }",
            "class C { static [x] = () => arguments; }",
            "class C { [x] = ({arguments}); }",
            "class C { async *[x] = 1; }",
            "class C { get [x](v) {} }",
            "class C { set [x](...v) {} }",
            "class C { get [x]; }",
            "class C { [x, y]; }",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source}"
            );
        }
        for source in [
            "class C { [#owned in obj]; #owned; }",
            "class C { ['constructor']; [('x', 'y')]; static; }",
            "class C { [key] = function () { return arguments; }; }",
            "class C { [key] = obj.arguments; }",
            "class Outer { #key; method() { return class Inner { [this.#key]; }; } }",
            r"class C { #key; method() { return `${this.#key}`; } }",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_ok(),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
mod async_generator_method_tests {
    use super::{Expr, SourceKind, Stmt, compile};

    #[test]
    fn class_methods_keep_async_and_generator_flags_distinct() {
        let source = r#"
            class Generators {
                async *values() { yield await next(); }
                static async *["static"]() { yield* next(); }
                async *#private() { yield 1; }
                async *7() {}
                async
                *syncAfterField() {}
                async plain() {}
                async() {}
            }
        "#;
        let statements = compile(source, SourceKind::Script, None).unwrap();
        let Stmt::Var(_, declarations) = &statements[0] else {
            panic!("expected class declaration");
        };
        let Some(Expr::Class(class)) = &declarations[0].1 else {
            panic!("expected class definition");
        };
        use super::{ClassElement, ClassElementName, ClassMethodKind};

        let mut names = Vec::new();
        for element in &class.elements {
            match element {
                ClassElement::Method {
                    name,
                    function,
                    is_static,
                    kind,
                } => {
                    assert_eq!(*kind, ClassMethodKind::Method);
                    match name {
                        ClassElementName::Literal(name) | ClassElementName::Private(name) => {
                            assert!(!is_static);
                            names.push(name.as_ref());
                            let flags = match name.as_ref() {
                                "values" | "#private" | "7" => (true, true),
                                "syncAfterField" => (false, true),
                                "plain" => (true, false),
                                "async" => (false, false),
                                _ => panic!("unexpected method {name}"),
                            };
                            assert_eq!((function.is_async, function.is_generator), flags);
                        }
                        ClassElementName::Computed(_) => {
                            assert!(*is_static && function.is_async && function.is_generator);
                        }
                    }
                }
                ClassElement::Field {
                    name: ClassElementName::Literal(name),
                    ..
                } => {
                    assert_eq!(name.as_ref(), "async");
                }
                _ => panic!("unexpected class element"),
            }
        }
        assert_eq!(
            names,
            [
                "values",
                "#private",
                "7",
                "syncAfterField",
                "plain",
                "async"
            ]
        );
        compile(
            "const C = class { async *[key]({x: [value]} = opts) { yield value; } };",
            SourceKind::Script,
            None,
        )
        .unwrap();
        for source in [
            "class C extends Base { constructor() { super(); } async *g({x}) { 0; 'use strict'; } }",
            "class C { async *g(a) { 'use strict'; } }",
            r"class C { async *g([x]) { 'use stri\u0063t'; } }",
            "class C { async *g(a = function () { var await; }) {} }",
        ] {
            compile(source, SourceKind::Script, None).unwrap();
        }
    }

    #[test]
    fn async_generator_method_early_errors() {
        for source in [
            "class C { async *constructor() {} }",
            "class C { static async *prototype() {} }",
            "class C { async *g; }",
            "class C { async *[key]; }",
            "class C { async *g(a, a) {} }",
            "class C { async *g(yield) {} }",
            "class C { async *g(...await) {} }",
            "class C { async *g(a = yield 1) {} }",
            "class C { async *g(a = await 1) {} }",
            "class C { async *g({a = await 1}) {} }",
            "class C { async *g() { var await; } }",
            "class C { async *g() { function nested() { var yield; } } }",
            "class C { async *g({a}) { 'directive'; 'use strict'; } }",
            "class C { async *g(...x) { 'use strict'; } }",
            "class C { async *g() { super(); } }",
            "class C extends Base { static async *g() { super(); } }",
            "class C { #g; async *#g() {} }",
            "class C { static async *#constructor() {} }",
            "class C { async *#g() {} method() { delete ((this.#g)); } }",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "unexpectedly accepted {source}"
            );
        }
    }
}

#[cfg(test)]
mod identifier_tests {
    use super::{Expr, SourceKind, Stmt, compile};

    #[test]
    fn escaped_reserved_words_are_literal_property_names() {
        let mut context = crate::Context::new();
        let value = context
            .eval(
                r"
            const item = { bre\u0061k: 40, cl\u0061ss(x) {
                return this.br\u0065ak + x;
            } };
            const { br\u0065ak: field } = item;
            field + item.cl\u0061ss(2)
        ",
            )
            .unwrap();
        assert!(matches!(value, crate::Value::Number(82.0)));

        for source in [
            r"class C { br\u0065ak() {} st\u0061tic() {} static cl\u0061ss() {} }",
            r"class C { get br\u0065ak() {} set cl\u0061ss(v) {} }",
            r"obj.cl\u0061ss",
            r"obj?.cl\u0061ss",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn escaped_words_do_not_act_as_grammar_keywords_or_invalid_shorthand() {
        for source in [
            r"let \u0069f = 1",
            r"\u0069f (1) {}",
            r"for (const x \u006ff items) x",
            r"({ bre\u0061k })",
            r"const { bre\u0061k } = item",
            r"({ cl\u0061ss: \u0069f })",
            r"class C { g\u0065t member() {} }",
            r"class C { st\u0061tic member() {} }",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source}"
            );
        }
        for source in [
            r"let \u0061sync = 1; \u0061sync;",
            r"for (\u0061sync of items) {}",
            "\\u0061sync\na => {}",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn unicode_identifiers_use_id_start_id_continue_and_join_controls() {
        for source in [
            "let café = 1; café",
            "let a\u{301} = 1; a\u{301}",
            "let a\u{b7}b = 1; a\u{b7}b",
            "let \u{37a} = 1; \u{37a}",
            "let \u{10400} = 1; \u{10400}",
            "let a\u{200c}\u{200d}b = 1; a\u{200c}\u{200d}b",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source:?}: {error}"));
        }
        for source in [
            "let \u{301}a = 1",
            "let \u{200c}a = 1",
            "let \u{1f600} = 1",
            "1\u{37a}",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source:?}"
            );
        }
    }

    #[test]
    fn unicode_identifier_escapes_decode_without_normalizing() {
        for (source, expected) in [
            (r"\u0061", "a"),
            (r"caf\u{00e9}", "café"),
            (r"cafe\u{301}", "cafe\u{301}"),
            (r"\u{10400}", "\u{10400}"),
            (r"a\u200c\u{200d}b", "a\u{200c}\u{200d}b"),
            (r"a\u0030", "a0"),
        ] {
            let script = compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
            assert!(
                matches!(script.as_slice(), [Stmt::Expr(Expr::Id(name))] if &**name == expected)
            );
        }
        for source in [
            r"obj.cl\u0061ss",
            r"obj?.cl\u0061ss",
            r"obj.\u0069n / 2",
            r"obj?.\u0061wait / 2",
            r"class C { #\u0061 = 1; get() { return this.#a; } }",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn unicode_identifier_escapes_reject_invalid_positions_and_values() {
        for source in [
            r"\x61",
            r"\u0030a",
            r"\u0301a",
            r"\u200ca",
            r"a\u0021",
            r"\u{110000}",
            r"\u{}",
            r"\u{123",
            r"\u123",
            r"\uD801\uDC00",
            r"let \u0069f = 1",
            r"for (const x \u006ff items) x",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
mod number_tests {
    use super::{Expr, SourceKind, Stmt, compile};

    fn numeric_value(source: &str) -> f64 {
        let script = compile(source, SourceKind::Script, None)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        match script.as_slice() {
            [Stmt::Expr(Expr::Num(n))] => *n,
            _ => panic!("expected a numeric literal in {source}"),
        }
    }

    #[test]
    fn numeric_literals_cover_radices_separators_and_decimal_exponents() {
        let two_to_64 = 2.0_f64.powi(64);
        for (source, expected) in [
            ("0b1010_0011", 163.0),
            ("0B10", 2.0),
            ("0o7_20", 464.0),
            ("0O40", 32.0),
            ("0xa_BcD", 43981.0),
            ("0X80", 128.0),
            (".4_5", 0.45),
            ("10_000.0_01", 10000.001),
            ("1.e+0_2", 100.0),
            ("5_0e-1", 5.0),
            ("0.0_1", 0.01),
            ("077", 63.0),
            ("078.1_2", 78.12),
            ("0x10000000000000800", two_to_64),
            ("0x10000000000000801", two_to_64 + 4096.0),
        ] {
            assert_eq!(numeric_value(source), expected, "{source}");
        }
        assert_eq!(
            numeric_value(&format!("0x1{}", "0".repeat(256))),
            f64::INFINITY
        );
    }

    #[test]
    fn numeric_literals_leave_the_member_access_dot_to_the_parser() {
        for source in [
            "1..toString()",
            ".5.toString()",
            "1.5.toString()",
            "1e0.toString()",
            "0x1.toString()",
            "0o1.toString()",
            "0b1.toString()",
            "077.toString()",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn decimal_literal_paths_round_to_the_same_binary64() {
        let long = format!("1.{}5e-300", "0123456789".repeat(8));
        for source in [
            "9_007_199_254_740_993",
            "9007199254740995",
            "9999999999999999999",
            "18446744073709551615",
            "1_2.345_678e-2_0",
            "4.9406564584124654e-324",
            ".1e309",
            long.as_str(),
        ] {
            let expected = source.replace('_', "").parse::<f64>().unwrap();
            assert_eq!(
                numeric_value(source).to_bits(),
                expected.to_bits(),
                "{source}"
            );
        }
    }

    #[test]
    fn numeric_literals_reject_bad_digits_separators_exponents_and_suffixes() {
        for source in [
            "0b",
            "0b2",
            "0b102",
            "0o8",
            "0x",
            "0xg",
            "0xfz",
            "0x_1",
            "0b01_",
            "1__0",
            "1_",
            "0_1",
            "01_2",
            "09_1",
            "1_.0",
            "1._0",
            "1.1.1",
            "0x1.1",
            "1e",
            "1e+",
            "1e_1",
            "1e-_1",
            "1e1_",
            "1.toString()",
            "1foo",
            "1\\u0061",
            "1.5n",
            "1e1n",
            "012n",
        ] {
            assert!(
                compile(source, SourceKind::Script, None).is_err(),
                "{source}"
            );
        }
        for source in ["01", "08"] {
            assert!(
                compile(source, SourceKind::Module, None).is_err(),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
mod slash_context_tests {
    use super::{SourceKind, compile};

    #[test]
    fn regexp_can_start_a_statement_after_a_control_header() {
        for source in [
            r#"if (f((x) / 2)) /x/.test("x");"#,
            r#"if (x) /* comment */ /[)]/.test(")");"#,
            r#"while (x) /x/.test("x");"#,
            r#"for (const x of xs) /x/.test(x);"#,
            r#"for (let i = 0; i < 2; i++) /x/.test("x");"#,
            r#"do {} while (false) /x/.test("x");"#,
            r#"`${(() => { if (x) /}/.test("}"); })()}`;"#,
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }

    #[test]
    fn grouping_and_calls_still_end_values_for_division() {
        for source in [
            "(12 + 4) / 2;",
            "f() / 2;",
            "obj.if() / 2;",
            "obj?.while() / 2;",
            "if (x) f() / 2;",
            "if (obj.for() / 2) f();",
        ] {
            compile(source, SourceKind::Script, None)
                .unwrap_or_else(|error| panic!("{source}: {error}"));
        }
    }
}
