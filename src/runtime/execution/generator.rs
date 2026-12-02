use std::rc::Rc;

use crate::runtime::{
    Context, Function, Object, Result, Value,
    builtins::iterator::iterator_result,
    execution::async_execution::{GeneratorActivation, GeneratorStep},
    execution::async_generator::AsyncGenerator,
    execution::function_realm::FunctionFlavor,
    is_object,
    object::Prototype,
};
use crate::{Control, Env};

pub(in crate::runtime) enum GeneratorState {
    Suspended(GeneratorActivation),
    Executing,
    Completed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum GeneratorMethod {
    Next,
    Return,
    Throw,
}

impl GeneratorMethod {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::Return => "return",
            Self::Throw => "throw",
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        value: Value,
    ) -> Result<Value> {
        let Value::Object(receiver) = receiver else {
            return context.type_error("generator method requires a generator");
        };
        let Some(state) = receiver.generator_state() else {
            return context.type_error("generator method requires a generator");
        };
        let resume = match self {
            Self::Next => Ok(value),
            Self::Return => Err(Control::Ret(value)),
            Self::Throw => Err(Control::Throw(value)),
        };
        let previous = std::mem::replace(&mut *state.borrow_mut(), GeneratorState::Executing);
        let mut generator = match previous {
            GeneratorState::Suspended(generator) => generator,
            GeneratorState::Executing => {
                return context.type_error("generator is already executing");
            }
            GeneratorState::Completed => {
                *state.borrow_mut() = GeneratorState::Completed;
                return match resume {
                    Ok(_) => Ok(iterator_result(context, Value::Undefined, true)),
                    Err(Control::Ret(value)) => Ok(iterator_result(context, value, true)),
                    Err(error) => Err(error),
                };
            }
        };
        match generator.resume(context, resume) {
            Ok(GeneratorStep::Yielded(result)) => {
                *state.borrow_mut() = GeneratorState::Suspended(generator);
                Ok(result)
            }
            result => {
                *state.borrow_mut() = GeneratorState::Completed;
                generator.finish(context);
                match result {
                    Ok(GeneratorStep::Completed(value)) => {
                        Ok(iterator_result(context, value, true))
                    }
                    Err(error) => Err(error),
                    Ok(GeneratorStep::Yielded(_)) => unreachable!("yielded state handled above"),
                    Ok(GeneratorStep::Awaiting(..) | GeneratorStep::AsyncYielded(_)) => {
                        unreachable!("synchronous generator cannot await")
                    }
                }
            }
        }
    }
}

impl Context {
    pub(in crate::runtime) fn start_generator(
        &mut self,
        function: &Rc<Function>,
        env: Env<Value>,
    ) -> Result<Value> {
        let asynchronous = function.definition.is_async;
        let flavor = if asynchronous {
            FunctionFlavor::AsyncGenerator
        } else {
            FunctionFlavor::Generator
        };
        let state = GeneratorActivation::start(self, function.clone(), env, asynchronous)?;
        let prototype = match function.properties.get("prototype").filter(is_object) {
            Some(value) => self.to_prototype(value)?,
            None => None,
        }
        .unwrap_or_else(|| Prototype::Object(self.generator_prototype(flavor).clone()));
        let object = if asynchronous {
            Object::async_generator(prototype, AsyncGenerator::new(state))
        } else {
            Object::generator(prototype, GeneratorState::Suspended(state))
        };
        Ok(Value::Object(object))
    }
}
