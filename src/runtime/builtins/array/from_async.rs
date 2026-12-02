use std::rc::Rc;

use crate::{Control, Vm};

use super::{
    Context, MAX_ARRAY_LIKE_LENGTH, Result, Symbol, Value, array_like, create_array_result,
    define_array_element, set_result_length,
};
use crate::runtime::{LoopItems, Promise, collector::Edge};

type Outcome = std::result::Result<Value, Value>;

enum Source {
    ArrayLike { source: Value, length: u64 },
    Iterator { record: LoopItems, sync: bool },
}

pub(in crate::runtime) enum Phase {
    AsyncResult,
    ArrayLikeValue,
    Mapped,
    Close(Value),
}

pub(in crate::runtime) struct FromAsync {
    completion: Rc<Promise>,
    source: Source,
    target: Value,
    mapper: Option<(Value, Value)>,
    index: u64,
}

pub(super) fn start(context: &mut Context, constructor: Value, args: Vec<Value>) -> Result<Value> {
    let completion = Promise::pending();
    let started = FromAsync::new(context, &constructor, args, completion.clone())
        .and_then(|state| Box::new(state).next(context));
    finish_abrupt(context, &completion, started)?;
    Ok(Value::Promise(completion))
}

fn finish_abrupt(
    context: &mut Context,
    completion: &Rc<Promise>,
    result: Result<()>,
) -> Result<()> {
    match result {
        Err(Control::Throw(reason)) => context.finish(completion, Err(reason)),
        other => other,
    }
}

fn await_input(context: &mut Context, input: Value) -> Result<Value> {
    // Await uses PromiseResolve with the realm intrinsic. A native Promise
    // can have an observable constructor and can require adoption.
    if matches!(input, Value::Promise(_)) {
        context.promise_for(input).map(Value::Promise)
    } else {
        Ok(input)
    }
}

impl FromAsync {
    pub(in crate::runtime) fn visit_edges<'a>(
        &'a self,
        phase: &'a Phase,
        mut visit: impl FnMut(Edge<'a>),
    ) {
        visit(Edge::Promise(&self.completion));
        let mut value_edge = |value: &'a Value| {
            if let Some(edge) = Edge::from_value(value) {
                visit(edge);
            }
        };
        value_edge(&self.target);
        match &self.source {
            Source::ArrayLike { source, .. } => value_edge(source),
            Source::Iterator {
                record: LoopItems::Protocol { iterator, next, .. },
                ..
            } => {
                value_edge(iterator);
                value_edge(next);
            }
            Source::Iterator { .. } => unreachable!("iterator record must use the protocol"),
        }
        if let Some((mapper, receiver)) = &self.mapper {
            value_edge(mapper);
            value_edge(receiver);
        }
        if let Phase::Close(reason) = phase {
            value_edge(reason);
        }
    }

    fn new(
        context: &mut Context,
        constructor: &Value,
        args: Vec<Value>,
        completion: Rc<Promise>,
    ) -> Result<Self> {
        let mut args = args.into_iter();
        let items = args.next().unwrap_or(Value::Undefined);
        let mapper = match args.next() {
            None | Some(Value::Undefined) => None,
            Some(mapper) if mapper.is_callable() => {
                Some((mapper, args.next().unwrap_or(Value::Undefined)))
            }
            _ => return context.type_error("Array.fromAsync mapper must be callable"),
        };
        let async_method = context.get_symbol(&items, &Symbol::async_iterator())?;
        let sync = Context::nullish(&async_method);
        let method = if sync {
            context.get_symbol(&items, &Symbol::iterator())?
        } else {
            async_method
        };
        let (source, length) = if Context::nullish(&method) {
            let (source, length) = array_like(context, items)?;
            (Source::ArrayLike { source, length }, Some(length))
        } else {
            let record = context.create_iterator_record(&items, method)?;
            (Source::Iterator { record, sync }, None)
        };
        let target = create_array_result(context, constructor, length)?;
        Ok(Self {
            completion,
            source,
            target,
            mapper,
            index: 0,
        })
    }

    fn next(mut self: Box<Self>, context: &mut Context) -> Result<()> {
        context.tick()?;
        match &mut self.source {
            Source::ArrayLike { source, length } => {
                if self.index == *length {
                    return self.complete(context);
                }
                let input = context.get(source, &self.index.to_string())?;
                let input = await_input(context, input)?;
                context.await_array_from(input, self, Phase::ArrayLikeValue)
            }
            Source::Iterator { record, sync } => {
                if self.index == MAX_ARRAY_LIKE_LENGTH as u64 {
                    let error =
                        context.type_error::<()>("Array.fromAsync exceeds the maximum length");
                    return self.close_on_error(context, error);
                }
                let result = if *sync {
                    context.promise_for_sync_iterator_next(record)?
                } else {
                    context.async_iterator_step(record)?
                };
                let input = await_input(context, result)?;
                context.await_array_from(input, self, Phase::AsyncResult)
            }
        }
    }

    pub(in crate::runtime) fn resume(
        self: Box<Self>,
        context: &mut Context,
        phase: Phase,
        outcome: Outcome,
    ) -> Result<()> {
        let completion = self.completion.clone();
        let result = self.resume_step(context, phase, outcome);
        finish_abrupt(context, &completion, result)
    }

    fn resume_step(
        self: Box<Self>,
        context: &mut Context,
        phase: Phase,
        outcome: Outcome,
    ) -> Result<()> {
        match phase {
            Phase::AsyncResult => {
                let input = outcome.map_err(Control::Throw)?;
                let (value, done) = context.read_iterator_result(&input, false)?;
                self.accept(context, value, done)
            }
            Phase::ArrayLikeValue => self.accept(context, outcome.map_err(Control::Throw)?, false),
            Phase::Mapped => match outcome {
                Ok(value) => self.store(context, value),
                Err(reason) => self.close(context, reason),
            },
            Phase::Close(reason) => context.finish(&self.completion, Err(reason)),
        }
    }

    fn accept(self: Box<Self>, context: &mut Context, value: Value, done: bool) -> Result<()> {
        if done {
            return self.complete(context);
        }
        let Some((mapper, receiver)) = &self.mapper else {
            return self.store(context, value);
        };
        let mapped = Vm::call(
            context,
            mapper,
            receiver.clone(),
            vec![value, Value::Number(self.index as f64)],
        )
        .and_then(|value| await_input(context, value));
        match mapped {
            Ok(input) => context.await_array_from(input, self, Phase::Mapped),
            Err(error) => self.close_on_error(context, Err(error)),
        }
    }

    fn store(mut self: Box<Self>, context: &mut Context, value: Value) -> Result<()> {
        let defined = define_array_element(context, &self.target, self.index, value);
        if defined.is_err() {
            return self.close_on_error(context, defined);
        }
        self.index += 1;
        self.next(context)
    }

    fn complete(self: Box<Self>, context: &mut Context) -> Result<()> {
        set_result_length(context, &self.target, self.index)?;
        context.finish(&self.completion, Ok(self.target))
    }

    fn close_on_error(self: Box<Self>, context: &mut Context, result: Result<()>) -> Result<()> {
        match result {
            Err(Control::Throw(reason)) => self.close(context, reason),
            other => other,
        }
    }

    fn close(mut self: Box<Self>, context: &mut Context, reason: Value) -> Result<()> {
        let Source::Iterator { record, sync } = &mut self.source else {
            return context.finish(&self.completion, Err(reason));
        };
        let returned = if *sync {
            context.promise_for_sync_iterator_return(record).map(Some)
        } else {
            context.iterator_return(record)
        }
        .and_then(|returned| {
            returned
                .map(|value| await_input(context, value))
                .transpose()
        });
        match returned {
            Ok(Some(input)) => context.await_array_from(input, self, Phase::Close(reason)),
            Ok(None) | Err(Control::Throw(_)) => context.finish(&self.completion, Err(reason)),
            Err(error) => Err(error),
        }
    }
}
