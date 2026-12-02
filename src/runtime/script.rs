//! Script and module entry points, compilation, and evaluation.

use crate::runtime::{
    AnnotatedScript, Context, Env, EvalError, Grammar, IMPORT_META, Instrumentation, Object, Rc,
    Result, Script, Stmt, TraceSource, Value, Vm, builtins::json, has_strict_directive, scope,
    track_capture,
};

impl Context {
    /// Run a script and return its last top-level expression, or undefined.
    pub fn eval(&mut self, source: &str) -> std::result::Result<Value, EvalError> {
        let (body, script) = self.compile_evaluation_source(source, Grammar::BabyJs)?;
        self.run_statements(&body, script, Grammar::BabyJs)
    }

    /// Run source text using the ECMAScript Script grammar goal.
    pub fn eval_ecmascript(&mut self, source: &str) -> std::result::Result<Value, EvalError> {
        let (body, script) = self.compile_evaluation_source(source, Grammar::EcmaScript)?;
        self.run_statements(&body, script, Grammar::EcmaScript)
    }

    /// Instantiate and evaluate a linked module graph in this context.
    /// Returns the entry namespace. With a loader installed, canonical records
    /// share their existing instances and evaluation results.
    pub fn evaluate_module(
        &mut self,
        graph: &crate::module::ModuleGraph,
    ) -> std::result::Result<Value, EvalError> {
        self.steps = 0;
        self.with_job(|context| graph.evaluate(context).map_err(EvalError::from_control))
    }

    /// Start module evaluation with support for top-level await. The returned
    /// promise settles after the graph completes and is driven by run_jobs.
    pub fn evaluate_module_async(
        &mut self,
        graph: &crate::module::ModuleGraph,
    ) -> std::result::Result<crate::module::ModuleEvaluation, EvalError> {
        self.steps = 0;
        self.with_job(|context| {
            graph
                .evaluate_async(context)
                .map_err(EvalError::from_control)
        })
    }

    pub(crate) fn module_environment(&self, id: &str) -> Env<Value> {
        let env = scope(Some(&self.global), true);
        let meta = Object::with_prototype(None);
        if let Some(url) = self.modules.meta_url(id) {
            meta.define("url".into(), Value::String(url.into()), true);
        }
        {
            let mut scope = env.borrow_mut();
            scope.strict = true;
            scope.initialize_constant("this".into(), Value::Undefined);
            scope.module_referrer = Some(id.into());
            scope.initialize_constant(IMPORT_META.into(), Value::Object(meta));
        }
        track_capture(&env);
        env
    }

    pub(crate) fn evaluate_module_body(&mut self, body: &[Stmt], env: &Env<Value>) -> Result<()> {
        let referrer = env.borrow().module_referrer.clone();
        self.with_module_referrer(referrer, |context| {
            let completion = body
                .iter()
                .filter(|statement| !statement.is_module_request())
                .try_for_each(|statement| context.exec(statement, env));
            crate::vm::dispose_resources(context, env, completion)
        })
    }

    pub(crate) fn module_json(&self, node: &crate::json::Node) -> Result<Value> {
        json::materialize_module(self, node)
    }

    pub(crate) fn track_module_namespace(&self, namespace: &Rc<Object>) {
        self.heap.record_mutation(&Value::Object(namespace.clone()));
    }

    fn instrumenting(&self) -> bool {
        self.trace.is_some()
            || self.debugger.is_some()
            || self.coverage.is_some()
            || self.branch_coverage.is_some()
            || self.profile.is_some()
    }

    pub(in crate::runtime) fn source_instrumentation(&self) -> Instrumentation {
        Instrumentation {
            branches: self.branch_coverage.is_some(),
            sampling: self
                .profile
                .as_ref()
                .is_some_and(|profile| profile.is_sampling()),
            ..Instrumentation::default()
        }
    }

    pub(in crate::runtime) fn compile_evaluation_source(
        &mut self,
        source: &str,
        grammar: Grammar,
    ) -> std::result::Result<(Vec<Stmt>, Option<u32>), EvalError> {
        let source_id = self.next_source_id();
        let body = crate::syntax::compile_standalone(
            source,
            source_id,
            self.source_instrumentation(),
            grammar,
        )
        .map_err(EvalError::Syntax)?;
        self.register_source(source, &body, source_id);
        Ok((body, source_id))
    }

    pub(in crate::runtime) fn next_source_id(&self) -> Option<u32> {
        self.instrumenting()
            .then_some(self.trace_sources.len())
            .and_then(|len| u32::try_from(len).ok())
            .filter(|id| *id < u32::MAX)
    }

    pub(in crate::runtime) fn register_source(
        &mut self,
        source: &str,
        body: &[Stmt],
        id: Option<u32>,
    ) {
        if let Some(id) = id {
            let source = TraceSource::new(source);
            if let Some(coverage) = &mut self.coverage {
                coverage.register(id, &source, body);
            }
            if let Some(profile) = &mut self.profile {
                profile.register(id, &source, body);
            }
            if let Some(coverage) = &mut self.branch_coverage {
                coverage.register(id, &source, body);
            }
            self.trace_sources.push(source);
        }
    }

    /// Execute an already compiled script in this context. Instrumented
    /// scripts are annotated on their first instrumented run in the context.
    pub fn run(&mut self, script: &Script) -> std::result::Result<Value, EvalError> {
        if !self.instrumenting() {
            return self.run_statements(&script.body, None, Grammar::BabyJs);
        }
        let key = (
            script.source.as_ptr() as usize,
            self.source_instrumentation(),
        );
        let (body, script) = if let Some(annotated) = self.annotated_scripts.get(&key) {
            if let Some(id) = annotated.script
                && let Some(coverage) = &mut self.coverage
                && !coverage.is_registered(id)
            {
                coverage.register(id, &self.trace_sources[id as usize], &annotated.body);
            }
            if let (Some(id), Some(coverage)) = (annotated.script, &mut self.branch_coverage) {
                coverage.register(id, &self.trace_sources[id as usize], &annotated.body);
            }
            if let (Some(id), Some(profile)) = (annotated.script, &mut self.profile) {
                profile.register(id, &self.trace_sources[id as usize], &annotated.body);
            }
            (annotated.body.clone(), annotated.script)
        } else {
            self.annotated_scripts
                .retain(|_, entry| entry.source.strong_count() != 0);
            let (body, script_id) =
                self.compile_evaluation_source(&script.source, Grammar::BabyJs)?;
            let body: Rc<[Stmt]> = body.into();
            self.annotated_scripts.insert(
                key,
                AnnotatedScript {
                    source: Rc::downgrade(&script.source),
                    script: script_id,
                    body: body.clone(),
                },
            );
            (body, script_id)
        };
        self.run_statements(&body, script, Grammar::BabyJs)
    }

    fn run_statements(
        &mut self,
        body: &[Stmt],
        script: Option<u32>,
        grammar: Grammar,
    ) -> std::result::Result<Value, EvalError> {
        self.steps = 0;
        self.with_job(|context| context.execute_statements(body, script, grammar))
    }

    pub(in crate::runtime) fn execute_statements(
        &mut self,
        body: &[Stmt],
        script: Option<u32>,
        grammar: Grammar,
    ) -> std::result::Result<Value, EvalError> {
        let previous_strict = std::mem::replace(
            &mut self.global.borrow_mut().strict,
            has_strict_directive(body),
        );
        let result =
            self.with_module_referrer(None, |context| match (script, &mut context.profile) {
                (Some(script), Some(profile)) => {
                    profile.enter_script(script);
                    let result = context.evaluate(body, grammar);
                    context.profile.as_mut().unwrap().leave();
                    result
                }
                _ => context.evaluate(body, grammar),
            });
        self.global.borrow_mut().strict = previous_strict;
        if let Some(debugger) = &mut self.debugger {
            debugger.clear_stack();
        }
        result.map_err(EvalError::from_control)
    }
}
