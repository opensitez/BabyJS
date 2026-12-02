use std::{cell::Cell, collections::hash_map::RandomState, hash::BuildHasher, rc::Rc};

use num_bigint::{BigInt, Sign};
use num_traits::ToPrimitive;

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value, object::PropertyDescriptor,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum MathBuiltin {
    Abs,
    Acos,
    Acosh,
    Asin,
    Asinh,
    Atan,
    Atanh,
    Atan2,
    Cbrt,
    Ceil,
    Clz32,
    Cos,
    Cosh,
    Exp,
    Expm1,
    Floor,
    Fround,
    F16Round,
    Hypot,
    Imul,
    Log,
    Log1p,
    Log10,
    Log2,
    Max,
    Min,
    Pow,
    Random,
    Round,
    Sign,
    Sin,
    Sinh,
    Sqrt,
    SumPrecise,
    Tan,
    Tanh,
    Trunc,
}

impl MathBuiltin {
    const METHODS: &'static [(Self, &'static str)] = &[
        (Self::Abs, "abs"),
        (Self::Acos, "acos"),
        (Self::Acosh, "acosh"),
        (Self::Asin, "asin"),
        (Self::Asinh, "asinh"),
        (Self::Atan, "atan"),
        (Self::Atanh, "atanh"),
        (Self::Atan2, "atan2"),
        (Self::Cbrt, "cbrt"),
        (Self::Ceil, "ceil"),
        (Self::Clz32, "clz32"),
        (Self::Cos, "cos"),
        (Self::Cosh, "cosh"),
        (Self::Exp, "exp"),
        (Self::Expm1, "expm1"),
        (Self::Floor, "floor"),
        (Self::Fround, "fround"),
        (Self::F16Round, "f16round"),
        (Self::Hypot, "hypot"),
        (Self::Imul, "imul"),
        (Self::Log, "log"),
        (Self::Log1p, "log1p"),
        (Self::Log10, "log10"),
        (Self::Log2, "log2"),
        (Self::Max, "max"),
        (Self::Min, "min"),
        (Self::Pow, "pow"),
        (Self::Random, "random"),
        (Self::Round, "round"),
        (Self::Sign, "sign"),
        (Self::Sin, "sin"),
        (Self::Sinh, "sinh"),
        (Self::Sqrt, "sqrt"),
        (Self::SumPrecise, "sumPrecise"),
        (Self::Tan, "tan"),
        (Self::Tanh, "tanh"),
        (Self::Trunc, "trunc"),
    ];

    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        let length = match self {
            Self::Random => 0,
            Self::Atan2 | Self::Hypot | Self::Imul | Self::Max | Self::Min | Self::Pow => 2,
            _ => 1,
        };
        (Self::METHODS[self as usize].1, length)
    }

    pub(in crate::runtime) fn call(self, context: &mut Context, arguments: Vec<Value>) -> Result<Value> {
        if self == Self::Random {
            return Ok(Value::Number(random(context)));
        }
        if matches!(self, Self::Max | Self::Min | Self::Hypot) {
            return self.variadic(context, arguments).map(Value::Number);
        }
        let mut args = arguments.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        if self == Self::SumPrecise {
            return sum_precise(context, &first).map(Value::Number);
        }
        let number = context.coerce_number(first)?;
        let result = match self {
            Self::Atan2 | Self::Imul | Self::Pow => {
                let second = context.coerce_number(args.next().unwrap_or(Value::Undefined))?;
                match self {
                    Self::Atan2 => number.atan2(second),
                    Self::Imul => f64::from(
                        crate::runtime::to_uint32(number).wrapping_mul(crate::runtime::to_uint32(second)) as i32,
                    ),
                    Self::Pow => crate::runtime::exponentiate(number, second),
                    _ => unreachable!(),
                }
            }
            Self::Abs => number.abs(),
            Self::Acos => number.acos(),
            Self::Acosh => number.acosh(),
            Self::Asin => number.asin(),
            Self::Asinh => number.asinh(),
            Self::Atan => number.atan(),
            // Evaluate the positive half to avoid cancellation near -1.
            Self::Atanh => number.abs().atanh().copysign(number),
            Self::Cbrt => number.cbrt(),
            Self::Ceil => number.ceil(),
            Self::Clz32 => f64::from(crate::runtime::to_uint32(number).leading_zeros()),
            Self::Cos => number.cos(),
            Self::Cosh => number.cosh(),
            Self::Exp => number.exp(),
            Self::Expm1 => number.exp_m1(),
            Self::Floor => number.floor(),
            Self::Fround => f64::from(number as f32),
            Self::F16Round => {
                crate::runtime::builtins::data_view::float16_number(crate::runtime::builtins::data_view::float16_bits(number))
            }
            Self::Log => number.ln(),
            Self::Log1p => number.ln_1p(),
            Self::Log10 => number.log10(),
            Self::Log2 => number.log2(),
            Self::Round => round(number),
            Self::Sign => {
                if number == 0.0 {
                    number
                } else {
                    number.signum()
                }
            }
            Self::Sin => number.sin(),
            Self::Sinh => number.sinh(),
            Self::Sqrt => number.sqrt(),
            Self::Tan => number.tan(),
            Self::Tanh => number.tanh(),
            Self::Trunc => number.trunc(),
            Self::Random | Self::Max | Self::Min | Self::Hypot | Self::SumPrecise => unreachable!(),
        };
        Ok(Value::Number(result))
    }

    fn variadic(self, context: &mut Context, arguments: Vec<Value>) -> Result<f64> {
        let mut result = match self {
            Self::Max => f64::NEG_INFINITY,
            Self::Min => f64::INFINITY,
            Self::Hypot => 0.0,
            _ => unreachable!(),
        };
        let mut saw_nan = false;
        let mut saw_infinite = false;
        for argument in arguments {
            let number = context.coerce_number(argument)?;
            saw_nan |= number.is_nan();
            saw_infinite |= number.is_infinite();
            if number.is_nan() {
                continue;
            }
            match self {
                Self::Max if number.total_cmp(&result).is_gt() => result = number,
                Self::Min if number.total_cmp(&result).is_lt() => result = number,
                Self::Hypot => result = result.hypot(number),
                _ => {}
            }
        }
        Ok(if saw_nan && !(self == Self::Hypot && saw_infinite) {
            f64::NAN
        } else {
            result
        })
    }
}

const FRACTION_BITS: u64 = 52;
const FRACTION_MASK: u64 = (1 << FRACTION_BITS) - 1;
const EXPONENT_MASK: u64 = 0x7ff;

fn sum_precise(context: &mut Context, iterable: &Value) -> Result<f64> {
    let mut iterator = context.synchronous_iterator(iterable)?;
    let mut total = BigInt::ZERO;
    let mut nonfinite = None;
    let mut minus_zero = true;
    let mut count = 0_u64;
    while let Some(item) = context.next_loop_item(&mut iterator)? {
        context.tick()?;
        if count == (1_u64 << 53) - 1 {
            let error = context.range_error("too many values to sum");
            return context.finish_iteration(&mut iterator, error);
        }
        count += 1;
        let Value::Number(number) = item else {
            let error = context.type_error("Math.sumPrecise requires Number values");
            return context.finish_iteration(&mut iterator, error);
        };
        if !number.is_finite() {
            nonfinite = Some(nonfinite.map_or(number, |previous| previous + number));
            continue;
        }
        if nonfinite.is_some() || number.to_bits() == (-0.0_f64).to_bits() {
            continue;
        }
        minus_zero = false;
        let bits = number.to_bits();
        let exponent = (bits >> FRACTION_BITS) & EXPONENT_MASK;
        let mut significand = bits & FRACTION_MASK;
        if exponent != 0 {
            significand |= 1 << FRACTION_BITS;
        }
        // Count units of 2^-1074, the smallest positive binary64 value.
        let term = BigInt::from(significand) << exponent.saturating_sub(1) as usize;
        if number.is_sign_negative() {
            total -= term;
        } else {
            total += term;
        }
    }
    Ok(nonfinite.unwrap_or_else(|| if minus_zero { -0.0 } else { round_sum(&total) }))
}

fn round_sum(total: &BigInt) -> f64 {
    let magnitude = total.magnitude();
    let sign = if total.sign() == Sign::Minus {
        1_u64 << 63
    } else {
        0
    };
    if magnitude.bits() <= FRACTION_BITS {
        return f64::from_bits(sign | magnitude.to_u64().unwrap());
    }
    let mut shift = magnitude.bits() - FRACTION_BITS - 1;
    let mut significand = (magnitude >> shift as usize).to_u64().unwrap();
    if shift > 0 && magnitude.bit(shift - 1) {
        let above_half = magnitude
            .trailing_zeros()
            .is_some_and(|zeros| zeros < shift - 1);
        if above_half || significand & 1 != 0 {
            significand += 1;
            if significand > (FRACTION_MASK << 1 | 1) {
                significand >>= 1;
                shift += 1;
            }
        }
    }
    let exponent = shift + 1;
    if exponent >= EXPONENT_MASK {
        return f64::from_bits(sign | (EXPONENT_MASK << FRACTION_BITS));
    }
    f64::from_bits(sign | (exponent << FRACTION_BITS) | (significand & FRACTION_MASK))
}

fn round(number: f64) -> f64 {
    if number == number.trunc() || number.is_nan() {
        return number;
    }
    let lower = number.floor();
    let rounded = if number - lower < 0.5 {
        lower
    } else {
        lower + 1.0
    };
    if rounded == 0.0 {
        rounded.copysign(number)
    } else {
        rounded
    }
}

fn random(context: &Context) -> f64 {
    let state = context
        .math_random_state
        .get_or_init(|| Cell::new(RandomState::new().hash_one(0_u8)));
    // SplitMix64 keeps a separate stream in each realm.
    let sequence = state.get().wrapping_add(0x9e3779b97f4a7c15);
    state.set(sequence);
    let mixed = (sequence ^ (sequence >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d049bb133111eb);
    ((mixed ^ (mixed >> 31)) >> 11) as f64 * (1.0 / (1_u64 << 53) as f64)
}

pub(in crate::runtime) fn object(context: &Context) -> Rc<Object> {
    let math = context.ordinary_object();
    for &(method, name) in MathBuiltin::METHODS {
        math.define(name.into(), NativeFunction::math(method), false);
    }
    for (name, value) in [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ] {
        math.define_frozen(name.into(), Value::Number(value), false);
    }
    math.apply_symbol_descriptor(
        Symbol::to_string_tag(),
        PropertyDescriptor {
            value: Some(Value::String("Math".into())),
            configurable: Some(true),
            ..Default::default()
        },
        true,
    );
    math
}
