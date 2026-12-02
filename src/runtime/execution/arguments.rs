use std::{collections::HashSet, rc::Rc};

use crate::runtime::{
    Context, Function, NativeFunction, Object, Result, Symbol, Value,
    builtins::iterator::IteratorBuiltin, diagnostics::source_visitor::references_arguments,
    object::PropertyDescriptor,
};
use crate::{BindingPattern, Control, Env, Expr, FuncDef, Stmt, VarKind, Vm, scope, vm::Scope};

pub(in crate::runtime) fn needs_arguments(definition: &FuncDef) -> bool {
    has_implicit_binding(definition) && references_arguments(&definition.body)
}

pub(in crate::runtime) fn has_implicit_binding(definition: &FuncDef) -> bool {
    !definition.arrow
        && !definition.params.iter().any(|name| &**name == "arguments")
        && definition.rest.as_deref() != Some("arguments")
        && !destructured_arguments_parameter(definition)
}

fn destructured_arguments_parameter(definition: &FuncDef) -> bool {
    if !definition
        .params
        .iter()
        .chain(definition.rest.iter())
        .any(|name| name.starts_with('\u{1}'))
    {
        return false;
    }
    for statement in &definition.body {
        match statement {
            Stmt::Var(VarKind::Let, bindings) => {
                let mut found = false;
                for (pattern, source) in bindings {
                    if parameter_pattern_source(source).is_none() {
                        return false;
                    }
                    pattern.visit_names(&mut |name| found |= &**name == "arguments");
                }
                if found {
                    return true;
                }
            }
            statement if is_default_parameter(statement) => {}
            _ => break,
        }
    }
    false
}

fn is_default_parameter(statement: &Stmt) -> bool {
    // The parser lowers default parameters to these leading assignments. The
    // internal DefaultValue node cannot occur in a source-level expression.
    matches!(
        statement,
        Stmt::Expr(Expr::Assign("=", target, value))
            if matches!(target.as_ref(), Expr::Id(_))
                && matches!(value.as_ref(), Expr::DefaultValue(..))
    )
}

pub(in crate::runtime) fn parameter_prelude_len(definition: &FuncDef) -> usize {
    definition
        .body
        .iter()
        .take_while(|statement| {
            is_default_parameter(statement)
                || matches!(statement, Stmt::Var(VarKind::Let, bindings)
                if bindings.iter().all(|(_, initializer)| parameter_pattern_source(initializer).is_some()))
        })
        .count()
}

pub(in crate::runtime) fn expected_argument_count(definition: &FuncDef) -> usize {
    let default = definition.body[..parameter_prelude_len(definition)]
        .iter()
        .find_map(|statement| match statement {
            Stmt::Expr(Expr::Assign("=", target, _)) => match target.as_ref() {
                Expr::Id(name) => Some(name),
                _ => None,
            },
            Stmt::Var(VarKind::Let, bindings) => bindings.iter().find_map(|(_, value)| {
                if let Some(Expr::DefaultValue(source, _)) = value
                    && let Expr::Id(name) = source.as_ref()
                {
                    return Some(name);
                }
                None
            }),
            _ => None,
        });
    default
        .and_then(|name| {
            definition
                .params
                .iter()
                .position(|parameter| parameter == name)
        })
        .unwrap_or(definition.params.len())
}
fn parameter_pattern_source(initializer: &Option<Expr>) -> Option<&Rc<str>> {
    let source = match initializer {
        Some(Expr::DefaultValue(read, _)) => Some(read.as_ref()),
        source => source.as_ref(),
    };
    match source {
        Some(Expr::Id(name)) if name.starts_with('\u{1}') => Some(name),
        _ => None,
    }
}

fn pattern_contains_expression(pattern: &BindingPattern) -> bool {
    match pattern {
        BindingPattern::Name(_) => false,
        BindingPattern::Object(properties, _) => properties.iter().any(|(key, element)| {
            !matches!(key, Expr::Str(_) | Expr::Utf16String(_))
                || element.default.is_some()
                || pattern_contains_expression(&element.pattern)
        }),
        BindingPattern::Array(elements, rest) => {
            elements.iter().flatten().any(|element| {
                element.default.is_some() || pattern_contains_expression(&element.pattern)
            }) || rest.as_deref().is_some_and(pattern_contains_expression)
        }
    }
}

fn prelude_contains_expression(prelude: &[Stmt]) -> bool {
    prelude.iter().any(|statement| match statement {
        Stmt::Expr(_) => true,
        Stmt::Var(_, bindings) => bindings.iter().any(|(pattern, source)| {
            matches!(source, Some(Expr::DefaultValue(..))) || pattern_contains_expression(pattern)
        }),
        _ => false,
    })
}

impl Context {
    // The parser retains raw argument slots and a short lowered parameter
    // prelude in source order. Treat the slots as inputs, not as bindings
    // visible to an earlier initializer.
    pub(in crate::runtime) fn instantiate_function_parameters(
        &mut self,
        definition: &FuncDef,
        call_env: &Env<Value>,
    ) -> Result<(Env<Value>, usize)> {
        let first_body_statement = parameter_prelude_len(definition);
        if first_body_statement == 0 {
            self.prepare_function_block_bindings(definition, call_env, 0);
            return Ok((call_env.clone(), 0));
        }
        let prelude = &definition.body[..first_body_statement];
        let separate_body = prelude_contains_expression(prelude);
        let separate_parameters = separate_body && !call_env.borrow().strict;
        let env = if separate_parameters {
            scope(Some(call_env), false)
        } else {
            call_env.clone()
        };
        let parameters = definition.params.iter().chain(definition.rest.iter());
        let values: Vec<_> = {
            let mut call = call_env.borrow_mut();
            parameters
                .clone()
                .map(|name| call.vars.remove(name).unwrap_or(Value::Undefined))
                .collect()
        };
        if separate_parameters
            && let Some(arguments) = call_env.borrow_mut().vars.remove("arguments")
        {
            env.borrow_mut().vars.insert("arguments".into(), arguments);
        }
        {
            let mut scope = env.borrow_mut();
            for name in parameters.clone().filter(|name| !name.starts_with('\u{1}')) {
                scope.declare_lexical(name.clone());
            }
            for statement in prelude {
                if let Stmt::Var(_, bindings) = statement {
                    for (pattern, _) in bindings {
                        pattern.visit_names(&mut |name| scope.declare_lexical(name.clone()));
                    }
                }
            }
        }
        let mut remaining = prelude.iter().peekable();
        for (name, mut value) in parameters.zip(values) {
            match remaining.peek().copied() {
                Some(Stmt::Expr(Expr::Assign("=", target, default)))
                    if matches!(target.as_ref(), Expr::Id(target) if target == name)
                        && let Expr::DefaultValue(_, initializer) = default.as_ref() =>
                {
                    remaining.next();
                    self.tick()?;
                    if matches!(value, Value::Undefined) {
                        value = self.eval_named_initializer(name, initializer, &env)?;
                    }
                }
                Some(Stmt::Var(_, bindings))
                    if name.starts_with('\u{1}')
                        && let [(pattern, initializer)] = bindings.as_slice()
                        && parameter_pattern_source(initializer) == Some(name) =>
                {
                    let statement = remaining.next().expect("peeked parameter binding");
                    env.borrow_mut().vars.insert(name.clone(), value);
                    self.exec(statement, &env)?;
                    let mut scope = env.borrow_mut();
                    scope.vars.remove(name);
                    pattern.visit_names(&mut |name| scope.finish_parameter_initialization(name));
                    continue;
                }
                _ => {}
            }
            let mut scope = env.borrow_mut();
            scope.vars.insert(name.clone(), value);
            scope.finish_parameter_initialization(name);
        }
        if remaining.next().is_some() {
            return Err(Control::Bail("invalid lowered parameter prelude".into()));
        }
        if !separate_body {
            self.prepare_function_block_bindings(definition, &env, first_body_statement);
            return Ok((env, first_body_statement));
        }
        let body = scope(Some(&env), true);
        {
            let params = env.borrow();
            let mut body = body.borrow_mut();
            for statement in &definition.body[first_body_statement..] {
                statement.visit_var_declarations(&mut |name| {
                    body.initialize_var(name, || {
                        params.initialized_local(name).unwrap_or(Value::Undefined)
                    });
                });
            }
        }
        self.prepare_function_block_bindings(definition, &body, first_body_statement);
        Ok((body, first_body_statement))
    }
}

pub(in crate::runtime) fn simple_parameters(definition: &FuncDef) -> bool {
    definition.rest.is_none()
        && !definition
            .params
            .iter()
            .any(|name| name.starts_with('\u{1}'))
        && !definition.body.first().is_some_and(is_default_parameter)
}

pub(in crate::runtime) fn create(
    context: &Context,
    function: &Rc<Function>,
    values: &[Value],
) -> (Rc<Object>, bool) {
    let mapped = !function.strict && simple_parameters(&function.definition);
    (create_object(context, values, mapped.then_some(function)), mapped)
}

pub(in crate::runtime) fn create_snapshot(
    context: &Context,
    function: &Rc<Function>,
    values: &[Value],
) -> Value {
    Value::Object(create_object(context, values, Some(function)))
}

fn create_object(
    context: &Context,
    values: &[Value],
    callee: Option<&Rc<Function>>,
) -> Rc<Object> {
    let arguments = Object::arguments(context.object_prototype().clone());
    for (index, value) in values.iter().cloned().enumerate() {
        arguments.define(index.to_string().into(), value, true);
    }
    arguments.define("length".into(), Value::Number(values.len() as f64), false);
    if let Some(function) = callee {
        arguments.define("callee".into(), Value::Function(function.clone()), false);
    } else {
        let poison = context.throw_type_error_function();
        let installed = arguments.apply_descriptor(
            "callee".into(),
            PropertyDescriptor {
                get: Some(Some(poison.clone())),
                set: Some(Some(poison)),
                ..PropertyDescriptor::default()
            },
        );
        debug_assert!(installed);
    }
    arguments.define_symbol(
        Symbol::iterator(),
        NativeFunction::iterator_method(IteratorBuiltin::ArrayValues),
        false,
    );
    arguments
}

pub(in crate::runtime) fn map_parameters(
    arguments: &Object,
    scope: &mut Scope<Value>,
    parameters: &[Rc<str>],
    given: usize,
) -> bool {
    let mut names = HashSet::new();
    let mut mapped = false;
    for (index, name) in parameters.iter().enumerate().rev() {
        if names.insert(name) && index < given {
            arguments.map_argument(
                index.to_string().into(),
                scope.alias_parameter(name.clone()),
            );
            mapped = true;
        }
    }
    mapped
}
