use std::rc::Rc;

use crate::vm::{LegacyBlockFunction, eval_var_conflict, function_scope, visit_lexical_names};
use crate::{BindingPattern, Env, FuncDef, Stmt, VarKind, Vm, scope};

use crate::runtime::{Context, Result, Value};

struct Declaration<'a> {
    name: &'a Rc<str>,
    definition: &'a Rc<FuncDef>,
    implicit_block: bool,
}

#[derive(Default)]
struct BlockFunctions<'a> {
    declarations: Vec<Declaration<'a>>,
    lexical_names: Vec<Rc<str>>,
}

impl<'a> BlockFunctions<'a> {
    fn in_body(body: &'a [Stmt]) -> Vec<Declaration<'a>> {
        let mut functions = Self::default();
        functions.visit_statements(body.iter(), false);
        functions.declarations
    }

    fn consider(&mut self, statement: &'a Stmt, implicit_block: bool) {
        if let Stmt::Func(name, definition) = statement.bare()
            && !definition.is_async
            && !definition.is_generator
            && !self.lexical_names.contains(name)
        {
            self.declarations.push(Declaration {
                name,
                definition,
                implicit_block,
            });
        }
    }

    fn visit_statements(
        &mut self,
        statements: impl Iterator<Item = &'a Stmt> + Clone,
        block: bool,
    ) {
        let outer = self.lexical_names.len();
        for statement in statements.clone() {
            self.add_lexical_names(std::slice::from_ref(statement));
        }
        if block {
            for statement in statements.clone() {
                self.consider(statement, false);
            }
            // A block's declarations are lexical conflicts for nested blocks.
            for statement in statements.clone() {
                if let Stmt::Func(name, _) = statement.bare() {
                    self.lexical_names.push(name.clone());
                }
            }
        }
        for statement in statements {
            self.visit(statement);
        }
        self.lexical_names.truncate(outer);
    }

    fn visit_binding(&mut self, binding: &BindingPattern) {
        binding.visit_names(&mut |name| self.lexical_names.push(name.clone()));
    }

    fn add_lexical_names(&mut self, statements: &[Stmt]) {
        visit_lexical_names(statements, &mut |name| {
            self.lexical_names.push(name.clone())
        });
    }

    fn visit(&mut self, statement: &'a Stmt) {
        let outer = self.lexical_names.len();
        match statement.bare() {
            Stmt::Block(body) => self.visit_statements(body.iter(), true),
            Stmt::Switch(_, cases) => {
                self.visit_statements(cases.iter().flat_map(|(_, body)| body), true);
            }
            Stmt::If(_, yes, no) => {
                for branch in std::iter::once(yes).chain(no) {
                    self.consider(branch, true);
                    self.visit(branch);
                }
            }
            Stmt::Try(body, catch, finally) => {
                self.visit_statements(body.iter(), true);
                if let Some((binding, body)) = catch {
                    if let Some(binding) = binding
                        && !matches!(binding, BindingPattern::Name(_))
                    {
                        self.visit_binding(binding);
                    }
                    self.visit_statements(body.iter(), true);
                    self.lexical_names.truncate(outer);
                }
                if let Some(body) = finally {
                    self.visit_statements(body.iter(), true);
                }
            }
            Stmt::For(init, _, _, body) => {
                if let Some(init) = init.as_deref() {
                    self.add_lexical_names(std::slice::from_ref(init));
                }
                self.visit(body);
            }
            Stmt::ForOf(kind, binding, _, body, _) | Stmt::ForAwaitOf(kind, binding, _, body) => {
                if matches!(kind, Some(VarKind::Let | VarKind::Const)) {
                    self.visit_binding(binding);
                }
                self.visit(body);
            }
            Stmt::ForUsingOf { binding, body, .. } => {
                self.visit_binding(binding);
                self.visit(body);
            }
            Stmt::While(_, body)
            | Stmt::DoWhile(body, _)
            | Stmt::Labeled(_, body)
            | Stmt::With(_, body) => self.visit(body),
            _ => {}
        }
        self.lexical_names.truncate(outer);
    }
}

fn entry(declaration: &Declaration<'_>) -> LegacyBlockFunction {
    LegacyBlockFunction {
        definition: Rc::downgrade(declaration.definition),
        implicit_block: declaration.implicit_block,
    }
}

impl Context {
    pub(in crate::runtime) fn prepare_function_block_bindings(
        &self,
        definition: &FuncDef,
        env: &Env<Value>,
        start: usize,
    ) {
        if env.borrow().strict {
            return;
        }
        let declarations = BlockFunctions::in_body(&definition.body[start..]);
        if declarations.is_empty() {
            return;
        }
        let mut parameters: Vec<_> = definition
            .params
            .iter()
            .chain(definition.rest.iter())
            .cloned()
            .collect();
        for statement in &definition.body[..start] {
            if let Stmt::Var(_, bindings) = statement {
                for (binding, _) in bindings {
                    binding.visit_names(&mut |name| parameters.push(name.clone()));
                }
            }
        }
        let mut scope = env.borrow_mut();
        for declaration in declarations {
            if !parameters.contains(declaration.name) {
                if declaration.name.as_ref() != "arguments" {
                    scope.initialize_var(declaration.name, || Value::Undefined);
                }
                scope
                    .legacy_functions
                    .get_or_insert_with(Box::default)
                    .push(entry(&declaration));
            }
        }
    }

    pub(in crate::runtime) fn prepare_eval_block_bindings(
        &self,
        body: &[Stmt],
        env: &Env<Value>,
        caller: &Env<Value>,
        var_env: &Env<Value>,
    ) {
        let declarations = BlockFunctions::in_body(body);
        for declaration in declarations {
            if eval_var_conflict(caller, var_env, declaration.name) {
                continue;
            }
            let mut binding_scope = var_env.borrow_mut();
            binding_scope.mark_eval_binding(declaration.name.clone());
            binding_scope.initialize_var(declaration.name, || Value::Undefined);
            env.borrow_mut()
                .legacy_functions
                .get_or_insert_with(Box::default)
                .push(entry(&declaration));
        }
    }

    pub(in crate::runtime) fn prepare_global_block_bindings(
        &self,
        body: &[Stmt],
        env: &Env<Value>,
        mut declare: impl FnMut(&Rc<str>),
    ) {
        if env.borrow().strict {
            return;
        }
        let declarations = BlockFunctions::in_body(body);
        if declarations.is_empty() {
            return;
        }
        let object = self.global_object();
        let caller = if Rc::ptr_eq(env, &self.global) {
            self.global.clone()
        } else {
            env.borrow()
                .parent()
                .expect("eval has a caller environment")
        };
        for declaration in declarations {
            if eval_var_conflict(&caller, &self.global, declaration.name)
                || (object.own_property(declaration.name).is_none() && !object.is_extensible())
            {
                continue;
            }
            declare(declaration.name);
            env.borrow_mut()
                .legacy_functions
                .get_or_insert_with(Box::default)
                .push(entry(&declaration));
        }
    }

    pub(in crate::runtime) fn evaluate_legacy_block_function(
        &mut self,
        name: &Rc<str>,
        definition: &Rc<FuncDef>,
        env: &Env<Value>,
    ) -> Result<()> {
        if env.borrow().strict || definition.is_async || definition.is_generator {
            return Ok(());
        }
        let mut current = env.clone();
        let implicit_block = loop {
            let frame = current.borrow();
            if let Some(declaration) = frame.legacy_functions.as_deref().and_then(|declarations| {
                declarations
                    .iter()
                    .find(|declaration| declaration.definition.as_ptr() == Rc::as_ptr(definition))
            }) {
                break declaration.implicit_block;
            }
            if frame.is_variable_environment() {
                return Ok(());
            }
            let Some(parent) = frame.parent() else {
                return Ok(());
            };
            drop(frame);
            current = parent;
        };
        let value = if implicit_block {
            let block = scope(Some(env), false);
            let function = self.make_named_closure(definition, name, &block);
            block.borrow_mut().set_local(name.clone(), function.clone());
            function
        } else {
            env.borrow()
                .initialized_local(name)
                .expect("block function binding is initialized at block entry")
        };
        let variables = function_scope(&current);
        if Rc::ptr_eq(&variables, &self.global) {
            self.set_global_property(name.clone(), value, &variables)
        } else {
            let from_eval = !Rc::ptr_eq(&variables, &current);
            let mut variables = variables.borrow_mut();
            if from_eval {
                // Eval code can delete the binding before the block executes.
                variables.mark_eval_binding(name.clone());
            }
            variables.set_local(name.clone(), value);
            Ok(())
        }
    }
}
