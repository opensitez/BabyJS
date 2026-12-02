use std::{collections::HashMap, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, Result, Value, builtins::collection::define_tag,
    builtins::weak_collection::WeakKey, object::Prototype,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum WeakRefBuiltin {
    Constructor,
    Deref,
}

impl WeakRefBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("WeakRef", 1),
            Self::Deref => ("deref", 0),
        }
    }

    pub(in crate::runtime) fn call(self, context: &mut Context, receiver: Value) -> Result<Value> {
        if self == Self::Constructor {
            return context.type_error("WeakRef constructor requires new");
        }
        let Value::Object(object) = receiver else {
            return context.type_error("WeakRef.deref requires a WeakRef receiver");
        };
        let Some(target) = object.weak_reference_target() else {
            return context.type_error("WeakRef.deref requires a WeakRef receiver");
        };
        let live = target.borrow().as_ref().and_then(WeakKey::upgrade);
        if let Some(value) = live {
            context.keep_during_job(&value);
            Ok(value)
        } else {
            target.borrow_mut().take();
            Ok(Value::Undefined)
        }
    }
}

#[derive(Default)]
pub(in crate::runtime) struct JobRetention {
    depth: usize,
    kept: HashMap<WeakKey, Value>,
}

impl Context {
    /// Run a group of synchronous host operations in a single ECMAScript job.
    ///
    /// WeakRef constructors and successful dereferences keep their targets alive
    /// until the outermost host job returns. Standalone script, module, and call
    /// entry points apply this boundary automatically.
    pub fn with_job<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.job_retention.depth += 1;
        let result = run(self);
        self.job_retention.depth -= 1;
        if self.job_retention.depth == 0 {
            self.clear_kept_objects();
        }
        result
    }

    /// Clear the retention added by WeakRef construction and deref calls.
    ///
    /// Hosts that define custom job boundaries may call this directly.
    pub fn clear_kept_objects(&mut self) {
        self.job_retention.kept.clear();
    }

    fn keep_during_job(&mut self, value: &Value) {
        let key = WeakKey::from_value(value).expect("WeakRef keeps a weakly referencable value");
        self.job_retention
            .kept
            .entry(key)
            .or_insert_with(|| value.clone());
    }

    pub(in crate::runtime) fn construct_weak_ref(
        &mut self,
        value: Value,
        new_target: Option<&Value>,
    ) -> Result<Value> {
        let Some(key) = WeakKey::from_value(&value) else {
            return self.type_error("WeakRef target must be an object or unregistered Symbol");
        };
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.weak_ref_prototype().clone())
        })?;
        self.heap.record_weak_target(&value);
        self.keep_during_job(&value);
        Ok(Value::Object(Object::weak_reference(prototype, key)))
    }

    pub(in crate::runtime) fn weak_ref_prototype(&self) -> &Rc<Object> {
        self.weak_ref_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            prototype.define(
                "constructor".into(),
                NativeFunction::weak_ref(WeakRefBuiltin::Constructor),
                false,
            );
            prototype.define(
                "deref".into(),
                NativeFunction::weak_ref(WeakRefBuiltin::Deref),
                false,
            );
            define_tag(&prototype, "WeakRef");
            prototype
        })
    }
}
