use std::cell::RefCell;

use super::helpers::{call_closing, define_tag, iterator_for_callback, next};
use super::{
    BuiltinIterator, Context, IteratorBuiltin, NativeFunction, Object, Rc, Result, Value, Vm,
    is_object, iterator_result,
};
use crate::runtime::{LoopItems, Symbol};

pub(super) mod zip;

pub(in crate::runtime) enum State {
    SuspendedStart(Frame),
    SuspendedYield(Frame),
    Running,
    Complete,
}

pub(in crate::runtime) struct Frame(Work);

enum Work {
    Transform(TransformFrame),
    Concatenate(ConcatFrame),
    Zip(zip::ZipFrame),
}

struct ConcatFrame {
    pending: std::vec::IntoIter<(Value, Value)>,
    active: Option<LoopItems>,
}

struct TransformFrame {
    source: LoopItems,
    transform: Transform,
    index: f64,
    inner: Option<LoopItems>,
}

enum Transform {
    Map(Value),
    Filter(Value),
    FlatMap(Value),
    Take(f64),
    Drop(f64),
}

impl State {
    pub(super) fn visit_values(&self, mut visit: impl FnMut(&Value)) {
        let (Self::SuspendedStart(frame) | Self::SuspendedYield(frame)) = self else {
            return;
        };
        match &frame.0 {
            Work::Transform(frame) => frame.visit_values(&mut visit),
            Work::Concatenate(frame) => {
                for (iterable, method) in frame.pending.as_slice() {
                    visit(iterable);
                    visit(method);
                }
                if let Some(active) = &frame.active {
                    visit_iterator_values(active, &mut visit);
                }
            }
            Work::Zip(frame) => frame.visit_values(&mut visit),
        }
    }
}

fn visit_iterator_values(items: &LoopItems, visit: &mut impl FnMut(&Value)) {
    if let LoopItems::Protocol { iterator, next, .. } = items {
        visit(iterator);
        visit(next);
    }
}

impl Frame {
    fn next(&mut self, context: &mut Context) -> Result<Option<Value>> {
        match &mut self.0 {
            Work::Transform(frame) => frame.next(context),
            Work::Concatenate(frame) => frame.next(context),
            Work::Zip(frame) => frame.next(context),
        }
    }

    fn close(self, context: &mut Context) -> Result<()> {
        match self.0 {
            Work::Transform(frame) => frame.close(context),
            Work::Concatenate(mut frame) => match &mut frame.active {
                Some(active) => context.finish_iteration(active, Ok(())),
                None => Ok(()),
            },
            Work::Zip(frame) => frame.close(context),
        }
    }
}

impl ConcatFrame {
    fn next(&mut self, context: &mut Context) -> Result<Option<Value>> {
        loop {
            if let Some(active) = &mut self.active {
                if let Some(value) = next(context, active)? {
                    return Ok(Some(value));
                }
                self.active = None;
            }
            let Some((iterable, method)) = self.pending.next() else {
                return Ok(None);
            };
            self.active = Some(context.create_iterator_record(&iterable, method)?);
        }
    }
}

impl TransformFrame {
    fn visit_values(&self, visit: &mut impl FnMut(&Value)) {
        if let Transform::Map(callback)
        | Transform::Filter(callback)
        | Transform::FlatMap(callback) = &self.transform
        {
            visit(callback);
        }
        visit_iterator_values(&self.source, visit);
        if let Some(inner) = &self.inner {
            visit_iterator_values(inner, visit);
        }
    }

    fn next(&mut self, context: &mut Context) -> Result<Option<Value>> {
        match &mut self.transform {
            Transform::Take(remaining) => {
                if *remaining == 0.0 {
                    return context.finish_iteration(&mut self.source, Ok(None));
                }
                *remaining -= 1.0;
                return next(context, &mut self.source);
            }
            Transform::Drop(remaining) => {
                while *remaining > 0.0 {
                    if next(context, &mut self.source)?.is_none() {
                        return Ok(None);
                    }
                    *remaining -= 1.0;
                }
                return next(context, &mut self.source);
            }
            _ => {}
        }
        loop {
            if let Some(inner) = &mut self.inner {
                match next(context, inner) {
                    Ok(Some(value)) => return Ok(Some(value)),
                    Ok(None) => self.inner = None,
                    Err(error) => return context.finish_iteration(&mut self.source, Err(error)),
                }
            }
            let Some(value) = next(context, &mut self.source)? else {
                return Ok(None);
            };
            let callback = match &self.transform {
                Transform::Map(callback)
                | Transform::Filter(callback)
                | Transform::FlatMap(callback) => callback,
                _ => unreachable!("counting iterator handled above"),
            };
            let result = call_closing(
                context,
                &mut self.source,
                callback,
                vec![value.clone(), Value::Number(self.index)],
            )?;
            self.index += 1.0;
            match self.transform {
                Transform::Map(_) => return Ok(Some(result)),
                Transform::Filter(_) => {
                    if Context::truthy(&result) {
                        return Ok(Some(value));
                    }
                }
                Transform::FlatMap(_) => match context.flattenable_iterator(result, false) {
                    Ok(inner) => self.inner = Some(inner),
                    Err(error) => return context.finish_iteration(&mut self.source, Err(error)),
                },
                _ => unreachable!("counting iterator handled above"),
            }
        }
    }

    fn close(mut self, context: &mut Context) -> Result<()> {
        let completion = if let Some(inner) = &mut self.inner {
            context.finish_iteration(inner, Ok(()))
        } else {
            Ok(())
        };
        context.finish_iteration(&mut self.source, completion)
    }
}

pub(super) fn create(
    context: &mut Context,
    receiver: Value,
    method: IteratorBuiltin,
    argument: Value,
) -> Result<Value> {
    if !is_object(&receiver) {
        return context.type_error("iterator helper requires an object receiver");
    }
    let (source, transform) = match method {
        IteratorBuiltin::Take | IteratorBuiltin::Drop => {
            let mut source = LoopItems::Protocol {
                iterator: receiver.clone(),
                next: Value::Undefined,
                done: false,
            };
            let limit = match context.coerce_number(argument) {
                Ok(limit) => limit,
                Err(error) => return context.finish_iteration(&mut source, Err(error)),
            };
            let remaining = limit.trunc();
            if limit.is_nan()
                || limit.is_finite() && limit > 9_007_199_254_740_991.0
                || remaining < 0.0
            {
                let error = context
                    .range_error("iterator helper limit is outside the supported integer range");
                return context.finish_iteration(&mut source, error);
            }
            let source = context.direct_iterator(receiver)?;
            let transform = if method == IteratorBuiltin::Take {
                Transform::Take(remaining)
            } else {
                Transform::Drop(remaining)
            };
            (source, transform)
        }
        _ => {
            let source = iterator_for_callback(context, receiver, &argument)?;
            let transform = match method {
                IteratorBuiltin::Map => Transform::Map(argument),
                IteratorBuiltin::Filter => Transform::Filter(argument),
                IteratorBuiltin::FlatMap => Transform::FlatMap(argument),
                _ => unreachable!("unknown lazy iterator method"),
            };
            (source, transform)
        }
    };
    Ok(create_helper(
        context,
        Frame(Work::Transform(TransformFrame {
            source,
            transform,
            index: 0.0,
            inner: None,
        })),
    ))
}

pub(super) fn concat(context: &mut Context, arguments: Vec<Value>) -> Result<Value> {
    let mut inputs = Vec::with_capacity(arguments.len());
    for iterable in arguments {
        context.tick()?;
        if !is_object(&iterable) {
            return context.type_error("Iterator.concat arguments must be objects");
        }
        let method = context.get_symbol(&iterable, &Symbol::iterator())?;
        if !matches!(method, Value::Function(_) | Value::Native(_)) {
            return context.type_error("Iterator.concat arguments must be iterable");
        }
        inputs.push((iterable, method));
    }
    Ok(create_helper(
        context,
        Frame(Work::Concatenate(ConcatFrame {
            pending: inputs.into_iter(),
            active: None,
        })),
    ))
}

fn create_helper(context: &Context, frame: Frame) -> Value {
    let helper = Value::Object(Object::iterator(
        context.iterator_helper_prototype().clone(),
        BuiltinIterator::Helper(Box::new(State::SuspendedStart(frame))),
    ));
    context.heap.record_mutation(&helper);
    helper
}

pub(super) fn resume(context: &mut Context, receiver: Value, returning: bool) -> Result<Value> {
    let Value::Object(object) = &receiver else {
        return context.type_error("iterator helper method requires an iterator helper");
    };
    let Some(slot) = object.iterator_state() else {
        return context.type_error("iterator helper method requires an iterator helper");
    };
    let mut frame = match replace_state(context, slot, State::Running)? {
        State::Complete => {
            replace_state(context, slot, State::Complete)?;
            return Ok(iterator_result(context, Value::Undefined, true));
        }
        State::Running => return context.type_error("iterator helper is already running"),
        State::SuspendedStart(frame) if returning => {
            replace_state(context, slot, State::Complete)?;
            frame.close(context)?;
            return Ok(iterator_result(context, Value::Undefined, true));
        }
        State::SuspendedStart(frame) | State::SuspendedYield(frame) => frame,
    };
    let result = if returning {
        frame.close(context).map(|()| None)
    } else {
        let result = frame.next(context);
        if matches!(result, Ok(Some(_))) {
            replace_state(context, slot, State::SuspendedYield(frame))?;
            return result.map(|value| iterator_result(context, value.unwrap(), false));
        }
        result
    };
    replace_state(context, slot, State::Complete)?;
    result.map(|_| iterator_result(context, Value::Undefined, true))
}

fn replace_state(context: &Context, slot: &RefCell<BuiltinIterator>, next: State) -> Result<State> {
    let mut slot = slot.borrow_mut();
    let BuiltinIterator::Helper(state) = &mut *slot else {
        return context.type_error("iterator helper method requires an iterator helper");
    };
    Ok(std::mem::replace(state.as_mut(), next))
}

impl Context {
    fn iterator_helper_prototype(&self) -> &Rc<Object> {
        self.iterator_helper_prototype.get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            for method in [IteratorBuiltin::HelperNext, IteratorBuiltin::HelperReturn] {
                prototype.define(
                    method.name().into(),
                    NativeFunction::iterator_method(method),
                    false,
                );
            }
            define_tag(&prototype, "Iterator Helper");
            prototype
        })
    }
}
