use super::{Pattern, PatternAnalysis, SourceSurrogates};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetOperation {
    Union,
    Intersection,
    Subtraction,
}

pub(crate) struct SetClass {
    pub(crate) operation: SetOperation,
    pub(crate) negated: bool,
    pub(crate) operands: Vec<SetOperand>,
}

pub(crate) enum SetOperand {
    Range(u32, u32),
    Escape(char),
    Property(String, bool),
    Strings(Vec<Vec<u32>>),
    Nested(Box<SetClass>),
}

pub(crate) struct UnicodeSetSource {
    chars: Vec<char>,
    surrogates: Vec<(usize, u16)>,
}

impl UnicodeSetSource {
    pub(crate) fn new(points: &[u32]) -> Self {
        let mut chars = Vec::with_capacity(points.len());
        let mut surrogates = Vec::new();
        for &point in points {
            if let Some(character) = char::from_u32(point) {
                chars.push(character);
            } else {
                surrogates.push((chars.len(), point as u16));
                chars.push(char::REPLACEMENT_CHARACTER);
            }
        }
        Self { chars, surrogates }
    }

    pub(crate) fn analyze(&self, flags: &str) -> Result<PatternAnalysis, &'static str> {
        super::analyze(
            &self.chars,
            &flags.chars().collect::<Vec<_>>(),
            SourceSurrogates(&self.surrogates),
            0,
        )
    }

    /// Read one v-mode class after its opening bracket.
    pub(crate) fn read_class(&self, start: usize) -> Result<(SetClass, usize), &'static str> {
        let mut pattern = Pattern {
            rest: &self.chars[start..],
            source_surrogates: SourceSurrogates(&self.surrogates),
            source_end: self.chars.len(),
            unicode: true,
            sets: true,
            captures: 0,
            max_numbered_reference: 0,
            named_references: Vec::new(),
            class_named_escape: false,
        };
        let (_, class) = pattern.parse_unicode_set_class::<true>()?;
        Ok((class, self.chars.len() - pattern.rest.len()))
    }
}

enum Form {
    Empty,
    Operand,
    Union,
    Operation(SetOperation),
}

struct Class {
    form: Form,
    negated: bool,
    awaiting_operand: bool,
    contains_strings: bool,
    operands: Vec<SetOperand>,
}

impl Class {
    fn new(negated: bool) -> Self {
        Self {
            form: Form::Empty,
            negated,
            awaiting_operand: false,
            contains_strings: false,
            operands: Vec::new(),
        }
    }

    fn operator(&mut self, operator: SetOperation) -> Result<(), &'static str> {
        match self.form {
            Form::Operand => self.form = Form::Operation(operator),
            Form::Operation(existing) if existing == operator && !self.awaiting_operand => {}
            _ => return Err("invalid or mixed Unicode character set operator"),
        }
        self.awaiting_operand = true;
        Ok(())
    }

    fn operand<const LOWER: bool>(
        &mut self,
        range: bool,
        strings: bool,
        lower: impl FnOnce() -> SetOperand,
    ) -> Result<(), &'static str> {
        match self.form {
            Form::Operation(operator) => {
                if !self.awaiting_operand || range {
                    return Err("Unicode character set operator requires a set operand");
                }
                if operator == SetOperation::Intersection {
                    self.contains_strings &= strings;
                }
            }
            Form::Empty if !range => {
                self.form = Form::Operand;
                self.contains_strings = strings;
            }
            Form::Empty | Form::Operand | Form::Union => {
                self.form = Form::Union;
                self.contains_strings |= strings;
            }
        }
        self.awaiting_operand = false;
        if LOWER {
            self.operands.push(lower());
        }
        Ok(())
    }

    fn finish(self) -> Result<(bool, SetClass), &'static str> {
        if self.awaiting_operand {
            return Err("missing Unicode character set operand");
        }
        if self.negated && self.contains_strings {
            return Err("negated Unicode character set can contain strings");
        }
        Ok((
            self.contains_strings,
            SetClass {
                operation: match self.form {
                    Form::Operation(operation) => operation,
                    _ => SetOperation::Union,
                },
                negated: self.negated,
                operands: self.operands,
            },
        ))
    }
}

impl Pattern<'_> {
    pub(super) fn unicode_set_class(&mut self) -> Result<(), &'static str> {
        self.parse_unicode_set_class::<false>().map(|_| ())
    }

    fn parse_unicode_set_class<const LOWER: bool>(
        &mut self,
    ) -> Result<(bool, SetClass), &'static str> {
        let mut current = Class::new(self.eat('^'));
        let mut parents = Vec::<Class>::new();
        loop {
            if self.eat(']') {
                let (strings, set) = current.finish()?;
                let Some(mut parent) = parents.pop() else {
                    return Ok((strings, set));
                };
                parent.operand::<LOWER>(false, strings, || SetOperand::Nested(Box::new(set)))?;
                current = parent;
            } else if self.eat('[') {
                if LOWER && parents.len() == 96 {
                    return Err("regular expression character set nesting limit");
                }
                parents.push(current);
                current = Class::new(self.eat('^'));
            } else if let Some(operator) = self.set_operator() {
                current.operator(operator)?;
            } else {
                self.set_operand::<LOWER>(&mut current)?;
            }
        }
    }

    fn set_operator(&mut self) -> Option<SetOperation> {
        let operator = match self.rest {
            ['&', '&', rest @ ..] if !rest.starts_with(&['&']) => SetOperation::Intersection,
            ['-', '-', ..] => SetOperation::Subtraction,
            _ => return None,
        };
        self.rest = &self.rest[2..];
        Some(operator)
    }

    fn set_operand<const LOWER: bool>(&mut self, class: &mut Class) -> Result<(), &'static str> {
        match self.rest {
            ['\\', 'q', rest @ ..] => {
                self.rest = rest;
                let (strings, alternatives) = self.class_string::<LOWER>()?;
                return class
                    .operand::<LOWER>(false, strings, || SetOperand::Strings(alternatives));
            }
            [
                '\\',
                escaped @ ('d' | 'D' | 's' | 'S' | 'w' | 'W'),
                rest @ ..,
            ] => {
                self.rest = rest;
                return class.operand::<LOWER>(false, false, || SetOperand::Escape(*escaped));
            }
            ['\\', property @ ('p' | 'P'), rest @ ..] => {
                self.rest = rest;
                let negated = *property == 'P';
                let (name, strings) = self.read_property_escape(negated)?;
                return class.operand::<LOWER>(false, strings, || {
                    SetOperand::Property(name.iter().collect(), negated)
                });
            }
            _ => {}
        }

        let start = self.set_character()?;
        if matches!(self.rest, ['-', next, ..] if *next != '-') {
            self.next();
            let end = self.set_character()?;
            if start > end {
                return Err("reversed Unicode character set range");
            }
            class.operand::<LOWER>(true, false, || SetOperand::Range(start, end))
        } else {
            class.operand::<LOWER>(false, false, || SetOperand::Range(start, start))
        }
    }

    fn class_string<const LOWER: bool>(&mut self) -> Result<(bool, Vec<Vec<u32>>), &'static str> {
        if !self.eat('{') {
            return Err("expected braces for a Unicode character set string");
        }
        let mut length = 0usize;
        let mut strings = false;
        let mut alternatives = Vec::new();
        let mut current = Vec::new();
        loop {
            let end = self.eat('}');
            if end || self.eat('|') {
                strings |= length != 1;
                if LOWER {
                    alternatives.push(std::mem::take(&mut current));
                }
                if end {
                    return Ok((strings, alternatives));
                }
                length = 0;
            } else {
                let character = self.set_character()?;
                if LOWER {
                    current.push(character);
                }
                length += 1;
            }
        }
    }

    fn set_character(&mut self) -> Result<u32, &'static str> {
        let ch = self.next().ok_or("unterminated Unicode character set")?;
        if ch == '\\' {
            let escaped = self
                .next()
                .ok_or("unterminated Unicode character set escape")?;
            if "&-!#%,:;<=>@`~".contains(escaped) {
                return Ok(escaped as u32);
            }
            return self
                .unicode_class_escape(escaped)?
                .ok_or("expected one character in a Unicode character set");
        }
        if "()[]{}/-|".contains(ch) {
            return Err("unescaped Unicode character set punctuation");
        }
        if self.rest.first() == Some(&ch) && "&!#$%*+,.:;<=>?@^`~".contains(ch) {
            return Err("reserved double punctuator in Unicode character set");
        }
        Ok(self.last_code_point(ch))
    }
}
