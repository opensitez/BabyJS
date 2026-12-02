use num_bigint::BigUint;

/// Format a finite nonzero number using the shortest radix representation
/// that rounds back to the original binary64 value.
pub(in crate::runtime) fn format(number: f64, radix: u32) -> String {
    let value = number.abs();
    // In this range no other integer falls in the binary64 rounding interval.
    if value.fract() == 0.0 && value <= 9_007_199_254_740_991.0 {
        let digits = BigUint::from(value as u64).to_str_radix(radix);
        return signed(number, &digits);
    }

    // Use units of half a subnormal's spacing so both rounding midpoints are
    // integers, including for subnormal numbers and at the overflow boundary.
    let bits = value.to_bits();
    let mut value = scaled(bits);
    let mut lower = (&value + scaled(bits - 1)) >> 1_u32;
    let mut upper = (&value + scaled(bits + 1)) >> 1_u32;
    let inclusive = bits & 1 == 0;
    let integral = &value >> 1075_u32;
    let mut exponent = if integral == BigUint::ZERO {
        0
    } else {
        integral.to_str_radix(radix).len() as i32
    };
    let mut spacing = BigUint::from(radix).pow(exponent as u32) << 1075_u32;

    // Each finer grid adds a significant digit. The first grid intersecting
    // the rounding interval gives the shortest representation. Only the
    // two grid points adjacent to the exact value can be closest.
    loop {
        let floor = &value / &spacing;
        let below = &floor * &spacing;
        let above = &below + &spacing;
        let floor_valid = below > lower || (inclusive && below == lower);
        let ceil_valid = above < upper || (inclusive && above == upper);
        if floor_valid || ceil_valid {
            let use_ceil = if !floor_valid {
                true
            } else if ceil_valid {
                let down = &value - below;
                let up = above - &value;
                up < down || (up == down && floor.bit(0))
            } else {
                false
            };
            let digits = if use_ceil { floor + 1_u8 } else { floor }.to_str_radix(radix);
            return render(number, &digits, exponent);
        }

        if exponent > 0 {
            spacing /= radix;
        } else {
            value *= radix;
            lower *= radix;
            upper *= radix;
        }
        exponent -= 1;
    }
}

/// Decode positive binary64 bits in units of 2^-1075.
pub(in crate::runtime) fn scaled(bits: u64) -> BigUint {
    let exponent = (bits >> 52) as u32;
    let mantissa = bits & ((1_u64 << 52) - 1);
    let significand = if exponent == 0 {
        mantissa
    } else {
        mantissa | (1_u64 << 52)
    };
    BigUint::from(significand) << exponent.max(1)
}

fn signed(number: f64, digits: &str) -> String {
    let mut result = String::new();
    if number.is_sign_negative() {
        result.push('-');
    }
    result.push_str(digits);
    result
}

fn render(number: f64, digits: &str, exponent: i32) -> String {
    if exponent >= 0 {
        let mut result = signed(number, digits);
        result.extend(std::iter::repeat_n('0', exponent as usize));
        return result;
    }
    let fraction = exponent.unsigned_abs() as usize;
    if fraction >= digits.len() {
        let mut result = signed(number, "0.");
        result.extend(std::iter::repeat_n('0', fraction - digits.len()));
        result.push_str(digits);
        result
    } else {
        let point = digits.len() - fraction;
        let mut result = signed(number, &digits[..point]);
        result.push('.');
        result.push_str(&digits[point..]);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::format;

    #[test]
    fn radix_rounding_handles_binary64_edges() {
        assert_eq!(format(-0.5, 2), "-0.1");
        assert_eq!(format(0.1, 16), "0.1999999999999a");
        assert_eq!(
            format(f64::from_bits(1), 2),
            format!("0.{}1", "0".repeat(1073))
        );
        assert_eq!(
            format(f64::MAX, 2),
            format!("{}{}", "1".repeat(53), "0".repeat(971))
        );
    }
}
