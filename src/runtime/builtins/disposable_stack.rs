use std::{cell::RefCell, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, Promise, Result, Symbol, Value,
    execution::async_disposal::{Disposal, DisposalProgress},
    object::{PropertyDescriptor, Prototype},
};
use crate::{
    Control, Vm,
    vm::{DisposableResource, DisposalCall, dispose_registered_resources},
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum StackKind {
    Sync,
    Async,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum StackMethod {
    Constructor,
    Use,
    Adopt,
    Defer,
    Move,
    Disposed,
    Dispose,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) struct StackBuiltin(pub StackKind, pub StackMethod);

type Resources = Vec<DisposableResource<Value>>;

pub(in crate::runtime) struct DisposableStack {
    kind: StackKind,
    pending: RefCell<Option<Resources>>,
}

impl DisposableStack {
    fn new(kind: StackKind, resources: Resources) -> Self {
        Self {
            kind,
            pending: RefCell::new(Some(resources)),
        }
    }

    pub(in crate::runtime) fn visit_values(&self, mut visit: impl FnMut(&Value)) {
        if let Some(resources) = self.pending.borrow().as_ref() {
            for resource in resources {
                resource.visit_values(&mut visit);
            }
        }
    }

    pub(in crate::runtime) fn clear(&self) {
        self.pending.borrow_mut().take();
    }
}

impl StackKind {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Sync => "DisposableStack",
            Self::Async => "AsyncDisposableStack",
        }
    }

    fn dispose_name(self) -> &'static str {
        match self {
            Self::Sync => "dispose",
            Self::Async => "disposeAsync",
        }
    }

    fn dispose_symbol(self) -> Symbol {
        match self {
            Self::Sync => Symbol::dispose(),
            Self::Async => Symbol::async_dispose(),
        }
    }

    fn allocate(
        self,
        context: &Context,
        prototype: Option<Prototype>,
        resources: Resources,
    ) -> Value {
        let prototype = prototype
            .unwrap_or_else(|| Prototype::Object(context.disposable_stack_prototype(self).clone()));
        Value::Object(Object::disposable_stack(
            prototype,
            DisposableStack::new(self, resources),
        ))
    }

    pub(in crate::runtime) fn construct(self, context: &Context, prototype: Option<Prototype>) -> Value {
        self.allocate(context, prototype, Vec::new())
    }

    fn state<'a>(self, context: &Context, receiver: &'a Value) -> Result<&'a DisposableStack> {
        let Value::Object(object) = receiver else {
            return context.type_error("disposable stack requires a stack receiver");
        };
        match object.disposable_stack_state() {
            Some(stack) if stack.kind == self => Ok(stack),
            _ => context.type_error("disposable stack has an incompatible receiver"),
        }
    }

    fn capture(
        self,
        context: &mut Context,
        resource: &Value,
    ) -> Result<Option<DisposableResource<Value>>> {
        if self == Self::Async {
            return context.async_disposable(resource).map(Some);
        }
        Ok(context.sync_dispose_method(resource)?.map(|method| {
            DisposableResource::Sync(DisposalCall {
                receiver: resource.clone(),
                method,
                argument: None,
            })
        }))
    }

    fn callback(
        self,
        context: &Context,
        method: Value,
        argument: Option<Value>,
    ) -> Result<DisposableResource<Value>> {
        if !method.is_callable() {
            return context.type_error("disposal callback must be callable");
        }
        let call = DisposalCall {
            receiver: Value::Undefined,
            method,
            argument,
        };
        Ok(match self {
            Self::Sync => DisposableResource::Sync(call),
            Self::Async => DisposableResource::Async(call),
        })
    }
}

impl StackBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self.1 {
            StackMethod::Constructor => (self.0.name(), 0),
            StackMethod::Use => ("use", 1),
            StackMethod::Adopt => ("adopt", 2),
            StackMethod::Defer => ("defer", 1),
            StackMethod::Move => ("move", 0),
            StackMethod::Disposed => ("get disposed", 0),
            StackMethod::Dispose => (self.0.dispose_name(), 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let Self(kind, method) = self;
        if method == StackMethod::Constructor {
            return context.type_error(format!("{} requires new", kind.name()));
        }
        if method == StackMethod::Dispose && kind == StackKind::Async {
            let result = Promise::pending();
            match kind.state(context, &receiver) {
                Ok(stack) => {
                    let resources = stack.pending.borrow_mut().take().unwrap_or_default();
                    context.advance_stack_disposal(
                        result.clone(),
                        Disposal::from_resources(resources, Ok(())),
                        Ok(Value::Undefined),
                    )?;
                }
                Err(Control::Throw(reason)) => context.finish(&result, Err(reason))?,
                Err(error) => return Err(error),
            }
            return Ok(Value::Promise(result));
        }

        let stack = kind.state(context, &receiver)?;
        let disposed = stack.pending.borrow().is_none();
        match method {
            StackMethod::Disposed => return Ok(Value::Bool(disposed)),
            StackMethod::Dispose => {
                let resources = stack.pending.borrow_mut().take().unwrap_or_default();
                return dispose_registered_resources(context, resources, Ok(Value::Undefined));
            }
            _ if disposed => return context.reference_error("disposable stack is disposed"),
            StackMethod::Move => {
                let resources = stack.pending.borrow_mut().take().expect("pending stack");
                let moved = kind.allocate(context, None, resources);
                context.heap.record_mutation(&moved);
                return Ok(moved);
            }
            _ => {}
        }

        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let (returned, resource) = match method {
            StackMethod::Use => {
                let resource = kind.capture(context, &first)?;
                (first, resource)
            }
            StackMethod::Adopt => {
                let callback = args.next().unwrap_or(Value::Undefined);
                let resource = kind.callback(context, callback, Some(first.clone()))?;
                (first, Some(resource))
            }
            StackMethod::Defer => {
                let resource = kind.callback(context, first, None)?;
                (Value::Undefined, Some(resource))
            }
            _ => unreachable!("remaining methods register resources"),
        };

        // Resolving a resource's method runs user code before registration.
        // A getter can dispose or move the stack while that lookup runs.
        if let Some(resource) = resource
            && let Some(resources) = stack.pending.borrow_mut().as_mut()
        {
            resources.push(resource);
            context.heap.record_mutation(&receiver);
        }
        Ok(returned)
    }
}

impl Context {
    pub(in crate::runtime) fn disposable_stack_prototype(&self, kind: StackKind) -> &Rc<Object> {
        self.disposable_stack_prototypes[kind as usize].get_or_init(|| {
            let prototype = self.ordinary_object();
            for method in [
                StackMethod::Constructor,
                StackMethod::Use,
                StackMethod::Adopt,
                StackMethod::Defer,
                StackMethod::Move,
                StackMethod::Dispose,
            ] {
                let builtin = StackBuiltin(kind, method);
                let name = if method == StackMethod::Constructor {
                    "constructor"
                } else {
                    builtin.name_length().0
                };
                let value = NativeFunction::stack_builtin(builtin);
                if method == StackMethod::Dispose {
                    prototype.define_symbol(kind.dispose_symbol(), value.clone(), false);
                }
                prototype.define(name.into(), value, false);
            }
            prototype.define_accessor(
                "disposed".into(),
                NativeFunction::stack_builtin(StackBuiltin(kind, StackMethod::Disposed)),
                true,
                false,
            );
            prototype.apply_symbol_descriptor(
                Symbol::to_string_tag(),
                PropertyDescriptor {
                    value: Some(Value::String(kind.name().into())),
                    configurable: Some(true),
                    ..PropertyDescriptor::default()
                },
                true,
            );
            prototype
        })
    }

    pub(in crate::runtime) fn advance_stack_disposal(
        &mut self,
        result: Rc<Promise>,
        disposal: Disposal,
        outcome: Result<Value>,
    ) -> Result<()> {
        match disposal.advance(self, outcome) {
            Ok(DisposalProgress::Complete) => self.finish(&result, Ok(Value::Undefined)),
            Ok(DisposalProgress::Await(input, disposal)) => {
                self.schedule_stack_disposal(input, disposal, result)
            }
            Err(Control::Throw(reason)) => self.finish(&result, Err(reason)),
            Err(error) => Err(error),
        }
    }
}
