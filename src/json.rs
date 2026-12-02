//! The JSON text grammar shared by JSON.parse and JSON modules.

use std::ops::Range;

#[derive(Clone)]
pub(crate) struct Node {
    pub value: Data,
    pub span: Range<usize>,
}

#[derive(Clone)]
pub(crate) enum Data {
    Null,
    Boolean(bool),
    Number(f64),
    String(Vec<u16>),
    Array(Vec<Node>),
    Object(Vec<(Vec<u16>, Node)>),
}

pub(crate) fn parse(source: &[u16]) -> Result<Node, String> {
    let mut parser = Parser { source, offset: 0 };
    let root = parser.value(0)?;
    parser.whitespace();
    if parser.offset != source.len() {
        return parser.error("unexpected character after JSON value");
    }
    Ok(root)
}

struct Parser<'a> {
    source: &'a [u16],
    offset: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.source.get(self.offset).copied()
    }

    fn take(&mut self) -> Option<u16> {
        let next = self.peek()?;
        self.offset += 1;
        Some(next)
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(u16::from(byte)) {
            self.offset += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.eat(byte) {
            return Ok(());
        }
        self.error(&format!("expected {:?}", char::from(byte)))
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), Some(0x09 | 0x0a | 0x0d | 0x20)) {
            self.offset += 1;
        }
    }

    fn error<T>(&self, message: &str) -> Result<T, String> {
        Err(format!("{message} at JSON code unit {}", self.offset))
    }

    fn value(&mut self, depth: usize) -> Result<Node, String> {
        if depth > 512 {
            return self.error("JSON nesting limit exceeded");
        }
        self.whitespace();
        let start = self.offset;
        let value = match self.peek() {
            Some(0x6e) => {
                self.keyword(b"null")?;
                Data::Null
            }
            Some(0x74) => {
                self.keyword(b"true")?;
                Data::Boolean(true)
            }
            Some(0x66) => {
                self.keyword(b"false")?;
                Data::Boolean(false)
            }
            Some(0x22) => Data::String(self.string()?),
            Some(0x5b) => Data::Array(self.array(depth)?),
            Some(0x7b) => Data::Object(self.object(depth)?),
            Some(0x2d | 0x30..=0x39) => Data::Number(self.number()?),
            _ => return self.error("expected a JSON value"),
        };
        Ok(Node {
            value,
            span: start..self.offset,
        })
    }

    fn keyword(&mut self, keyword: &[u8]) -> Result<(), String> {
        for &byte in keyword {
            self.expect(byte)?;
        }
        Ok(())
    }

    fn array(&mut self, depth: usize) -> Result<Vec<Node>, String> {
        self.expect(b'[')?;
        self.whitespace();
        let mut elements = Vec::new();
        if self.eat(b']') {
            return Ok(elements);
        }
        loop {
            elements.push(self.value(depth + 1)?);
            self.whitespace();
            if self.eat(b']') {
                return Ok(elements);
            }
            self.expect(b',')?;
        }
    }

    fn object(&mut self, depth: usize) -> Result<Vec<(Vec<u16>, Node)>, String> {
        self.expect(b'{')?;
        self.whitespace();
        let mut properties = Vec::new();
        if self.eat(b'}') {
            return Ok(properties);
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            self.expect(b':')?;
            properties.push((key, self.value(depth + 1)?));
            self.whitespace();
            if self.eat(b'}') {
                return Ok(properties);
            }
            self.expect(b',')?;
        }
    }

    fn string(&mut self) -> Result<Vec<u16>, String> {
        self.expect(b'"')?;
        let mut units = Vec::new();
        loop {
            let unit = match self.take() {
                Some(0x22) => return Ok(units),
                Some(0x5c) => match self.take() {
                    Some(unit @ (0x22 | 0x2f | 0x5c)) => unit,
                    Some(0x62) => 0x08,
                    Some(0x66) => 0x0c,
                    Some(0x6e) => 0x0a,
                    Some(0x72) => 0x0d,
                    Some(0x74) => 0x09,
                    Some(0x75) => self.hex_escape()?,
                    _ => return self.error("invalid JSON string escape"),
                },
                Some(0..=0x1f) => return self.error("control character in JSON string"),
                Some(unit) => unit,
                None => return self.error("unterminated JSON string"),
            };
            units.push(unit);
        }
    }

    fn hex_escape(&mut self) -> Result<u16, String> {
        let mut result = 0;
        for _ in 0..4 {
            let digit = match self.take() {
                Some(unit @ 0x30..=0x39) => unit - 0x30,
                Some(unit @ 0x41..=0x46) => unit - 0x41 + 10,
                Some(unit @ 0x61..=0x66) => unit - 0x61 + 10,
                _ => return self.error("invalid JSON Unicode escape"),
            };
            result = result * 16 + digit;
        }
        Ok(result)
    }

    fn digits(&mut self) -> Result<(), String> {
        let start = self.offset;
        while matches!(self.peek(), Some(0x30..=0x39)) {
            self.offset += 1;
        }
        if self.offset == start {
            return self.error("expected a decimal digit");
        }
        Ok(())
    }

    fn number(&mut self) -> Result<f64, String> {
        let start = self.offset;
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        let source: String = self.source[start..self.offset]
            .iter()
            .map(|&unit| char::from(unit as u8))
            .collect();
        source
            .parse()
            .map_err(|_| format!("invalid JSON number at code unit {start}"))
    }
}
