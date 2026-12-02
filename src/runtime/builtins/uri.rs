use crate::runtime::{Context, ErrorKind, Result, Value, string_units, utf16_value};
use crate::Control;

const RESERVED: &[u8] = b";/?:@&=+$,#";
const MARKS: &[u8] = b"-_.!~*'()";
const HEX: &[u8; 16] = b"0123456789ABCDEF";
const PERCENT: u16 = b'%' as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::runtime) enum UriBuiltin {
    Decode,
    DecodeComponent,
    Encode,
    EncodeComponent,
    Escape,
    Unescape,
}

impl UriBuiltin {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Decode => "decodeURI",
            Self::DecodeComponent => "decodeURIComponent",
            Self::Encode => "encodeURI",
            Self::EncodeComponent => "encodeURIComponent",
            Self::Escape => "escape",
            Self::Unescape => "unescape",
        }
    }

    pub(in crate::runtime) fn call(self, context: &mut Context, value: Value) -> Result<Value> {
        let text = context.coerce_string_value(value)?;
        let units = string_units(&text).expect("string coercion returns a string");
        let malformed = || Control::Throw(context.error_value(ErrorKind::Uri, "URI malformed"));
        match self {
            Self::Escape => Ok(Value::String(legacy_escape(units).into())),
            Self::Unescape => Ok(utf16_value(legacy_unescape(units).into())),
            Self::Encode | Self::EncodeComponent => encode(units, self == Self::Encode)
                .map(|text| Value::String(text.into()))
                .ok_or_else(malformed),
            Self::Decode | Self::DecodeComponent => decode(units, self == Self::Decode)
                .map(|text| utf16_value(text.into()))
                .ok_or_else(malformed),
        }
    }
}

fn legacy_escape(units: impl Iterator<Item = u16>) -> String {
    let mut output = String::new();
    for unit in units {
        if let Ok(byte) = u8::try_from(unit)
            && (byte.is_ascii_alphanumeric() || b"@*_+-./".contains(&byte))
        {
            output.push(char::from(byte));
            continue;
        }
        output.push('%');
        if unit > 0xff {
            output.push('u');
            output.push(char::from(HEX[usize::from(unit >> 12)]));
            output.push(char::from(HEX[usize::from((unit >> 8) & 15)]));
        }
        output.push(char::from(HEX[usize::from((unit >> 4) & 15)]));
        output.push(char::from(HEX[usize::from(unit & 15)]));
    }
    output
}

fn legacy_unescape(units: impl Iterator<Item = u16> + Clone) -> Vec<u16> {
    let mut units = units.peekable();
    let mut output = Vec::new();
    while let Some(unit) = units.next() {
        if unit == PERCENT {
            // Commit the lookahead only for a complete %XX or %uXXXX sequence.
            let mut rest = units.clone();
            let width = if rest.next_if_eq(&u16::from(b'u')).is_some() {
                4
            } else {
                2
            };
            let decoded = (0..width).try_fold(0u16, |value, _| {
                Some((value << 4) | u16::from(hex_digit(rest.next()?)?))
            });
            if let Some(decoded) = decoded {
                output.push(decoded);
                units = rest;
                continue;
            }
        }
        output.push(unit);
    }
    output
}

fn hex_digit(unit: u16) -> Option<u8> {
    char::from_u32(u32::from(unit))?
        .to_digit(16)
        .map(|digit| digit as u8)
}

fn encode(units: impl Iterator<Item = u16>, whole_uri: bool) -> Option<String> {
    let mut output = String::new();
    for scalar in char::decode_utf16(units) {
        let scalar = scalar.ok()?;
        if scalar.is_ascii() {
            let byte = scalar as u8;
            if byte.is_ascii_alphanumeric()
                || MARKS.contains(&byte)
                || (whole_uri && RESERVED.contains(&byte))
            {
                output.push(scalar);
                continue;
            }
        }
        for byte in scalar.encode_utf8(&mut [0; 4]).bytes() {
            output.push('%');
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    Some(output)
}

fn escape_suffix(units: &mut impl Iterator<Item = u16>) -> Option<(u8, [u16; 2])> {
    let high = units.next()?;
    let low = units.next()?;
    Some(((hex_digit(high)? << 4) | hex_digit(low)?, [high, low]))
}

fn decode(mut units: impl Iterator<Item = u16>, whole_uri: bool) -> Option<Vec<u16>> {
    let mut output = Vec::new();
    while let Some(unit) = units.next() {
        if unit != PERCENT {
            output.push(unit);
            continue;
        }
        let (first, suffix) = escape_suffix(&mut units)?;
        if first.is_ascii() {
            if whole_uri && RESERVED.contains(&first) {
                output.push(PERCENT);
                output.extend(suffix);
            } else {
                output.push(u16::from(first));
            }
            continue;
        }
        let width = first.leading_ones() as usize;
        if !(2..=4).contains(&width) {
            return None;
        }
        let mut bytes = [first; 4];
        for byte in &mut bytes[1..width] {
            if units.next()? != PERCENT {
                return None;
            }
            *byte = escape_suffix(&mut units)?.0;
        }
        // UTF-8 validation rejects overlong sequences, surrogate code points,
        // invalid continuation bytes, and values beyond the Unicode range.
        output.extend(std::str::from_utf8(&bytes[..width]).ok()?.encode_utf16());
    }
    Some(output)
}
