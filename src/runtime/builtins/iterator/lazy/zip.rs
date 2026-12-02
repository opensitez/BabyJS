use crate::{
    Vm,
    runtime::{Context, LoopItems, Object, PropertyKey, Result, Value, is_object, string_units},
};

use super::{Frame, Work, create_helper, next, visit_iterator_values};

#[derive(Clone, Copy, Eq, PartialEq)]
enum Mode {
    Shortest,
    Longest,
    Strict,
}

pub(super) struct ZipFrame {
    iterators: Vec<Option<LoopItems>>,
    keys: Option<Vec<PropertyKey>>,
    mode: Mode,
    padding: Vec<Value>,
}

pub(in crate::runtime::builtins::iterator) fn create(
    context: &mut Context,
    arguments: Vec<Value>,
    keyed: bool,
) -> Result<Value> {
    let mut arguments = arguments.into_iter();
    let input = arguments.next().unwrap_or(Value::Undefined);
    if !is_object(&input) {
        return context.type_error("Iterator.zip inputs must be objects");
    }
    let options = arguments.next().unwrap_or(Value::Undefined);
    let (mode, padding_option) = read_options(context, options)?;
    let mut iterators = Vec::new();
    let keys = if keyed {
        let keys = collect_keyed_iterators(context, &input, &mut iterators)
            .or_else(|error| close_all(context, &mut iterators, Err(error)))?;
        Some(keys)
    } else {
        collect_iterators(context, &input, &mut iterators)?;
        None
    };
    let padding = if mode == Mode::Longest {
        read_padding(context, padding_option, keys.as_deref(), iterators.len())
            .or_else(|error| close_all(context, &mut iterators, Err(error)))?
    } else {
        Vec::new()
    };
    Ok(create_helper(
        context,
        Frame(Work::Zip(ZipFrame {
            iterators,
            keys,
            mode,
            padding,
        })),
    ))
}

fn read_options(context: &mut Context, options: Value) -> Result<(Mode, Value)> {
    if matches!(options, Value::Undefined) {
        return Ok((Mode::Shortest, Value::Undefined));
    }
    if !is_object(&options) {
        return context.type_error("Iterator.zip options must be an object");
    }
    let option = context.get(&options, "mode")?;
    let mode = if matches!(option, Value::Undefined) {
        Mode::Shortest
    } else {
        let Some(units) = string_units(&option) else {
            return context.type_error("invalid Iterator.zip mode");
        };
        let mode = [
            ("shortest", Mode::Shortest),
            ("longest", Mode::Longest),
            ("strict", Mode::Strict),
        ]
        .into_iter()
        .find_map(|(name, mode)| units.clone().eq(name.encode_utf16()).then_some(mode));
        let Some(mode) = mode else {
            return context.type_error("invalid Iterator.zip mode");
        };
        mode
    };
    let padding = if mode == Mode::Longest {
        let padding = context.get(&options, "padding")?;
        if !matches!(padding, Value::Undefined) && !is_object(&padding) {
            return context.type_error("Iterator.zip padding must be an object");
        }
        padding
    } else {
        Value::Undefined
    };
    Ok((mode, padding))
}

fn collect_iterators(
    context: &mut Context,
    input: &Value,
    iterators: &mut Vec<Option<LoopItems>>,
) -> Result<()> {
    let mut input = context.synchronous_iterator(input)?;
    while let Some(value) =
        next(context, &mut input).or_else(|error| close_all(context, iterators, Err(error)))?
    {
        match context.flattenable_iterator(value, false) {
            Ok(iterator) => iterators.push(Some(iterator)),
            Err(error) => {
                let completion = close_all(context, iterators, Err(error));
                return context.finish_iteration(&mut input, completion);
            }
        }
    }
    Ok(())
}

fn collect_keyed_iterators(
    context: &mut Context,
    input: &Value,
    iterators: &mut Vec<Option<LoopItems>>,
) -> Result<Vec<PropertyKey>> {
    context.ensure_deferred_own(input, None)?;
    let mut keys = Vec::new();
    for key in context.proxy_own_keys(input)? {
        context.tick()?;
        let property = context.proxy_target_property(input, &key)?;
        if !property.is_some_and(|property| property.enumerable) {
            continue;
        }
        let value = context.get_key(input, &key)?;
        if !matches!(value, Value::Undefined) {
            iterators.push(Some(context.flattenable_iterator(value, false)?));
            keys.push(key);
        }
    }
    Ok(keys)
}

fn read_padding(
    context: &mut Context,
    option: Value,
    keys: Option<&[PropertyKey]>,
    count: usize,
) -> Result<Vec<Value>> {
    if matches!(option, Value::Undefined) {
        return Ok(vec![Value::Undefined; count]);
    }
    if let Some(keys) = keys {
        return keys
            .iter()
            .map(|key| context.get_key(&option, key))
            .collect();
    }
    let mut iterator = context.synchronous_iterator(&option)?;
    let mut padding = Vec::with_capacity(count);
    while padding.len() < count {
        let Some(value) = next(context, &mut iterator)? else {
            break;
        };
        padding.push(value);
    }
    context.finish_iteration(&mut iterator, Ok(()))?;
    padding.resize(count, Value::Undefined);
    Ok(padding)
}

fn close_all<T>(
    context: &mut Context,
    iterators: &mut [Option<LoopItems>],
    mut completion: Result<T>,
) -> Result<T> {
    for iterator in iterators.iter_mut().rev().flatten() {
        completion = context.finish_iteration(iterator, completion);
    }
    completion
}

fn iterator_done(context: &mut Context, iterator: &LoopItems) -> Result<bool> {
    let LoopItems::Protocol { iterator, next, .. } = iterator else {
        unreachable!("zip only stores protocol iterators");
    };
    context.tick()?;
    let result = Vm::call(context, next, iterator.clone(), Vec::new())?;
    if !is_object(&result) {
        return context.type_error("iterator result must be an object");
    }
    // Strict zip only checks whether the remaining iterators are finished.
    Ok(Context::truthy(&context.get(&result, "done")?))
}

impl ZipFrame {
    pub(super) fn visit_values(&self, visit: &mut impl FnMut(&Value)) {
        for iterator in self.iterators.iter().flatten() {
            visit_iterator_values(iterator, visit);
        }
        for value in &self.padding {
            visit(value);
        }
    }

    pub(super) fn close(mut self, context: &mut Context) -> Result<()> {
        close_all(context, &mut self.iterators, Ok(()))
    }

    pub(super) fn next(&mut self, context: &mut Context) -> Result<Option<Value>> {
        let mut results = Vec::with_capacity(self.iterators.len());
        let mut any_value = false;
        for index in 0..self.iterators.len() {
            let result = self.iterators[index]
                .as_mut()
                .map(|iterator| next(context, iterator));
            match result {
                Some(Ok(Some(value))) => {
                    any_value = true;
                    results.push(value);
                }
                Some(Err(error)) => {
                    self.iterators[index] = None;
                    return close_all(context, &mut self.iterators, Err(error));
                }
                Some(Ok(None)) => {
                    self.iterators[index] = None;
                    match self.mode {
                        Mode::Shortest => return close_all(context, &mut self.iterators, Ok(None)),
                        Mode::Strict if index == 0 => return self.finish_strict(context),
                        Mode::Strict => return self.length_mismatch(context),
                        Mode::Longest => results.push(self.padding[index].clone()),
                    }
                }
                None => results.push(self.padding[index].clone()),
            }
        }
        if !any_value {
            return Ok(None);
        }
        let row = if let Some(keys) = &self.keys {
            let row = Object::with_prototype(None);
            for (key, value) in keys.iter().cloned().zip(results) {
                row.define_key(key, value, true);
            }
            Value::Object(row)
        } else {
            context.create_array(results)
        };
        Ok(Some(row))
    }

    fn length_mismatch(&mut self, context: &mut Context) -> Result<Option<Value>> {
        let error = context.type_error("Iterator.zip inputs have different lengths");
        close_all(context, &mut self.iterators, error)
    }

    fn finish_strict(&mut self, context: &mut Context) -> Result<Option<Value>> {
        for index in 1..self.iterators.len() {
            let iterator = self.iterators[index]
                .as_ref()
                .expect("open strict iterator");
            let result = iterator_done(context, iterator);
            if matches!(result, Ok(false)) {
                return self.length_mismatch(context);
            }
            self.iterators[index] = None;
            if let Err(error) = result {
                return close_all(context, &mut self.iterators, Err(error));
            }
        }
        Ok(None)
    }
}
