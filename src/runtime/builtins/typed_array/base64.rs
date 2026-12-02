use super::{Context, Result, TypedArray, Value, byte_write_result, uint8_array_from_bytes};
use crate::Vm;
use crate::runtime::{StringUnits, is_object, string_units};

#[derive(Clone, Copy)]
enum Alphabet {
    Standard,
    Url,
}

impl Alphabet {
    fn read(context: &mut Context, options: &Value) -> Result<Self> {
        let value = option(context, options, "alphabet")?;
        if matches!(value, Value::Undefined) || string_equals(&value, "base64") {
            Ok(Self::Standard)
        } else if string_equals(&value, "base64url") {
            Ok(Self::Url)
        } else {
            context.type_error("invalid Base64 alphabet")
        }
    }

    fn digits(self) -> &'static [u8; 64] {
        match self {
            Self::Standard => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
            Self::Url => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
        }
    }

    fn sextet(self, unit: u16) -> Option<u8> {
        let ascii = u8::try_from(unit).ok()?;
        match (self, ascii) {
            (_, b'A'..=b'Z') => Some(ascii - b'A'),
            (_, b'a'..=b'z') => Some(ascii - b'a' + 26),
            (_, b'0'..=b'9') => Some(ascii - b'0' + 52),
            (Self::Standard, b'+') | (Self::Url, b'-') => Some(62),
            (Self::Standard, b'/') | (Self::Url, b'_') => Some(63),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}

struct DecodeOptions {
    alphabet: Alphabet,
    last_chunk: LastChunk,
}

impl DecodeOptions {
    fn read(context: &mut Context, options: &Value) -> Result<Self> {
        let alphabet = Alphabet::read(context, options)?;
        let value = option(context, options, "lastChunkHandling")?;
        let last_chunk = if matches!(value, Value::Undefined) || string_equals(&value, "loose") {
            LastChunk::Loose
        } else if string_equals(&value, "strict") {
            LastChunk::Strict
        } else if string_equals(&value, "stop-before-partial") {
            LastChunk::StopBeforePartial
        } else {
            return context.type_error("invalid lastChunkHandling option");
        };
        Ok(Self {
            alphabet,
            last_chunk,
        })
    }
}

fn option(context: &mut Context, options: &Value, name: &str) -> Result<Value> {
    if matches!(options, Value::Undefined) {
        return Ok(Value::Undefined);
    }
    if !is_object(options) {
        return context.type_error("Base64 options must be an object");
    }
    context.get(options, name)
}

fn string_equals(value: &Value, expected: &str) -> bool {
    string_units(value).is_some_and(|units| units.eq(expected.encode_utf16()))
}

fn input_and_options<'a>(
    context: &mut Context,
    args: &'a [Value],
) -> Result<(StringUnits<'a>, DecodeOptions)> {
    let Some(units) = args.first().and_then(string_units) else {
        return context.type_error("Base64 input must be a string");
    };
    let options = DecodeOptions::read(context, args.get(1).unwrap_or(&Value::Undefined))?;
    Ok((units, options))
}

pub(super) fn from_base64(context: &mut Context, args: Vec<Value>) -> Result<Value> {
    let (units, options) = input_and_options(context, &args)?;
    let mut bytes = Vec::new();
    decode(context, units, options, usize::MAX, |chunk| {
        bytes.extend_from_slice(chunk);
    })?;
    uint8_array_from_bytes(context, &bytes)
}

impl TypedArray {
    pub(super) fn set_from_base64(&self, context: &mut Context, args: Vec<Value>) -> Result<Value> {
        self.require_writable(context)?;
        let (units, options) = input_and_options(context, &args)?;
        let capacity = self.valid_length(context)? as usize;
        let buffer = self.buffer_object();
        let mut bytes = Self::backing(&buffer).borrow_bytes_mut(context)?;
        let start = self.byte_offset as usize;
        let mut written = 0;
        let read = decode(context, units, options, capacity, |chunk| {
            // Successfully decoded chunks stay written if a subsequent chunk fails.
            let offset = start + written;
            bytes[offset..offset + chunk.len()].copy_from_slice(chunk);
            written += chunk.len();
        })?;
        Ok(byte_write_result(context, read, written))
    }

    pub(super) fn to_base64(&self, context: &mut Context, options: Value) -> Result<Value> {
        let digits = Alphabet::read(context, &options)?.digits();
        let omit_padding = Context::truthy(&option(context, &options, "omitPadding")?);
        let length = self.valid_length(context)? as usize;
        let buffer = self.buffer_object();
        let bytes = Self::backing(&buffer).borrow_bytes(context)?;
        let start = self.byte_offset as usize;
        let mut output = String::with_capacity(length.div_ceil(3) * 4);
        for chunk in bytes[start..start + length].chunks(3) {
            let first = chunk[0];
            let second = chunk.get(1).copied().unwrap_or(0);
            let third = chunk.get(2).copied().unwrap_or(0);
            output.push(char::from(digits[(first >> 2) as usize]));
            output.push(char::from(
                digits[((first & 3) << 4 | second >> 4) as usize],
            ));
            if chunk.len() >= 2 {
                output.push(char::from(
                    digits[((second & 15) << 2 | third >> 6) as usize],
                ));
            } else if !omit_padding {
                output.push('=');
            }
            if chunk.len() == 3 {
                output.push(char::from(digits[(third & 63) as usize]));
            } else if !omit_padding {
                output.push('=');
            }
        }
        Ok(Value::String(output.into()))
    }
}

fn non_whitespace(units: &mut StringUnits<'_>, index: &mut usize) -> Option<u16> {
    for unit in units {
        *index += 1;
        if !matches!(unit, 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
            return Some(unit);
        }
    }
    None
}

fn decode(
    context: &Context,
    mut units: StringUnits<'_>,
    options: DecodeOptions,
    capacity: usize,
    mut write: impl FnMut(&[u8]),
) -> Result<usize> {
    if capacity == 0 {
        return Ok(0);
    }

    let mut read = 0;
    let mut written = 0;
    let mut index = 0;
    let mut chunk = [0; 4];
    let mut chunk_len = 0;
    let padded = loop {
        let Some(unit) = non_whitespace(&mut units, &mut index) else {
            break false;
        };
        if unit == u16::from(b'=') {
            match chunk_len {
                2 => match non_whitespace(&mut units, &mut index) {
                    Some(unit) if unit == u16::from(b'=') => {}
                    None if matches!(options.last_chunk, LastChunk::StopBeforePartial) => {
                        return Ok(read);
                    }
                    _ => return context.syntax_error("invalid Base64 padding"),
                },
                3 => {}
                _ => return context.syntax_error("invalid Base64 padding"),
            }
            if non_whitespace(&mut units, &mut index).is_some() {
                return context.syntax_error("unexpected data after Base64 padding");
            }
            break true;
        }
        let Some(sextet) = options.alphabet.sextet(unit) else {
            return context.syntax_error("invalid Base64 character");
        };
        // Check the next digit before deciding whether the chunk fits.
        if matches!((capacity - written, chunk_len), (1, 2) | (2, 3)) {
            return Ok(read);
        }
        chunk[chunk_len] = sextet;
        chunk_len += 1;
        if chunk_len == 4 {
            write(&decode_chunk(chunk));
            read = index;
            written += 3;
            if written == capacity {
                return Ok(read);
            }
            chunk = [0; 4];
            chunk_len = 0;
        }
    };

    if chunk_len != 0 {
        if !padded {
            match options.last_chunk {
                LastChunk::StopBeforePartial => return Ok(read),
                LastChunk::Loose if chunk_len != 1 => {}
                _ => return context.syntax_error("incomplete Base64 chunk"),
            }
        }
        let bytes = decode_chunk(chunk);
        let partial_len = chunk_len - 1;
        if matches!(options.last_chunk, LastChunk::Strict) && bytes[partial_len] != 0 {
            return context.syntax_error("nonzero unused bits in the final Base64 chunk");
        }
        write(&bytes[..partial_len]);
    }
    Ok(index)
}

fn decode_chunk([first, second, third, fourth]: [u8; 4]) -> [u8; 3] {
    [
        first << 2 | second >> 4,
        second << 4 | third >> 2,
        third << 6 | fourth,
    ]
}
