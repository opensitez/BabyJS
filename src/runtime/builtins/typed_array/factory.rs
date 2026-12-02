use super::{
    Access, Context, Result, Symbol, Value, array_like, create_from_constructor, iterator_values,
    require_view,
};
use crate::{Vm, runtime::class::is_superclass_constructor};

pub(super) fn from(context: &mut Context, constructor: Value, args: Vec<Value>) -> Result<Value> {
    if !is_superclass_constructor(&constructor) {
        return context.type_error("TypedArray.from receiver must be a constructor");
    }
    let mut args = args.into_iter();
    let source = args.next().unwrap_or(Value::Undefined);
    let mapper = args.next().unwrap_or(Value::Undefined);
    let receiver = args.next().unwrap_or(Value::Undefined);
    if !matches!(mapper, Value::Undefined) && !mapper.is_callable() {
        return context.type_error("TypedArray.from mapper must be callable");
    }
    let method = context.get_symbol(&source, &Symbol::iterator())?;
    let (length, mut source) = if Context::nullish(&method) {
        let (source, length) = array_like(context, source)?;
        (length, Source::ArrayLike(source))
    } else {
        let values = iterator_values(context, &source, method)?;
        (values.len() as u64, Source::Values(values.into_iter()))
    };
    let returned = create_from_constructor(
        context,
        &constructor,
        vec![Value::Number(length as f64)],
        Access::Write,
    )?;
    let target = require_view(context, &returned)?;
    for index in 0..length {
        context.tick()?;
        let value = match &mut source {
            Source::ArrayLike(object) => context.get(object, &index.to_string())?,
            Source::Values(values) => values.next().expect("captured values match source length"),
        };
        let value = if matches!(mapper, Value::Undefined) {
            value
        } else {
            Vm::call(
                context,
                &mapper,
                receiver.clone(),
                vec![value, Value::Number(index as f64)],
            )?
        };
        target.set_element(context, index as f64, value)?;
    }
    Ok(returned)
}

enum Source {
    ArrayLike(Value),
    Values(std::vec::IntoIter<Value>),
}

pub(super) fn of(context: &mut Context, constructor: Value, values: Vec<Value>) -> Result<Value> {
    if !is_superclass_constructor(&constructor) {
        return context.type_error("TypedArray.of receiver must be a constructor");
    }
    let length = values.len();
    let returned = create_from_constructor(
        context,
        &constructor,
        vec![Value::Number(length as f64)],
        Access::Write,
    )?;
    let target = require_view(context, &returned)?;
    for (index, value) in values.into_iter().enumerate() {
        context.tick()?;
        target.set_element(context, index as f64, value)?;
    }
    Ok(returned)
}
