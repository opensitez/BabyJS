use std::rc::Rc;

use crate::runtime::{Context, Env, ErrorKind, Result, Value, has_strict_directive};
use crate::{
    Control, Stmt, Vm, scope,
    syntax::{EvalGrammar, EvalSource, compile_eval},
    vm::{binding_environment, eval_var_conflict, function_scope, private_name},
};

impl Context {
    pub(in crate::runtime) fn perform_eval(
        &mut self,
        source: Value,
        caller: Option<&Env<Value>>,
    ) -> Result<Value> {
        self.perform_eval_with_stage(source, caller, &mut false)
    }

    pub(in crate::runtime) fn perform_eval_with_stage(
        &mut self,
        source: Value,
        caller: Option<&Env<Value>>,
        parse_failed: &mut bool,
    ) -> Result<Value> {
        let input = match &source {
            Value::String(text) => EvalSource::Utf8(text),
            Value::Utf16String(text) => EvalSource::Utf16(text),
            _ => return Ok(source),
        };
        self.check_call_depth(0).map_err(Control::Throw)?;

        let mut grammar = EvalGrammar::default();
        if let Some(caller) = caller {
            grammar.strict = caller.borrow().strict;
            if let Some(environment) = binding_environment(caller, "this") {
                let environment = environment.borrow();
                grammar.new_target = true;
                grammar.super_property = environment.has_method_home();
                grammar.super_call = environment.vars.contains_key("*derived-class*");
                grammar.forbid_arguments = environment.forbid_eval_arguments;
            }
        }
        let strict_caller = grammar.strict;
        let source_id = self.next_source_id();
        let (body, private_references) =
            compile_eval(input, source_id, self.source_instrumentation(), grammar).map_err(
                |message| {
                    *parse_failed = true;
                    Control::Throw(self.error_value(ErrorKind::Syntax, message))
                },
            )?;
        for name in private_references {
            if caller.is_none_or(|env| private_name(env, &name).is_none()) {
                *parse_failed = true;
                return self.syntax_error(format!("undeclared private name `{name}`"));
            }
        }
        let outer = caller.cloned().unwrap_or_else(|| self.global.clone());
        let strict = strict_caller || has_strict_directive(&body);
        let env = scope(Some(&outer), strict);
        {
            let mut environment = env.borrow_mut();
            environment.strict = strict;
            if caller.is_none() {
                environment.module_referrer = self.active_module_referrer.clone();
            }
        }
        let var_env = if strict {
            env.clone()
        } else {
            function_scope(&outer)
        };
        let global = !strict && Rc::ptr_eq(&var_env, &self.global);
        if !strict {
            let mut names = Vec::new();
            for statement in &body {
                statement.visit_var_declarations(&mut |name| names.push(name.clone()));
                if let Stmt::Func(name, _) = statement.bare() {
                    names.push(name.clone());
                }
            }
            if let Some(name) = names
                .iter()
                .find(|name| eval_var_conflict(&outer, &var_env, name))
            {
                return self.syntax_error(format!("eval declaration conflicts with `{name}`"));
            }
            if !global {
                let mut scope = var_env.borrow_mut();
                for name in names {
                    scope.mark_eval_binding(name);
                }
            }
        }

        if source_id.is_some() {
            match &source {
                Value::String(text) => self.register_source(text, &body, source_id),
                Value::Utf16String(text) => {
                    // Trace output is UTF-8, while the lexer received the
                    // original code units through EvalSource.
                    self.register_source(&String::from_utf16_lossy(text), &body, source_id);
                }
                _ => unreachable!("eval processes string source"),
            }
        }
        if global {
            self.instantiate_global(&body, &env, true, false)?;
        } else {
            if !strict {
                self.prepare_eval_block_bindings(&body, &env, &outer, &var_env);
            }
            self.hoist_in(&body, &env, &var_env);
        }
        self.call_depth += 1;
        let referrer = env.borrow().module_referrer.clone();
        let result = self.with_module_referrer(referrer, |context| {
            context.evaluate_with_completion(&body, &env)
        });
        self.call_depth -= 1;
        result
    }
}
