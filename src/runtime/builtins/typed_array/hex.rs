use super::{Context, Result, TypedArray, Value, byte_write_result, uint8_array_from_bytes};
use crate::runtime::{string_length, string_units};

pub(super) fn from_hex(context: &mut Context, input: Value) -> Result<Value> {
    let length = hex_input_length(context, &input)?;
    let mut bytes = Vec::new();
    decode_hex(context, &input, length, usize::MAX, |byte| bytes.push(byte))?;
    uint8_array_from_bytes(context, &bytes)
}

impl TypedArray {
    pub(super) fn set_from_hex(&self, context: &Context, input: Value) -> Result<Value> {
        self.require_writable(context)?;
        let length = hex_input_length(context, &input)?;
        let capacity = self.valid_length(context)? as usize;
        let written = {
            let buffer = self.buffer_object();
            let mut bytes = Self::backing(&buffer).borrow_bytes_mut(context)?;
            let start = self.byte_offset as usize;
            let mut destination = bytes[start..start + capacity].iter_mut();
            // A later invalid digit leaves all previously decoded bytes written.
            decode_hex(context, &input, length, capacity, |byte| {
                *destination.next().unwrap() = byte;
            })?
        };
        Ok(byte_write_result(context, written * 2, written))
    }

    pub(super) fn to_hex(&self, context: &Context) -> Result<Value> {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let length = self.valid_length(context)? as usize;
        let buffer = self.buffer_object();
        let bytes = Self::backing(&buffer).borrow_bytes(context)?;
        let start = self.byte_offset as usize;
        let mut output = String::with_capacity(length * 2);
        for &byte in &bytes[start..start + length] {
            output.push(char::from(DIGITS[(byte >> 4) as usize]));
            output.push(char::from(DIGITS[(byte & 0x0f) as usize]));
        }
        Ok(Value::String(output.into()))
    }
}

fn hex_input_length(context: &Context, input: &Value) -> Result<usize> {
    match string_length(input) {
        Some(length) => Ok(length),
        None => context.type_error("hexadecimal input must be a string"),
    }
}

fn decode_hex(
    context: &Context,
    input: &Value,
    length: usize,
    capacity: usize,
    mut write: impl FnMut(u8),
) -> Result<usize> {
    if length % 2 != 0 {
        return context.syntax_error("hexadecimal input must have an even length");
    }
    let mut units = string_units(input).unwrap();
    let count = (length / 2).min(capacity);
    for _ in 0..count {
        let high = hex_digit(units.next().unwrap());
        let low = hex_digit(units.next().unwrap());
        let (Some(high), Some(low)) = (high, low) else {
            return context.syntax_error("invalid hexadecimal digit");
        };
        write((high << 4) | low);
    }
    Ok(count)
}

fn hex_digit(unit: u16) -> Option<u8> {
    u8::try_from(unit)
        .ok()
        .and_then(|digit| char::from(digit).to_digit(16))
        .map(|digit| digit as u8)
}
