mod case_folding;
mod class_set;
mod emoji;

use std::{borrow::Cow, cell::Cell, collections::HashMap, ops::Range, sync::LazyLock};

use crate::syntax::{
    LegacyClassItem, PatternAnalysis, REGEXP_I, REGEXP_M, REGEXP_S, UnicodeSetSource,
    analyze_regexp_pattern_utf16, read_legacy_class, read_legacy_octal, read_regexp_modifiers,
    regexp_group_name,
};

use self::class_set::MatcherSet;

const PATTERN_NESTING_LIMIT: usize = 96;
const PATTERN_LENGTH_LIMIT: usize = 65_536;

struct ExactPattern<'a> {
    original: &'a [u16],
    matcher: &'a [u16],
}

pub struct Regex {
    node: Node,
    named_captures: Option<Box<NamedCaptures>>,
    pub groups: usize,
    pub global: bool,
    unicode: bool,
    unicode_sets: bool,
    sticky: bool,
    source_utf16: Option<Box<[u16]>>,
    pub source: String,
    pub flags: String,
}

enum Item {
    UnicodeProperty(crate::syntax::RuntimeUnicodeProperty, bool),
    Range(u32, u32),
    Digit(bool),
    Word(bool),
    Space(bool),
}

enum Node {
    Char(u32, bool),
    Any(bool),
    Class(Vec<Item>, bool, bool),
    UnicodeSet(MatcherSet, bool),
    Start(bool),
    End(bool),
    WordBoundary(bool, bool),
    Group(Box<Node>, Option<usize>),
    OuterCaptureChain(Box<Node>, usize),
    Assertion(Box<Assertion>),
    NamedReference(usize, bool),
    NumberedReference(usize, bool),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Repetition>),
}

enum SingleInputAtom<'a> {
    Character(u32, bool),
    Any(bool),
    Class(&'a Item, bool, bool),
}

impl<'a> SingleInputAtom<'a> {
    fn from_node(node: &'a Node) -> Option<Self> {
        Some(match node {
            Node::Char(point, ignore_case) => Self::Character(*point, *ignore_case),
            Node::Any(dot_all) => Self::Any(*dot_all),
            Node::Class(items, negated, ignore_case) if items.len() == 1 => {
                Self::Class(&items[0], *negated, *ignore_case)
            }
            Node::UnicodeSet(set, ignore_case) => {
                let (item, negated) = set.single_character()?;
                Self::Class(item, negated, *ignore_case)
            }
            _ => return None,
        })
    }

    fn accepts(&self, regexp: &Regex, point: u32) -> bool {
        match *self {
            Self::Character(expected, ignore_case) => regexp.same(point, expected, ignore_case),
            Self::Any(dot_all) => dot_all || !is_line_terminator(point),
            Self::Class(item, negated, ignore_case) => {
                regexp.in_class(std::slice::from_ref(item), point, ignore_case) != negated
            }
        }
    }
}

struct Assertion {
    expression: Node,
    positive: bool,
    backward: bool,
    captures: Range<usize>,
}

struct Repetition {
    atom: Node,
    min: usize,
    max: Option<usize>,
    greedy: bool,
    captures: Range<usize>,
}

pub type Caps = Vec<Option<(usize, usize)>>;

struct CaptureName {
    label: String,
    slots: Vec<usize>,
}

#[derive(Default)]
struct NamedCaptures {
    entries: Vec<CaptureName>,
    source_order: Vec<usize>,
}

#[derive(Default)]
struct CaptureNamesBuilder {
    captures: NamedCaptures,
    by_label: HashMap<String, usize>,
}

impl CaptureNamesBuilder {
    fn intern(&mut self, label: String) -> usize {
        if let Some(&index) = self.by_label.get(&label) {
            return index;
        }
        let index = self.captures.entries.len();
        self.by_label.insert(label.clone(), index);
        self.captures.entries.push(CaptureName {
            label,
            slots: Vec::new(),
        });
        index
    }

    fn declare(&mut self, label: String, slot: usize) {
        let index = self.intern(label);
        let capture = &mut self.captures.entries[index];
        if capture.slots.is_empty() {
            self.captures.source_order.push(index);
        }
        capture.slots.push(slot);
    }
}

struct MatchBudget {
    remaining: Cell<usize>,
    depth: Cell<usize>,
    exhausted: Cell<bool>,
}

struct MatchFrame<'a>(&'a MatchBudget);

impl Drop for MatchFrame<'_> {
    fn drop(&mut self) {
        self.0.depth.set(self.0.depth.get() - 1);
    }
}

impl MatchBudget {
    fn new() -> Self {
        Self {
            remaining: Cell::new(250_000),
            depth: Cell::new(0),
            exhausted: Cell::new(false),
        }
    }

    fn spend(&self, amount: usize) -> bool {
        let remaining = self.remaining.get();
        if self.exhausted.get() || remaining < amount {
            self.exhausted.set(true);
            return false;
        }
        self.remaining.set(remaining - amount);
        true
    }

    fn enter(&self) -> Option<MatchFrame<'_>> {
        let depth = self.depth.get();
        if depth == 256 || !self.spend(1) {
            self.exhausted.set(true);
            return None;
        }
        self.depth.set(depth + 1);
        Some(MatchFrame(self))
    }
}

fn input_span<C, const BACKWARD: bool>(
    input: &[C],
    cursor: usize,
    width: usize,
) -> Option<(&[C], usize)> {
    if BACKWARD {
        let next = cursor.checked_sub(width)?;
        Some((input.get(next..cursor)?, next))
    } else {
        let next = cursor.checked_add(width)?;
        Some((input.get(cursor..next)?, next))
    }
}

fn decoded_point(decoded: Result<char, std::char::DecodeUtf16Error>) -> u32 {
    decoded.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from)
}

/// `/source/flags` literal text.
pub fn parse_literal(text: &str) -> Result<Regex, String> {
    let end = text
        .rfind('/')
        .filter(|&end| end > 0 && text.starts_with('/'))
        .ok_or("regular expression literal")?;
    Regex::new(&text[1..end], &text[end + 1..])
}

/// Compile a literal using ECMAScript string indices and lossless UTF-16.
pub fn parse_literal_utf16(text: &[u16]) -> Result<Regex, String> {
    let slash = u16::from(b'/');
    let end = text
        .iter()
        .rposition(|&unit| unit == slash)
        .filter(|&end| end > 0 && text.first() == Some(&slash))
        .ok_or("regular expression literal")?;
    let flags = String::from_utf16(&text[end + 1..]).map_err(|_| "regular expression flags")?;
    Regex::new_utf16(&text[1..end], &flags)
}

fn syntax_character(code_point: u32) -> char {
    char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER)
}

fn is_word(c: u32) -> bool {
    let c = syntax_character(c);
    c.is_ascii_alphanumeric() || c == '_'
}
fn is_space(c: u32) -> bool {
    matches!(c, 0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000..=0x200a
        | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)
}
fn is_line_terminator(c: u32) -> bool {
    matches!(c, 0x0a | 0x0d | 0x2028 | 0x2029)
}

fn hexadecimal(digits: &[u32]) -> Option<u32> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u32, |value, &digit| {
        value
            .checked_mul(16)?
            .checked_add(syntax_character(digit).to_digit(16)?)
    })
}

fn canonical_legacy(code_point: u32) -> u32 {
    let Some(character) = char::from_u32(code_point) else {
        return code_point;
    };
    let mut uppercase = character.to_uppercase();
    let value = u32::from(uppercase.next().expect("uppercase mapping"));
    if uppercase.next().is_some() || (code_point >= 0x80 && value < 0x80) {
        code_point
    } else {
        value
    }
}

fn legacy_range_contains(point: u32, min: u32, max: u32) -> bool {
    let range = min..=max;
    if range.contains(&point) {
        return true;
    }
    if point < 0x80 {
        let point = point as u8;
        return range.contains(&u32::from(point.to_ascii_uppercase()))
            || range.contains(&u32::from(point.to_ascii_lowercase()));
    }
    if max < 0x80 || point > 0xffff || (0xd800..=0xdfff).contains(&point) {
        return false;
    }
    let canonical = canonical_legacy(point);
    if range.contains(&canonical) {
        return true;
    }
    // Several code units can share an uppercase mapping. Index the inverse
    // so a range can find peers such as Greek mu and the micro sign.
    static INVERSE: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
        let mut mappings: Vec<_> = (0x80..=0xffff)
            .filter_map(|input| {
                let canonical = canonical_legacy(input);
                (input != canonical).then_some((canonical, input))
            })
            .collect();
        mappings.sort_unstable();
        mappings
    });
    let index = INVERSE.partition_point(|&entry| entry < (canonical, min));
    INVERSE
        .get(index)
        .is_some_and(|&(target, input)| target == canonical && input <= max)
}

fn builtin_class_escape(ch: char) -> Option<Item> {
    Some(match ch {
        'd' => Item::Digit(true),
        'D' => Item::Digit(false),
        'w' => Item::Word(true),
        'W' => Item::Word(false),
        's' => Item::Space(true),
        'S' => Item::Space(false),
        _ => return None,
    })
}

struct OuterGroupChain {
    body_start: usize,
    wrappers: usize,
    captures: usize,
}

impl OuterGroupChain {
    fn find(points: &[u32]) -> Option<Self> {
        let mut chain = Self {
            body_start: 0,
            wrappers: 0,
            captures: 0,
        };
        loop {
            match &points[chain.body_start..] {
                [0x28, 0x3f, 0x3a, ..] => chain.body_start += 3,
                [0x28, next, ..] if *next != 0x3f => {
                    chain.body_start += 1;
                    chain.captures += 1;
                }
                _ => break,
            }
            chain.wrappers += 1;
        }
        if chain.wrappers < PATTERN_NESTING_LIMIT {
            return None;
        }

        // Verify that each opener wraps the whole remaining expression.
        // A quantifier, alternative or suffix between closers would change
        // the captures and must use the ordinary parser.
        let mut inner_depth = 0;
        let mut escaped = false;
        let mut in_class = false;
        for (index, &point) in points.iter().enumerate().skip(chain.body_start) {
            if escaped {
                escaped = false;
                continue;
            }
            if point == u32::from(b'\\') {
                escaped = true;
                continue;
            }
            if in_class {
                in_class = point != u32::from(b']');
                continue;
            }
            match syntax_character(point) {
                '[' => in_class = true,
                '(' => inner_depth += 1,
                ')' if inner_depth > 0 => inner_depth -= 1,
                ')' => {
                    let tail = &points[index..];
                    return (tail.len() == chain.wrappers
                        && tail.iter().all(|&point| point == u32::from(b')')))
                    .then_some(chain);
                }
                _ => {}
            }
        }
        None
    }
}

struct Parser<'a> {
    c: &'a [u32],
    unicode_sets: Option<&'a UnicodeSetSource>,
    capture_names: Option<Box<CaptureNamesBuilder>>,
    exact: bool,
    capture_count: usize,
    i: usize,
    groups: usize,
    depth: usize,
    max_depth: usize,
    unicode: bool,
    modifiers: u8,
}

impl Parser<'_> {
    fn ignore_case(&self) -> bool {
        self.modifiers & REGEXP_I != 0
    }

    fn peek(&self) -> Option<char> {
        self.peek_at(0)
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.c.get(self.i + offset).copied().map(syntax_character)
    }

    fn take(&mut self) -> Option<u32> {
        let value = self.c.get(self.i).copied()?;
        self.i += 1;
        Some(value)
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut alts = vec![self.seq()?];
        while self.peek() == Some('|') {
            self.i += 1;
            alts.push(self.seq()?);
        }
        Ok(if alts.len() == 1 {
            alts.pop().unwrap()
        } else {
            Node::Alt(alts)
        })
    }

    fn seq(&mut self) -> Result<Node, String> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if matches!(ch, '|' | ')') {
                break;
            }
            let first_capture = self.groups + 1;
            let atom = self.atom()?;
            items.push(self.quantified(atom, first_capture..self.groups + 1)?);
        }
        Ok(Node::Concat(items))
    }

    fn quantified(&mut self, atom: Node, captures: Range<usize>) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.i += 1;
                (0, None)
            }
            Some('+') => {
                self.i += 1;
                (1, None)
            }
            Some('?') => {
                self.i += 1;
                (0, Some(1))
            }
            Some('{') => {
                let Some((min, max, end)) = quantifier_digits(&self.c[self.i + 1..]) else {
                    return Ok(atom);
                };
                self.i += 1 + end;
                // Validate exact decimal order before bounding matcher counters.
                if max.is_some_and(|max| (max.len(), max) < (min.len(), min)) {
                    return Err("numbers out of order in {} quantifier".into());
                }
                (repeat_count(min), max.map(repeat_count))
            }
            _ => return Ok(atom),
        };
        if matches!(atom, Node::Start(_) | Node::End(_) | Node::WordBoundary(..))
            || matches!(&atom, Node::Assertion(assertion) if self.unicode || assertion.backward)
        {
            return Err("quantified assertion".into());
        }
        let greedy = if self.peek() == Some('?') {
            self.i += 1;
            false
        } else {
            true
        };
        Ok(Node::Repeat(Box::new(Repetition {
            atom,
            min,
            max,
            greedy,
            captures,
        })))
    }

    fn escape_char(&mut self, code_point: u32) -> Result<u32, String> {
        let ch = syntax_character(code_point);
        Ok(match ch {
            'n' => u32::from(b'\n'),
            't' => u32::from(b'\t'),
            'r' => u32::from(b'\r'),
            'f' => 0x0c,
            'v' => 0x0b,
            '0' if !self.peek().is_some_and(|c| c.is_ascii_digit()) => 0,
            '0'..='9' if self.exact && !self.unicode => self.legacy_decimal_escape(code_point),
            'c' if self.peek().is_some_and(|c| c.is_ascii_alphabetic()) => {
                self.take().expect("checked control character") % 32
            }
            'u' if self.unicode && self.peek() == Some('{') => {
                self.i += 1;
                let start = self.i;
                while self.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                    self.i += 1;
                }
                let value = hexadecimal(&self.c[start..self.i])
                    .filter(|&value| value <= 0x10ffff)
                    .ok_or("bad Unicode code point escape")?;
                if self.peek() != Some('}') {
                    return Err("bad Unicode code point escape".into());
                }
                self.i += 1;
                value
            }
            'x' | 'u' => {
                let n = if ch == 'x' { 2 } else { 4 };
                let Some(code) = self.c.get(self.i..self.i + n).and_then(hexadecimal) else {
                    if self.exact && !self.unicode {
                        return Ok(code_point);
                    }
                    return Err("bad hex escape".into());
                };
                self.i += n;
                if self.unicode
                    && (0xd800..0xdc00).contains(&code)
                    && self.peek() == Some('\\')
                    && self.peek_at(1) == Some('u')
                    && let Some(trail) = self.c.get(self.i + 2..self.i + 6).and_then(hexadecimal)
                    && (0xdc00..0xe000).contains(&trail)
                {
                    self.i += 6;
                    0x10000 + ((code - 0xd800) << 10) + trail - 0xdc00
                } else {
                    code
                }
            }
            'p' | 'P' if self.exact && !self.unicode => code_point,
            'k' if self.exact && !self.unicode && self.capture_names.is_none() => code_point,
            'c' if self.exact && !self.unicode => {
                self.i -= 1;
                u32::from(b'\\')
            }
            'c' | '1'..='9' | 'k' | 'p' | 'P' | '0' => {
                return Err(format!("regular expression escape \\{ch}"));
            }
            _ => code_point,
        })
    }

    fn legacy_decimal_escape(&mut self, first: u32) -> u32 {
        let mut rest = &self.c[self.i..];
        let value = read_legacy_octal(first, &mut rest);
        self.i = self.c.len() - rest.len();
        value
    }

    fn decimal_escape(&mut self, first: u32) -> Result<Node, String> {
        let after_first = self.i;
        let mut slot = (first - u32::from(b'0')) as usize;
        while let Some(digit) = self.peek().and_then(|ch| ch.to_digit(10)) {
            self.i += 1;
            slot = slot.saturating_mul(10).saturating_add(digit as usize);
        }
        if slot <= self.capture_count {
            return Ok(Node::NumberedReference(slot, self.ignore_case()));
        }
        if self.unicode {
            return Err("regular expression backreference exceeds the capture count".into());
        }
        self.i = after_first;
        Ok(Node::Char(
            self.legacy_decimal_escape(first),
            self.ignore_case(),
        ))
    }

    fn class_escape(&mut self, ch: char) -> Result<Option<Item>, String> {
        if self.unicode && matches!(ch, 'p' | 'P') {
            let name = self.property_name()?;
            let property = crate::syntax::runtime_unicode_property(&name)
                .ok_or("unsupported regular expression Unicode property")?;
            Ok(Some(Item::UnicodeProperty(property, ch == 'p')))
        } else {
            Ok(builtin_class_escape(ch))
        }
    }

    fn property_name(&mut self) -> Result<String, String> {
        if self.peek() != Some('{') {
            return Err("regular expression Unicode property opener".into());
        }
        self.i += 1;
        let start = self.i;
        while self
            .peek()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '='))
        {
            self.i += 1;
        }
        if self.peek() != Some('}') {
            return Err("regular expression Unicode property closer".into());
        }
        let name: String = self.c[start..self.i]
            .iter()
            .copied()
            .map(syntax_character)
            .collect();
        self.i += 1;
        Ok(name)
    }

    fn read_group_name(&mut self) -> Result<String, String> {
        if self.take() != Some(u32::from(b'<')) {
            return Err("expected regular expression group name".into());
        }
        let start = self.i;
        while self.peek().is_some_and(|ch| ch != '>') {
            self.i += 1;
        }
        if self.take() != Some(u32::from(b'>')) {
            return Err("unterminated regular expression group name".into());
        }
        regexp_group_name(&self.c[start..self.i - 1]).map_err(Into::into)
    }

    fn atom(&mut self) -> Result<Node, String> {
        let code_point = self.take().ok_or("end of pattern")?;
        Ok(match syntax_character(code_point) {
            '.' => Node::Any(self.modifiers & REGEXP_S != 0),
            '^' => Node::Start(self.modifiers & REGEXP_M != 0),
            '$' => Node::End(self.modifiers & REGEXP_M != 0),
            '(' => {
                let first_capture = self.groups + 1;
                let mut assertion = None;
                let modifiers = self.modifiers;
                let index = if self.peek() == Some('?') {
                    match self.peek_at(1) {
                        Some(':') => {
                            self.i += 2;
                            None
                        }
                        Some(wanted @ ('=' | '!')) if self.exact => {
                            self.i += 2;
                            assertion = Some((wanted == '=', false));
                            None
                        }
                        Some('<') if self.exact && matches!(self.peek_at(2), Some('=' | '!')) => {
                            let positive = self.peek_at(2) == Some('=');
                            self.i += 3;
                            assertion = Some((positive, true));
                            None
                        }
                        Some('<')
                            if self.capture_names.is_some()
                                && !matches!(self.peek_at(2), Some('=' | '!')) =>
                        {
                            self.i += 1;
                            let label = self.read_group_name()?;
                            self.groups += 1;
                            self.capture_names
                                .as_mut()
                                .expect("analyzed capture names")
                                .declare(label, self.groups);
                            Some(self.groups)
                        }
                        Some('i' | 'm' | 's' | '-') if self.exact => {
                            self.i += 1;
                            let mut source = self.c[self.i..].iter().copied().map(syntax_character);
                            self.modifiers = read_regexp_modifiers(&mut source)?.apply(modifiers);
                            self.i = self.c.len() - source.len();
                            None
                        }
                        _ => return Err("unsupported regular expression group".into()),
                    }
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                if self.depth == self.max_depth {
                    return Err("regular expression nesting limit".into());
                }
                self.depth += 1;
                let inner = self.alt();
                self.modifiers = modifiers;
                self.depth -= 1;
                let inner = inner?;
                if self.peek() != Some(')') {
                    return Err("unterminated group".into());
                }
                self.i += 1;
                if let Some((positive, backward)) = assertion {
                    Node::Assertion(Box::new(Assertion {
                        expression: inner,
                        positive,
                        backward,
                        captures: first_capture..self.groups + 1,
                    }))
                } else {
                    Node::Group(Box::new(inner), index)
                }
            }
            '[' if self.unicode_sets.is_some() => {
                let (class, end) = self.unicode_sets.unwrap().read_class(self.i)?;
                self.i = end;
                Node::UnicodeSet(MatcherSet::lower(class)?, self.ignore_case())
            }
            '[' if self.exact && !self.unicode => {
                let mut items = Vec::new();
                let (consumed, negated) = read_legacy_class(&self.c[self.i..], |item| {
                    items.push(match item {
                        LegacyClassItem::Range(start, end) => Item::Range(start, end),
                        LegacyClassItem::Escape(escape) => {
                            builtin_class_escape(escape).expect("legacy class escape")
                        }
                    });
                })?;
                self.i += consumed;
                Node::Class(items, negated, self.ignore_case())
            }
            '[' => {
                let negated = self.peek() == Some('^');
                if negated {
                    self.i += 1
                }
                let mut items = Vec::new();
                loop {
                    let unit = self.take().ok_or("unterminated character class")?;
                    if unit == u32::from(b']') {
                        break;
                    }
                    let lo = if unit == u32::from(b'\\') {
                        let escape = self.take().ok_or("bad escape")?;
                        let e = syntax_character(escape);
                        if let Some(item) = self.class_escape(e)? {
                            items.push(item);
                            continue;
                        }
                        if e == 'b' {
                            0x08
                        } else if e == '-' {
                            u32::from(b'-')
                        } else {
                            self.escape_char(escape)?
                        }
                    } else {
                        unit
                    };
                    if self.peek() == Some('-')
                        && self.peek_at(1).is_some_and(|character| character != ']')
                    {
                        self.i += 1;
                        let mut hi = self.take().ok_or("bad range")?;
                        if hi == u32::from(b'\\') {
                            let escape = self.take().ok_or("bad escape")?;
                            let e = syntax_character(escape);
                            if self.class_escape(e)?.is_some() {
                                return Err("class escape in a range".into());
                            }
                            hi = if e == 'b' {
                                0x08
                            } else {
                                self.escape_char(escape)?
                            };
                        }
                        if hi < lo {
                            return Err("range out of order in character class".into());
                        }
                        items.push(Item::Range(lo, hi));
                    } else {
                        items.push(Item::Range(lo, lo));
                    }
                }
                Node::Class(items, negated, self.ignore_case())
            }
            '\\' => {
                let escape = self.take().ok_or("\\ at end of pattern")?;
                match syntax_character(escape) {
                    'b' => Node::WordBoundary(true, self.ignore_case()),
                    'B' => Node::WordBoundary(false, self.ignore_case()),
                    '1'..='9' if self.exact => self.decimal_escape(escape)?,
                    'k' if self.capture_names.is_some() => {
                        let label = self.read_group_name()?;
                        let index = self
                            .capture_names
                            .as_mut()
                            .expect("analyzed capture names")
                            .intern(label);
                        Node::NamedReference(index, self.ignore_case())
                    }
                    e @ ('p' | 'P') if self.unicode_sets.is_some() => Node::UnicodeSet(
                        MatcherSet::property(&self.property_name()?, e == 'p')?,
                        self.ignore_case(),
                    ),
                    e => match self.class_escape(e)? {
                        Some(item) => Node::Class(vec![item], false, self.ignore_case()),
                        None => Node::Char(self.escape_char(escape)?, self.ignore_case()),
                    },
                }
            }
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            '{' if quantifier_digits(&self.c[self.i..]).is_some() => {
                return Err("nothing to repeat".into());
            }
            _ => Node::Char(code_point, self.ignore_case()),
        })
    }
}

/// Extract `{n}`, `{n,}`, or `{n,m}` bounds. An incomplete quantifier may
/// be literal text in the legacy grammar.
fn quantifier_digits(points: &[u32]) -> Option<(&[u32], Option<&[u32]>, usize)> {
    let (min, rest) = decimal_prefix(points);
    if min.is_empty() {
        return None;
    }
    let min = trim_decimal_zeroes(min);
    let (max, close) = if let [0x2c, rest @ ..] = rest {
        let (max, close) = decimal_prefix(rest);
        ((!max.is_empty()).then_some(trim_decimal_zeroes(max)), close)
    } else {
        (Some(min), rest)
    };
    let [0x7d, tail @ ..] = close else {
        return None;
    };
    Some((min, max, points.len() - tail.len()))
}

fn decimal_prefix(points: &[u32]) -> (&[u32], &[u32]) {
    let end = points
        .iter()
        .position(|digit| !(0x30..=0x39).contains(digit))
        .unwrap_or(points.len());
    points.split_at(end)
}

fn trim_decimal_zeroes(points: &[u32]) -> &[u32] {
    let start = points
        .iter()
        .position(|&digit| digit != 0x30)
        .unwrap_or(points.len());
    &points[start..]
}

fn repeat_count(digits: &[u32]) -> usize {
    digits.iter().fold(0usize, |count, digit| {
        count
            .saturating_mul(10)
            .saturating_add((digit - 0x30) as usize)
    })
}

fn matcher_pattern<'a>(source: &'a [u16], unicode: bool) -> Result<Cow<'a, [u16]>, &'static str> {
    if source.len() <= PATTERN_LENGTH_LIMIT {
        return Ok(Cow::Borrowed(source));
    }
    if !unicode {
        return Err("regular expression pattern length limit");
    }

    // Keep the compiler's bounds on meaningful pattern units. Only complete
    // braced Unicode escapes can discard arbitrary leading zero padding.
    let mut normalized = Vec::with_capacity(PATTERN_LENGTH_LIMIT);
    let mut remaining = source;
    while let [first, ..] = remaining {
        if *first == 0x5c {
            if let Some((digits_and_close, rest)) = trim_braced_unicode_zeroes(remaining) {
                normalized.extend_from_slice(&remaining[..3]);
                normalized.extend_from_slice(digits_and_close);
                remaining = rest;
            } else {
                let width = remaining.len().min(2);
                normalized.extend_from_slice(&remaining[..width]);
                remaining = &remaining[width..];
            }
        } else {
            normalized.push(*first);
            remaining = &remaining[1..];
        }
        if normalized.len() > PATTERN_LENGTH_LIMIT {
            return Err("regular expression pattern length limit");
        }
    }
    Ok(Cow::Owned(normalized))
}

fn trim_braced_unicode_zeroes(escape: &[u16]) -> Option<(&[u16], &[u16])> {
    let digits = escape.strip_prefix(&[0x5c, 0x75, 0x7b, 0x30])?;
    let first_significant = digits.iter().take_while(|&&unit| unit == 0x30).count();
    let significant = &digits[first_significant..];
    let end = significant.iter().take(7).position(|&unit| unit == 0x7d)?;
    if !significant[..end]
        .iter()
        .all(|digit| matches!(digit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66))
    {
        return None;
    }
    // Preserve one digit for an all-zero escape, including the consumed
    // leading zero if that was the only digit.
    let start = 4 + first_significant - usize::from(end == 0);
    let stop = 4 + first_significant + end + 1;
    Some((&escape[start..stop], &escape[stop..]))
}

impl Regex {
    pub fn new(source: &str, flags: &str) -> Result<Regex, String> {
        let points: Vec<_> = source.chars().map(u32::from).collect();
        Self::compile(points, source.into(), None, flags)
    }

    /// Compile the supported matcher subset without replacing isolated
    /// UTF-16 surrogates.
    pub fn new_utf16(source: &[u16], flags: &str) -> Result<Regex, String> {
        let unicode = flags.contains(['u', 'v']);
        let pattern = matcher_pattern(source, unicode)?;
        let points = if unicode {
            char::decode_utf16(pattern.iter().copied())
                .map(decoded_point)
                .collect()
        } else {
            pattern.iter().copied().map(u32::from).collect()
        };
        Self::compile(
            points,
            String::from_utf16_lossy(source),
            Some(ExactPattern {
                original: source,
                matcher: &pattern,
            }),
            flags,
        )
    }

    fn compile(
        points: Vec<u32>,
        source: String,
        exact_pattern: Option<ExactPattern<'_>>,
        flags: &str,
    ) -> Result<Regex, String> {
        let exact = exact_pattern.is_some();
        for f in flags.chars() {
            if !(matches!(f, 'g' | 'i' | 'm' | 's') || exact && matches!(f, 'd' | 'u' | 'v' | 'y'))
            {
                return Err(format!("regular expression flag {f}"));
            }
            if flags.matches(f).count() > 1 {
                return Err("duplicate regular expression flag".into());
            }
        }
        let unicode_sets = flags.contains('v');
        if unicode_sets && flags.contains('u') {
            return Err("conflicting Unicode regular expression flags".into());
        }
        let unicode = unicode_sets || flags.contains('u');
        let set_source = unicode_sets.then(|| UnicodeSetSource::new(&points));
        let analysis = if let Some(source) = &set_source {
            source.analyze(flags)?
        } else if let Some(pattern) = &exact_pattern
            && pattern
                .matcher
                .windows(2)
                .any(|pair| matches!(pair, [0x3f, 0x3c] | [0x5c, 0x6b | 0x30..=0x39]))
        {
            analyze_regexp_pattern_utf16(pattern.matcher, flags)?
        } else {
            PatternAnalysis::default()
        };
        let wrapper_chain = if exact && !unicode_sets {
            OuterGroupChain::find(&points)
        } else {
            None
        };
        let mut parser = Parser {
            c: &points,
            unicode_sets: set_source.as_ref(),
            capture_names: analysis.has_named_captures.then(Box::default),
            exact,
            capture_count: analysis.captures,
            i: wrapper_chain.as_ref().map_or(0, |chain| chain.body_start),
            groups: wrapper_chain.as_ref().map_or(0, |chain| chain.captures),
            depth: 0,
            max_depth: if exact {
                PATTERN_NESTING_LIMIT
            } else {
                usize::MAX
            },
            unicode,
            modifiers: u8::from(flags.contains('i')) * REGEXP_I
                | u8::from(flags.contains('m')) * REGEXP_M
                | u8::from(flags.contains('s')) * REGEXP_S,
        };
        let mut node = parser.alt()?;
        if let Some(chain) = wrapper_chain {
            parser.i += chain.wrappers;
            if chain.captures > 0 {
                node = Node::OuterCaptureChain(Box::new(node), chain.captures);
            }
        }
        if parser.i != points.len() {
            return Err("unmatched ) in regular expression".into());
        }
        let mut sorted: Vec<char> = flags.chars().collect();
        sorted.sort_by_key(|f| "dgimsuvy".find(*f));
        Ok(Regex {
            node,
            named_captures: parser
                .capture_names
                .map(|builder| Box::new(builder.captures)),
            groups: parser.groups,
            global: flags.contains('g'),
            unicode,
            unicode_sets,
            sticky: flags.contains('y'),
            source_utf16: exact_pattern.map(|pattern| pattern.original.into()),
            source,
            flags: sorted.into_iter().collect(),
        })
    }

    /// The original pattern code units when compiled through the UTF-16 API.
    pub fn original_utf16(&self) -> Option<&[u16]> {
        self.source_utf16.as_deref()
    }

    /// Each distinct named capture in the order of its first declaration.
    /// Duplicate names in disjoint alternatives may refer to multiple slots.
    pub fn named_captures(&self) -> impl Iterator<Item = (&str, &[usize])> {
        self.named_captures.iter().flat_map(|groups| {
            groups.source_order.iter().map(|&index| {
                let entry = &groups.entries[index];
                (entry.label.as_str(), entry.slots.as_slice())
            })
        })
    }

    /// The first match at or after `start`: capture spans by group.
    pub fn exec_at(&self, s: &[char], start: usize) -> Option<Caps> {
        self.exec_units(s, start, None)
    }

    /// Execute against UTF-16 and report capture spans in code units. A
    /// bounded matcher distinguishes resource exhaustion from failure.
    pub fn exec_at_utf16(&self, text: &[u16], start: usize) -> Result<Option<Caps>, &'static str> {
        if start > text.len() {
            return Ok(None);
        }
        if let Some(matched) = self.match_entire_simple_repetition(text, start) {
            return Ok(matched.then(|| vec![Some((0, text.len()))]));
        }
        if let Node::Concat(nodes) = &self.node
            && let [atom] = nodes.as_slice()
            && let Some(predicate) = SingleInputAtom::from_node(atom)
        {
            return Ok(self.match_single_input(text, start, predicate));
        }
        if let Some(dot_all) = self.sole_dot_capture() {
            return Ok(self.match_dot_capture(text, start, dot_all));
        }
        if !self.sticky
            && let Some((delimiter, minimum)) = self.class_repeat_delimiter()
            && text[start..]
                .iter()
                .filter(|&&unit| unit == delimiter)
                .take(minimum)
                .count()
                < minimum
        {
            return Ok(None);
        }
        let budget = MatchBudget::new();
        let result = if self.unicode {
            let mut points = Vec::new();
            let mut offsets = Vec::new();
            let mut offset = 0;
            for decoded in char::decode_utf16(text.iter().copied()) {
                offsets.push(offset);
                let point = decoded_point(decoded);
                offset += usize::from(point > 0xffff) + 1;
                points.push(point);
            }
            offsets.push(text.len());
            let at = offsets.partition_point(|&offset| offset <= start) - 1;
            self.exec_units(&points, at, Some(&budget))
                .map(|mut captures| {
                    for (start, end) in captures.iter_mut().flatten() {
                        *start = offsets[*start];
                        *end = offsets[*end];
                    }
                    captures
                })
        } else {
            self.exec_units(text, start, Some(&budget))
        };
        if budget.exhausted.get() {
            Err("regular expression execution limit")
        } else {
            Ok(result)
        }
    }

    // A leading repeated class can otherwise rescan the same run at every
    // possible start. Mandatory ASCII literals need distinct input positions.
    fn class_repeat_delimiter(&self) -> Option<(u16, usize)> {
        fn literal_count(node: &Node) -> Option<(u32, usize)> {
            let (atom, count) = match node {
                Node::Repeat(repetition) if repetition.min > 0 => {
                    (&repetition.atom, repetition.min)
                }
                _ => (node, 1),
            };
            match atom {
                Node::Char(point, false) => Some((*point, count)),
                _ => None,
            }
        }

        let Node::Concat(nodes) = &self.node else {
            return None;
        };
        let [Node::Repeat(prefix), next, rest @ ..] = nodes.as_slice() else {
            return None;
        };
        if !matches!(prefix.atom, Node::Class(..) | Node::UnicodeSet(..)) {
            return None;
        }
        let (delimiter, minimum) = literal_count(next)?;
        if delimiter >= 0x80 {
            return None;
        }
        let minimum = rest
            .iter()
            .filter_map(literal_count)
            .filter_map(|(point, count)| (point == delimiter).then_some(count))
            .fold(minimum, usize::saturating_add);
        Some((delimiter as u16, minimum))
    }

    // When this is a sole greedy dot capture, return its effective dotAll.
    fn sole_dot_capture(&self) -> Option<bool> {
        let Node::Concat(nodes) = &self.node else {
            return None;
        };
        let [Node::Group(inner, Some(1))] = nodes.as_slice() else {
            return None;
        };
        let Node::Concat(atoms) = inner.as_ref() else {
            return None;
        };
        let [Node::Repeat(repetition)] = atoms.as_slice() else {
            return None;
        };
        if let Node::Any(dot_all) = repetition.atom
            && repetition.min == 1
            && repetition.max.is_none()
            && repetition.greedy
        {
            return Some(dot_all);
        }
        None
    }

    // A sole greedy dot capture has no suffix to backtrack into. Dot's
    // excluded line terminators all occupy one UTF-16 code unit.
    fn match_dot_capture(&self, text: &[u16], start: usize, dot_all: bool) -> Option<Caps> {
        let mut start = self.align_utf16_start(text, start);
        let end = if dot_all {
            text.len()
        } else {
            if self.sticky {
                if is_line_terminator(u32::from(*text.get(start)?)) {
                    return None;
                }
            } else {
                start += text[start..]
                    .iter()
                    .position(|&unit| !is_line_terminator(unit.into()))?;
            }
            start
                + text[start..]
                    .iter()
                    .position(|&unit| is_line_terminator(unit.into()))
                    .unwrap_or(text.len() - start)
        };
        (start < end).then(|| vec![Some((start, end)), Some((start, end))])
    }

    fn align_utf16_start(&self, text: &[u16], mut start: usize) -> usize {
        if self.unicode
            && start > 0
            && text
                .get(start)
                .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit))
            && (0xd800..=0xdbff).contains(&text[start - 1])
        {
            start -= 1;
        }
        start
    }

    // A sole predicate can scan input in order without captures or backtracking.
    fn match_single_input(
        &self,
        text: &[u16],
        start: usize,
        predicate: SingleInputAtom<'_>,
    ) -> Option<Caps> {
        let start = self.align_utf16_start(text, start);
        let limit = if self.sticky { 1 } else { usize::MAX };
        let mut offset = start;
        let mut step = |point| {
            let end = offset + 1 + usize::from(point > 0xffff);
            let span = (offset, end);
            offset = end;
            predicate.accepts(self, point).then_some(span)
        };
        let matched = if self.unicode {
            char::decode_utf16(text[start..].iter().copied())
                .take(limit)
                .map(decoded_point)
                .find_map(step)
        } else {
            text[start..]
                .iter()
                .copied()
                .take(limit)
                .map(u32::from)
                .find_map(&mut step)
        };
        matched.map(|span| vec![Some(span)])
    }

    // These anchors force exactly one match location and one successful
    // endpoint. A single fixed-width predicate needs one pass and no
    // backtracking or code-point offset table.
    fn match_entire_simple_repetition(&self, text: &[u16], start: usize) -> Option<bool> {
        let Node::Concat(nodes) = &self.node else {
            return None;
        };
        let [
            Node::Start(false),
            Node::Repeat(repetition),
            Node::End(false),
        ] = nodes.as_slice()
        else {
            return None;
        };
        let predicate = SingleInputAtom::from_node(&repetition.atom)?;
        if self.align_utf16_start(text, start) != 0 {
            return Some(false);
        }
        let min = repetition.min;
        let max = repetition.max.unwrap_or(usize::MAX);
        let mut count = 0;
        let mut accepts = |point| {
            count += 1;
            count <= max && predicate.accepts(self, point)
        };
        let accepted = if self.unicode {
            char::decode_utf16(text.iter().copied())
                .map(decoded_point)
                .all(accepts)
        } else {
            text.iter().copied().map(u32::from).all(&mut accepts)
        };
        Some(accepted && count >= min)
    }

    fn exec_units<C: Copy + Into<u32>>(
        &self,
        s: &[C],
        start: usize,
        budget: Option<&MatchBudget>,
    ) -> Option<Caps> {
        let last = if self.sticky { start } else { s.len() };
        if !self.sticky
            && let Node::Concat(nodes) = &self.node
            && let [
                Node::Assertion(assertion),
                Node::Char(point, ignore_case),
                ..,
            ] = nodes.as_slice()
            && assertion.backward
        {
            // Lookbehind consumes no input. The following literal must match
            // here before any captures from the assertion can be observed.
            let positions =
                (start..last).filter(|&at| self.same(s[at].into(), *point, *ignore_case));
            return self.exec_positions(s, positions, budget);
        }
        self.exec_positions(s, start..=last, budget)
    }

    fn exec_positions<C: Copy + Into<u32>>(
        &self,
        s: &[C],
        positions: impl Iterator<Item = usize>,
        budget: Option<&MatchBudget>,
    ) -> Option<Caps> {
        for at in positions {
            let mut caps: Caps = vec![None; self.groups + 1];
            let mut end = None;
            let matched = self.m::<_, false>(&self.node, s, at, &mut caps, budget, &mut |j, _| {
                end = Some(j);
                true
            });
            if budget.is_some_and(|budget| budget.exhausted.get()) {
                return None;
            }
            if matched {
                caps[0] = Some((at, end?));
                return Some(caps);
            }
        }
        None
    }

    fn same(&self, a: u32, b: u32, ignore_case: bool) -> bool {
        if a == b {
            return true;
        }
        if !ignore_case {
            return false;
        }
        if self.unicode {
            return case_folding::fold(a) == case_folding::fold(b);
        }
        if self.source_utf16.is_some() {
            return canonical_legacy(a) == canonical_legacy(b);
        }
        char::from_u32(a)
            .zip(char::from_u32(b))
            .is_some_and(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
    }

    fn is_word(&self, c: u32, ignore_case: bool) -> bool {
        is_word(c) || self.unicode && ignore_case && is_word(case_folding::fold(c))
    }

    fn in_class(&self, items: &[Item], c: u32, ignore_case: bool) -> bool {
        items.iter().any(|item| match item {
            Item::Range(lo, hi) if self.source_utf16.is_some() && lo == hi => {
                self.same(c, *lo, ignore_case)
            }
            Item::Range(lo, hi) if self.unicode && ignore_case => {
                case_folding::any_equivalent(c, |point| (*lo..=*hi).contains(&point))
            }
            Item::Range(lo, hi) if ignore_case && self.source_utf16.is_some() => {
                legacy_range_contains(c, *lo, *hi)
            }
            Item::Range(lo, hi) => {
                (*lo..=*hi).contains(&c)
                    || ignore_case
                        && char::from_u32(c).is_some_and(|c| {
                            c.to_lowercase()
                                .chain(c.to_uppercase())
                                .map(u32::from)
                                .any(|candidate| (*lo..=*hi).contains(&candidate))
                        })
            }
            Item::UnicodeProperty(property, want) if ignore_case => {
                if self.unicode_sets {
                    // In v mode the complemented alphabet already contains folded points.
                    case_folding::any_equivalent(c, |point| property.contains(point)) == *want
                } else {
                    case_folding::any_equivalent(c, |point| property.contains(point) == *want)
                }
            }
            Item::UnicodeProperty(property, want) => property.contains(c) == *want,
            Item::Digit(want) => (0x30..=0x39).contains(&c) == *want,
            Item::Word(want) => self.is_word(c, ignore_case) == *want,
            Item::Space(want) => {
                let space = if self.source_utf16.is_some() {
                    is_space(c)
                } else {
                    let scalar = syntax_character(c);
                    scalar.is_whitespace() || scalar == '\u{feff}'
                };
                space == *want
            }
        })
    }

    fn m<C: Copy + Into<u32>, const BACKWARD: bool>(
        &self,
        n: &Node,
        s: &[C],
        i: usize,
        caps: &mut Caps,
        budget: Option<&MatchBudget>,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let _frame = match budget {
            Some(budget) => match budget.enter() {
                Some(frame) => Some(frame),
                None => return false,
            },
            None => None,
        };
        match n {
            Node::Char(c, ignore_case) => {
                input_span::<_, BACKWARD>(s, i, 1).is_some_and(|(input, next)| {
                    self.same(input[0].into(), *c, *ignore_case) && k(next, caps)
                })
            }
            Node::Any(dot_all) => {
                input_span::<_, BACKWARD>(s, i, 1).is_some_and(|(input, next)| {
                    (*dot_all || !is_line_terminator(input[0].into())) && k(next, caps)
                })
            }
            Node::Class(items, negated, ignore_case) => input_span::<_, BACKWARD>(s, i, 1)
                .is_some_and(|(input, next)| {
                    self.in_class(items, input[0].into(), *ignore_case) != *negated && k(next, caps)
                }),
            Node::UnicodeSet(set, ignore_case) => set.widths().iter().any(|&width| {
                input_span::<_, BACKWARD>(s, i, width).is_some_and(|(candidate, next)| {
                    set.contains(self, candidate, *ignore_case, budget) && k(next, caps)
                })
            }),
            Node::Start(multiline) => {
                (i == 0 || *multiline && is_line_terminator(s[i - 1].into())) && k(i, caps)
            }
            Node::End(multiline) => {
                (i == s.len() || *multiline && is_line_terminator(s[i].into())) && k(i, caps)
            }
            Node::WordBoundary(want, ignore_case) => {
                let before = i > 0 && self.is_word(s[i - 1].into(), *ignore_case);
                let after = i < s.len() && self.is_word(s[i].into(), *ignore_case);
                ((before != after) == *want) && k(i, caps)
            }
            Node::Group(inner, None) => self.m::<_, BACKWARD>(inner, s, i, caps, budget, k),
            Node::Group(inner, Some(g)) => {
                let g = *g;
                self.m::<_, BACKWARD>(inner, s, i, caps, budget, &mut |j, caps: &mut Caps| {
                    let saved = caps[g];
                    caps[g] = Some(if BACKWARD { (j, i) } else { (i, j) });
                    if k(j, caps) {
                        return true;
                    }
                    caps[g] = saved;
                    false
                })
            }
            Node::OuterCaptureChain(inner, captures) => {
                if budget.is_some_and(|budget| !budget.spend(*captures)) {
                    return false;
                }
                self.m::<_, BACKWARD>(inner, s, i, caps, budget, &mut |end, caps| {
                    let span = if BACKWARD { (end, i) } else { (i, end) };
                    caps[1..=*captures].fill(Some(span));
                    if k(end, caps) {
                        return true;
                    }
                    caps[1..=*captures].fill(None);
                    false
                })
            }
            Node::Assertion(assertion) => {
                let captures = assertion.captures.clone();
                if budget.is_some_and(|budget| !budget.spend(captures.len())) {
                    return false;
                }
                let saved = caps[captures.clone()].to_vec();
                // Commit the assertion's first successful capture state.
                // Its alternatives are not revisited by the outer continuation.
                let matched = if assertion.backward {
                    self.m::<_, true>(&assertion.expression, s, i, caps, budget, &mut |_, _| true)
                } else {
                    self.m::<_, false>(&assertion.expression, s, i, caps, budget, &mut |_, _| true)
                };
                if assertion.positive && matched && k(i, caps) {
                    return true;
                }
                caps[captures].copy_from_slice(&saved);
                !assertion.positive
                    && !matched
                    && budget.is_none_or(|budget| !budget.exhausted.get())
                    && k(i, caps)
            }
            Node::NamedReference(index, ignore_case) => {
                let entry = &self.named_captures.as_ref().expect("named match").entries[*index];
                let span = entry.slots.iter().find_map(|&slot| caps[slot]);
                self.match_reference::<_, BACKWARD>(s, i, span, *ignore_case, budget, caps, k)
            }
            Node::NumberedReference(slot, ignore_case) => self.match_reference::<_, BACKWARD>(
                s,
                i,
                caps[*slot],
                *ignore_case,
                budget,
                caps,
                k,
            ),
            Node::Concat(items) => self.seq::<_, BACKWARD>(items, s, i, caps, budget, k),
            Node::Alt(alts) => {
                for alt in alts {
                    if self.m::<_, BACKWARD>(alt, s, i, caps, budget, k) {
                        return true;
                    }
                }
                false
            }
            Node::Repeat(repetition)
                if !BACKWARD
                    && budget.is_some()
                    && match &repetition.atom {
                        Node::Char(..) | Node::Any(_) | Node::Class(..) => true,
                        Node::UnicodeSet(set, _) => set.widths() == [1],
                        _ => false,
                    } =>
            {
                self.repeat_single(repetition, s, i, caps, budget, k)
            }
            Node::Repeat(repetition) => {
                if let Node::UnicodeSet(set, ignore_case) = &repetition.atom
                    && let Some(budget) = budget
                {
                    self.repeat_set::<_, BACKWARD>(
                        set,
                        *ignore_case,
                        repetition,
                        s,
                        i,
                        caps,
                        budget,
                        k,
                    )
                } else {
                    self.rep::<_, BACKWARD>(repetition, 0, s, i, caps, budget, k)
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn match_reference<C: Copy + Into<u32>, const BACKWARD: bool>(
        &self,
        s: &[C],
        i: usize,
        span: Option<(usize, usize)>,
        ignore_case: bool,
        budget: Option<&MatchBudget>,
        caps: &mut Caps,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let Some((start, end)) = span else {
            return k(i, caps);
        };
        let length = end - start;
        input_span::<_, BACKWARD>(s, i, length).is_some_and(|(candidate, next)| {
            budget.is_none_or(|budget| budget.spend(length))
                && s[start..end]
                    .iter()
                    .copied()
                    .zip(candidate.iter().copied())
                    .all(|(a, b)| self.same(a.into(), b.into(), ignore_case))
                && k(next, caps)
        })
    }

    fn seq<C: Copy + Into<u32>, const BACKWARD: bool>(
        &self,
        items: &[Node],
        s: &[C],
        i: usize,
        caps: &mut Caps,
        budget: Option<&MatchBudget>,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let next = if BACKWARD {
            items.split_last()
        } else {
            items.split_first()
        };
        match next {
            None => k(i, caps),
            Some((term, rest)) => {
                self.m::<_, BACKWARD>(term, s, i, caps, budget, &mut |j, caps| {
                    self.seq::<_, BACKWARD>(rest, s, j, caps, budget, k)
                })
            }
        }
    }

    // A literal, dot, or character class consumes exactly one matcher unit
    // and changes no captures. Retrying different endpoints needs no stack
    // frame for each matched unit.
    fn repeat_single<C: Copy + Into<u32>>(
        &self,
        repetition: &Repetition,
        s: &[C],
        i: usize,
        caps: &mut Caps,
        budget: Option<&MatchBudget>,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let min = i.saturating_add(repetition.min);
        let max = repetition
            .max
            .map_or(s.len(), |max| i.saturating_add(max).min(s.len()));
        if min > max {
            return false;
        }
        let mut end = i;
        loop {
            if !repetition.greedy && end >= min && k(end, caps) {
                return true;
            }
            if end == max
                || !self.m::<_, false>(&repetition.atom, s, end, caps, budget, &mut |_, _| true)
            {
                break;
            }
            end += 1;
        }
        repetition.greedy && (min..=end).rev().any(|end| k(end, caps))
    }

    // Classes with string members may consume different numbers of code
    // points. A frame tracks the next alternative width without recursively
    // calling the matcher for each repetition.
    #[allow(clippy::too_many_arguments)]
    fn repeat_set<C: Copy + Into<u32>, const BACKWARD: bool>(
        &self,
        set: &MatcherSet,
        ignore_case: bool,
        repetition: &Repetition,
        s: &[C],
        start: usize,
        caps: &mut Caps,
        budget: &MatchBudget,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        struct Iteration {
            position: usize,
            next_width: usize,
            tried_lazy: bool,
        }

        let min = repetition.min;
        let max = repetition.max.unwrap_or(usize::MAX);
        let widths = set.widths();
        let mut stack = vec![Iteration {
            position: start,
            next_width: 0,
            tried_lazy: false,
        }];
        while !stack.is_empty() && !budget.exhausted.get() {
            let count = stack.len() - 1;
            let frame = stack.last_mut().unwrap();
            if !repetition.greedy && count >= min && !frame.tried_lazy {
                frame.tried_lazy = true;
                if k(frame.position, caps) {
                    return true;
                }
            }
            if count < max
                && let Some(&width) = widths.get(frame.next_width)
            {
                frame.next_width += 1;
                if !budget.spend(1) {
                    return false;
                }
                // A zero-width iteration may only satisfy the minimum.
                if width == 0 && count >= min {
                    continue;
                }
                if let Some((candidate, position)) =
                    input_span::<_, BACKWARD>(s, frame.position, width)
                    && set.contains(self, candidate, ignore_case, Some(budget))
                {
                    stack.push(Iteration {
                        position,
                        next_width: 0,
                        tried_lazy: false,
                    });
                }
                continue;
            }
            if repetition.greedy && count >= min && k(frame.position, caps) {
                return true;
            }
            stack.pop();
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn rep<C: Copy + Into<u32>, const BACKWARD: bool>(
        &self,
        repetition: &Repetition,
        count: usize,
        s: &[C],
        i: usize,
        caps: &mut Caps,
        budget: Option<&MatchBudget>,
        k: &mut dyn FnMut(usize, &mut Caps) -> bool,
    ) -> bool {
        let can_more = repetition.max.is_none_or(|max| count < max);
        let min = repetition.min;
        if count >= min && !repetition.greedy && k(i, caps) {
            return true;
        }
        // An iteration that matches empty after `min` ends the loop
        // (ECMA-262 §22.2.2.3.1 RepeatMatcher step 2.b).
        if can_more {
            let range = repetition.captures.clone();
            let saved = if range.is_empty() {
                None
            } else {
                let saved = caps[range.clone()].to_vec();
                caps[range.clone()].fill(None);
                Some(saved)
            };
            if self.m::<_, BACKWARD>(
                &repetition.atom,
                s,
                i,
                caps,
                budget,
                &mut |j, caps: &mut Caps| {
                    (j != i || count < min)
                        && self.rep::<_, BACKWARD>(repetition, count + 1, s, j, caps, budget, k)
                },
            ) {
                return true;
            }
            if let Some(saved) = saved {
                caps[range].copy_from_slice(&saved);
            }
        }
        count >= min && repetition.greedy && k(i, caps)
    }
}
