use crate::runtime::{Context, Promise, Result, Symbol, Value, is_object};
use crate::{
    BindingPattern, Control, Env, VarKind, Vm,
    vm::{DisposableResource, DisposalCall, merge_disposal_error},
};

pub(in crate::runtime) enum DisposalProgress {
    Complete,
    Await(Value, Box<Disposal>),
}

pub(in crate::runtime) struct Disposal {
    resources: Vec<DisposableResource<Value>>,
    completion: Result<()>,
    needs_await: bool,
    has_awaited: bool,
}

impl Disposal {
    pub(in crate::runtime) fn new(env: &Env<Value>, completion: Result<()>) -> Self {
        Self::from_resources(env.borrow_mut().take_resources(), completion)
    }

    pub(in crate::runtime) fn from_resources(
        resources: Vec<DisposableResource<Value>>,
        completion: Result<()>,
    ) -> Self {
        Self {
            resources,
            completion,
            needs_await: false,
            has_awaited: false,
        }
    }

    pub(in crate::runtime) fn advance(
        mut self,
        context: &mut Context,
        outcome: Result<Value>,
    ) -> Result<DisposalProgress> {
        if matches!(self.completion, Err(Control::Halt | Control::Bail(_))) {
            return self.completion.map(|()| DisposalProgress::Complete);
        }
        if let Err(error) = outcome {
            self.record_failure(context, error)?;
        }

        while let Some(resource) = self.resources.pop() {
            if matches!(resource, DisposableResource::Sync(..))
                && self.needs_await
                && !self.has_awaited
            {
                self.needs_await = false;
                self.resources.push(resource);
                return Ok(self.suspend(Value::Undefined));
            }
            match resource {
                DisposableResource::AsyncEmpty => self.needs_await = true,
                DisposableResource::Sync(call) => {
                    let reported = matches!(self.completion, Err(Control::Throw(_)))
                        .then(|| context.exception_was_reported());
                    match call.call(context) {
                        Err(error) => self.record_failure(context, error)?,
                        Ok(_) => {
                            if let Some(reported) = reported {
                                context.resume_exception_propagation(reported);
                            }
                        }
                    }
                }
                DisposableResource::Async(call) => match call.call(context) {
                    Err(error) => self.record_failure(context, error)?,
                    Ok(input) => {
                        if let Some(input) = self.prepare_await(context, input)? {
                            return Ok(self.suspend(input));
                        }
                    }
                },
                DisposableResource::AsyncFromSync(call) => {
                    // The fallback awaits undefined even when the sync method
                    // returns a promise. A synchronous throw resumes as a rejection.
                    let outcome = match call.call(context) {
                        Ok(_) => Ok(Value::Undefined),
                        Err(Control::Throw(reason)) => Err(reason),
                        Err(control) => return Err(control),
                    };
                    let promise = Promise::pending();
                    context.finish(&promise, outcome)?;
                    if let Some(input) = self.prepare_await(context, Value::Promise(promise))? {
                        return Ok(self.suspend(input));
                    }
                }
            }
        }
        if self.needs_await && !self.has_awaited {
            self.needs_await = false;
            return Ok(self.suspend(Value::Undefined));
        }
        self.completion.map(|()| DisposalProgress::Complete)
    }

    fn prepare_await(&mut self, context: &mut Context, input: Value) -> Result<Option<Value>> {
        self.has_awaited = true;
        if !is_object(&input) {
            return Ok(Some(input));
        }
        match context.promise_for(input) {
            Ok(promise) => Ok(Some(Value::Promise(promise))),
            Err(error) => {
                self.record_failure(context, error)?;
                Ok(None)
            }
        }
    }

    fn suspend(self, input: Value) -> DisposalProgress {
        DisposalProgress::Await(input, Box::new(self))
    }

    fn record_failure(&mut self, context: &mut Context, control: Control<Value>) -> Result<()> {
        match control {
            Control::Throw(error) => {
                self.record_error(context, error);
                Ok(())
            }
            other => Err(other),
        }
    }

    fn record_error(&mut self, context: &mut Context, error: Value) {
        let completion = std::mem::replace(&mut self.completion, Ok(()));
        self.completion = Err(merge_disposal_error(context, completion, error));
    }
}

impl Context {
    pub(in crate::runtime) fn bind_async_disposable(
        &mut self,
        binding: &BindingPattern,
        resource: Value,
        env: &Env<Value>,
    ) -> Result<()> {
        let disposable = self.async_disposable(&resource)?;
        env.borrow_mut().add_resource(disposable);
        self.bind_pattern(binding, Some(resource), VarKind::Const, env)
    }

    pub(in crate::runtime) fn async_disposable(
        &mut self,
        resource: &Value,
    ) -> Result<DisposableResource<Value>> {
        if Self::nullish(resource) {
            return Ok(DisposableResource::AsyncEmpty);
        }
        if !is_object(resource) {
            return self
                .type_error("async disposable resource must be an object, null, or undefined");
        }
        let method = self.get_symbol(resource, &Symbol::async_dispose())?;
        let call = |method| DisposalCall {
            receiver: resource.clone(),
            method,
            argument: None,
        };
        if Self::nullish(&method) {
            let method = self
                .sync_dispose_method(resource)?
                .expect("nonnull resource has a valid method or throws");
            Ok(DisposableResource::AsyncFromSync(call(method)))
        } else if method.is_callable() {
            Ok(DisposableResource::Async(call(method)))
        } else {
            self.type_error("Symbol.asyncDispose must be callable")
        }
    }
}
