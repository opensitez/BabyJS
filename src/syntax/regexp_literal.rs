mod class_set;
mod legacy_class;
mod property;

pub(crate) use class_set::{SetClass, SetOperand, SetOperation, UnicodeSetSource};
pub(crate) use legacy_class::{LegacyClassItem, read_legacy_class, read_legacy_octal};
pub(crate) use property::{RuntimeUnicodeProperty, runtime_unicode_property};

use std::collections::HashSet;

use super::{SourceSurrogates, is_identifier_continue, is_identifier_start};

#[derive(Default)]
pub(crate) struct PatternAnalysis {
    pub(crate) captures: usize,
    pub(crate) has_named_captures: bool,
}

// Validate pattern grammar independently of the literal scanner and matcher.
pub(super) fn validate(
    pattern: &[char],
    flags: &[char],
    source_surrogates: SourceSurrogates<'_>,
    source_start: usize,
) -> Result<(), &'static str> {
    analyze(pattern, flags, source_surrogates, source_start).map(|_| ())
}

pub(super) fn analyze(
    pattern: &[char],
    flags: &[char],
    source_surrogates: SourceSurrogates<'_>,
    source_start: usize,
) -> Result<PatternAnalysis, &'static str> {
    let mut seen = 0u8;
    for &flag in flags {
        let bit = "dgimsuvy"
            .find(flag)
            .ok_or("invalid regular expression flag")?;
        let mask = 1u8 << bit;
        if seen & mask != 0 {
            return Err("duplicate regular expression flag");
        }
        seen |= mask;
    }
    let unicode = flags.contains(&'u');
    let sets = flags.contains(&'v');
    if unicode && sets {
        return Err("conflicting Unicode regular expression flags");
    }

    let mut parser = Pattern {
        rest: pattern,
        source_surrogates,
        source_end: source_start + pattern.len(),
        unicode: unicode || sets,
        sets,
        captures: 0,
        max_numbered_reference: 0,
        named_references: Vec::new(),
        class_named_escape: false,
    };
    parser.validate()
}

pub(crate) const REGEXP_I: u8 = 1;
pub(crate) const REGEXP_M: u8 = 2;
pub(crate) const REGEXP_S: u8 = 4;

pub(crate) struct ScopedModifiers {
    add: u8,
    remove: u8,
}

impl ScopedModifiers {
    pub(crate) fn apply(self, current: u8) -> u8 {
        (current | self.add) & !self.remove
    }
}

pub(crate) fn read_regexp_modifiers(
    source: &mut impl Iterator<Item = char>,
) -> Result<ScopedModifiers, &'static str> {
    let mut modifiers = ScopedModifiers { add: 0, remove: 0 };
    let mut removing = false;
    for ch in source {
        let flag = match ch {
            'i' => REGEXP_I,
            'm' => REGEXP_M,
            's' => REGEXP_S,
            '-' if !removing => {
                removing = true;
                continue;
            }
            ':' if modifiers.add | modifiers.remove != 0 => return Ok(modifiers),
            _ => break,
        };
        if (modifiers.add | modifiers.remove) & flag != 0 {
            return Err("duplicate regular expression modifier");
        }
        if removing {
            modifiers.remove |= flag;
        } else {
            modifiers.add |= flag;
        }
    }
    Err("invalid regular expression group or modifier list")
}

#[derive(Clone, Copy)]
enum Group {
    Atom,
    LookAhead,
    LookBehind,
}

#[derive(Clone, Copy)]
enum Previous {
    NoAtom,
    Atom,
    Quantifier,
}

struct GroupFrame {
    kind: Group,
    names: Option<Box<CaptureNames>>,
}

#[derive(Default)]
struct CaptureNames {
    current: HashSet<String>,
    alternatives: HashSet<String>,
}

impl GroupFrame {
    fn new(kind: Group) -> Self {
        Self { kind, names: None }
    }

    fn add_name(&mut self, name: String) -> Result<(), &'static str> {
        let names = self.names.get_or_insert_with(Box::<CaptureNames>::default);
        if !names.current.insert(name) {
            return Err("duplicate regular expression group name in one alternative");
        }
        Ok(())
    }

    fn alternative(&mut self) {
        if let Some(names) = &mut self.names {
            let mut current = std::mem::take(&mut names.current);
            if current.len() > names.alternatives.len() {
                std::mem::swap(&mut current, &mut names.alternatives);
            }
            names.alternatives.extend(current);
        }
    }

    fn finish(mut self) -> Option<HashSet<String>> {
        self.alternative();
        self.names.map(|names| names.alternatives)
    }

    fn append(&mut self, mut child_names: HashSet<String>) -> Result<(), &'static str> {
        if child_names.is_empty() {
            return Ok(());
        }
        let names = self.names.get_or_insert_with(Box::<CaptureNames>::default);
        if child_names.len() > names.current.len() {
            std::mem::swap(&mut child_names, &mut names.current);
        }
        for name in child_names {
            if !names.current.insert(name) {
                return Err("duplicate regular expression group name in one alternative");
            }
        }
        Ok(())
    }
}

struct Pattern<'a> {
    rest: &'a [char],
    source_surrogates: SourceSurrogates<'a>,
    source_end: usize,
    unicode: bool,
    sets: bool,
    captures: usize,
    max_numbered_reference: usize,
    named_references: Vec<&'a [char]>,
    class_named_escape: bool,
}

impl<'a> Pattern<'a> {
    fn validate(&mut self) -> Result<PatternAnalysis, &'static str> {
        let mut groups = Vec::<GroupFrame>::new();
        let mut root = GroupFrame::new(Group::Atom);
        let mut previous = Previous::NoAtom;
        while let Some(ch) = self.next() {
            previous = match ch {
                '(' => {
                    let (kind, name) = self.group()?;
                    if let Some(name) = name {
                        groups.last_mut().unwrap_or(&mut root).add_name(name)?;
                    }
                    groups.push(GroupFrame::new(kind));
                    Previous::NoAtom
                }
                ')' => {
                    let group = groups.pop().ok_or("unmatched regular expression group")?;
                    let kind = group.kind;
                    if let Some(names) = group.finish() {
                        groups.last_mut().unwrap_or(&mut root).append(names)?;
                    }
                    match kind {
                        Group::Atom => Previous::Atom,
                        Group::LookAhead if !self.unicode => Previous::Atom,
                        Group::LookAhead | Group::LookBehind => Previous::NoAtom,
                    }
                }
                '|' => {
                    groups.last_mut().unwrap_or(&mut root).alternative();
                    Previous::NoAtom
                }
                '^' | '$' => Previous::NoAtom,
                '[' => {
                    self.character_class()?;
                    Previous::Atom
                }
                '\\' => self.escape()?,
                '?' if matches!(previous, Previous::Quantifier) => Previous::NoAtom,
                '?' | '*' | '+' => Self::quantifier(previous)?,
                '{' if self.braced_quantifier()? => Self::quantifier(previous)?,
                '{' | '}' | ']' if self.unicode => {
                    return Err("invalid Unicode regular expression punctuation");
                }
                _ => Previous::Atom,
            };
        }
        if !groups.is_empty() {
            return Err("unterminated regular expression group");
        }
        if self.max_numbered_reference > self.captures {
            return Err("regular expression backreference exceeds the capture count");
        }
        let names = root.finish();
        if self.unicode || names.is_some() {
            if self.class_named_escape {
                return Err("named regular expression reference in a character class");
            }
            for reference in &self.named_references {
                let ['<', rest @ ..] = reference else {
                    return Err("expected a regular expression group name");
                };
                let end = rest
                    .iter()
                    .position(|&ch| ch == '>')
                    .ok_or("unterminated regular expression group name")?;
                let name = group_name(&rest[..end])?;
                if !names.as_ref().is_some_and(|names| names.contains(&name)) {
                    return Err("unknown named regular expression backreference");
                }
            }
        }
        Ok(PatternAnalysis {
            captures: self.captures,
            has_named_captures: names.is_some(),
        })
    }

    fn next(&mut self) -> Option<char> {
        let (&ch, rest) = self.rest.split_first()?;
        self.rest = rest;
        Some(ch)
    }

    fn last_code_point(&self, character: char) -> u32 {
        if character == char::REPLACEMENT_CHARACTER
            && let Some(unit) = self
                .source_surrogates
                .get(self.source_end - self.rest.len() - 1)
        {
            u32::from(unit)
        } else {
            u32::from(character)
        }
    }

    fn eat(&mut self, ch: char) -> bool {
        if self.rest.first() == Some(&ch) {
            self.rest = &self.rest[1..];
            true
        } else {
            false
        }
    }

    fn character_class(&mut self) -> Result<(), &'static str> {
        if self.sets {
            return self.unicode_set_class();
        }
        if self.unicode {
            return self.unicode_character_class();
        }
        let class = self.rest;
        let source_start = self.source_end - class.len();
        let mut has_dash = false;
        while let Some(ch) = self.next() {
            match ch {
                '\\' => {
                    let Some(escaped) = self.next() else {
                        break;
                    };
                    self.class_named_escape |= escaped == 'k';
                }
                '-' => has_dash = true,
                ']' => {
                    if has_dash {
                        let contents = &class[..class.len() - self.rest.len()];
                        if contents
                            .iter()
                            .all(|&ch| ch <= '\u{ffff}' && ch != char::REPLACEMENT_CHARACTER)
                        {
                            read_legacy_class(contents, |_| ())?;
                        } else {
                            let mut units = Vec::with_capacity(contents.len());
                            for (index, &character) in contents.iter().enumerate() {
                                if character == char::REPLACEMENT_CHARACTER
                                    && let Some(unit) =
                                        self.source_surrogates.get(source_start + index)
                                {
                                    units.push(unit);
                                } else {
                                    units.extend_from_slice(character.encode_utf16(&mut [0; 2]));
                                }
                            }
                            read_legacy_class(&units, |_| ())?;
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        Err("unterminated regular expression character class")
    }

    fn unicode_character_class(&mut self) -> Result<(), &'static str> {
        self.eat('^');
        while !self.eat(']') {
            let start = self.unicode_class_atom()?;
            if matches!(self.rest, ['-', end, ..] if *end != ']') {
                self.next();
                let end = self.unicode_class_atom()?;
                match (start, end) {
                    (Some(start), Some(end)) if start <= end => {}
                    (Some(_), Some(_)) => {
                        return Err("reversed regular expression character range");
                    }
                    _ => return Err("regular expression class escape cannot be a range endpoint"),
                }
            }
        }
        Ok(())
    }

    fn unicode_class_atom(&mut self) -> Result<Option<u32>, &'static str> {
        let ch = self
            .next()
            .ok_or("unterminated regular expression character class")?;
        if ch != '\\' {
            return Ok(Some(self.last_code_point(ch)));
        }
        let escaped = self
            .next()
            .ok_or("unterminated regular expression class escape")?;
        self.unicode_class_escape(escaped)
    }

    fn unicode_class_escape(&mut self, escaped: char) -> Result<Option<u32>, &'static str> {
        let value = match escaped {
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => return Ok(None),
            'p' | 'P' => {
                self.property_escape(escaped == 'P')?;
                return Ok(None);
            }
            'u' => {
                unicode_escape(&mut self.rest).ok_or("invalid Unicode regular expression escape")?
            }
            'x' => self.hex_value(2)?,
            'c' => {
                u32::from(
                    self.next()
                        .filter(char::is_ascii_alphabetic)
                        .ok_or("invalid control escape in regular expression class")?,
                ) % 32
            }
            '0' if !self.rest.first().is_some_and(char::is_ascii_digit) => 0,
            'b' => 8,
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
            | '/' | '-' => escaped as u32,
            _ => return Err("invalid Unicode regular expression class escape"),
        };
        Ok(Some(value))
    }

    fn group(&mut self) -> Result<(Group, Option<String>), &'static str> {
        if !self.eat('?') {
            self.captures += 1;
            return Ok((Group::Atom, None));
        }
        if self.eat(':') {
            return Ok((Group::Atom, None));
        }
        if self.eat('=') || self.eat('!') {
            return Ok((Group::LookAhead, None));
        }
        if self.eat('<') {
            if self.eat('=') || self.eat('!') {
                return Ok((Group::LookBehind, None));
            }
            let name = group_name(self.delimited('>')?)?;
            self.captures += 1;
            return Ok((Group::Atom, Some(name)));
        }
        let mut flags = self.rest.iter().copied();
        read_regexp_modifiers(&mut flags)?;
        self.rest = &self.rest[self.rest.len() - flags.len()..];
        Ok((Group::Atom, None))
    }

    fn escape(&mut self) -> Result<Previous, &'static str> {
        let ch = self
            .next()
            .ok_or("unterminated regular expression escape")?;
        if matches!(ch, 'b' | 'B') {
            return Ok(Previous::NoAtom);
        }
        if ch == 'k' {
            self.named_references.push(self.rest);
            if self.unicode {
                if !self.eat('<') {
                    return Err("expected a regular expression group name");
                }
                self.delimited('>')?;
            }
            return Ok(Previous::Atom);
        }
        if !self.unicode {
            return Ok(Previous::Atom);
        }
        match ch {
            'u' => {
                unicode_escape(&mut self.rest)
                    .ok_or("invalid Unicode regular expression escape")?;
            }
            'x' => {
                self.hex_value(2)?;
            }
            'c' if self
                .next()
                .is_some_and(|letter| letter.is_ascii_alphabetic()) => {}
            'p' | 'P' => {
                self.property_escape(ch == 'P')?;
            }
            '0' if self.rest.first().is_some_and(char::is_ascii_digit) => {
                return Err("legacy octal escape in Unicode regular expression");
            }
            '1'..='9' => {
                let (digits, rest) = decimal_digits(self.rest);
                let number =
                    digits
                        .iter()
                        .fold(ch.to_digit(10).unwrap() as usize, |number, digit| {
                            number
                                .saturating_mul(10)
                                .saturating_add(digit.to_digit(10).unwrap() as usize)
                        });
                self.max_numbered_reference = self.max_numbered_reference.max(number);
                self.rest = rest;
            }
            '0' | 'f' | 'n' | 'r' | 't' | 'v' | 'd' | 'D' | 's' | 'S' | 'w' | 'W' => {}
            '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
            | '/' => {}
            _ => return Err("invalid Unicode regular expression escape"),
        }
        Ok(Previous::Atom)
    }

    fn property_escape(&mut self, negated: bool) -> Result<bool, &'static str> {
        self.read_property_escape(negated)
            .map(|(_, strings)| strings)
    }

    fn read_property_escape(&mut self, negated: bool) -> Result<(&'a [char], bool), &'static str> {
        if !self.eat('{') {
            return Err("expected braces for a regular expression property escape");
        }
        let chars = self.delimited('}')?;
        let mut ascii = [0; 64];
        let strings = if let Some(buffer) = ascii.get_mut(..chars.len()) {
            for (slot, &ch) in buffer.iter_mut().zip(chars) {
                if !ch.is_ascii() {
                    return Err("unknown regular expression Unicode property");
                }
                *slot = ch as u8;
            }
            let property = std::str::from_utf8(buffer).expect("ASCII property name");
            property::contains_strings(property)?
        } else {
            let property: String = chars.iter().collect();
            property::contains_strings(&property)?
        };
        if strings && (negated || !self.sets) {
            return Err("Unicode property of strings requires a positive v-mode escape");
        }
        Ok((chars, strings))
    }

    fn delimited(&mut self, end: char) -> Result<&'a [char], &'static str> {
        let count = self
            .rest
            .iter()
            .position(|&ch| ch == end)
            .ok_or("unterminated regular expression name or escape")?;
        let (content, rest) = self.rest.split_at(count);
        if content.iter().copied().any(is_line_terminator) {
            return Err("line terminator in regular expression name or escape");
        }
        self.rest = &rest[1..];
        Ok(content)
    }

    fn hex_value(&mut self, count: usize) -> Result<u32, &'static str> {
        let value = self
            .rest
            .get(..count)
            .and_then(unicode_code_point)
            .ok_or("invalid hexadecimal regular expression escape")?;
        self.rest = &self.rest[count..];
        Ok(value)
    }

    fn quantifier(previous: Previous) -> Result<Previous, &'static str> {
        if !matches!(previous, Previous::Atom) {
            return Err("regular expression quantifier needs an atom");
        }
        Ok(Previous::Quantifier)
    }

    fn braced_quantifier(&mut self) -> Result<bool, &'static str> {
        let (min, rest) = decimal_digits(self.rest);
        if min.is_empty() {
            return Ok(false);
        }
        let (max, close) = match rest {
            [',', rest @ ..] => decimal_digits(rest),
            _ => (&[][..], rest),
        };
        let ['}', rest @ ..] = close else {
            return Ok(false);
        };
        if !max.is_empty() {
            let min = trim_zeroes(min);
            let max = trim_zeroes(max);
            if (min.len(), min) > (max.len(), max) {
                return Err("reversed regular expression quantifier bounds");
            }
        }
        self.rest = rest;
        Ok(true)
    }
}

pub(super) fn group_name(mut chars: &[char]) -> Result<String, &'static str> {
    let mut name = String::new();
    while let Some((&ch, rest)) = chars.split_first() {
        chars = rest;
        let ch = if ch == '\\' {
            escaped_group_name_character(&mut chars)
                .ok_or("invalid Unicode escape in regular expression group name")?
        } else {
            ch
        };
        let valid = if name.is_empty() {
            is_identifier_start(ch)
        } else {
            is_identifier_continue(ch)
        };
        if !valid {
            return Err("invalid regular expression group name");
        }
        name.push(ch);
    }
    if name.is_empty() {
        return Err("empty regular expression group name");
    }
    Ok(name)
}

fn escaped_group_name_character(chars: &mut &[char]) -> Option<char> {
    *chars = chars.strip_prefix(&['u'])?;
    char::from_u32(unicode_escape(chars)?)
}

fn unicode_escape(chars: &mut &[char]) -> Option<u32> {
    if let Some(braced) = chars.strip_prefix(&['{']) {
        let end = braced.iter().position(|&ch| ch == '}')?;
        *chars = &braced[end + 1..];
        return unicode_code_point(&braced[..end]);
    }
    let mut code = unicode_code_point(chars.get(..4)?)?;
    *chars = &chars[4..];
    if (0xd800..0xdc00).contains(&code)
        && let Some(tail) = chars.strip_prefix(&['\\', 'u'])
        && let Some(low) = tail.get(..4).and_then(unicode_code_point)
        && (0xdc00..0xe000).contains(&low)
    {
        *chars = &tail[4..];
        code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
    }
    Some(code)
}

fn unicode_code_point(digits: &[char]) -> Option<u32> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u32, |value, ch| {
        let code = value * 16 + ch.to_digit(16)?;
        (code <= 0x10ffff).then_some(code)
    })
}

fn decimal_digits(chars: &[char]) -> (&[char], &[char]) {
    chars.split_at(
        chars
            .iter()
            .position(|ch| !ch.is_ascii_digit())
            .unwrap_or(chars.len()),
    )
}

fn trim_zeroes(chars: &[char]) -> &[char] {
    let start = chars
        .iter()
        .position(|&ch| ch != '0')
        .unwrap_or(chars.len());
    &chars[start..]
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}
