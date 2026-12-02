use std::fmt;

use super::{
    Cell, Context, Control, ErrorKind, Native, NativeFunction, Object, OnceCell, Promise, Rc,
    RefCell, Result, Value, Vm, callable,
};
use crate::runtime::{builtins::symbol::PropertyKey, object::Prototype};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum Combinator {
    All,
    AllSettled,
    AllKeyed,
    AllSettledKeyed,
    Any,
    Race,
}

impl Combinator {
    pub(in crate::runtime) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "all" => Self::All,
            "allSettled" => Self::AllSettled,
            "allKeyed" => Self::AllKeyed,
            "allSettledKeyed" => Self::AllSettledKeyed,
            "any" => Self::Any,
            "race" => Self::Race,
            _ => return None,
        })
    }

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::AllSettled => "allSettled",
            Self::AllKeyed => "allKeyed",
            Self::AllSettledKeyed => "allSettledKeyed",
            Self::Any => "any",
            Self::Race => "race",
        }
    }

    fn keyed(self) -> bool {
        matches!(self, Self::AllKeyed | Self::AllSettledKeyed)
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        constructor: Value,
        iterable: Value,
    ) -> Result<Value> {
        let capability = Capability::new(context, &constructor)?;
        let result = self.iterate(context, constructor, iterable, &capability);
        if let Err(error) = result {
            capability.reject_control(context, error)?;
        }
        Ok(capability.promise)
    }

    fn iterate(
        self,
        context: &mut Context,
        constructor: Value,
        iterable: Value,
        capability: &Capability,
    ) -> Result<()> {
        let promise_resolve = context.get(&constructor, "resolve")?;
        if !callable(&promise_resolve) {
            return context.type_error("Promise constructor resolve must be callable");
        }
        let state = Rc::new(RefCell::new(Elements {
            remaining: 1,
            values: Vec::new(),
            keys: self.keyed().then(Vec::new),
            resolve: capability.resolve.clone(),
            reject: capability.reject.clone(),
        }));
        if self.keyed() {
            if !super::is_object(&iterable) {
                return context.type_error("keyed Promise combinators require an object");
            }
            for key in context.proxy_own_keys(&iterable)? {
                context.tick()?;
                if context
                    .proxy_target_property(&iterable, &key)?
                    .is_some_and(|property| property.enumerable)
                {
                    let value = context.get_key(&iterable, &key)?;
                    state
                        .borrow_mut()
                        .keys
                        .as_mut()
                        .expect("keyed result")
                        .push(key);
                    self.add_element(
                        context,
                        &constructor,
                        &promise_resolve,
                        capability,
                        &state,
                        value,
                    )?;
                }
            }
            finish_element(context, self, &state)?;
            return Ok(());
        }
        let mut iterator = context.synchronous_iterator(&iterable)?;
        while let Some(value) = context.next_loop_item(&mut iterator)? {
            let result = context.tick().and_then(|()| {
                self.add_element(
                    context,
                    &constructor,
                    &promise_resolve,
                    capability,
                    &state,
                    value,
                )
            });
            if result.is_err() {
                return context.finish_iteration(&mut iterator, result);
            }
        }
        if self != Self::Race {
            finish_element(context, self, &state)?;
        }
        Ok(())
    }

    fn add_element(
        self,
        context: &mut Context,
        constructor: &Value,
        promise_resolve: &Value,
        capability: &Capability,
        state: &Rc<RefCell<Elements>>,
        value: Value,
    ) -> Result<()> {
        let index = (self != Self::Race).then(|| {
            let mut state = state.borrow_mut();
            let index = state.values.len();
            state.values.push(Value::Undefined);
            index
        });
        let next = Vm::call(context, promise_resolve, constructor.clone(), vec![value])?;
        let handlers = if let Some(index) = index {
            state.borrow_mut().remaining += 1;
            let element = Rc::new(Element {
                state: RefCell::new(Some(state.clone())),
                index,
                mode: self,
                fulfillment_backing: OnceCell::new(),
                rejection_backing: OnceCell::new(),
            });
            match self {
                Self::All | Self::AllKeyed => {
                    vec![element.function(false), capability.reject.clone()]
                }
                Self::AllSettled | Self::AllSettledKeyed => {
                    vec![element.function(false), element.function(true)]
                }
                Self::Any => vec![capability.resolve.clone(), element.function(true)],
                Self::Race => unreachable!(),
            }
        } else {
            vec![capability.resolve.clone(), capability.reject.clone()]
        };
        let then = context.get(&next, "then")?;
        Vm::call(context, &then, next, handlers).map(|_| ())
    }
}

pub(in crate::runtime) struct CapabilityExecutor {
    pub(in crate::runtime) backing: OnceCell<Rc<Object>>,
    callbacks: RefCell<Option<(Value, Value)>>,
    assigned: Cell<bool>,
}

impl fmt::Debug for CapabilityExecutor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapabilityExecutor")
            .finish_non_exhaustive()
    }
}

impl CapabilityExecutor {
    pub(in crate::runtime) fn call(&self, context: &Context, resolve: Value, reject: Value) -> Result<Value> {
        if self.assigned.get() {
            return context.type_error("Promise capability executor received functions already");
        }
        if !matches!(resolve, Value::Undefined) || !matches!(reject, Value::Undefined) {
            self.assigned.set(true);
            if let Some(callbacks) = self.callbacks.borrow_mut().as_mut() {
                *callbacks = (resolve, reject);
            }
        }
        Ok(Value::Undefined)
    }
}

pub(in crate::runtime) struct Capability {
    pub(in crate::runtime) promise: Value,
    resolve: Value,
    reject: Value,
}

impl Capability {
    pub(in crate::runtime) fn into_object(self, context: &Context) -> Value {
        let object = context.ordinary_object();
        object.define("promise".into(), self.promise, true);
        object.define("resolve".into(), self.resolve, true);
        object.define("reject".into(), self.reject, true);
        Value::Object(object)
    }

    pub(in crate::runtime) fn new(context: &mut Context, constructor: &Value) -> Result<Self> {
        if NativeFunction::is_promise_constructor(constructor) {
            let promise = Promise::pending();
            let (resolve, reject) = super::Resolver::new(&promise).functions();
            return Ok(Self {
                promise: Value::Promise(promise),
                resolve,
                reject,
            });
        }
        if !crate::runtime::execution::class::is_superclass_constructor(constructor) {
            return context.type_error("Promise receiver must be a constructor");
        }
        let executor = Rc::new(CapabilityExecutor {
            backing: OnceCell::new(),
            callbacks: RefCell::new(Some((Value::Undefined, Value::Undefined))),
            assigned: Cell::new(false),
        });
        let value = Native::CapabilityExecutor(executor.clone()).value();
        let promise = context.construct_value(constructor, None, vec![value], 0);
        let (resolve, reject) = executor
            .callbacks
            .borrow_mut()
            .take()
            .expect("capture is active");
        let promise = promise?;
        if !callable(&resolve) || !callable(&reject) {
            return context.type_error(
                "Promise constructor must provide callable resolve and reject functions",
            );
        }
        Ok(Self {
            promise,
            resolve,
            reject,
        })
    }

    pub(in crate::runtime) fn visit_edges<'a>(
        &'a self,
        mut visit: impl FnMut(crate::runtime::collector::Edge<'a>),
    ) {
        for value in [&self.promise, &self.resolve, &self.reject] {
            if let Some(edge) = crate::runtime::collector::Edge::from_value(value) {
                visit(edge);
            }
        }
    }

    pub(in crate::runtime) fn resolve(&self, context: &mut Context, value: Value) -> Result<Value> {
        Vm::call(context, &self.resolve, Value::Undefined, vec![value])
    }

    pub(in crate::runtime) fn reject(&self, context: &mut Context, reason: Value) -> Result<Value> {
        Vm::call(context, &self.reject, Value::Undefined, vec![reason])
    }

    fn reject_control(&self, context: &mut Context, error: Control<Value>) -> Result<()> {
        match error {
            Control::Throw(reason) => self.reject(context, reason).map(|_| ()),
            error => Err(error),
        }
    }
}

#[derive(Debug)]
struct Elements {
    remaining: usize,
    values: Vec<Value>,
    keys: Option<Vec<PropertyKey>>,
    resolve: Value,
    reject: Value,
}

pub(in crate::runtime) struct Element {
    state: RefCell<Option<Rc<RefCell<Elements>>>>,
    index: usize,
    mode: Combinator,
    fulfillment_backing: OnceCell<Rc<Object>>,
    rejection_backing: OnceCell<Rc<Object>>,
}

impl fmt::Debug for Element {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Element")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Element {
    fn function(self: &Rc<Self>, reject: bool) -> Value {
        Native::CombinatorElement(self.clone(), reject).value()
    }

    pub(in crate::runtime) fn backing(&self, reject: bool) -> &OnceCell<Rc<Object>> {
        if reject {
            &self.rejection_backing
        } else {
            &self.fulfillment_backing
        }
    }

    pub(in crate::runtime) fn call(&self, context: &mut Context, value: Value, reject: bool) -> Result<Value> {
        let Some(state) = self.state.borrow_mut().take() else {
            return Ok(Value::Undefined);
        };
        let value = if matches!(
            self.mode,
            Combinator::AllSettled | Combinator::AllSettledKeyed
        ) {
            let record = context.ordinary_object();
            let (status, name) = if reject {
                ("rejected", "reason")
            } else {
                ("fulfilled", "value")
            };
            record.define("status".into(), Value::String(status.into()), true);
            record.define(name.into(), value, true);
            Value::Object(record)
        } else {
            value
        };
        state.borrow_mut().values[self.index] = value;
        finish_element(context, self.mode, &state)
    }
}

fn finish_element(
    context: &mut Context,
    mode: Combinator,
    state: &RefCell<Elements>,
) -> Result<Value> {
    let (callback, values, keys) = {
        let mut state = state.borrow_mut();
        state.remaining -= 1;
        if state.remaining != 0 {
            return Ok(Value::Undefined);
        }
        let callback = if mode == Combinator::Any {
            state.reject.clone()
        } else {
            state.resolve.clone()
        };
        (
            callback,
            std::mem::take(&mut state.values),
            state.keys.take(),
        )
    };
    if let Some(keys) = keys {
        let object = Object::new(None);
        for (key, value) in keys.into_iter().zip(values) {
            object.define_key(key, value, true);
        }
        return Vm::call(
            context,
            &callback,
            Value::Undefined,
            vec![Value::Object(object)],
        );
    }
    let array = context.create_array(values);
    let outcome = if mode == Combinator::Any {
        let object = context.allocate_error(Prototype::Object(
            context.error_prototype(ErrorKind::Aggregate).clone(),
        ));
        object.define("errors".into(), array, false);
        Value::Object(object)
    } else {
        array
    };
    Vm::call(context, &callback, Value::Undefined, vec![outcome])
}
