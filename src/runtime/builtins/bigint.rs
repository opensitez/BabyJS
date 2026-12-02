use std::{cmp::Ordering, rc::Rc};

use num_bigint::{BigInt, BigUint, Sign};
use num_traits::{FromPrimitive, ToPrimitive, Zero};

use crate::runtime::{Context, Result, Value, primitive::PrimitiveHint, to_number, unsupported};

// The interpreter's step limit cannot bound the allocation of a single shift
// or exponentiation. Check growing operations before asking for their result.
const MAX_RESULT_BITS: u64 = 8 * 1024 * 1024;

pub(in crate::runtime) fn value(value: BigInt) -> Value {
    Value::BigInt(Rc::new(value))
}

pub(in crate::runtime) fn literal(magnitude: &BigUint) -> Value {
    value(BigInt::from(magnitude.clone()))
}

pub(in crate::runtime) fn number(value: &BigInt) -> f64 {
    value.to_f64().unwrap_or_else(|| {
        if value.sign() == Sign::Minus {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }
    })
}

fn parse(text: &str) -> Option<BigInt> {
    let text =
        text.trim_matches(|ch: char| ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}'));
    if text.is_empty() {
        return Some(BigInt::ZERO);
    }
    let (text, digits, radix) = match text.as_bytes() {
        [b'0', b'x' | b'X', ..] => (&text[2..], &text[2..], 16),
        [b'0', b'o' | b'O', ..] => (&text[2..], &text[2..], 8),
        [b'0', b'b' | b'B', ..] => (&text[2..], &text[2..], 2),
        _ => (text, text.strip_prefix(['+', '-']).unwrap_or(text), 10),
    };
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
        return None;
    }
    BigInt::parse_bytes(text.as_bytes(), radix)
}

pub(in crate::runtime) fn convert(context: &mut Context, input: Value) -> Result<Value> {
    let input = context.to_primitive(input, Some(PrimitiveHint::Number))?;
    match input {
        bigint @ Value::BigInt(_) => Ok(bigint),
        Value::Bool(boolean) => Ok(value(BigInt::from(u8::from(boolean)))),
        Value::Number(number) if number.is_finite() && number.fract() == 0.0 => {
            Ok(value(BigInt::from_f64(number).expect("finite integer")))
        }
        Value::Number(_) => context.range_error("cannot convert a non-integer Number to BigInt"),
        Value::String(text) => match parse(&text) {
            Some(integer) => Ok(value(integer)),
            None => context.syntax_error("string is not a BigInt integer"),
        },
        Value::Utf16String(_) => context.syntax_error("string is not a BigInt integer"),
        Value::Symbol(_) => context.type_error("cannot convert Symbol to BigInt"),
        _ => context.type_error("cannot convert null or undefined to BigInt"),
    }
}

pub(in crate::runtime) fn to_bigint(context: &mut Context, input: Value) -> Result<Value> {
    let input = context.to_primitive(input, Some(PrimitiveHint::Number))?;
    if matches!(input, Value::Number(_)) {
        return context.type_error("cannot implicitly convert Number to BigInt");
    }
    convert(context, input)
}

pub(in crate::runtime) fn narrow(
    context: &mut Context,
    bits: Value,
    input: Value,
    signed: bool,
) -> Result<Value> {
    let width = context.coerce_number(bits)?.trunc();
    let width = if width.is_nan() { 0.0 } else { width };
    if !(0.0..=9_007_199_254_740_991.0).contains(&width) {
        return context.range_error("invalid BigInt bit width");
    }
    let width = width as u64;

    let Value::BigInt(integer) = to_bigint(context, input)? else {
        unreachable!("BigInt conversion returns a BigInt");
    };
    if width == 0 {
        return Ok(value(BigInt::ZERO));
    }
    let negative = integer.sign() == Sign::Minus;
    let fits = if signed {
        integer.bits() < width
            || (negative
                && integer.magnitude().trailing_zeros() == Some(width - 1)
                && integer.bits() == width)
    } else {
        !negative && integer.bits() <= width
    };
    if fits {
        return Ok(Value::BigInt(integer));
    }
    check_size(width)?;
    let modulus = BigInt::from(1) << width as usize;
    let residue = &*integer & (&modulus - 1u8);
    Ok(value(if signed && residue.bit(width - 1) {
        residue - modulus
    } else {
        residue
    }))
}

fn cmp_number(integer: &BigInt, number: f64) -> Option<Ordering> {
    if number.is_nan() {
        return None;
    }
    if number.is_infinite() {
        return Some(if number.is_sign_negative() {
            Ordering::Greater
        } else {
            Ordering::Less
        });
    }
    let truncated = BigInt::from_f64(number.trunc()).expect("finite integer");
    Some(integer.cmp(&truncated).then_with(|| {
        let fraction = number.fract();
        if fraction < 0.0 {
            Ordering::Greater
        } else if fraction > 0.0 {
            Ordering::Less
        } else {
            Ordering::Equal
        }
    }))
}

fn cmp_value(integer: &BigInt, other: &Value) -> Option<Ordering> {
    match other {
        Value::BigInt(other) => Some(integer.cmp(other)),
        Value::String(text) => parse(text).map(|other| integer.cmp(&other)),
        other => cmp_number(integer, to_number(other)),
    }
}

/// The caller dispatches here when at least one operand is a BigInt.
pub(in crate::runtime) fn compare(left: &Value, right: &Value) -> Option<Ordering> {
    match (left, right) {
        (Value::BigInt(left), _) => cmp_value(left, right),
        (_, Value::BigInt(right)) => cmp_value(right, left).map(Ordering::reverse),
        _ => unreachable!("BigInt comparison requires a BigInt operand"),
    }
}

pub(in crate::runtime) fn unary(context: &Context, op: &str, operand: &BigInt) -> Result<Value> {
    match op {
        "+" => context.type_error("unary + cannot convert BigInt to Number"),
        "-" => Ok(value(-operand)),
        "~" => Ok(value(!operand)),
        _ => unreachable!("BigInt unary numeric operator"),
    }
}

pub(in crate::runtime) fn arithmetic(
    context: &Context,
    op: &str,
    left: &Value,
    right: &Value,
) -> Result<Value> {
    let (Value::BigInt(left), Value::BigInt(right)) = (left, right) else {
        return context.type_error("cannot mix BigInt and Number operands");
    };
    let (left, right) = (&**left, &**right);
    let result = match op {
        "+" => left + right,
        "-" => left - right,
        "*" if left.is_zero() || right.is_zero() => BigInt::ZERO,
        "*" => {
            check_size(left.bits().saturating_add(right.bits()))?;
            left * right
        }
        "/" | "%" if right.is_zero() => return context.range_error("BigInt division by zero"),
        "/" => left / right,
        "%" => left % right,
        "**" => power(context, left, right)?,
        "&" => left & right,
        "|" => left | right,
        "^" => left ^ right,
        "<<" | ">>" => shift(left, right, op == "<<")?,
        ">>>" => return context.type_error("BigInt has no unsigned right shift"),
        _ => return unsupported(format!("BigInt operator {op}")),
    };
    Ok(value(result))
}

fn check_size(bits: u64) -> Result<()> {
    if bits > MAX_RESULT_BITS {
        return unsupported("BigInt result exceeds interpreter size limit");
    }
    Ok(())
}

fn power(context: &Context, base: &BigInt, exponent: &BigInt) -> Result<BigInt> {
    if exponent.sign() == Sign::Minus {
        return context.range_error("BigInt exponent must be non-negative");
    }
    if exponent.is_zero() {
        return Ok(BigInt::from(1));
    }
    if base.bits() <= 1 {
        return if base.sign() == Sign::Minus && !exponent.bit(0) {
            Ok(BigInt::from(1))
        } else {
            Ok(base.clone())
        };
    }
    let Ok(exponent) = u32::try_from(exponent) else {
        return unsupported("BigInt result exceeds interpreter size limit");
    };
    check_size(base.bits().saturating_mul(u64::from(exponent)))?;
    Ok(base.pow(exponent))
}

fn shift(value: &BigInt, count: &BigInt, left: bool) -> Result<BigInt> {
    if value.is_zero() {
        return Ok(BigInt::ZERO);
    }
    let leftward = left != (count.sign() == Sign::Minus);
    let count = u64::try_from(count.magnitude()).unwrap_or(u64::MAX);
    if leftward {
        check_size(value.bits().saturating_add(count))?;
        return Ok(value << count as usize);
    }
    if count >= value.bits() {
        return Ok(if value.sign() == Sign::Minus {
            BigInt::from(-1)
        } else {
            BigInt::ZERO
        });
    }
    Ok(value >> count as usize)
}
