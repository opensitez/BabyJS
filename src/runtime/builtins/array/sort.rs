use std::cmp::Ordering;

use crate::runtime::string_units;

use super::{
    Array, Context, Result, Value, Vm, array_length, array_like,
    callback::{ElementAccess, next_element, own_array_index},
    delete_array_like_index, set_array_like_property,
};

pub(super) fn sort(
    context: &mut Context,
    source: Value,
    comparator: Value,
    copy: bool,
) -> Result<Value> {
    let comparator = match comparator {
        Value::Undefined => None,
        value if value.is_callable() => Some(value),
        _ => return context.type_error("array sort comparator must be callable"),
    };
    let (source, length) = array_like(context, source)?;
    let result = if copy {
        let length = array_length(context, length as f64)?;
        Some(Array::empty(length))
    } else {
        None
    };

    let mut values = Vec::new();
    let mut positions = 0..length;
    let access = if copy {
        ElementAccess::Get
    } else {
        ElementAccess::HasThenGet
    };
    while let Some((_, value)) = next_element(context, &source, &mut positions, false, access)? {
        values.push(value);
    }
    let order = stable_order(values.len(), |left, right| {
        compare(context, comparator.as_ref(), &values[left], &values[right])
    })?;

    if let Some(array) = result {
        for (index, from) in order.into_iter().enumerate() {
            context.tick()?;
            array.set_index(index as u32, values[from].clone());
        }
        return Ok(context.attach_array_prototype(array));
    }

    let last = order.len() as u64;
    for (index, from) in order.into_iter().enumerate() {
        context.tick()?;
        set_array_like_property(
            context,
            &source,
            index.to_string().into(),
            values[from].clone(),
        )?;
    }
    if let Value::Array(array) = &source {
        let mut remaining = last as u32..length as u32;
        while let Some(index) = own_array_index(array, remaining.clone(), false) {
            context.tick()?;
            delete_array_like_index(context, &source, u64::from(index))?;
            remaining.start = index + 1;
        }
    } else {
        for index in last..length {
            context.tick()?;
            delete_array_like_index(context, &source, index)?;
        }
    }
    Ok(source)
}

pub(in crate::runtime) fn stable_order(
    length: usize,
    mut compare: impl FnMut(usize, usize) -> Result<Ordering>,
) -> Result<Vec<usize>> {
    let mut order: Vec<_> = (0..length).collect();
    if length < 2 {
        return Ok(order);
    }
    // A fallible merge never needs a total ordering from user JavaScript.
    // Sorting indexes also avoids cloning captured values on every pass.
    let mut scratch = vec![0; length];
    let mut width = 1usize;
    while width < length {
        let span = width.saturating_mul(2);
        for start in (0..length).step_by(span) {
            let middle = start.saturating_add(width).min(length);
            let end = start.saturating_add(span).min(length);
            let (mut left, mut right) = (start, middle);
            for destination in &mut scratch[start..end] {
                let take_left = left < middle
                    && (right == end || compare(order[left], order[right])? != Ordering::Greater);
                *destination = if take_left {
                    let index = order[left];
                    left += 1;
                    index
                } else {
                    let index = order[right];
                    right += 1;
                    index
                };
            }
        }
        std::mem::swap(&mut order, &mut scratch);
        width = span;
    }
    Ok(order)
}

fn compare(
    context: &mut Context,
    comparator: Option<&Value>,
    left: &Value,
    right: &Value,
) -> Result<Ordering> {
    context.tick()?;
    Ok(match (left, right) {
        (Value::Undefined, Value::Undefined) => Ordering::Equal,
        (Value::Undefined, _) => Ordering::Greater,
        (_, Value::Undefined) => Ordering::Less,
        (left, right) => {
            if let Some(comparator) = comparator {
                let result = Vm::call(
                    context,
                    comparator,
                    Value::Undefined,
                    vec![left.clone(), right.clone()],
                )?;
                context
                    .coerce_number(result)?
                    .partial_cmp(&0.0)
                    .unwrap_or(Ordering::Equal)
            } else {
                let left = context.coerce_string_value(left.clone())?;
                let right = context.coerce_string_value(right.clone())?;
                string_units(&left)
                    .expect("string coercion result")
                    .cmp(string_units(&right).expect("string coercion result"))
            }
        }
    })
}
