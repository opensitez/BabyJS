use crate::runtime::{Context, LoopItems, Result, Value, builtins::iterator::iterator_result};
use crate::{Control, Vm};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum DelegateAction {
    Next,
    Throw,
    Return,
}

pub(in crate::runtime) enum DelegatePause {
    Result(Value, DelegateAction),
    SyncValue(Value, bool, DelegateAction),
    Close(Value),
    Return(Value),
    Rejected(Value),
}

pub(in crate::runtime) struct AsyncDelegate {
    items: LoopItems,
    from_sync: bool,
}

impl AsyncDelegate {
    pub(in crate::runtime) fn acquire(context: &mut Context, value: &Value) -> Result<Self> {
        let (items, from_sync) = if let Some(items) = context.asynchronous_iterator(value)? {
            (items, false)
        } else {
            (context.synchronous_iterator(value)?, true)
        };
        Ok(Self { items, from_sync })
    }

    pub(in crate::runtime) fn advance(
        &mut self,
        context: &mut Context,
        input: std::result::Result<Value, Control<Value>>,
    ) -> Result<DelegatePause> {
        match self.step(context, input) {
            Err(Control::Throw(reason)) if self.from_sync => Ok(DelegatePause::Rejected(reason)),
            result => result,
        }
    }

    fn step(
        &mut self,
        context: &mut Context,
        input: std::result::Result<Value, Control<Value>>,
    ) -> Result<DelegatePause> {
        let LoopItems::Protocol { iterator, next, .. } = &self.items else {
            unreachable!("yield delegation needs an iterator record");
        };
        let iterator = iterator.clone();
        let (method, value, action) = match input {
            Ok(value) => (next.clone(), value, DelegateAction::Next),
            Err(Control::Ret(value)) => {
                let method = context.get(&iterator, "return")?;
                if Context::nullish(&method) {
                    return Ok(if self.from_sync {
                        DelegatePause::Result(
                            iterator_result(context, value, true),
                            DelegateAction::Return,
                        )
                    } else {
                        DelegatePause::Return(value)
                    });
                }
                (method, value, DelegateAction::Return)
            }
            Err(Control::Throw(reason)) => {
                let method = context.get(&iterator, "throw")?;
                if Context::nullish(&method) {
                    if self.from_sync {
                        context.close_synchronous_iterator(&mut self.items)?;
                    } else if let Some(result) = context.iterator_return(&mut self.items)? {
                        return Ok(DelegatePause::Close(result));
                    }
                    return context.type_error("yield delegate has no throw method");
                }
                (method, reason, DelegateAction::Throw)
            }
            Err(error) => return Err(error),
        };

        let result = Vm::call(context, &method, iterator, vec![value])?;
        if !self.from_sync {
            return Ok(DelegatePause::Result(result, action));
        }

        let (value, done) = context.read_iterator_result(&result, true)?;
        let value = if matches!(value, Value::Promise(_)) {
            match context.promise_for(value) {
                Ok(promise) => Value::Promise(promise),
                Err(Control::Throw(reason)) => {
                    if !done && action != DelegateAction::Return {
                        self.close_rejected_value(context, &reason)?;
                    }
                    return Err(Control::Throw(reason));
                }
                Err(error) => return Err(error),
            }
        } else {
            value
        };
        Ok(DelegatePause::SyncValue(value, done, action))
    }

    pub(in crate::runtime) fn close_rejected_value(
        &mut self,
        context: &mut Context,
        reason: &Value,
    ) -> Result<()> {
        match context.finish_iteration::<()>(&mut self.items, Err(Control::Throw(reason.clone()))) {
            Err(Control::Throw(_)) => Ok(()),
            result => result,
        }
    }
}
