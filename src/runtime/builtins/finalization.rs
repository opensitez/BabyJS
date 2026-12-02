use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::{Rc, Weak},
};

use crate::Vm;

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag,
    builtins::weak_collection::WeakKey, object::Prototype,
};

pub(in crate::runtime) struct Registry {
    data: RefCell<RegistryData>,
}

struct RegistryData {
    callback: Option<Value>,
    registered: Vec<Registration>,
    ready: VecDeque<CleanupValue>,
    scheduled: bool,
}

struct Registration {
    target: WeakKey,
    cleanup: CleanupValue,
}

struct CleanupValue {
    held: Value,
    token: Option<WeakKey>,
}

impl Registry {
    fn new(callback: Value) -> Self {
        Self {
            data: RefCell::new(RegistryData {
                callback: Some(callback),
                registered: Vec::new(),
                ready: VecDeque::new(),
                scheduled: false,
            }),
        }
    }

    fn register(&self, target: WeakKey, held: Value, token: Option<WeakKey>) {
        self.data.borrow_mut().registered.push(Registration {
            target,
            cleanup: CleanupValue { held, token },
        });
    }

    fn unregister(&self, token: &WeakKey) -> bool {
        let mut data = self.data.borrow_mut();
        let before = data.registered.len() + data.ready.len();
        data.registered
            .retain(|cell| cell.cleanup.token.as_ref() != Some(token));
        data.ready.retain(|cell| cell.token.as_ref() != Some(token));
        before != data.registered.len() + data.ready.len()
    }

    fn mark_dead(&self) {
        let mut data = self.data.borrow_mut();
        let RegistryData {
            registered, ready, ..
        } = &mut *data;
        registered.retain_mut(|cell| {
            if cell.target.alive() {
                return true;
            }
            ready.push_back(CleanupValue {
                held: std::mem::replace(&mut cell.cleanup.held, Value::Undefined),
                token: cell.cleanup.token.take(),
            });
            false
        });
    }

    fn schedule(&self) -> bool {
        let mut data = self.data.borrow_mut();
        if data.scheduled || data.ready.is_empty() {
            return false;
        }
        data.scheduled = true;
        true
    }

    fn run(&self, context: &mut Context) -> Result<()> {
        let callback = self.data.borrow().callback.clone();
        let Some(callback) = callback else {
            return Ok(());
        };
        while !self.data.borrow().ready.is_empty() {
            context.tick()?;
            let held = self
                .data
                .borrow_mut()
                .ready
                .pop_front()
                .expect("ready cleanup cell")
                .held;
            Vm::call(context, &callback, Value::Undefined, vec![held])?;
        }
        Ok(())
    }

    pub(in crate::runtime) fn visit_values(&self, mut visitor: impl FnMut(&Value)) {
        let data = self.data.borrow();
        if let Some(callback) = &data.callback {
            visitor(callback);
        }
        for value in data
            .registered
            .iter()
            .map(|cell| &cell.cleanup)
            .chain(data.ready.iter())
        {
            visitor(&value.held);
        }
    }

    pub(in crate::runtime) fn clear(&self) {
        let mut data = self.data.borrow_mut();
        data.callback.take();
        data.registered.clear();
        data.ready.clear();
        data.scheduled = false;
    }
}

#[derive(Default)]
pub(in crate::runtime) struct Finalizers {
    registries: Vec<Weak<Object>>,
    pub(in crate::runtime) jobs: VecDeque<Rc<Object>>,
    prune_at: usize,
}

impl Finalizers {
    fn track(&mut self, registry: &Rc<Object>) {
        if self.registries.len() >= self.prune_at {
            self.registries
                .retain(|registry| registry.strong_count() > 0);
            self.reset_threshold();
        }
        self.registries.push(Rc::downgrade(registry));
    }

    fn reset_threshold(&mut self) {
        self.prune_at = self.registries.len().saturating_mul(2).max(32);
    }

    pub(in crate::runtime) fn schedule_collected_targets(&mut self) {
        self.registries.retain(|weak| {
            let Some(registry) = weak.upgrade() else {
                return false;
            };
            let state = registry
                .finalization_registry_state()
                .expect("tracked registry");
            state.mark_dead();
            if state.schedule() {
                self.jobs.push_back(registry);
            }
            true
        });
        self.reset_threshold();
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum FinalizationBuiltin {
    Constructor,
    Register,
    Unregister,
}

impl FinalizationBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("FinalizationRegistry", 1),
            Self::Register => ("register", 2),
            Self::Unregister => ("unregister", 1),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        if self == Self::Constructor {
            return context.type_error("FinalizationRegistry constructor requires new");
        }
        let Value::Object(object) = &receiver else {
            return context.type_error("FinalizationRegistry method requires a registry receiver");
        };
        let Some(registry) = object.finalization_registry_state() else {
            return context.type_error("FinalizationRegistry method requires a registry receiver");
        };
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let Some(key) = WeakKey::from_value(&first) else {
            return context.type_error(
                "FinalizationRegistry target or token must be an object or unregistered Symbol",
            );
        };
        if self == Self::Unregister {
            return Ok(Value::Bool(registry.unregister(&key)));
        }
        let held = args.next().unwrap_or(Value::Undefined);
        if Context::strict_eq(&held, &first) {
            return context.type_error("FinalizationRegistry held value cannot equal the target");
        }
        let token = match args.next().unwrap_or(Value::Undefined) {
            Value::Undefined => None,
            value => {
                let Some(token) = WeakKey::from_value(&value) else {
                    return context.type_error(
                        "FinalizationRegistry token must be an object or unregistered Symbol",
                    );
                };
                Some(token)
            }
        };
        context.heap.record_weak_target(&first);
        context.heap.record_mutation(&receiver);
        registry.register(key, held, token);
        Ok(Value::Undefined)
    }
}

impl Context {
    pub(in crate::runtime) fn construct_finalization_registry(
        &mut self,
        callback: Value,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        if !callback.is_callable() {
            return self.type_error("FinalizationRegistry cleanup callback must be callable");
        }
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.finalization_registry_prototype().clone())
        })?;
        let object = Object::finalization_registry(prototype, Registry::new(callback));
        self.finalizers.track(&object);
        Ok(Value::Object(object))
    }

    pub(in crate::runtime) fn finalization_registry_prototype(&self) -> &Rc<Object> {
        self.finalization_registry_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for builtin in [
                FinalizationBuiltin::Constructor,
                FinalizationBuiltin::Register,
                FinalizationBuiltin::Unregister,
            ] {
                let name = if builtin == FinalizationBuiltin::Constructor {
                    "constructor"
                } else {
                    builtin.name_length().0
                };
                prototype.define(
                    name.into(),
                    NativeFunction::finalization_registry(builtin),
                    false,
                );
            }
            define_tag(&prototype, "FinalizationRegistry");
            prototype
        })
    }

    pub(in crate::runtime) fn run_finalization_registry(&mut self, registry: Rc<Object>) -> Result<()> {
        let state = registry
            .finalization_registry_state()
            .expect("scheduled registry");
        let result = state.run(self);
        state.data.borrow_mut().scheduled = false;
        if state.schedule() {
            self.finalizers.jobs.push_back(registry);
        }
        result
    }
}
