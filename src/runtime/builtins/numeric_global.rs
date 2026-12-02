use std::rc::Rc;

use num_bigint::BigUint;
use num_traits::ToPrimitive;

use crate::runtime::{Context, Result, Value, js_whitespace, to_uint32};

pub(in crate::runtime) fn parse_int(context: &mut Context, input: Value, radix: Value) -> Result<Value> {
    let text = numeric_text(context, input)?;
    let (negative, text) = split_sign(text.trim_start_matches(js_whitespace));
    let radix = to_uint32(context.coerce_number(radix)?) as i32;
    if radix != 0 && !(2..=36).contains(&radix) {
        return Ok(Value::Number(f64::NAN));
    }
    let (radix, text) = match (radix, text.as_bytes()) {
        (0 | 16, [b'0', b'x' | b'X', ..]) => (16, &text[2..]),
        (0, _) => (10, text),
        (radix, _) => (radix as u32, text),
    };
    let length = text
        .bytes()
        .take_while(|byte| char::from(*byte).is_digit(radix))
        .count();
    if length == 0 {
        return Ok(Value::Number(f64::NAN));
    }
    let digits = text[..length].trim_start_matches('0');
    let number = if digits.is_empty() {
        0.0
    } else if let Ok(integer) = u64::from_str_radix(digits, radix) {
        integer as f64
    } else if digits.len() > 1024 {
        f64::INFINITY
    } else {
        BigUint::parse_bytes(digits.as_bytes(), radix)
            .and_then(|integer| integer.to_f64())
            .unwrap_or(f64::INFINITY)
    };
    Ok(Value::Number(if negative { -number } else { number }))
}

pub(in crate::runtime) fn parse_float(context: &mut Context, input: Value) -> Result<Value> {
    let text = numeric_text(context, input)?;
    let (negative, text) = split_sign(text.trim_start_matches(js_whitespace));
    let number = if text.starts_with("Infinity") {
        f64::INFINITY
    } else {
        let bytes = text.as_bytes();
        let integral = decimal_digits(bytes, 0);
        let mut end = integral;
        if bytes.get(end) == Some(&b'.') {
            end = decimal_digits(bytes, end + 1);
        }
        if end == 0 || (integral == 0 && end == 1) {
            return Ok(Value::Number(f64::NAN));
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let mut exponent = end + 1;
            if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            let tail = decimal_digits(bytes, exponent);
            if tail > exponent {
                end = tail;
            }
        }
        text[..end].parse::<f64>().unwrap_or(f64::NAN)
    };
    Ok(Value::Number(if negative { -number } else { number }))
}

fn numeric_text(context: &mut Context, input: Value) -> Result<Rc<str>> {
    Ok(match context.coerce_string_value(input)? {
        Value::String(text) => text,
        // A lone surrogate and its replacement character both terminate a
        // numeric prefix. Neither is a digit, sign, or ECMAScript whitespace.
        Value::Utf16String(units) => String::from_utf16_lossy(&units).into(),
        _ => unreachable!("string coercion returns a string"),
    })
}

fn decimal_digits(bytes: &[u8], start: usize) -> usize {
    start
        + bytes[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
}

fn split_sign(text: &str) -> (bool, &str) {
    if let Some(text) = text.strip_prefix('-') {
        (true, text)
    } else {
        (false, text.strip_prefix('+').unwrap_or(text))
    }
}
