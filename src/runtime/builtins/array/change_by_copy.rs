use super::{Array, Context, Result, SpliceArguments, Value, Vm, array_length, array_like};

pub(super) fn to_reversed(context: &mut Context, source: Value) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let result = Array::empty(array_length(context, length as f64)?);
    for (index, from) in (0..length).rev().enumerate() {
        let value = read_index(context, &source, from)?;
        result.set_index(index as u32, value);
    }
    Ok(context.attach_array_prototype(result))
}

pub(super) fn to_spliced(context: &mut Context, source: Value, args: Vec<Value>) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let SpliceArguments {
        start,
        delete_count,
        final_length,
        items,
    } = SpliceArguments::new(context, args, length)?;
    let result = Array::empty(array_length(context, final_length as f64)?);

    for index in 0..start {
        let value = read_index(context, &source, index)?;
        result.set_index(index as u32, value);
    }
    let mut index = start as u32;
    for value in items {
        context.tick()?;
        result.set_index(index, value);
        index += 1;
    }
    for from in start + delete_count..length {
        let value = read_index(context, &source, from)?;
        result.set_index(index, value);
        index += 1;
    }
    Ok(context.attach_array_prototype(result))
}

pub(super) fn with(context: &mut Context, source: Value, args: Vec<Value>) -> Result<Value> {
    let (source, length) = array_like(context, source)?;
    let mut args = args.into_iter();
    let index = args.next().unwrap_or(Value::Undefined);
    let replacement = args.next().unwrap_or(Value::Undefined);
    let relative = context.coerce_number(index)?.trunc();
    let actual = if relative < 0.0 {
        length as f64 + relative
    } else if relative.is_nan() {
        0.0
    } else {
        relative
    };
    if !(0.0..length as f64).contains(&actual) {
        return context.range_error("array index is outside the array");
    }
    let actual = actual as u64;
    let result = Array::empty(array_length(context, length as f64)?);
    for index in 0..length {
        let value = if index == actual {
            context.tick()?;
            replacement.clone()
        } else {
            read_index(context, &source, index)?
        };
        result.set_index(index as u32, value);
    }
    Ok(context.attach_array_prototype(result))
}

fn read_index(context: &mut Context, source: &Value, index: u64) -> Result<Value> {
    context.tick()?;
    if let Value::Array(array) = source
        && let Some(value) = array.regular_index(index as u32)
    {
        return Ok(value);
    }
    context.get(source, &index.to_string())
}
