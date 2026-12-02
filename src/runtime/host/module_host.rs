use std::{cell::Cell, collections::HashMap, rc::Rc};

use crate::runtime::{
    Context, Env, ErrorKind, NativeFunction, Object, Promise, PropertyKey, Result, Symbol, Value,
    is_object, string_units,
};
use crate::{
    Control, Vm,
    module::{
        ModuleContents, ModuleError, ModuleGraph, ModulePhase, ModuleRequest, ModuleSource,
        ModuleSourceData,
    },
};

type Loader =
    dyn Fn(Option<&str>, &ModuleRequest) -> std::result::Result<ModuleSource, ModuleError>;

type MetaUrl = dyn Fn(&str) -> Option<String>;

/// Loader policy and evaluated module instances belonging to one realm.
#[derive(Default)]
pub(in crate::runtime) struct ModuleState {
    host: Option<Box<ModuleHost>>,
    meta_url: Option<Rc<MetaUrl>>,
    cache: Option<Box<HashMap<String, CachedModule>>>,
    has_deferred: bool,
}

impl ModuleState {
    pub(in crate::runtime) fn meta_url(&self, id: &str) -> Option<String> {
        self.meta_url.as_ref().and_then(|url_for| url_for(id))
    }

    pub(in crate::runtime) fn has_deferred(&self) -> bool {
        self.has_deferred
    }
}

#[derive(Clone)]
struct ModuleHost {
    loader: Rc<Loader>,
    script_referrer: Option<Rc<str>>,
}

#[derive(Clone)]
pub(crate) struct CachedModule {
    pub env: Env<Value>,
    pub namespace: Rc<Object>,
    pub completion: Rc<Promise>,
    pub source: Option<Value>,
    pub deferred: Option<Rc<Object>>,
    pub started: Rc<Cell<bool>>,
}

pub(in crate::runtime) struct DynamicImport {
    pub referrer: Option<Rc<str>>,
    pub request: ModuleRequest,
    pub result: Rc<Promise>,
}

impl Context {
    pub(in crate::runtime) fn with_module_referrer<T>(
        &mut self,
        referrer: Option<Rc<str>>,
        operation: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if referrer.is_none() && self.active_module_referrer.is_none() {
            return operation(self);
        }
        let previous = std::mem::replace(&mut self.active_module_referrer, referrer);
        let result = operation(self);
        self.active_module_referrer = previous;
        result
    }

    pub(in crate::runtime) fn clone_shadow_module_host(&mut self, source: &Context) {
        self.modules.host = source.modules.host.clone();
        self.modules.meta_url = source.modules.meta_url.clone();
        if self.modules.host.is_some() {
            self.modules.cache.get_or_insert_with(Box::default);
        }
    }

    pub(in crate::runtime) fn shadow_script_referrer(&self) -> Option<Rc<str>> {
        self.modules.host
            .as_ref()
            .and_then(|host| host.script_referrer.clone())
    }
    pub(crate) fn deferred_not_ready<T>(&self) -> Result<T> {
        self.type_error("deferred module cannot be evaluated synchronously")
    }

    pub(in crate::runtime) fn ensure_deferred_own(
        &mut self,
        target: &Value,
        key: Option<&PropertyKey>,
    ) -> Result<()> {
        if self.modules.has_deferred
            && let Value::Object(object) = target
            && key.is_none_or(|key| object.deferred_trigger(key))
            && let Some(plan) = object.deferred_namespace()
        {
            plan.ensure(self)?;
        }
        Ok(())
    }

    pub(in crate::runtime) fn ensure_deferred_lookup(
        &mut self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<()> {
        if !self.modules.has_deferred || !is_object(target) || matches!(key, PropertyKey::Symbol(_))
        {
            return Ok(());
        }
        let mut current = self.to_prototype(target.clone())?;
        while let Some(object) = current {
            let target = object.clone().into_value();
            self.ensure_deferred_own(&target, Some(key))?;
            if object.stops_property_lookup(key) {
                break;
            }
            current = object.prototype();
        }
        Ok(())
    }
    /// Return the realm's abstract constructor for host module-source objects.
    pub fn abstract_module_source_constructor(&self) -> Value {
        NativeFunction::abstract_module_source()
    }

    /// Return a host function that evaluates a new ECMAScript script.
    pub fn host_eval_script_function(&self) -> Value {
        NativeFunction::host_eval_script()
    }

    /// Return the host's ArrayBuffer detachment operation.
    pub fn host_detach_array_buffer_function(&self) -> Value {
        NativeFunction::host_detach_array_buffer()
    }

    pub(in crate::runtime) fn eval_host_script(&mut self, source: Value) -> Result<Value> {
        let compiled = match source {
            Value::String(source) => {
                self.compile_evaluation_source(&source, crate::syntax::Grammar::EcmaScript)
            }
            Value::Utf16String(source) => {
                let (body, references) = match crate::syntax::compile_eval(
                    crate::syntax::EvalSource::Utf16(&source),
                    None,
                    Default::default(),
                    Default::default(),
                ) {
                    Ok(parsed) => parsed,
                    Err(message) => return self.syntax_error(message),
                };
                if !references.is_empty() {
                    return self.syntax_error("unresolved private name in script");
                }
                Ok((body, None))
            }
            _ => return self.type_error("evalScript requires a string"),
        };
        let result = compiled.and_then(|(body, script)| {
            self.check_call_depth(0).map_err(crate::EvalError::Exception)?;
            self.call_depth += 1;
            let result = self.execute_statements(&body, script, crate::syntax::Grammar::EcmaScript);
            self.call_depth -= 1;
            result
        });
        result.map_err(|error| match error {
            crate::EvalError::Syntax(message) => {
                Control::Throw(self.error_value(ErrorKind::Syntax, message))
            }
            crate::EvalError::Unsupported(message) => Control::Bail(message),
            crate::EvalError::Exception(reason) => Control::Throw(reason),
            crate::EvalError::Stopped => Control::Halt,
        })
    }

    pub(in crate::runtime) fn detach_host_buffer(&self, target: Value, key: Value) -> Result<Value> {
        let Value::Object(object) = target else {
            return self.type_error("detachArrayBuffer requires an ArrayBuffer");
        };
        let Some(buffer) = object.array_buffer_state() else {
            return self.type_error("detachArrayBuffer requires an ArrayBuffer");
        };
        if !matches!(key, Value::Undefined) {
            return self.type_error("ArrayBuffer detach key does not match");
        }
        buffer.detach(self)?;
        Ok(Value::Undefined)
    }

    /// Create an ordinary object populated with host-provided properties.
    pub fn host_object<'a>(&self, fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
        let object = self.ordinary_object();
        for (name, value) in fields {
            object.define(name.into(), value, true);
        }
        Value::Object(object)
    }

    pub(in crate::runtime) fn module_source_prototype(&self) -> &Rc<Object> {
        self.abstract_module_source_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            prototype.define(
                "constructor".into(),
                NativeFunction::abstract_module_source(),
                false,
            );
            prototype.define_accessor_key(
                PropertyKey::Symbol(Symbol::to_string_tag()),
                NativeFunction::module_source_tag(),
                true,
                false,
            );
            prototype
        })
    }

    pub(crate) fn module_source(&self, source: ModuleSourceData) -> Value {
        Value::Object(Object::module_source(
            self.module_source_prototype().clone(),
            source,
        ))
    }

    /// Install the host resolver used for dynamic imports. Module identities
    /// returned by this resolver are cached in this context.
    pub fn set_module_loader(
        &mut self,
        loader: impl Fn(Option<&str>, &ModuleRequest) -> std::result::Result<ModuleSource, ModuleError>
        + 'static,
    ) {
        self.modules.host = Some(Box::new(ModuleHost {
            loader: Rc::new(loader),
            script_referrer: None,
        }));
        self.modules.cache = Some(Box::new(HashMap::new()));
    }

    /// Provide the value of `import.meta.url` for newly instantiated modules.
    ///
    /// The callback receives the canonical module ID. Returning `None` leaves
    /// the metadata object empty. The policy also applies to newly created child
    /// realms and can be installed independently of the module loader.
    pub fn set_module_meta_url(&mut self, url_for: impl Fn(&str) -> Option<String> + 'static) {
        self.modules.meta_url = Some(Rc::new(url_for));
    }

    /// Set the default host identity for scripts evaluated in this context.
    pub fn set_script_module_referrer(&mut self, referrer: impl Into<Rc<str>>) {
        if let Some(host) = &mut self.modules.host {
            host.script_referrer = Some(referrer.into());
        }
    }

    pub(crate) fn cached_module(&self, id: &str) -> Option<CachedModule> {
        self.modules.cache.as_ref()?.get(id).cloned()
    }

    pub(crate) fn cache_module(&mut self, id: &str, module: CachedModule) {
        if let Some(cache) = &mut self.modules.cache {
            cache.insert(id.to_owned(), module);
        }
    }

    pub(crate) fn caches_modules(&self) -> bool {
        self.modules.cache.is_some()
    }

    pub(crate) fn enable_deferred_modules(&mut self) {
        self.modules.has_deferred = true;
        self.modules.cache.get_or_insert_with(Box::default);
    }

    pub(crate) fn forget_module(&mut self, id: &str) {
        if let Some(cache) = &mut self.modules.cache {
            cache.remove(id);
        }
    }

    pub(in crate::runtime) fn dynamic_import(
        &mut self,
        expressions: &[crate::Expr],
        env: &Env<Value>,
        phase: ModulePhase,
    ) -> Result<Value> {
        let arguments = self.list(expressions, env)?;
        self.dynamic_import_values(arguments, env, phase)
    }

    pub(in crate::runtime) fn dynamic_import_values(
        &mut self,
        arguments: Vec<Value>,
        env: &Env<Value>,
        phase: ModulePhase,
    ) -> Result<Value> {
        let mut arguments = arguments.into_iter();
        let specifier = arguments.next().unwrap_or(Value::Undefined);
        let options = arguments.next().unwrap_or(Value::Undefined);
        let result = Promise::pending();
        let request = match self.dynamic_request(specifier, options, phase) {
            Ok(request) => request,
            Err(Control::Throw(reason)) => {
                self.finish(&result, Err(reason))?;
                return Ok(Value::Promise(result));
            }
            Err(error) => return Err(error),
        };
        let referrer = env.borrow().module_referrer.clone().or_else(|| {
            self.modules.host
                .as_ref()
                .and_then(|host| host.script_referrer.clone())
        });
        self.queue_dynamic_import(DynamicImport {
            referrer,
            request,
            result: result.clone(),
        });
        Ok(Value::Promise(result))
    }

    fn dynamic_request(
        &mut self,
        specifier: Value,
        options: Value,
        phase: ModulePhase,
    ) -> Result<ModuleRequest> {
        let specifier = self.coerce_string_value(specifier)?;
        let specifier = string_units(&specifier)
            .expect("module specifier is a string")
            .collect();
        let mut attributes = Vec::new();
        if !matches!(options, Value::Undefined) {
            if !is_object(&options) {
                return self.type_error("import options must be an object");
            }
            let with = self.get(&options, "with")?;
            if !matches!(with, Value::Undefined) {
                if !is_object(&with) {
                    return self.type_error("import attributes must be an object");
                }
                let keys = self.proxy_own_keys(&with)?;
                let mut entries = Vec::with_capacity(keys.len());
                for key in keys {
                    if !matches!(key, crate::runtime::PropertyKey::Symbol(_))
                        && self
                            .proxy_target_property(&with, &key)?
                            .is_some_and(|property| property.enumerable)
                    {
                        let value = self.get_key(&with, &key)?;
                        entries.push((key, value));
                    }
                }
                for (key, value) in entries {
                    let Some(value) = string_units(&value) else {
                        return self.type_error("import attribute values must be strings");
                    };
                    attributes.push((
                        string_units(&key.into_value())
                            .expect("attribute key is a string")
                            .collect(),
                        value.collect(),
                    ));
                }
            }
        }
        attributes.sort_unstable();
        Ok(ModuleRequest {
            specifier,
            attributes,
            phase,
        })
    }

    pub(in crate::runtime) fn run_dynamic_import(&mut self, import: DynamicImport) -> Result<()> {
        let Some(loader) = self.modules.host.as_ref().map(|host| host.loader.clone()) else {
            let reason = self.error_value(ErrorKind::Type, "no module loader is installed");
            return self.finish(&import.result, Err(reason));
        };
        let entry = match loader(import.referrer.as_deref(), &import.request) {
            Ok(entry) => entry,
            Err(error) => return self.reject_import(&import.result, error),
        };
        let source = import.request.phase == ModulePhase::Source;
        if source != matches!(entry.contents, ModuleContents::Source(_)) {
            return self.reject_import(
                &import.result,
                ModuleError::Syntax {
                    module: entry.id,
                    message: "module source is unavailable for the requested phase".into(),
                },
            );
        }
        let deferred = import.request.phase == ModulePhase::Defer;
        if !deferred
            && let Some(module) = self.cached_module(&entry.id)
            && module.started.get()
        {
            let value = if source {
                module.source.expect("cached source record")
            } else {
                Value::Object(module.namespace)
            };
            self.finish_dynamic_import(module.completion, import.result, value);
            return Ok(());
        }
        let id = entry.id.clone();
        let graph =
            match ModuleGraph::link(entry, |referrer, request| loader(Some(referrer), request)) {
                Ok(graph) => graph,
                Err(error) => return self.reject_import(&import.result, error),
            };
        let evaluation = if deferred {
            graph.evaluate_deferred(self)
        } else {
            graph.evaluate_async(self)
        };
        match evaluation {
            Ok(evaluation) => {
                let value = if source {
                    self.cached_module(&id)
                        .and_then(|module| module.source)
                        .expect("linked source record")
                } else {
                    evaluation.namespace
                };
                self.finish_dynamic_import(evaluation.completion, import.result, value);
                Ok(())
            }
            Err(Control::Throw(reason)) => self.finish(&import.result, Err(reason)),
            Err(error) => Err(error),
        }
    }

    fn reject_import(&mut self, result: &Rc<Promise>, error: ModuleError) -> Result<()> {
        let kind = match error {
            ModuleError::EntrySyntax { .. } | ModuleError::Syntax { .. } => ErrorKind::Syntax,
            ModuleError::Load { .. } => ErrorKind::Type,
        };
        let reason = self.error_value(kind, error.to_string());
        self.finish(result, Err(reason))
    }
}
