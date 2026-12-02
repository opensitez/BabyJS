//! Value comparisons and binary operators.

use crate::runtime::{
    Context, PropertyKey, Result, Value, Vm, append_utf16, builtins::bigint, exponentiate,
    is_object, is_string, loose_eq, ordinary_object, to_number, to_uint32, unsupported,
    utf16_value,
};

impl Context {
    pub(in crate::runtime) fn same_value_zero(left: &Value, right: &Value) -> bool {
        Self::strict_eq(left, right)
            || matches!((left, right), (Value::Number(a), Value::Number(b)) if a.is_nan() && b.is_nan())
    }

    pub(in crate::runtime) fn binary_values(
        &self,
        op: &str,
        left: &Value,
        right: &Value,
    ) -> Result<Value> {
        if matches!(op, "===" | "!==") {
            return Ok(Value::Bool(Self::strict_eq(left, right) == (op == "===")));
        }
        if matches!(op, "==" | "!=") {
            return Ok(Value::Bool(loose_eq(left, right)? == (op == "==")));
        }
        if is_object(left) || is_object(right) {
            return unsupported("operator on an object");
        }
        if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
            return self.type_error("cannot convert Symbol for a binary operator");
        }
        if op == "+" && (is_string(left) || is_string(right)) {
            if matches!(left, Value::Utf16String(_)) || matches!(right, Value::Utf16String(_)) {
                let mut code_units = Vec::new();
                append_utf16(&mut code_units, left);
                append_utf16(&mut code_units, right);
                return Ok(utf16_value(code_units.into()));
            }
            return Ok(Value::String(format!("{left}{right}").into()));
        }
        let involves_bigint = matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_));
        if matches!(op, "<" | ">" | "<=" | ">=") {
            let ordering = match (left, right) {
                (Value::String(left), Value::String(right)) => {
                    Some(if left.is_ascii() && right.is_ascii() {
                        left.cmp(right)
                    } else {
                        left.encode_utf16().cmp(right.encode_utf16())
                    })
                }
                (Value::Utf16String(left), Value::Utf16String(right)) => Some(left.cmp(right)),
                (Value::Utf16String(left), Value::String(right)) => {
                    Some(left.iter().copied().cmp(right.encode_utf16()))
                }
                (Value::String(left), Value::Utf16String(right)) => {
                    Some(left.encode_utf16().cmp(right.iter().copied()))
                }
                _ if involves_bigint => bigint::compare(left, right),
                _ => to_number(left).partial_cmp(&to_number(right)),
            };
            return Ok(Value::Bool(ordering.is_some_and(|ordering| match op {
                "<" => ordering.is_lt(),
                ">" => ordering.is_gt(),
                "<=" => ordering.is_le(),
                _ => ordering.is_ge(),
            })));
        }
        if involves_bigint {
            return bigint::arithmetic(self, op, left, right);
        }
        let (a, b) = (to_number(left), to_number(right));
        Ok(match op {
            "+" => Value::Number(a + b),
            "-" => Value::Number(a - b),
            "*" => Value::Number(a * b),
            "/" => Value::Number(a / b),
            "%" => Value::Number(a % b),
            "**" => Value::Number(exponentiate(a, b)),
            "&" => Value::Number(f64::from((to_uint32(a) & to_uint32(b)) as i32)),
            "|" => Value::Number(f64::from((to_uint32(a) | to_uint32(b)) as i32)),
            "^" => Value::Number(f64::from((to_uint32(a) ^ to_uint32(b)) as i32)),
            "<<" => Value::Number(f64::from((to_uint32(a) as i32).wrapping_shl(to_uint32(b)))),
            ">>" => Value::Number(f64::from((to_uint32(a) as i32).wrapping_shr(to_uint32(b)))),
            ">>>" => Value::Number(f64::from(to_uint32(a).wrapping_shr(to_uint32(b)))),
            _ => return unsupported(format!("operator {op}")),
        })
    }

    pub(in crate::runtime) fn has_string_property(
        &mut self,
        target: &Value,
        key: &str,
    ) -> Result<bool> {
        if self.has_proxies && is_object(target) {
            let key = PropertyKey::String(key.into());
            if let Some(proxy) = self.proxy_on_property_path(target, &key)? {
                return self.proxy_has(&proxy, &key);
            }
        }
        if self.modules.has_deferred() {
            self.ensure_deferred_lookup(target, &PropertyKey::String(key.into()))?;
        }
        if let Value::Array(array) = target {
            self.initialize_array_realm(array);
            return Ok(array.get_property(key).is_some());
        }
        if let Value::Promise(promise) = target {
            let properties = promise
                .backing()
                .unwrap_or_else(|| self.promise_prototype());
            return Ok(properties.property(key).is_some());
        }
        if let Some(backing) = self.native_backing(target) {
            return Ok(backing.property(key).is_some());
        }
        let Some(object) = ordinary_object(target) else {
            return unsupported("in with a non-ordinary object");
        };
        Ok(object.property(key).is_some())
    }
}
