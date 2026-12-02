use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
};

use crate::{
    Control, Vm,
    module::{ModulePhase, ModuleRequest},
};

use crate::runtime::{
    Context, ErrorKind, EvalError, NativeFunction, Object, Promise, PropertyKey, Result, Symbol,
    Value, host::module_host::DynamicImport, is_object, is_string, object::Prototype, string_units,
};

thread_local! {
    static REALM_DEPTH: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
pub(in crate::runtime) struct RealmAnchor {
    parked: RefCell<Option<Box<Context>>>,
    shadow: OnceCell<Weak<ShadowRealm>>,
}

struct Parked<'a> {
    destination: &'a mut Context,
    anchor: Rc<RealmAnchor>,
}

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        *self.destination = *self
            .anchor
            .parked
            .borrow_mut()
            .take()
            .expect("suspended context");
        REALM_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

struct Resume<'a> {
    anchor: &'a RealmAnchor,
    context: Option<Box<Context>>,
}

impl Drop for Resume<'_> {
    fn drop(&mut self) {
        self.anchor.parked.replace(self.context.take());
    }
}

#[derive(Clone)]
pub(in crate::runtime) struct RealmSource {
    anchor: Weak<RealmAnchor>,
    pub(in crate::runtime) owner: Option<Rc<ShadowRealm>>,
}

impl RealmSource {
    pub(in crate::runtime) fn from_anchor(anchor: &Weak<RealmAnchor>) -> Option<Self> {
        let realm = anchor.upgrade()?;
        Some(Self {
            anchor: anchor.clone(),
            owner: realm.shadow.get().and_then(Weak::upgrade),
        })
    }
    fn active(context: &Context) -> Self {
        let anchor = &context.realm_anchor;
        Self {
            anchor: Rc::downgrade(anchor),
            owner: anchor.shadow.get().and_then(Weak::upgrade),
        }
    }

    pub(in crate::runtime) fn access<T>(&self, operation: impl FnOnce(&mut Context) -> Result<T>) -> Result<T> {
        let Some(anchor) = self.anchor.upgrade() else {
            return Err(Control::Bail(
                "wrapped function realm has been released".into(),
            ));
        };
        let parked = anchor.parked.borrow_mut().take();
        if let Some(context) = parked {
            let mut resume = Resume {
                anchor: &anchor,
                context: Some(context),
            };
            return operation(resume.context.as_mut().expect("active context"));
        }
        let Some(owner) = &self.owner else {
            return Err(Control::Bail(
                "wrapped function realm is unavailable".into(),
            ));
        };
        let mut context = owner
            .context
            .try_borrow_mut()
            .map_err(|_| Control::Bail("wrapped function realm is already active".into()))?;
        operation(&mut context)
    }
}

pub(in crate::runtime) struct ShadowRealm {
    pub(in crate::runtime) anchor: Rc<RealmAnchor>,
    pub(in crate::runtime) context: RefCell<Context>,
    queued: Cell<bool>,
    imports: RefCell<Vec<PendingImport>>,
}

struct PendingImport {
    inner: Rc<Promise>,
    outer: Rc<Promise>,
    export: PropertyKey,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ShadowBuiltin {
    Constructor,
    Evaluate,
    ImportValue,
}

impl ShadowBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("ShadowRealm", 0),
            Self::Evaluate => ("evaluate", 1),
            Self::ImportValue => ("importValue", 2),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        caller: &mut Context,
        receiver: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        if self == Self::Constructor {
            return caller.type_error("ShadowRealm must be constructed with new");
        }
        let Value::Object(object) = &receiver else {
            return caller.type_error("ShadowRealm method requires a ShadowRealm");
        };
        let Some(realm) = object.shadow_realm().cloned() else {
            return caller.type_error("ShadowRealm method requires a ShadowRealm");
        };
        let source = realm.source();
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        match self {
            Self::Evaluate => {
                if !is_string(&first) {
                    return caller.type_error("ShadowRealm source must be a string");
                }
                let mut parse_failed = false;
                let evaluated = caller.suspend_realm(|| {
                    source.access(|context| {
                        context.steps = 0;
                        context.with_job(|context| {
                            context.perform_eval_with_stage(first, None, &mut parse_failed)
                        })
                    })
                })?;
                caller.schedule_shadow_realm(&realm);
                let value = match evaluated {
                    Ok(value) => value,
                    Err(Control::Throw(reason)) if parse_failed => {
                        return caller.syntax_error(copy_message(&reason));
                    }
                    Err(error) => return Err(copy_throw(caller, error)),
                };
                wrap_value(caller, &source, value)
            }
            Self::ImportValue => {
                let specifier = caller.coerce_string_value(first)?;
                let export = args.next().unwrap_or(Value::Undefined);
                if !is_string(&export) {
                    return caller.type_error("ShadowRealm export name must be a string");
                }
                let inner = Promise::pending();
                let outer = Promise::pending();
                source.access(|context| {
                    let request = ModuleRequest {
                        specifier: string_units(&specifier)
                            .expect("string specifier")
                            .collect(),
                        attributes: Vec::new(),
                        phase: ModulePhase::Evaluation,
                    };
                    let referrer = context.shadow_script_referrer();
                    context.queue_dynamic_import(DynamicImport {
                        referrer,
                        request,
                        result: inner.clone(),
                    });
                    Ok(())
                })?;
                realm.imports.borrow_mut().push(PendingImport {
                    inner,
                    outer: outer.clone(),
                    export: PropertyKey::from_value(&export),
                });
                caller.schedule_shadow_realm(&realm);
                Ok(Value::Promise(outer))
            }
            Self::Constructor => unreachable!(),
        }
    }
}

fn copy_message(reason: &Value) -> String {
    match reason {
        Value::Object(error) if error.is_error() => {
            error.get("message").filter(is_string).map_or_else(
                || "ShadowRealm evaluation failed".into(),
                |value| value.to_string(),
            )
        }
        value if !is_object(value) => value.to_string(),
        _ => "ShadowRealm evaluation threw an object".into(),
    }
}

fn copy_throw(caller: &Context, error: Control<Value>) -> Control<Value> {
    match error {
        Control::Throw(reason) => {
            Control::Throw(caller.error_value(ErrorKind::Type, copy_message(&reason)))
        }
        error => error,
    }
}

fn wrap_value(destination: &mut Context, source: &RealmSource, value: Value) -> Result<Value> {
    if !is_object(&value) {
        return Ok(value);
    }
    if !value.is_callable() {
        return destination
            .type_error("only primitives and callable values can cross a ShadowRealm");
    }
    let metadata = destination.suspend_realm(|| {
        source.access(|ctx| {
            let length_key = PropertyKey::String("length".into());
            let length = if ctx.proxy_target_property(&value, &length_key)?.is_some() {
                match ctx.get(&value, "length")? {
                    Value::Number(n) => n.trunc().max(0.0),
                    _ => 0.0,
                }
            } else {
                0.0
            };
            let name = ctx.get(&value, "name")?;
            Ok((
                length,
                if is_string(&name) {
                    name
                } else {
                    Value::String("".into())
                },
            ))
        })
    })?;
    let (length, name) = metadata.map_err(|error| copy_throw(destination, error))?;
    let source = source.clone();
    let wrapper_realm = Rc::downgrade(&destination.realm_anchor);
    let wrapped = destination.host_function("", 0, move |caller, receiver, args| {
        let outgoing = RealmSource::active(caller);
        caller.with_host_realm(&wrapper_realm, |destination| {
            let result = destination.suspend_realm(|| {
                source.access(|context| {
                    let mut transferred = Vec::with_capacity(args.len());
                    for value in args {
                        transferred.push(wrap_value(context, &outgoing, value)?);
                    }
                    let receiver = wrap_value(context, &outgoing, receiver)?;
                    Vm::call(context, &value, receiver, transferred)
                })
            })?;
            if let Some(realm) = &source.owner {
                destination.schedule_shadow_realm(realm);
            }
            let result = result.map_err(|error| copy_throw(destination, error))?;
            wrap_value(destination, &source, result)
        })
    });
    let backing = destination
        .native_backing(&wrapped)
        .expect("wrapped function backing");
    backing.define_read_only("length".into(), Value::Number(length));
    backing.define_read_only("name".into(), name);
    Ok(wrapped)
}

impl ShadowRealm {
    fn source(self: &Rc<Self>) -> RealmSource {
        RealmSource {
            anchor: Rc::downgrade(&self.anchor),
            owner: Some(self.clone()),
        }
    }

    pub(in crate::runtime) fn ready(&self) -> bool {
        self.context
            .try_borrow()
            .is_ok_and(|context| context.pending_jobs() != 0)
    }
}

impl Context {
    pub(in crate::runtime) fn suspend_realm<T>(&mut self, operation: impl FnOnce() -> T) -> Result<T> {
        let can_enter = REALM_DEPTH.with(|depth| {
            if depth.get() >= 64 {
                return false;
            }
            depth.set(depth.get() + 1);
            true
        });
        if !can_enter {
            return self.range_error("ShadowRealm nesting limit");
        }
        let anchor = self.realm_anchor.clone();
        anchor.parked.replace(Some(Box::new(std::mem::take(self))));
        let _parked = Parked {
            destination: self,
            anchor,
        };
        Ok(operation())
    }

    pub(in crate::runtime) fn shadow_realm_prototype(&self) -> &Rc<Object> {
        self.shadow_realm_prototype.get_or_init(|| {
            use ShadowBuiltin::*;
            let prototype = self.ordinary_object();
            for (name, builtin) in [
                ("constructor", Constructor),
                ("evaluate", Evaluate),
                ("importValue", ImportValue),
            ] {
                prototype.define(name.into(), NativeFunction::shadow_builtin(builtin), false);
            }
            prototype.apply_symbol_descriptor(
                Symbol::to_string_tag(),
                crate::runtime::object::PropertyDescriptor {
                    value: Some(Value::String("ShadowRealm".into())),
                    writable: Some(false),
                    enumerable: Some(false),
                    configurable: Some(true),
                    ..Default::default()
                },
                true,
            );
            prototype
        })
    }

    pub(in crate::runtime) fn construct_shadow_realm(&mut self, new_target: Option<&Value>) -> Result<Value> {
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.shadow_realm_prototype().clone())
        })?;
        Ok(Value::Object(Object::new_shadow_realm(
            prototype,
            self.new_child_realm(false),
        )))
    }

    pub(in crate::runtime) fn new_child_realm(&self, is_host_realm: bool) -> Rc<ShadowRealm> {
        let mut child = Self::new();
        child.is_host_realm = is_host_realm;
        child.has_proxies = is_host_realm;
        child.set_step_limit(self.step_limit());
        child.clone_shadow_module_host(self);
        let anchor = child.realm_anchor.clone();
        let shadow = Rc::new(ShadowRealm {
            anchor: anchor.clone(),
            context: RefCell::new(child),
            queued: Cell::new(false),
            imports: RefCell::default(),
        });
        let _ = anchor.shadow.set(Rc::downgrade(&shadow));
        shadow
    }

    pub(in crate::runtime) fn schedule_shadow_realm(&mut self, realm: &Rc<ShadowRealm>) {
        if realm.ready() && !realm.queued.replace(true) {
            self.queue_shadow_realm(realm.clone());
        }
    }

    pub(in crate::runtime) fn run_shadow_realm(&mut self, realm: Rc<ShadowRealm>) -> Result<()> {
        realm.queued.set(false);
        let source = realm.source();
        let outcome = self.suspend_realm(|| {
            source.access(|ctx| {
                ctx.run_jobs(1).map_err(|error| match error {
                    EvalError::Exception(reason) => Control::Throw(reason),
                    EvalError::Syntax(message) | EvalError::Unsupported(message) => {
                        Control::Bail(message)
                    }
                    EvalError::Stopped => Control::Halt,
                })?;
                Ok(())
            })
        })?;
        outcome.map_err(|error| copy_throw(self, error))?;
        let ready = {
            let mut imports = realm.imports.borrow_mut();
            let mut ready = Vec::new();
            let mut index = 0;
            while index < imports.len() {
                if let Some(outcome) = imports[index].inner.result() {
                    ready.push((imports.remove(index), outcome));
                } else {
                    index += 1;
                }
            }
            ready
        };
        for (job, outcome) in ready {
            let result = match outcome {
                Ok(namespace) => {
                    let exported = self.suspend_realm(|| {
                        source.access(|context| {
                            if context
                                .proxy_target_property(&namespace, &job.export)?
                                .is_none()
                            {
                                return context
                                    .type_error("module does not have the requested export");
                            }
                            context.get_key(&namespace, &job.export)
                        })
                    })?;
                    exported
                        .map_err(|error| copy_throw(self, error))
                        .and_then(|value| wrap_value(self, &source, value))
                }
                Err(reason) => Err(copy_throw(self, Control::Throw(reason))),
            };
            match result {
                Ok(value) => self.finish(&job.outer, Ok(value))?,
                Err(Control::Throw(reason)) => self.finish(&job.outer, Err(reason))?,
                Err(error) => return Err(error),
            }
        }
        self.schedule_shadow_realm(&realm);
        Ok(())
    }
}
