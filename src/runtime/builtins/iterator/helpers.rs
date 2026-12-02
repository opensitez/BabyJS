use super::{
    BuiltinIterator, Context, IteratorBuiltin, NativeFunction, Object, Rc, Result, Value, Vm,
    is_object, iterator_result,
};
use crate::runtime::{
    LoopItems, PropertyKey, Symbol, is_string,
    object::{Assignment, PropertyDescriptor},
    ordinary_object, unsupported,
};

impl Context {
    pub(super) fn direct_iterator(&mut self, iterator: Value) -> Result<LoopItems> {
        let next = self.get(&iterator, "next")?;
        Ok(LoopItems::Protocol {
            iterator,
            next,
            done: false,
        })
    }

    pub(super) fn iterator_from(&mut self, input: Value) -> Result<Value> {
        let LoopItems::Protocol { iterator, next, .. } = self.flattenable_iterator(input, true)?
        else {
            unreachable!("flattenable iterator record");
        };
        let base = Value::Object(self.iterator_prototype().clone());
        if self.value_has_prototype(&iterator, &base)? {
            return Ok(iterator);
        }
        let wrapper = Value::Object(Object::iterator(
            self.iterator_wrapper_prototype().clone(),
            BuiltinIterator::Wrapper { iterator, next },
        ));
        self.heap.record_mutation(&wrapper);
        Ok(wrapper)
    }

    pub(super) fn flattenable_iterator(
        &mut self,
        input: Value,
        allow_strings: bool,
    ) -> Result<LoopItems> {
        if !(is_object(&input) || allow_strings && is_string(&input)) {
            return self.type_error("iterator source must be an object or iterable string");
        }
        let method = self.get_symbol(&input, &Symbol::iterator())?;
        if !Self::nullish(&method) {
            return self.create_iterator_record(&input, method);
        }
        if !is_object(&input) {
            return self.type_error("iterator source must be an object");
        }
        self.direct_iterator(input)
    }

    fn iterator_wrapper_prototype(&self) -> &Rc<Object> {
        self.iterator_wrapper_prototype.get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            for method in [IteratorBuiltin::WrapperNext, IteratorBuiltin::WrapperReturn] {
                prototype.define(
                    method.name().into(),
                    NativeFunction::iterator_method(method),
                    false,
                );
            }
            prototype
        })
    }
}

pub(super) fn forward_wrapper(
    context: &mut Context,
    receiver: &Value,
    returning: bool,
) -> Result<Value> {
    let Value::Object(object) = receiver else {
        return context.type_error("iterator wrapper method requires a wrapper");
    };
    let Some(state) = object.iterator_state() else {
        return context.type_error("iterator wrapper method requires a wrapper");
    };
    let (iterator, next) = {
        let state = state.borrow();
        let BuiltinIterator::Wrapper { iterator, next } = &*state else {
            return context.type_error("iterator wrapper method requires a wrapper");
        };
        (iterator.clone(), next.clone())
    };
    let method = if returning {
        let method = context.get(&iterator, "return")?;
        if Context::nullish(&method) {
            return Ok(iterator_result(context, Value::Undefined, true));
        }
        method
    } else {
        next
    };
    Vm::call(context, &method, iterator, Vec::new())
}

pub(super) fn set_iterator_property(
    context: &mut Context,
    receiver: Value,
    key: PropertyKey,
    value: Value,
) -> Result<Value> {
    let base = Value::Object(context.iterator_prototype().clone());
    if !is_object(&receiver) || Context::strict_eq(&receiver, &base) {
        return context.type_error("cannot write an Iterator prototype property");
    }
    let Some(prototype) = context.to_prototype(receiver.clone())? else {
        return context.type_error("iterator accessor requires an object");
    };
    let own = prototype.own_property_key(&key);
    if let Some(property) = &own
        && !property.writable
    {
        return match property.assign_read_only(value) {
            Assignment::Setter(set, value) => {
                Vm::call(context, &set, receiver, vec![value])?;
                Ok(Value::Undefined)
            }
            _ => context.type_error("cannot write Iterator receiver property"),
        };
    }
    let flags = own.is_none().then_some(true);
    let introduces_edge = matches!(&value, Value::Object(_) | Value::Array(_));
    if introduces_edge {
        context.heap.record_mutation(&receiver);
    }
    let descriptor = PropertyDescriptor {
        value: Some(value),
        enumerable: flags,
        writable: flags,
        configurable: flags,
        ..Default::default()
    };
    let defined = if let Value::Array(array) = &receiver {
        array.apply_descriptor(context, key, descriptor)?
    } else {
        let backing = context.property_backing(&receiver);
        if introduces_edge && let Some(backing) = &backing {
            context
                .heap
                .record_mutation(&Value::Object(backing.clone()));
        }
        let Some(object) = ordinary_object(&receiver).or(backing.as_deref()) else {
            return unsupported("iterator accessor on this object kind");
        };
        object.apply_descriptor_key(key, descriptor)
    };
    if !defined {
        return context.type_error("cannot write Iterator receiver property");
    }
    Ok(Value::Undefined)
}

pub(super) fn consume(
    context: &mut Context,
    receiver: Value,
    method: IteratorBuiltin,
    arguments: Vec<Value>,
) -> Result<Value> {
    if !is_object(&receiver) {
        return context.type_error("iterator helper requires an object receiver");
    }
    if method == IteratorBuiltin::ToArray {
        let mut iterator = context.direct_iterator(receiver)?;
        let mut values = Vec::new();
        while let Some(value) = next(context, &mut iterator)? {
            values.push(value);
        }
        return Ok(context.create_array(values));
    }
    let mut arguments = arguments.into_iter();
    let callback = arguments.next().unwrap_or(Value::Undefined);
    let mut iterator = iterator_for_callback(context, receiver, &callback)?;
    if method == IteratorBuiltin::Reduce {
        return reduce(context, &mut iterator, callback, arguments.next());
    }
    let mut index = 0.0;
    while let Some(value) = next(context, &mut iterator)? {
        let arguments = vec![value.clone(), Value::Number(index)];
        let result = call_closing(context, &mut iterator, &callback, arguments)?;
        match method {
            IteratorBuiltin::Some if Context::truthy(&result) => {
                return context.finish_iteration(&mut iterator, Ok(Value::Bool(true)));
            }
            IteratorBuiltin::Every if !Context::truthy(&result) => {
                return context.finish_iteration(&mut iterator, Ok(Value::Bool(false)));
            }
            IteratorBuiltin::Find if Context::truthy(&result) => {
                return context.finish_iteration(&mut iterator, Ok(value));
            }
            _ => {}
        }
        index += 1.0;
    }
    Ok(match method {
        IteratorBuiltin::Some => Value::Bool(false),
        IteratorBuiltin::Every => Value::Bool(true),
        _ => Value::Undefined,
    })
}

pub(super) fn iterator_for_callback(
    context: &mut Context,
    receiver: Value,
    callback: &Value,
) -> Result<LoopItems> {
    if !matches!(callback, Value::Function(_) | Value::Native(_)) {
        let mut iterator = LoopItems::Protocol {
            iterator: receiver,
            next: Value::Undefined,
            done: false,
        };
        let error = context.type_error("iterator helper callback must be callable");
        return context.finish_iteration(&mut iterator, error);
    }
    context.direct_iterator(receiver)
}

pub(super) fn next(context: &mut Context, iterator: &mut LoopItems) -> Result<Option<Value>> {
    context.tick()?;
    context.next_loop_item(iterator)
}

pub(super) fn call_closing(
    context: &mut Context,
    iterator: &mut LoopItems,
    callback: &Value,
    arguments: Vec<Value>,
) -> Result<Value> {
    match Vm::call(context, callback, Value::Undefined, arguments) {
        Ok(value) => Ok(value),
        Err(error) => context.finish_iteration(iterator, Err(error)),
    }
}

fn reduce(
    context: &mut Context,
    iterator: &mut LoopItems,
    callback: Value,
    initial: Option<Value>,
) -> Result<Value> {
    let (mut accumulator, mut index) = match initial {
        Some(value) => (value, 0.0),
        None => match next(context, iterator)? {
            Some(value) => (value, 1.0),
            None => return context.type_error("reduce of empty iterator without an initial value"),
        },
    };
    while let Some(value) = next(context, iterator)? {
        accumulator = call_closing(
            context,
            iterator,
            &callback,
            vec![accumulator, value, Value::Number(index)],
        )?;
        index += 1.0;
    }
    Ok(accumulator)
}

pub(super) fn define_tag(prototype: &Object, tag: &'static str) {
    prototype.apply_symbol_descriptor(
        Symbol::to_string_tag(),
        PropertyDescriptor {
            value: Some(Value::String(tag.into())),
            configurable: Some(true),
            ..Default::default()
        },
        true,
    );
}
