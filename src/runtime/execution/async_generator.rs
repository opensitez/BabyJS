use std::{collections::VecDeque, rc::Rc};

use crate::runtime::{
    Context, Object, Promise, Result, Value,
    builtins::error::ErrorKind,
    builtins::iterator::iterator_result,
    execution::async_execution::{GeneratorActivation, GeneratorStep},
    execution::generator::GeneratorMethod,
};
use crate::Control;

type Completion = std::result::Result<Value, Control<Value>>;
type AwaitOutcome = std::result::Result<Value, Value>;

#[derive(Clone, Copy)]
pub(in crate::runtime) enum GeneratorAwait {
    Body,
    Yield,
    IteratorBridge,
    ResumeReturn,
    CompleteReturn,
}

struct Request {
    method: GeneratorMethod,
    value: Value,
    result: Rc<Promise>,
}

impl Request {
    fn completion(&self) -> Completion {
        match self.method {
            GeneratorMethod::Next => Ok(self.value.clone()),
            GeneratorMethod::Return => Err(Control::Ret(self.value.clone())),
            GeneratorMethod::Throw => Err(Control::Throw(self.value.clone())),
        }
    }
}

pub(in crate::runtime) struct AsyncGenerator {
    activation: Option<GeneratorActivation>,
    requests: VecDeque<Request>,
    running: bool,
}

impl AsyncGenerator {
    pub(in crate::runtime) fn new(activation: GeneratorActivation) -> Self {
        Self {
            activation: Some(activation),
            requests: VecDeque::new(),
            running: false,
        }
    }
}

impl Context {
    pub(in crate::runtime) fn call_async_generator(
        &mut self,
        method: GeneratorMethod,
        receiver: Value,
        value: Value,
    ) -> Result<Value> {
        let result = Promise::pending();
        if let Value::Object(generator) = receiver
            && let Some(state) = generator.async_generator_state()
        {
            let start = {
                let mut state = state.borrow_mut();
                state.requests.push_back(Request {
                    method,
                    value,
                    result: result.clone(),
                });
                !std::mem::replace(&mut state.running, true)
            };
            if start {
                self.drive_async_generator(&generator, None)?;
            }
        } else {
            let reason = self.error_value(
                ErrorKind::Type,
                "async generator method requires an async generator",
            );
            self.finish(&result, Err(reason))?;
        }
        Ok(Value::Promise(result))
    }

    pub(in crate::runtime) fn resume_async_generator(
        &mut self,
        generator: &Rc<Object>,
        pause: GeneratorAwait,
        outcome: AwaitOutcome,
    ) -> Result<()> {
        let result = self.finish_async_generator_pause(generator, pause, outcome);
        if result.is_err() {
            self.abort_async_generator(generator);
        }
        result
    }

    fn finish_async_generator_pause(
        &mut self,
        generator: &Rc<Object>,
        pause: GeneratorAwait,
        outcome: AwaitOutcome,
    ) -> Result<()> {
        let completion = match pause {
            GeneratorAwait::Body => Some(outcome.map_err(Control::Throw)),
            GeneratorAwait::Yield => match outcome {
                Ok(value) => {
                    self.complete_async_generator_step(generator, Ok(value), false)?;
                    None
                }
                Err(reason) => Some(Err(Control::Throw(reason))),
            },
            GeneratorAwait::ResumeReturn => Some(match outcome {
                Ok(value) => Err(Control::Ret(value)),
                Err(reason) => Err(Control::Throw(reason)),
            }),
            GeneratorAwait::CompleteReturn => {
                self.complete_async_generator_step(generator, outcome, true)?;
                None
            }
            GeneratorAwait::IteratorBridge => {
                unreachable!("iterator bridge is scheduled separately")
            }
        };
        self.pump_async_generator(generator, completion)
    }

    pub(in crate::runtime) fn close_rejected_async_generator_iterator(
        &mut self,
        generator: &Rc<Object>,
        reason: &Value,
    ) -> Result<()> {
        let state = generator.async_generator_state().expect("async generator");
        // The iterator return hook can itself enqueue a generator request.
        // Release the state borrow before entering JavaScript.
        let mut activation = state
            .borrow_mut()
            .activation
            .take()
            .expect("awaiting generator");
        let result = activation.close_rejected_sync_iterator(self, reason);
        state.borrow_mut().activation = Some(activation);
        if result.is_err() {
            self.abort_async_generator(generator);
        }
        result
    }

    fn complete_async_generator_step(
        &mut self,
        generator: &Object,
        result: AwaitOutcome,
        done: bool,
    ) -> Result<()> {
        let request = generator
            .async_generator_state()
            .expect("async generator")
            .borrow_mut()
            .requests
            .pop_front()
            .expect("generator request");
        self.finish(
            &request.result,
            result.map(|value| iterator_result(self, value, done)),
        )
    }

    fn drive_async_generator(
        &mut self,
        generator: &Rc<Object>,
        resumption: Option<Completion>,
    ) -> Result<()> {
        let result = self.pump_async_generator(generator, resumption);
        if result.is_err() {
            self.abort_async_generator(generator);
        }
        result
    }

    fn abort_async_generator(&mut self, generator: &Object) {
        let state = generator.async_generator_state().expect("async generator");
        let activation = {
            let mut state = state.borrow_mut();
            state.running = false;
            state.requests.clear();
            state.activation.take()
        };
        if let Some(activation) = activation {
            activation.finish(self);
        }
    }

    fn pump_async_generator(
        &mut self,
        generator: &Rc<Object>,
        mut resumption: Option<Completion>,
    ) -> Result<()> {
        let state = generator.async_generator_state().expect("async generator");
        loop {
            let resumed = resumption.is_some();
            let (mut activation, mut completion) = {
                let mut state = state.borrow_mut();
                let Some(request) = state.requests.front() else {
                    state.running = false;
                    return Ok(());
                };
                let completion = resumption.take().unwrap_or_else(|| request.completion());
                (state.activation.take(), completion)
            };

            if !resumed && let Err(Control::Ret(value)) = completion {
                let pause = if activation
                    .as_ref()
                    .is_some_and(GeneratorActivation::started)
                {
                    GeneratorAwait::ResumeReturn
                } else {
                    if let Some(activation) = activation.take() {
                        activation.finish(self);
                    }
                    GeneratorAwait::CompleteReturn
                };
                let input = if matches!(value, Value::Promise(_)) {
                    self.promise_for(value).map(Value::Promise)
                } else {
                    Ok(value)
                };
                match input {
                    Ok(input) => {
                        state.borrow_mut().activation = activation;
                        return self.schedule_async_generator(
                            generator.clone(),
                            input,
                            pause,
                            None,
                        );
                    }
                    Err(Control::Throw(reason)) => completion = Err(Control::Throw(reason)),
                    Err(error) => return Err(error),
                }
            }

            let Some(mut activation) = activation else {
                let result = match completion {
                    Ok(_) => Ok(Value::Undefined),
                    Err(Control::Throw(reason)) => Err(reason),
                    Err(error) => return Err(error),
                };
                self.complete_async_generator_step(generator, result, true)?;
                continue;
            };

            match activation.resume(self, completion) {
                Ok(GeneratorStep::Awaiting(input, pause, origin)) => {
                    state.borrow_mut().activation = Some(activation);
                    return self.schedule_async_generator(generator.clone(), input, pause, origin);
                }
                Ok(GeneratorStep::AsyncYielded(value)) => {
                    state.borrow_mut().activation = Some(activation);
                    self.complete_async_generator_step(generator, Ok(value), false)?;
                }
                Ok(GeneratorStep::Completed(value)) => {
                    activation.finish(self);
                    self.complete_async_generator_step(generator, Ok(value), true)?;
                }
                Err(Control::Throw(reason)) => {
                    activation.finish(self);
                    self.complete_async_generator_step(generator, Err(reason), true)?;
                }
                Err(error) => {
                    activation.finish(self);
                    return Err(error);
                }
                Ok(GeneratorStep::Yielded(_)) => unreachable!("async generator awaits yields"),
            }
        }
    }
}
