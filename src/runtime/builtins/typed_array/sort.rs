use std::cmp::Ordering;

use crate::{Vm, runtime::array::sort::stable_order};

use super::{Context, Result, TypedArray, Value, require_view};

impl TypedArray {
    pub(super) fn sort(
        &self,
        context: &mut Context,
        receiver: &Value,
        comparator: Value,
        copy: bool,
    ) -> Result<Value> {
        let comparator = match comparator {
            Value::Undefined => None,
            function if function.is_callable() => Some(function),
            _ => return context.type_error("typed array sort comparator must be callable"),
        };
        let length = if copy {
            self.valid_length(context)?
        } else {
            self.valid_writable_length(context)?
        };
        let target = if copy {
            self.create_same_type(context, length)?
        } else {
            receiver.clone()
        };
        let target_view = require_view(context, &target)?;
        let buffer = self.buffer_object();
        let bytes = Self::backing(&buffer).borrow_bytes(context)?;
        let offset = self.byte_offset as usize;
        let element_size = self.element.size();
        let mut elements = Vec::with_capacity(length as usize);
        for index in 0..length as usize {
            context.tick()?;
            let bits = self.element_bits(&bytes, offset + index * element_size);
            elements.push((bits, self.element.decode(bits)));
        }
        drop(bytes);
        let order = stable_order(elements.len(), |left, right| {
            compare(
                context,
                comparator.as_ref(),
                &elements[left].1,
                &elements[right].1,
            )
        })?;
        for (index, from) in order.into_iter().enumerate() {
            context.tick()?;
            target_view.set_bits(index as f64, elements[from].0);
        }
        Ok(target)
    }
}

fn compare(
    context: &mut Context,
    comparator: Option<&Value>,
    left: &Value,
    right: &Value,
) -> Result<Ordering> {
    context.tick()?;
    if let Some(comparator) = comparator {
        let result = Vm::call(
            context,
            comparator,
            Value::Undefined,
            vec![left.clone(), right.clone()],
        )?;
        return Ok(context
            .coerce_number(result)?
            .partial_cmp(&0.0)
            .unwrap_or(Ordering::Equal));
    }
    Ok(match (left, right) {
        (Value::Number(left), Value::Number(right)) => match (left.is_nan(), right.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => left.total_cmp(right),
        },
        (Value::BigInt(left), Value::BigInt(right)) => left.cmp(right),
        _ => unreachable!("typed array elements have a uniform content type"),
    })
}
