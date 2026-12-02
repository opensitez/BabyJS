use std::{cell::RefCell, ptr::NonNull, rc::Rc};

use crate::{Context, Control, Value, VmResult};

type HostResult = VmResult<Value, Value>;
type Invoke = unsafe fn(NonNull<()>, &mut Context, &'static str, Value, Vec<Value>) -> HostResult;

#[derive(Clone, Copy)]
struct Dispatch {
    host: *const (),
    callback: NonNull<()>,
    invoke: Invoke,
}

thread_local! {
    static ACTIVE: RefCell<Vec<Dispatch>> = const { RefCell::new(Vec::new()) };
}

struct DispatchGuard;

impl Drop for DispatchGuard {
    fn drop(&mut self) {
        ACTIVE.with(|active| {
            active.borrow_mut().pop().expect("active host dispatch");
        });
    }
}

/// Associates JavaScript functions with host state that is borrowed while
/// running scripts, calling a function, or draining jobs.
///
/// Functions may outlive the borrowed state. Calling one outside its host's
/// dispatch scope returns [`Control::Bail`]. A later scope can activate the
/// same functions with a fresh borrow of the host state.
#[derive(Clone, Default)]
pub struct ScopedHost(Rc<()>);

impl ScopedHost {
    /// Invoke `run` with the given dispatch callback available to this host's
    /// functions. Nested scopes for this host use the innermost callback.
    pub fn with_dispatch<R, F>(&self, callback: F, run: impl FnOnce() -> R) -> R
    where
        F: Fn(&mut Context, &'static str, Value, Vec<Value>) -> HostResult,
    {
        unsafe fn invoke<F>(
            callback: NonNull<()>,
            context: &mut Context,
            operation: &'static str,
            receiver: Value,
            args: Vec<Value>,
        ) -> HostResult
        where
            F: Fn(&mut Context, &'static str, Value, Vec<Value>) -> HostResult,
        {
            // SAFETY: the entry stores a shared pointer to this exact F in
            // with_dispatch. Its guard removes the entry before F is dropped.
            let callback = unsafe { callback.cast::<F>().as_ref() };
            callback(context, operation, receiver, args)
        }

        let dispatch = Dispatch {
            host: Rc::as_ptr(&self.0),
            callback: NonNull::from(&callback).cast(),
            invoke: invoke::<F>,
        };
        ACTIVE.with(|active| active.borrow_mut().push(dispatch));
        let _guard = DispatchGuard;
        run()
    }

    /// Create a host function with a JavaScript name and arity. `operation`
    /// identifies the binding to the dispatch callback even when multiple
    /// bindings have the same JavaScript name.
    pub fn function(
        &self,
        context: &Context,
        name: &'static str,
        length: u8,
        operation: &'static str,
    ) -> Value {
        let host = self.clone();
        context.host_function(name, length, move |context, receiver, args| {
            let key = Rc::as_ptr(&host.0);
            let dispatch = ACTIVE.with(|active| {
                active
                    .borrow()
                    .iter()
                    .rev()
                    .find(|dispatch| dispatch.host == key)
                    .copied()
            });
            let Some(dispatch) = dispatch else {
                return Err(Control::Bail(format!(
                    "host binding {operation} is inactive"
                )));
            };
            // SAFETY: lookup and invocation are synchronous on this thread.
            // The dispatch entry can only be removed when its enclosing
            // with_dispatch call returns or unwinds.
            unsafe { (dispatch.invoke)(dispatch.callback, context, operation, receiver, args) }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::{EvalError, Vm};

    #[test]
    fn host_functions_borrow_state_across_jobs_and_reentrant_calls() {
        let host = ScopedHost::default();
        let mut context = Context::new();
        context.define_host_global("read", host.function(&context, "read", 0, "read"));
        context.define_host_global("invoke", host.function(&context, "invoke", 1, "invoke"));
        let value = Cell::new(40.0);
        let dispatch = |context: &mut Context, operation, _, args: Vec<Value>| match operation {
            "read" => Ok(Value::Number(value.get())),
            "invoke" => Vm::call(context, &args[0], Value::Undefined, vec![]),
            _ => unreachable!(),
        };

        host.with_dispatch(dispatch, || {
            context
                .eval_ecmascript(
                    "let result; queueMicrotask(() => { result = invoke(() => read() + 2); });",
                )
                .unwrap();
        });
        value.set(41.0);
        host.with_dispatch(dispatch, || {
            context.run_jobs(10).unwrap();
        });
        assert!(matches!(
            context.get_global("result"),
            Some(Value::Number(43.0))
        ));
        let handler = context
            .eval_ecmascript("(function (event) { return this.offset + event.delta + read(); })")
            .unwrap();
        let receiver = context.host_object([("offset", Value::Number(5.0))]);
        let event = context.host_object([("delta", Value::Number(1.0))]);
        assert!(matches!(
            host.with_dispatch(dispatch, || context.call_with_receiver(
                &handler,
                receiver,
                vec![event]
            )),
            Ok(Value::Number(47.0))
        ));
        assert!(matches!(
            context.eval_ecmascript("read()"),
            Err(EvalError::Unsupported(_))
        ));
    }

    #[test]
    fn nested_host_dispatches_restore_the_outer_binding_on_unwind() {
        let host = ScopedHost::default();
        let other = ScopedHost::default();
        let mut context = Context::new();
        context.define_host_global("read", host.function(&context, "read", 0, "read"));
        context.define_host_global("other", other.function(&context, "other", 0, "read"));

        host.with_dispatch(
            |_, _, _, _| Ok(Value::Number(1.0)),
            || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    host.with_dispatch(
                        |_, _, _, _| Ok(Value::Number(2.0)),
                        || {
                            other.with_dispatch(
                                |_, _, _, _| Ok(Value::Number(10.0)),
                                || {
                                    assert!(matches!(
                                        context.eval_ecmascript("read() + other()"),
                                        Ok(Value::Number(12.0))
                                    ));
                                },
                            );
                            panic!("unwind the inner host dispatch");
                        },
                    );
                }));
                assert!(result.is_err());
                assert!(matches!(
                    context.eval_ecmascript("read()"),
                    Ok(Value::Number(1.0))
                ));
                assert!(matches!(
                    context.eval_ecmascript("other()"),
                    Err(EvalError::Unsupported(_))
                ));
            },
        );
    }
}
