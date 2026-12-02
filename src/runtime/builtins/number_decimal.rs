use num_bigint::BigUint;
use std::fmt::Write;

use crate::runtime::{Context, Result, Value};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum DecimalFormat {
    Fixed,
    Exponential,
    Precision,
}

impl DecimalFormat {
    pub(in crate::runtime) const ALL: [Self; 3] = [Self::Fixed, Self::Exponential, Self::Precision];

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Fixed => "toFixed",
            Self::Exponential => "toExponential",
            Self::Precision => "toPrecision",
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        digits: Value,
    ) -> Result<Value> {
        let value = match &receiver {
            Value::Object(object) => object.boxed_value().unwrap_or(&Value::Undefined),
            _ => &receiver,
        };
        let Value::Number(number) = *value else {
            return context.type_error("Number formatting requires a Number receiver");
        };
        let omitted = matches!(digits, Value::Undefined);
        if self == Self::Precision && omitted {
            return Ok(Value::String(crate::num_to_str(number).into()));
        }
        let count = context.coerce_number(digits)?.trunc();
        let count = if count.is_nan() { 0.0 } else { count };
        if self != Self::Fixed && !number.is_finite() {
            return Ok(Value::String(crate::num_to_str(number).into()));
        }
        let minimum = if self == Self::Precision { 1.0 } else { 0.0 };
        if !(minimum..=100.0).contains(&count) {
            return context.range_error("number formatting digit count is out of range");
        }
        if !number.is_finite() || (self == Self::Fixed && number.abs() >= 1e21) {
            return Ok(Value::String(crate::num_to_str(number).into()));
        }
        let count = count as i32;
        let sign = if number < 0.0 { "-" } else { "" };
        let magnitude = number.abs();
        if self == Self::Fixed {
            let digits = BinaryDecimal::new(magnitude)
                .rounded_at(-count)
                .to_str_radix(10);
            return Ok(Value::String(
                render_fixed(sign, &digits, digits.len() as i32 - count).into(),
            ));
        }
        let (shortest, exponent) = shortest(magnitude);
        let (digits, exponent) = if omitted {
            (shortest, exponent)
        } else {
            let precision = if self == Self::Exponential {
                count + 1
            } else {
                count
            };
            if magnitude == 0.0 {
                ("0".repeat(precision as usize), 0)
            } else {
                let exact = BinaryDecimal::new(magnitude);
                let exponent = exact.normalized_exponent(exponent);
                let mut digits = exact.rounded_at(exponent - precision + 1).to_str_radix(10);
                if digits.len() > precision as usize {
                    digits.pop();
                    (digits, exponent + 1)
                } else {
                    (digits, exponent)
                }
            }
        };
        let text = if self == Self::Exponential || exponent < -6 || exponent >= count {
            render_exponential(sign, &digits, exponent)
        } else {
            render_fixed(sign, &digits, exponent + 1)
        };
        Ok(Value::String(text.into()))
    }
}

struct BinaryDecimal {
    numerator: BigUint,
    denominator: BigUint,
}

impl BinaryDecimal {
    fn new(magnitude: f64) -> Self {
        Self {
            numerator: crate::runtime::builtins::number_radix::scaled(magnitude.to_bits()),
            denominator: BigUint::from(1_u8) << 1075_u32,
        }
    }

    fn units_at(&self, exponent: i32) -> (BigUint, BigUint) {
        let power = BigUint::from(10_u8).pow(exponent.unsigned_abs());
        if exponent < 0 {
            (&self.numerator * power, self.denominator.clone())
        } else {
            (self.numerator.clone(), &self.denominator * power)
        }
    }

    fn normalized_exponent(&self, estimate: i32) -> i32 {
        // A shortest round-trippable decimal can lie exactly at the next
        // power of ten, even if the binary64 value is just below it.
        let (numerator, denominator) = self.units_at(estimate);
        estimate - i32::from(numerator < denominator)
    }

    fn rounded_at(&self, exponent: i32) -> BigUint {
        let (numerator, denominator) = self.units_at(exponent);
        // Decimal formatting chooses the larger magnitude at an exact tie.
        (numerator + (&denominator >> 1_u32)) / denominator
    }
}

fn shortest(magnitude: f64) -> (String, i32) {
    if magnitude == 0.0 {
        return ("0".into(), 0);
    }
    let mut buffer = ryu::Buffer::new();
    let decimal = buffer.format_finite(magnitude);
    let (significand, exponent) = decimal.split_once('e').unwrap_or((decimal, "0"));
    let exponent = exponent.parse::<i32>().expect("decimal exponent");
    let point = significand.find('.').unwrap_or(significand.len());
    let digits: String = significand.chars().filter(|ch| *ch != '.').collect();
    let unpadded = digits.trim_start_matches('0');
    let leading_zeros = digits.len() - unpadded.len();
    (
        unpadded.trim_end_matches('0').into(),
        exponent + point as i32 - leading_zeros as i32 - 1,
    )
}

fn render_exponential(sign: &str, digits: &str, exponent: i32) -> String {
    let mut text = String::from(sign);
    text.push_str(&digits[..1]);
    if digits.len() > 1 {
        text.push('.');
        text.push_str(&digits[1..]);
    }
    write!(&mut text, "e{exponent:+}").expect("writing to String");
    text
}

fn render_fixed(sign: &str, digits: &str, point: i32) -> String {
    let mut text = String::from(sign);
    if point <= 0 {
        text.push_str("0.");
        text.extend(std::iter::repeat_n('0', point.unsigned_abs() as usize));
        text.push_str(digits);
    } else {
        let point = point as usize;
        let split = point.min(digits.len());
        text.push_str(&digits[..split]);
        if point < digits.len() {
            text.push('.');
            text.push_str(&digits[split..]);
        } else {
            text.extend(std::iter::repeat_n('0', point - split));
        }
    }
    text
}
