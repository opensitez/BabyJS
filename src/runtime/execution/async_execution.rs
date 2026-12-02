use std::rc::{Rc, Weak};

use crate::runtime::execution::async_delegate::{AsyncDelegate, DelegateAction, DelegatePause};
use crate::runtime::execution::async_disposal::{Disposal, DisposalProgress};
use crate::runtime::execution::generator_expression::{self, ExpressionProgress, ExpressionState};
use crate::runtime::execution::shadow_realm::RealmAnchor;
use crate::runtime::{
    Context, DebugAsyncKind, Function, LoopItems, Promise, Reference, Result, Value, is_object,
    unsupported,
};
use crate::{BindingPattern, Control, Env, Expr, FuncDef, Stmt, UsingMode, VarKind, Vm, scope};

/// A statement address in the immutable function AST. Suspended frames retain
/// addresses and values, so resuming never re-evaluates a completed prefix.
#[derive(Clone)]
enum Address {
    Function(usize),
    Body(Body, usize),
    Child(Rc<Address>, Child),
}

#[derive(Clone)]
enum Body {
    Block(Rc<Address>),
    SwitchCase(Rc<Address>, usize),
    Try(Rc<Address>, TryBody),
}

#[derive(Clone, Copy)]
enum TryBody {
    Protected,
    Catch,
    Finally,
}

#[derive(Clone, Copy)]
enum Child {
    LabeledBody,
    Then,
    Else,
    WithBody,
    ForInit,
    LoopBody,
}

impl Address {
    fn statement<'code>(&self, function: &'code FuncDef) -> &'code Stmt {
        match self {
            Self::Function(index) => &function.body[*index],
            Self::Body(body, index) => &body.statements(function)[*index],
            Self::Child(parent, child) => match (child, bare(parent.statement(function))) {
                (Child::LabeledBody, Stmt::Labeled(_, body)) => body,
                (Child::Then, Stmt::If(_, then, _)) => then,
                (Child::Else, Stmt::If(_, _, Some(otherwise))) => otherwise,
                (Child::WithBody, Stmt::With(_, body)) => body,
                (Child::ForInit, Stmt::For(Some(init), _, _, _)) => init,
                (
                    Child::LoopBody,
                    Stmt::While(_, body)
                    | Stmt::DoWhile(body, _)
                    | Stmt::For(_, _, _, body)
                    | Stmt::ForOf(_, _, _, body, _)
                    | Stmt::ForAwaitOf(_, _, _, body)
                    | Stmt::ForUsingOf { body, .. },
                ) => body,
                _ => unreachable!("a child address must match its parent statement"),
            },
        }
    }
}

impl Body {
    fn statements<'code>(&self, function: &'code FuncDef) -> &'code [Stmt] {
        match self {
            Self::Block(parent) => match bare(parent.statement(function)) {
                Stmt::Block(statements) => statements,
                _ => unreachable!("block body outside block statement"),
            },
            Self::SwitchCase(parent, index) => &switch_cases(parent.statement(function))[*index].1,
            Self::Try(parent, phase) => match (phase, bare(parent.statement(function))) {
                (TryBody::Protected, Stmt::Try(body, _, _)) => body,
                (TryBody::Catch, Stmt::Try(_, Some((_, body)), _)) => body,
                (TryBody::Finally, Stmt::Try(_, _, Some(body))) => body,
                _ => unreachable!("try body does not exist"),
            },
        }
    }
}

#[derive(Clone)]
struct Statement {
    address: Address,
    env: Env<Value>,
}

impl Statement {
    fn child(&self, child: Child) -> Self {
        Self {
            address: Address::Child(Rc::new(self.address.clone()), child),
            env: self.env.clone(),
        }
    }
}

enum Frame {
    Series {
        body: Body,
        next: usize,
        env: Env<Value>,
    },
    Statement(Statement),
    Dispose(Env<Value>),
    Label(Statement),
    SwitchBreak,
    SwitchSelect(Box<SwitchSelection>),
    Declarators {
        statement: Statement,
        next: usize,
    },
    Expression(Box<SuspendedExpression>),
    Loop(Loop),
    Iterate(Box<Iteration>),
    CloseIterator(Box<Iteration>, Control<Value>),
    Try(Try),
}

struct Iteration {
    statement: Statement,
    items: LoopItems,
    mode: IterationMode,
}

struct SwitchSelection {
    statement: Statement,
    discriminant: Value,
    next: usize,
    default: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IterationMode {
    Sync,
    Async,
    AsyncFromSync,
}

struct Loop {
    statement: Statement,
    phase: LoopPhase,
    iteration_parent: Option<Env<Value>>,
}

enum LoopPhase {
    Test,
    AfterForInit,
    AfterForBody,
}

struct Try {
    statement: Statement,
    phase: TryPhase,
}

enum TryPhase {
    Protected,
    Catch,
    Finally(Option<Control<Value>>),
}

struct Activation {
    function: Rc<FuncDef>,
    callee: Option<Rc<Function>>,
    mode: ActivationMode,
    root_env: Env<Value>,
    root_next: usize,
    frames: Vec<Frame>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivationMode {
    AsyncFunction,
    Module,
    Generator,
    AsyncGenerator,
}

pub(in crate::runtime) struct AsyncContinuation {
    activation: Activation,
    result: Rc<Promise>,
    target: ResumeTarget,
    realm: Weak<RealmAnchor>,
}

pub(in crate::runtime) struct GeneratorActivation {
    activation: Activation,
    target: Option<ResumeTarget>,
    debugger_owner: Option<Rc<()>>,
    realm: Weak<RealmAnchor>,
}

pub(in crate::runtime) enum GeneratorStep {
    Yielded(Value),
    AsyncYielded(Value),
    Awaiting(
        Value,
        crate::runtime::execution::async_generator::GeneratorAwait,
        Option<Rc<crate::runtime::diagnostics::debugger::AsyncOrigin>>,
    ),
    Completed(Value),
}

type ResumeValue = std::result::Result<Value, Control<Value>>;

enum ResumeTarget {
    Discard,
    Return,
    AsyncReturn,
    Dispose(Box<Disposal>),
    AsyncYield(Box<ResumeTarget>),
    AsyncYieldReady(Box<ResumeTarget>),
    Throw,
    Assign(Reference, Env<Value>),
    Initialize {
        statement: Statement,
        declaration: usize,
    },
    If(Statement),
    With(Statement),
    SwitchDiscriminant(Statement),
    SwitchCase(Box<SwitchSelection>),
    CatchBody(Body, Env<Value>),
    LoopTest(Loop),
    Iterate(Statement),
    IteratorNext(Box<Iteration>),
    Delegate(Box<Delegation>),
    AsyncDelegate(Box<AwaitDelegation>),
    AsyncDelegateResult(Box<AwaitDelegation>, DelegateAction),
    AsyncDelegateValue(Box<AwaitDelegation>, bool, DelegateAction),
    AsyncDelegateEnd(Box<AwaitDelegation>, DelegateEnd),
    Expression(Box<SuspendedExpression>),
    IteratorClosed(Control<Value>),
}

struct Delegation {
    items: LoopItems,
    complete: ResumeTarget,
}

struct AwaitDelegation {
    iterator: AsyncDelegate,
    complete: ResumeTarget,
}

struct SuspendedExpression {
    expression: ExpressionState,
    complete: ResumeTarget,
}

enum DelegateProgress {
    Yielded(Value),
    Complete(Value),
}

enum DelegateEnd {
    MissingThrow,
    Return,
    Rejected,
}

fn abort_expression(
    context: &mut Context,
    mut target: &mut ResumeTarget,
    error: Control<Value>,
) -> Control<Value> {
    loop {
        target = match target {
            ResumeTarget::Expression(suspended) => {
                return suspended.expression.abrupt(context, error);
            }
            ResumeTarget::Delegate(delegation) => &mut delegation.complete,
            ResumeTarget::AsyncDelegate(delegation)
            | ResumeTarget::AsyncDelegateResult(delegation, _)
            | ResumeTarget::AsyncDelegateValue(delegation, _, _)
            | ResumeTarget::AsyncDelegateEnd(delegation, _) => &mut delegation.complete,
            ResumeTarget::AsyncYield(complete) | ResumeTarget::AsyncYieldReady(complete) => {
                complete
            }
            _ => return error,
        };
    }
}

impl AsyncContinuation {
    pub(in crate::runtime) fn close_rejected_sync_iterator(
        &mut self,
        context: &mut Context,
        reason: &Value,
    ) -> Result<()> {
        let target = &mut self.target;
        context.with_host_realm(&self.realm, |context| {
            close_rejected_sync_iterator(context, target, reason)
        })
    }
}

fn close_rejected_sync_iterator(
    context: &mut Context,
    target: &mut ResumeTarget,
    reason: &Value,
) -> Result<()> {
    if let ResumeTarget::AsyncDelegateValue(delegation, false, action) = target
        && *action != DelegateAction::Return
    {
        return delegation.iterator.close_rejected_value(context, reason);
    }
    Ok(())
}

fn pending_from_sync_iterator(target: &ResumeTarget) -> bool {
    matches!(target, ResumeTarget::AsyncDelegateValue(..))
}

struct Pending {
    input: Value,
    target: ResumeTarget,
}

fn bind_resource(
    context: &mut Context,
    mode: UsingMode,
    binding: &BindingPattern,
    resource: Value,
    env: &Env<Value>,
) -> Result<()> {
    match mode {
        UsingMode::Sync => context.bind_disposable(binding, resource, env),
        UsingMode::Async => context.bind_async_disposable(binding, resource, env),
    }
}

fn advance_disposal(
    context: &mut Context,
    disposal: Disposal,
    outcome: ResumeValue,
) -> Result<Option<Pending>> {
    match disposal.advance(context, outcome)? {
        DisposalProgress::Complete => Ok(None),
        DisposalProgress::Await(input, disposal) => Ok(Some(Pending {
            input,
            target: ResumeTarget::Dispose(disposal),
        })),
    }
}

fn finish_async_iterator_close(completion: Control<Value>, result: Result<()>) -> Result<()> {
    if !matches!(completion, Control::Throw(_))
        || matches!(result, Err(Control::Halt | Control::Bail(_)))
    {
        result?;
    }
    match completion {
        Control::Brk => Ok(()),
        completion => Err(completion),
    }
}

fn rejected_promise(context: &mut Context, reason: Value) -> Result<Value> {
    let rejected = Promise::pending();
    context.finish(&rejected, Err(reason))?;
    Ok(Value::Promise(rejected))
}

fn pending_position(target: &ResumeTarget, code: &FuncDef) -> Option<u64> {
    match target {
        ResumeTarget::IteratorNext(iteration) => {
            statement_location(iteration.statement.address.statement(code)).0
        }
        _ => None,
    }
}

fn statement_location(statement: &Stmt) -> (Option<u64>, &Stmt) {
    let (position, statement) = match statement {
        Stmt::At(position, inner) => (Some(*position), &**inner),
        _ => (None, statement),
    };
    let statement = if let Stmt::Export(inner, _) = statement {
        &**inner
    } else {
        statement
    };
    (position, statement)
}

fn bare(statement: &Stmt) -> &Stmt {
    statement_location(statement).1
}

fn begin_statement(ctx: &mut Context, position: Option<u64>, env: &Env<Value>) -> Result<()> {
    if let Some(position) = position {
        ctx.before_statement(position, env)?;
    }
    ctx.tick()
}

enum SuspensionInput<'a> {
    Expression(&'a Expr),
    Delegate(&'a Expr),
    Nested(&'a Expr),
    Undefined,
}

fn record_awaited_test(ctx: &mut Context, test: &Expr, result: &Value) {
    if let Expr::Branch(position, kind, _) = test {
        ctx.observe_branch(*position, *kind, result);
    }
}

fn loop_test(statement: &Stmt) -> Option<&Expr> {
    match statement {
        Stmt::While(test, _) | Stmt::DoWhile(_, test) => Some(test),
        Stmt::For(_, test, _, _) => test.as_ref(),
        _ => unreachable!("loop frame outside a supported loop"),
    }
}

fn switch_cases(statement: &Stmt) -> &[(Option<Expr>, Vec<Stmt>)] {
    let Stmt::Switch(_, cases) = bare(statement) else {
        unreachable!("switch frame outside a switch statement");
    };
    cases
}

impl Activation {
    fn suspension<'a>(&self, expression: &'a Expr) -> Option<SuspensionInput<'a>> {
        if self.mode != ActivationMode::Generator {
            if let Expr::Await(input) = expression
                && !generator_expression::may_suspend(input, true)
            {
                return Some(SuspensionInput::Expression(input));
            }
            return generator_expression::may_suspend(expression, true)
                .then_some(SuspensionInput::Nested(expression));
        }
        match expression {
            Expr::Yield(input, delegate)
                if !input.as_deref().is_some_and(|expression| {
                    generator_expression::may_suspend(expression, false)
                }) =>
            {
                let input = match (input, delegate) {
                    (Some(input), true) => SuspensionInput::Delegate(input),
                    (Some(input), false) => SuspensionInput::Expression(input),
                    (None, _) => SuspensionInput::Undefined,
                };
                Some(input)
            }
            expression if generator_expression::may_suspend(expression, false) => {
                Some(SuspensionInput::Nested(expression))
            }
            _ => None,
        }
    }

    fn test_suspension<'a>(&self, expression: &'a Expr) -> Option<SuspensionInput<'a>> {
        match expression {
            Expr::Branch(_, _, predicate) => self.suspension(predicate),
            expression => self.suspension(expression),
        }
    }

    fn suspend_with(
        &mut self,
        context: &mut Context,
        code: &FuncDef,
        input: SuspensionInput<'_>,
        env: &Env<Value>,
        target: ResumeTarget,
    ) -> Result<Option<Pending>> {
        let input = match input {
            SuspensionInput::Expression(expression) => Vm::eval(context, expression, env)?,
            SuspensionInput::Undefined => Value::Undefined,
            SuspensionInput::Delegate(expression) => {
                let value = Vm::eval(context, expression, env)?;
                let items = context.synchronous_iterator(&value)?;
                let target = ResumeTarget::Delegate(Box::new(Delegation {
                    items,
                    complete: target,
                }));
                return self.resume_target(context, code, target, Ok(Value::Undefined));
            }
            SuspensionInput::Nested(expression) => {
                let inferred_name = match &target {
                    ResumeTarget::Initialize {
                        statement,
                        declaration,
                    } if matches!(expression, Expr::Class(_) | Expr::ExtendedClass(_)) => {
                        match bare(statement.address.statement(code)) {
                            Stmt::Var(_, declarators) => match &declarators[*declaration].0 {
                                BindingPattern::Name(name) => {
                                    Some(if name.as_ref() == crate::syntax::DEFAULT_EXPORT_LOCAL {
                                        "default".into()
                                    } else {
                                        name.clone()
                                    })
                                }
                                _ => None,
                            },
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let expression = ExpressionState::new(
                    expression,
                    env.clone(),
                    self.mode != ActivationMode::Generator,
                    inferred_name,
                )?;
                let target = ResumeTarget::Expression(Box::new(SuspendedExpression {
                    expression,
                    complete: target,
                }));
                return self.resume_target(context, code, target, Ok(Value::Undefined));
            }
        };
        Ok(Some(Pending { input, target }))
    }

    fn resume_delegate(
        context: &mut Context,
        delegation: &mut Delegation,
        input: ResumeValue,
    ) -> Result<DelegateProgress> {
        let LoopItems::Protocol { iterator, next, .. } = &delegation.items else {
            unreachable!("yield delegation requires an iterator record");
        };
        let (method, argument, returning) = match input {
            Ok(value) => (next.clone(), value, false),
            Err(Control::Ret(value)) => {
                let method = context.get(iterator, "return")?;
                if Context::nullish(&method) {
                    return Err(Control::Ret(value));
                }
                (method, value, true)
            }
            Err(Control::Throw(reason)) => {
                let method = context.get(iterator, "throw")?;
                if Context::nullish(&method) {
                    context.close_synchronous_iterator(&mut delegation.items)?;
                    return context.type_error("yield delegate has no throw method");
                }
                (method, reason, false)
            }
            Err(error) => return Err(error),
        };
        let result = Vm::call(context, &method, iterator.clone(), vec![argument])?;
        if !is_object(&result) {
            return context.type_error("yield delegate must return an iterator result object");
        }
        if !Context::truthy(&context.get(&result, "done")?) {
            return Ok(DelegateProgress::Yielded(result));
        }
        let value = context.get(&result, "value")?;
        if returning {
            return Err(Control::Ret(value));
        }
        Ok(DelegateProgress::Complete(value))
    }

    fn resume_target(
        &mut self,
        context: &mut Context,
        code: &FuncDef,
        mut target: ResumeTarget,
        mut outcome: ResumeValue,
    ) -> Result<Option<Pending>> {
        loop {
            if let (
                ResumeTarget::Initialize {
                    statement,
                    declaration,
                },
                Ok(value),
            ) = (&target, &outcome)
                && let Stmt::Var(kind, declarators) = bare(statement.address.statement(code))
            {
                let pattern = &declarators[*declaration].0;
                let await_allowed = self.mode != ActivationMode::Generator;
                if generator_expression::binding_suspends(pattern, await_allowed) {
                    let expression = ExpressionState::binding(
                        pattern,
                        value.clone(),
                        *kind,
                        statement.env.clone(),
                        await_allowed,
                    )?;
                    target = ResumeTarget::Expression(Box::new(SuspendedExpression {
                        expression,
                        complete: ResumeTarget::Discard,
                    }));
                    outcome = Ok(Value::Undefined);
                }
            }
            match (target, outcome) {
                (ResumeTarget::Dispose(disposal), outcome) => {
                    return advance_disposal(context, *disposal, outcome);
                }
                (ResumeTarget::Delegate(mut delegation), input) => {
                    let result = Self::resume_delegate(context, &mut delegation, input).map_err(
                        |error| abort_expression(context, &mut delegation.complete, error),
                    )?;
                    match result {
                        DelegateProgress::Yielded(input) => {
                            return Ok(Some(Pending {
                                input,
                                target: ResumeTarget::Delegate(delegation),
                            }));
                        }
                        DelegateProgress::Complete(value) => {
                            target = delegation.complete;
                            outcome = Ok(value);
                        }
                    }
                }
                (ResumeTarget::AsyncDelegate(mut delegation), input) => {
                    let result = delegation
                        .iterator
                        .advance(context, input)
                        .map_err(|error| {
                            abort_expression(context, &mut delegation.complete, error)
                        })?;
                    let (input, target) = match result {
                        DelegatePause::Result(input, action) => {
                            (input, ResumeTarget::AsyncDelegateResult(delegation, action))
                        }
                        DelegatePause::SyncValue(input, done, action) => (
                            input,
                            ResumeTarget::AsyncDelegateValue(delegation, done, action),
                        ),
                        DelegatePause::Close(input) => (
                            input,
                            ResumeTarget::AsyncDelegateEnd(delegation, DelegateEnd::MissingThrow),
                        ),
                        DelegatePause::Return(input) => (
                            input,
                            ResumeTarget::AsyncDelegateEnd(delegation, DelegateEnd::Return),
                        ),
                        DelegatePause::Rejected(reason) => (
                            rejected_promise(context, reason)?,
                            ResumeTarget::AsyncDelegateEnd(delegation, DelegateEnd::Rejected),
                        ),
                    };
                    return Ok(Some(Pending { input, target }));
                }
                (ResumeTarget::AsyncDelegateResult(mut delegation, action), Ok(result)) => {
                    let (value, done) =
                        context
                            .read_iterator_result(&result, true)
                            .map_err(|error| {
                                abort_expression(context, &mut delegation.complete, error)
                            })?;
                    target = ResumeTarget::AsyncDelegateValue(delegation, done, action);
                    outcome = Ok(value);
                }
                (ResumeTarget::AsyncDelegateValue(mut delegation, done, action), Ok(value)) => {
                    if !done {
                        return Ok(Some(Pending {
                            input: value,
                            target: ResumeTarget::AsyncYieldReady(Box::new(
                                ResumeTarget::AsyncDelegate(delegation),
                            )),
                        }));
                    }
                    if action == DelegateAction::Return {
                        return Err(abort_expression(
                            context,
                            &mut delegation.complete,
                            Control::Ret(value),
                        ));
                    }
                    target = delegation.complete;
                    outcome = Ok(value);
                }
                (
                    ResumeTarget::AsyncDelegateEnd(mut delegation, DelegateEnd::Return),
                    Ok(value),
                ) => {
                    return Err(abort_expression(
                        context,
                        &mut delegation.complete,
                        Control::Ret(value),
                    ));
                }
                (
                    ResumeTarget::AsyncDelegateEnd(mut delegation, DelegateEnd::MissingThrow),
                    Ok(result),
                ) => {
                    let message = if !is_object(&result) {
                        "iterator return must return an object"
                    } else {
                        "yield delegate has no throw method"
                    };
                    return context.type_error(message).map_err(|error| {
                        abort_expression(context, &mut delegation.complete, error)
                    });
                }
                (ResumeTarget::Expression(mut suspended), Ok(value)) => {
                    match suspended.expression.run(context, value)? {
                        ExpressionProgress::Await(input) => {
                            return Ok(Some(Pending {
                                input,
                                target: ResumeTarget::Expression(suspended),
                            }));
                        }
                        ExpressionProgress::Yield {
                            value,
                            delegate: false,
                        } => {
                            return Ok(Some(Pending {
                                input: value,
                                target: if self.mode == ActivationMode::AsyncGenerator {
                                    ResumeTarget::AsyncYield(Box::new(ResumeTarget::Expression(
                                        suspended,
                                    )))
                                } else {
                                    ResumeTarget::Expression(suspended)
                                },
                            }));
                        }
                        ExpressionProgress::Yield {
                            value,
                            delegate: true,
                        } => {
                            let mut complete = ResumeTarget::Expression(suspended);
                            target = if self.mode == ActivationMode::AsyncGenerator {
                                let iterator =
                                    AsyncDelegate::acquire(context, &value).map_err(|error| {
                                        abort_expression(context, &mut complete, error)
                                    })?;
                                ResumeTarget::AsyncDelegate(Box::new(AwaitDelegation {
                                    iterator,
                                    complete,
                                }))
                            } else {
                                let items =
                                    context.synchronous_iterator(&value).map_err(|error| {
                                        abort_expression(context, &mut complete, error)
                                    })?;
                                ResumeTarget::Delegate(Box::new(Delegation { items, complete }))
                            };
                            outcome = Ok(Value::Undefined);
                        }
                        ExpressionProgress::Complete(value) => {
                            target = suspended.complete;
                            outcome = Ok(value);
                        }
                    }
                }
                (ResumeTarget::Return, Ok(value))
                    if self.mode == ActivationMode::AsyncGenerator =>
                {
                    return Ok(Some(Pending {
                        input: value,
                        target: ResumeTarget::AsyncReturn,
                    }));
                }
                (target, Ok(value)) => {
                    return self.deliver(context, code, target, value).map(|()| None);
                }
                (ResumeTarget::IteratorClosed(completion), Err(error)) => {
                    return finish_async_iterator_close(completion, Err(error)).map(|()| None);
                }
                (mut target, Err(error)) => {
                    return Err(abort_expression(context, &mut target, error));
                }
            }
        }
    }

    fn enter_body(&mut self, ctx: &mut Context, code: &FuncDef, body: Body, env: Env<Value>) {
        let statements = body.statements(code);
        ctx.hoist(statements, &env);
        if statements
            .iter()
            .any(|statement| matches!(bare(statement), Stmt::Using(..)))
        {
            self.frames.push(Frame::Dispose(env.clone()));
        }
        self.frames.push(Frame::Series { body, next: 0, env });
    }

    fn begin_switch(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        mut statement: Statement,
        discriminant: Value,
    ) {
        statement.env = scope(Some(&statement.env), false);
        for (_, body) in switch_cases(statement.address.statement(code)) {
            ctx.hoist(body, &statement.env);
        }
        self.frames
            .push(Frame::SwitchSelect(Box::new(SwitchSelection {
                statement,
                discriminant,
                next: 0,
                default: None,
            })));
    }

    fn select_switch_case(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        mut selection: Box<SwitchSelection>,
    ) -> Result<Option<Pending>> {
        let cases = switch_cases(selection.statement.address.statement(code));
        while let Some((test, _)) = cases.get(selection.next) {
            let index = selection.next;
            selection.next += 1;
            let Some(test) = test else {
                selection.default = Some(index);
                continue;
            };
            if let Some(input) = self.suspension(test) {
                let env = selection.statement.env.clone();
                return self.suspend_with(
                    ctx,
                    code,
                    input,
                    &env,
                    ResumeTarget::SwitchCase(selection),
                );
            }
            let candidate = Vm::eval(ctx, test, &selection.statement.env)?;
            if Context::strict_eq(&selection.discriminant, &candidate) {
                self.enter_switch_body(code, selection.statement, index);
                return Ok(None);
            }
        }
        if let Some(index) = selection.default {
            self.enter_switch_body(code, selection.statement, index);
        }
        Ok(None)
    }

    fn enter_switch_body(&mut self, code: &FuncDef, statement: Statement, start: usize) {
        let cases = switch_cases(statement.address.statement(code));
        self.frames.push(Frame::SwitchBreak);
        if cases[start..].iter().any(|(_, body)| {
            body.iter()
                .any(|statement| matches!(bare(statement), Stmt::Using(..)))
        }) {
            self.frames.push(Frame::Dispose(statement.env.clone()));
        }
        let address = Rc::new(statement.address);
        for index in (start..cases.len()).rev() {
            if !cases[index].1.is_empty() {
                self.frames.push(Frame::Series {
                    body: Body::SwitchCase(address.clone(), index),
                    next: 0,
                    env: statement.env.clone(),
                });
            }
        }
    }

    fn branch(&mut self, code: &FuncDef, statement: Statement, value: &Value) {
        if Context::truthy(value) {
            self.frames
                .push(Frame::Statement(statement.child(Child::Then)));
        } else if matches!(
            bare(statement.address.statement(code)),
            Stmt::If(_, _, Some(_))
        ) {
            self.frames
                .push(Frame::Statement(statement.child(Child::Else)));
        }
    }

    fn enter_with(&mut self, ctx: &mut Context, statement: Statement, object: Value) -> Result<()> {
        let mut child = statement.child(Child::WithBody);
        child.env = ctx.object_environment(object, &statement.env)?;
        self.frames.push(Frame::Statement(child));
        Ok(())
    }

    fn loop_body(&mut self, code: &FuncDef, mut looping: Loop) {
        looping.phase = match bare(looping.statement.address.statement(code)) {
            Stmt::For(..) => LoopPhase::AfterForBody,
            _ => LoopPhase::Test,
        };
        let body = looping.statement.child(Child::LoopBody);
        self.frames.push(Frame::Loop(looping));
        self.frames.push(Frame::Statement(body));
    }

    fn declarators(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        statement: Statement,
        start: usize,
    ) -> Result<Option<Pending>> {
        let (kind, using, declarators) = match bare(statement.address.statement(code)) {
            Stmt::Var(kind, declarators) => (*kind, None, declarators),
            Stmt::Using(mode, declarators) => (VarKind::Const, Some(*mode), declarators),
            _ => unreachable!("declaration frame outside a binding statement"),
        };
        for (index, (binding, init)) in declarators.iter().enumerate().skip(start) {
            if let Some(input) = init
                .as_ref()
                .and_then(|expression| self.suspension(expression))
            {
                if index + 1 < declarators.len() {
                    self.frames.push(Frame::Declarators {
                        statement: statement.clone(),
                        next: index + 1,
                    });
                }
                let env = statement.env.clone();
                let reference = if using.is_none() {
                    ctx.object_var_initializer(kind, binding, &env)?
                } else {
                    None
                };
                let target = match reference {
                    Some(reference) => ResumeTarget::Assign(reference, env.clone()),
                    None => ResumeTarget::Initialize {
                        statement,
                        declaration: index,
                    },
                };
                return self.suspend_with(ctx, code, input, &env, target);
            }
            if let Some(mode) = using {
                let Some(init) = init else {
                    return unsupported("using declaration has no initializer");
                };
                let resource = ctx.eval_using_initializer(binding, init, &statement.env)?;
                bind_resource(ctx, mode, binding, resource, &statement.env)?;
            } else if generator_expression::binding_suspends(
                binding,
                self.mode != ActivationMode::Generator,
            ) {
                let Some(init) = init else {
                    return unsupported("binding pattern requires a value");
                };
                let value = Vm::eval(ctx, init, &statement.env)?;
                let expression = ExpressionState::binding(
                    binding,
                    value,
                    kind,
                    statement.env.clone(),
                    self.mode != ActivationMode::Generator,
                )?;
                if index + 1 < declarators.len() {
                    self.frames.push(Frame::Declarators {
                        statement,
                        next: index + 1,
                    });
                }
                return self.resume_target(
                    ctx,
                    code,
                    ResumeTarget::Expression(Box::new(SuspendedExpression {
                        expression,
                        complete: ResumeTarget::Discard,
                    })),
                    Ok(Value::Undefined),
                );
            } else {
                ctx.initialize_declarator(kind, binding, init.as_ref(), &statement.env)?;
            }
        }
        Ok(None)
    }

    fn deliver(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        target: ResumeTarget,
        value: Value,
    ) -> Result<()> {
        match target {
            ResumeTarget::Dispose(_) => unreachable!("disposal owns its continuation"),
            ResumeTarget::Discard => Ok(()),
            ResumeTarget::Return | ResumeTarget::AsyncReturn => Err(Control::Ret(value)),
            ResumeTarget::AsyncYield(_) | ResumeTarget::AsyncYieldReady(_) => {
                unreachable!("async yield settles a generator request")
            }
            ResumeTarget::Throw => Err(Control::Throw(value)),
            ResumeTarget::Assign(reference, env) => ctx.write_reference(reference, value, &env),
            ResumeTarget::Initialize {
                statement,
                declaration,
            } => match bare(statement.address.statement(code)) {
                Stmt::Var(kind, declarators) => ctx.bind_pattern(
                    &declarators[declaration].0,
                    Some(value),
                    *kind,
                    &statement.env,
                ),
                Stmt::Using(mode, declarators) => bind_resource(
                    ctx,
                    *mode,
                    &declarators[declaration].0,
                    value,
                    &statement.env,
                ),
                _ => unreachable!("declaration resume outside a binding statement"),
            },
            ResumeTarget::If(statement) => {
                let Stmt::If(test, ..) = bare(statement.address.statement(code)) else {
                    unreachable!("if result outside an if statement");
                };
                record_awaited_test(ctx, test, &value);
                self.branch(code, statement, &value);
                Ok(())
            }
            ResumeTarget::With(statement) => self.enter_with(ctx, statement, value),
            ResumeTarget::SwitchDiscriminant(statement) => {
                self.begin_switch(ctx, code, statement, value);
                Ok(())
            }
            ResumeTarget::SwitchCase(selection) => {
                if Context::strict_eq(&selection.discriminant, &value) {
                    self.enter_switch_body(code, selection.statement, selection.next - 1);
                } else {
                    self.frames.push(Frame::SwitchSelect(selection));
                }
                Ok(())
            }
            ResumeTarget::CatchBody(body, binding_env) => {
                let env = scope(Some(&binding_env), false);
                self.enter_body(ctx, code, body, env);
                Ok(())
            }
            ResumeTarget::LoopTest(looping) => {
                let statement = bare(looping.statement.address.statement(code));
                if let Some(test) = loop_test(statement) {
                    record_awaited_test(ctx, test, &value);
                }
                if Context::truthy(&value) {
                    self.loop_body(code, looping);
                }
                Ok(())
            }
            ResumeTarget::Iterate(statement) => self.begin_iteration(ctx, code, statement, &value),
            ResumeTarget::IteratorNext(iteration) => {
                let (value, done) = ctx.read_iterator_result(&value, false)?;
                if !done {
                    self.enter_iteration(ctx, code, iteration, value)?;
                }
                Ok(())
            }
            ResumeTarget::Delegate(_)
            | ResumeTarget::Expression(_)
            | ResumeTarget::AsyncDelegate(..)
            | ResumeTarget::AsyncDelegateResult(..)
            | ResumeTarget::AsyncDelegateValue(..)
            | ResumeTarget::AsyncDelegateEnd(..) => {
                unreachable!("suspended expressions advance before delivery")
            }
            ResumeTarget::IteratorClosed(completion) => {
                let result = if !is_object(&value) {
                    ctx.type_error("iterator return must return an object")
                } else {
                    Ok(())
                };
                finish_async_iterator_close(completion, result)
            }
        }
    }

    fn begin_iteration(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        statement: Statement,
        value: &Value,
    ) -> Result<()> {
        let (items, mode) = match bare(statement.address.statement(code)) {
            Stmt::ForOf(_, _, _, _, keys) => (ctx.loop_items(value, *keys)?, IterationMode::Sync),
            Stmt::ForUsingOf {
                await_iteration: false,
                ..
            } => (ctx.loop_items(value, false)?, IterationMode::Sync),
            Stmt::ForAwaitOf(..)
            | Stmt::ForUsingOf {
                await_iteration: true,
                ..
            } => {
                if let Some(items) = ctx.asynchronous_iterator(value)? {
                    (items, IterationMode::Async)
                } else {
                    (
                        ctx.synchronous_iterator(value)?,
                        IterationMode::AsyncFromSync,
                    )
                }
            }
            _ => unreachable!("iterator address must point to a collection loop"),
        };
        self.frames.push(Frame::Iterate(Box::new(Iteration {
            statement,
            items,
            mode,
        })));
        Ok(())
    }

    fn step_iteration(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        mut iteration: Box<Iteration>,
    ) -> Result<Option<Pending>> {
        match iteration.mode {
            IterationMode::Sync => {
                if let Some(value) = ctx.next_loop_item(&mut iteration.items)? {
                    self.enter_iteration(ctx, code, iteration, value)?;
                }
                Ok(None)
            }
            IterationMode::Async => {
                let input = ctx.async_iterator_step(&iteration.items)?;
                Ok(Some(Pending {
                    input,
                    target: ResumeTarget::IteratorNext(iteration),
                }))
            }
            IterationMode::AsyncFromSync => {
                let input = ctx.promise_for_sync_iterator_next(&mut iteration.items)?;
                Ok(Some(Pending {
                    input,
                    target: ResumeTarget::IteratorNext(iteration),
                }))
            }
        }
    }

    fn step_iterator_close(
        &mut self,
        ctx: &mut Context,
        mut iteration: Box<Iteration>,
        completion: Control<Value>,
    ) -> Result<Option<Pending>> {
        let returned = match iteration.mode {
            IterationMode::Sync => unreachable!("synchronous iteration closes during unwinding"),
            IterationMode::Async => ctx.iterator_return(&mut iteration.items),
            IterationMode::AsyncFromSync => ctx
                .promise_for_sync_iterator_return(&mut iteration.items)
                .map(Some),
        };
        match returned {
            Ok(Some(input)) => Ok(Some(Pending {
                input,
                target: ResumeTarget::IteratorClosed(completion),
            })),
            Ok(None) => finish_async_iterator_close(completion, Ok(())).map(|()| None),
            Err(error) => finish_async_iterator_close(completion, Err(error)).map(|()| None),
        }
    }

    fn enter_iteration(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        iteration: Box<Iteration>,
        value: Value,
    ) -> Result<()> {
        let (kind, binding, using) = match bare(iteration.statement.address.statement(code)) {
            Stmt::ForOf(kind, binding, _, _, _) | Stmt::ForAwaitOf(kind, binding, _, _) => {
                (*kind, binding, None)
            }
            Stmt::ForUsingOf { mode, binding, .. } => (Some(VarKind::Const), binding, Some(*mode)),
            _ => unreachable!("iterator address must point to a collection loop"),
        };
        let mut body = iteration.statement.child(Child::LoopBody);
        if matches!(kind, Some(VarKind::Let | VarKind::Const)) {
            body.env = iteration_scope(&body.env, binding);
        }
        self.frames.push(Frame::Iterate(iteration));
        if let Some(mode) = using {
            self.frames.push(Frame::Dispose(body.env.clone()));
            bind_resource(ctx, mode, binding, value, &body.env)?;
        } else if let Some(kind) = kind {
            let await_allowed = self.mode != ActivationMode::Generator;
            if generator_expression::binding_suspends(binding, await_allowed) {
                let expression = ExpressionState::binding(
                    binding,
                    value,
                    kind,
                    body.env.clone(),
                    await_allowed,
                )?;
                self.frames.push(Frame::Statement(body));
                self.frames
                    .push(Frame::Expression(Box::new(SuspendedExpression {
                        expression,
                        complete: ResumeTarget::Discard,
                    })));
                return Ok(());
            }
            ctx.bind_pattern(binding, Some(value), kind, &body.env)?;
        } else if let BindingPattern::Name(name) = binding {
            ctx.set_var(name, value, &body.env)?;
        } else {
            return unsupported("unsupported assignment pattern in loop head");
        }
        self.frames.push(Frame::Statement(body));
        Ok(())
    }

    fn step_statement(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        statement: Statement,
    ) -> Result<Option<Pending>> {
        let raw = statement.address.statement(code);
        let (position, stmt) = statement_location(raw);
        if self.mode == ActivationMode::Module && stmt.is_module_request() {
            return Ok(None);
        }
        match stmt {
            Stmt::Expr(Expr::Assign("=", left, right))
                if self.suspension(right).is_some()
                    && !generator_expression::may_suspend(
                        left,
                        self.mode != ActivationMode::Generator,
                    ) =>
            {
                let input = self.suspension(right).expect("assignment suspension");
                begin_statement(ctx, position, &statement.env)?;
                let reference = ctx.reference(left, &statement.env)?;
                let target = ResumeTarget::Assign(reference, statement.env.clone());
                self.suspend_with(ctx, code, input, &statement.env, target)
            }
            Stmt::Expr(expression) | Stmt::Ret(Some(expression)) | Stmt::Throw(expression)
                if self.suspension(expression).is_some() =>
            {
                let input = self.suspension(expression).expect("direct suspension");
                begin_statement(ctx, position, &statement.env)?;
                let target = match stmt {
                    Stmt::Ret(_) => ResumeTarget::Return,
                    Stmt::Throw(_) => ResumeTarget::Throw,
                    _ => ResumeTarget::Discard,
                };
                self.suspend_with(ctx, code, input, &statement.env, target)
            }
            _ => self.step_other_statement(ctx, code, statement, raw),
        }
    }

    // Evaluating the input to a direct suspension can synchronously enter
    // another generator. Its frame does not need the control-statement locals.
    #[inline(never)]
    fn step_other_statement(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        statement: Statement,
        raw: &Stmt,
    ) -> Result<Option<Pending>> {
        let (position, stmt) = statement_location(raw);
        match stmt {
            Stmt::Var(..) | Stmt::Using(..) => {
                begin_statement(ctx, position, &statement.env)?;
                return self.declarators(ctx, code, statement, 0);
            }
            Stmt::Ret(Some(expression)) if self.mode == ActivationMode::AsyncGenerator => {
                begin_statement(ctx, position, &statement.env)?;
                return Ok(Some(Pending {
                    input: Vm::eval(ctx, expression, &statement.env)?,
                    target: ResumeTarget::AsyncReturn,
                }));
            }
            Stmt::If(test, ..) => {
                begin_statement(ctx, position, &statement.env)?;
                if let Some(input) = self.test_suspension(test) {
                    let env = statement.env.clone();
                    return self.suspend_with(ctx, code, input, &env, ResumeTarget::If(statement));
                }
                let value = Vm::eval(ctx, test, &statement.env)?;
                self.branch(code, statement, &value);
            }
            Stmt::Switch(discriminant, _) => {
                begin_statement(ctx, position, &statement.env)?;
                if let Some(input) = self.suspension(discriminant) {
                    let env = statement.env.clone();
                    return self.suspend_with(
                        ctx,
                        code,
                        input,
                        &env,
                        ResumeTarget::SwitchDiscriminant(statement),
                    );
                }
                let discriminant = Vm::eval(ctx, discriminant, &statement.env)?;
                self.begin_switch(ctx, code, statement, discriminant);
            }
            Stmt::With(object, _) => {
                begin_statement(ctx, position, &statement.env)?;
                if let Some(input) = self.suspension(object) {
                    let env = statement.env.clone();
                    return self.suspend_with(
                        ctx,
                        code,
                        input,
                        &env,
                        ResumeTarget::With(statement),
                    );
                }
                let object = Vm::eval(ctx, object, &statement.env)?;
                self.enter_with(ctx, statement, object)?;
            }
            Stmt::Block(_) => {
                begin_statement(ctx, position, &statement.env)?;
                let env = scope(Some(&statement.env), false);
                self.enter_body(ctx, code, Body::Block(Rc::new(statement.address)), env);
            }
            Stmt::While(..) | Stmt::DoWhile(..) => {
                begin_statement(ctx, position, &statement.env)?;
                let looping = Loop {
                    statement,
                    phase: LoopPhase::Test,
                    iteration_parent: None,
                };
                if matches!(stmt, Stmt::DoWhile(..)) {
                    self.loop_body(code, looping);
                } else {
                    self.frames.push(Frame::Loop(looping));
                }
            }
            Stmt::For(init, _, _, _) => {
                begin_statement(ctx, position, &statement.env)?;
                let inner = scope(Some(&statement.env), false);
                let iteration_parent = matches!(init.as_deref(), Some(Stmt::Var(VarKind::Let, _)))
                    .then_some(statement.env);
                let statement = Statement {
                    address: statement.address,
                    env: inner,
                };
                let initial = init.as_ref().map(|init| {
                    ctx.hoist(std::slice::from_ref(init.as_ref()), &statement.env);
                    statement.child(Child::ForInit)
                });
                if matches!(init.as_deref().map(bare), Some(Stmt::Using(..))) {
                    self.frames.push(Frame::Dispose(statement.env.clone()));
                }
                self.frames.push(Frame::Loop(Loop {
                    statement,
                    phase: LoopPhase::AfterForInit,
                    iteration_parent,
                }));
                if let Some(initial) = initial {
                    self.frames.push(Frame::Statement(initial));
                }
            }
            Stmt::ForOf(..) | Stmt::ForAwaitOf(..) | Stmt::ForUsingOf { .. } => {
                begin_statement(ctx, position, &statement.env)?;
                let (lexical, binding, iterable) = match stmt {
                    Stmt::ForOf(kind, binding, iterable, _, _)
                    | Stmt::ForAwaitOf(kind, binding, iterable, _) => (
                        matches!(kind, Some(VarKind::Let | VarKind::Const)),
                        binding,
                        iterable,
                    ),
                    Stmt::ForUsingOf {
                        binding, iterable, ..
                    } => (true, binding, iterable),
                    _ => unreachable!("expected a collection loop"),
                };
                let head = if lexical {
                    iteration_scope(&statement.env, binding)
                } else {
                    statement.env.clone()
                };
                if let Some(input) = self.suspension(iterable) {
                    return self.suspend_with(
                        ctx,
                        code,
                        input,
                        &head,
                        ResumeTarget::Iterate(statement),
                    );
                }
                let value = Vm::eval(ctx, iterable, &head)?;
                self.begin_iteration(ctx, code, statement, &value)?;
            }
            Stmt::Labeled(_, _) => {
                begin_statement(ctx, position, &statement.env)?;
                let body = statement.child(Child::LabeledBody);
                self.frames.push(Frame::Label(statement));
                self.frames.push(Frame::Statement(body));
            }
            Stmt::Try(..) => {
                begin_statement(ctx, position, &statement.env)?;
                let env = scope(Some(&statement.env), false);
                let body = Body::Try(Rc::new(statement.address.clone()), TryBody::Protected);
                self.frames.push(Frame::Try(Try {
                    statement,
                    phase: TryPhase::Protected,
                }));
                self.enter_body(ctx, code, body, env);
            }
            _ => ctx.exec(raw, &statement.env)?,
        }
        Ok(None)
    }

    fn step_loop(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        mut looping: Loop,
    ) -> Result<Option<Pending>> {
        let stmt = bare(looping.statement.address.statement(code));
        if !matches!(looping.phase, LoopPhase::Test) {
            if let Some(parent) = &looping.iteration_parent {
                // Copy let bindings for the next iteration before evaluating
                // the increment. Closures can retain the previous environment.
                if Rc::strong_count(&looping.statement.env) != 1 {
                    let next = scope(Some(parent), false);
                    next.borrow_mut().vars = looping.statement.env.borrow().vars.clone();
                    looping.statement.env = next;
                }
            }
            let increment = if matches!(looping.phase, LoopPhase::AfterForBody) {
                let Stmt::For(_, _, increment, _) = stmt else {
                    unreachable!()
                };
                increment.as_ref()
            } else {
                None
            };
            looping.phase = LoopPhase::Test;
            if let Some(increment) = increment {
                if let Some(input) = self.suspension(increment) {
                    let env = looping.statement.env.clone();
                    self.frames.push(Frame::Loop(looping));
                    return self.suspend_with(ctx, code, input, &env, ResumeTarget::Discard);
                }
                Vm::eval(ctx, increment, &looping.statement.env)?;
            }
        }
        if let Some(test) = loop_test(stmt) {
            if let Some(input) = self.test_suspension(test) {
                let env = looping.statement.env.clone();
                return self.suspend_with(ctx, code, input, &env, ResumeTarget::LoopTest(looping));
            }
            if !Context::truthy(&Vm::eval(ctx, test, &looping.statement.env)?) {
                return Ok(None);
            }
        }
        self.loop_body(code, looping);
        Ok(None)
    }

    fn finish_try(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        trapped: Try,
        completion: Option<Control<Value>>,
    ) -> Result<()> {
        if let TryPhase::Finally(previous) = trapped.phase {
            if let Some(debugger) = &mut ctx.debugger {
                let rethrowing =
                    completion.is_none() && matches!(&previous, Some(Control::Throw(_)));
                debugger.leave_finally(ctx.call_depth, rethrowing);
            }
            return completion.or(previous).map_or(Ok(()), Err);
        }
        if matches!(
            bare(trapped.statement.address.statement(code)),
            Stmt::Try(_, _, Some(_))
        ) {
            if let Some(debugger) = &mut ctx.debugger {
                debugger.enter_finally(ctx.call_depth);
            }
            let body = Body::Try(Rc::new(trapped.statement.address.clone()), TryBody::Finally);
            let env = scope(Some(&trapped.statement.env), false);
            self.frames.push(Frame::Try(Try {
                statement: trapped.statement,
                phase: TryPhase::Finally(completion),
            }));
            self.enter_body(ctx, code, body, env);
            Ok(())
        } else {
            completion.map_or(Ok(()), Err)
        }
    }

    fn enter_catch(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        trapped: Try,
        binding: Option<&BindingPattern>,
        reason: Value,
    ) -> Result<()> {
        ctx.exception_caught();
        let body = Body::Try(Rc::new(trapped.statement.address.clone()), TryBody::Catch);
        let mut env = scope(Some(&trapped.statement.env), false);
        self.frames.push(Frame::Try(Try {
            statement: trapped.statement,
            phase: TryPhase::Catch,
        }));
        if let Some(binding) = binding {
            // Reserve all target names before evaluating destructuring defaults.
            let mut reserved = Vec::new();
            binding
                .visit_names(&mut |name| reserved.push((BindingPattern::Name(name.clone()), None)));
            ctx.hoist(&[Stmt::Var(VarKind::Let, reserved)], &env);
            let await_allowed = self.mode != ActivationMode::Generator;
            if generator_expression::binding_suspends(binding, await_allowed) {
                let expression = ExpressionState::binding(
                    binding,
                    reason,
                    VarKind::Let,
                    env.clone(),
                    await_allowed,
                )?;
                self.frames
                    .push(Frame::Expression(Box::new(SuspendedExpression {
                        expression,
                        complete: ResumeTarget::CatchBody(body, env),
                    })));
                return Ok(());
            }
            ctx.bind_pattern(binding, Some(reason), VarKind::Let, &env)?;
            if let BindingPattern::Name(name) = binding {
                env.borrow_mut().mark_simple_catch_parameter(name.clone());
            }
            env = scope(Some(&env), false);
        }
        self.enter_body(ctx, code, body, env);
        Ok(())
    }

    fn unwind(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        mut completion: Control<Value>,
    ) -> Result<Option<Pending>> {
        while !matches!(completion, Control::Halt) {
            let Some(frame) = self.frames.pop() else {
                break;
            };
            match frame {
                Frame::Dispose(env) => {
                    let disposal = Disposal::new(&env, Err(completion));
                    match advance_disposal(ctx, disposal, Ok(Value::Undefined)) {
                        pending @ Ok(Some(_)) => return pending,
                        Ok(None) => unreachable!("disposing an abrupt completion stays abrupt"),
                        Err(disposed) => completion = disposed,
                    }
                }
                Frame::Label(statement) => {
                    if let Control::BrkTo(name) = &completion
                        && let Stmt::Labeled(labels, _) = bare(statement.address.statement(code))
                        && labels.contains(name)
                    {
                        return Ok(None);
                    }
                }
                Frame::SwitchBreak if matches!(completion, Control::Brk) => return Ok(None),
                frame @ (Frame::Loop(_) | Frame::Iterate(_)) => {
                    match completion {
                        Control::Cont | Control::ContTo(0) => {
                            self.frames.push(frame);
                            return Ok(None);
                        }
                        Control::ContTo(remaining) => {
                            completion = Control::ContTo(remaining - 1);
                        }
                        Control::Brk | Control::Ret(_) | Control::Throw(_) | Control::BrkTo(_) => {}
                        _ => continue,
                    }
                    if let Frame::Iterate(mut iteration) = frame {
                        if iteration.mode != IterationMode::Sync {
                            self.frames
                                .push(Frame::CloseIterator(iteration, completion));
                            return Ok(None);
                        }
                        let Err(closed) =
                            ctx.finish_iteration::<()>(&mut iteration.items, Err(completion))
                        else {
                            unreachable!("closing an abrupt completion stays abrupt");
                        };
                        completion = closed;
                    }
                    if matches!(completion, Control::Brk) {
                        return Ok(None);
                    }
                }
                Frame::Try(trapped) => {
                    let result = match (
                        completion,
                        &trapped.phase,
                        bare(trapped.statement.address.statement(code)),
                    ) {
                        (
                            Control::Throw(reason),
                            TryPhase::Protected,
                            Stmt::Try(_, Some((binding, _)), _),
                        ) => self.enter_catch(ctx, code, trapped, binding.as_ref(), reason),
                        (completion, _, _) => self.finish_try(ctx, code, trapped, Some(completion)),
                    };
                    match result {
                        Ok(()) => return Ok(None),
                        Err(error) => completion = error,
                    }
                }
                _ => {}
            }
        }
        Err(completion)
    }

    fn step(&mut self, ctx: &mut Context, code: &FuncDef, frame: Frame) -> Result<Option<Pending>> {
        match frame {
            Frame::Series { body, next, env } => {
                let count = body.statements(code).len();
                if next < count {
                    let statement = Statement {
                        address: Address::Body(body.clone(), next),
                        env: env.clone(),
                    };
                    if next + 1 < count {
                        self.frames.push(Frame::Series {
                            body,
                            next: next + 1,
                            env,
                        });
                    }
                    return self.step_statement(ctx, code, statement);
                }
            }
            Frame::Statement(statement) => return self.step_statement(ctx, code, statement),
            Frame::Dispose(env) => {
                return advance_disposal(ctx, Disposal::new(&env, Ok(())), Ok(Value::Undefined));
            }
            Frame::Label(_) | Frame::SwitchBreak => {}
            Frame::SwitchSelect(selection) => return self.select_switch_case(ctx, code, selection),
            Frame::Declarators { statement, next } => {
                return self.declarators(ctx, code, statement, next);
            }
            Frame::Expression(expression) => {
                return self.resume_target(
                    ctx,
                    code,
                    ResumeTarget::Expression(expression),
                    Ok(Value::Undefined),
                );
            }
            Frame::Loop(looping) => return self.step_loop(ctx, code, looping),
            Frame::Iterate(iteration) => return self.step_iteration(ctx, code, iteration),
            Frame::CloseIterator(iteration, completion) => {
                return self.step_iterator_close(ctx, iteration, completion);
            }
            Frame::Try(trapped) => self.finish_try(ctx, code, trapped, None)?,
        }
        Ok(None)
    }

    fn prepare_pending(
        &self,
        ctx: &mut Context,
        next: Result<Option<Pending>>,
    ) -> Result<Option<Pending>> {
        // Await performs PromiseResolve before suspending. An observable
        // constructor getter therefore runs in the active frame and can
        // throw into this activation's own try/catch. The scheduler can
        // subscribe to the prepared promise without reading it again.
        match next {
            Ok(Some(Pending {
                input: input @ Value::Promise(_),
                target,
            })) if self.mode != ActivationMode::Generator
                && !pending_from_sync_iterator(&target)
                && !matches!(
                    target,
                    ResumeTarget::Dispose(_)
                        | ResumeTarget::AsyncDelegateEnd(_, DelegateEnd::Rejected)
                        | ResumeTarget::AsyncYieldReady(_)
                ) =>
            {
                match ctx.promise_for(input) {
                    Ok(promise) => Ok(Some(Pending {
                        input: Value::Promise(promise),
                        target,
                    })),
                    Err(error) => match target {
                        ResumeTarget::IteratorClosed(completion) => {
                            finish_async_iterator_close(completion, Err(error)).map(|()| None)
                        }
                        mut target => Err(abort_expression(ctx, &mut target, error)),
                    },
                }
            }
            next => next,
        }
    }

    fn run(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        delivered: Option<(ResumeTarget, ResumeValue)>,
    ) -> Result<Option<Pending>> {
        let referrer = self.root_env.borrow().module_referrer.clone();
        ctx.with_module_referrer(referrer, |ctx| {
            match self.run_frames(ctx, code, delivered) {
                suspended @ Ok(Some(_)) => suspended,
                completion => {
                    let disposal = Disposal::new(&self.root_env, completion.map(|_| ()));
                    advance_disposal(ctx, disposal, Ok(Value::Undefined))
                }
            }
        })
    }

    fn run_frames(
        &mut self,
        ctx: &mut Context,
        code: &FuncDef,
        delivered: Option<(ResumeTarget, ResumeValue)>,
    ) -> Result<Option<Pending>> {
        if let Some((target, outcome)) = delivered {
            let result = self.resume_target(ctx, code, target, outcome);
            match self.prepare_pending(ctx, result) {
                Ok(Some(pending)) => return Ok(Some(pending)),
                Ok(None) => {}
                Err(completion) => {
                    if let Control::Throw(reason) = &completion {
                        ctx.debugger_async_exception(&self.root_env, reason)?;
                    }
                    if let Some(pending) = self.unwind(ctx, code, completion)? {
                        return Ok(Some(pending));
                    }
                }
            }
        }
        loop {
            let next = if let Some(frame) = self.frames.pop() {
                self.step(ctx, code, frame)
            } else if self.root_next < code.body.len() {
                let statement = Statement {
                    address: Address::Function(self.root_next),
                    env: self.root_env.clone(),
                };
                self.root_next += 1;
                self.step_statement(ctx, code, statement)
            } else {
                break;
            };
            let next = self.prepare_pending(ctx, next);
            match next {
                Ok(Some(pending)) => return Ok(Some(pending)),
                Ok(None) => {}
                Err(completion) => {
                    if let Control::Throw(reason) = &completion {
                        ctx.debugger_async_exception(&self.root_env, reason)?;
                    }
                    if let Some(pending) = self.unwind(ctx, code, completion)? {
                        return Ok(Some(pending));
                    }
                }
            }
        }
        Ok(None)
    }
}

impl GeneratorActivation {
    pub(in crate::runtime) fn start(
        context: &mut Context,
        callee: Rc<Function>,
        env: Env<Value>,
        asynchronous: bool,
    ) -> Result<Self> {
        context.check_call_depth(0).map_err(Control::Throw)?;
        context.call_depth += 1;
        let referrer = env.borrow().module_referrer.clone();
        let function = callee.definition.clone();
        let prepared = context.with_active_function(callee.clone(), None, |context| {
            context.with_module_referrer(referrer, |context| {
                context.instantiate_function_parameters(&function, &env)
            })
        });
        context.call_depth -= 1;
        if !matches!(&prepared, Ok((_, 0))) {
            context.debugger_leave_call(&prepared);
        }
        let (body_env, root_next) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                context.recycle_call_frame(env);
                return Err(error);
            }
        };
        context.hoist(&function.body[root_next..], &body_env);
        crate::vm::track_capture(&body_env);
        Ok(Self {
            activation: Activation {
                function,
                callee: Some(callee),
                mode: if asynchronous {
                    ActivationMode::AsyncGenerator
                } else {
                    ActivationMode::Generator
                },
                root_env: body_env,
                root_next,
                frames: Vec::new(),
            },
            target: None,
            debugger_owner: None,
            realm: Rc::downgrade(&context.realm_anchor),
        })
    }

    pub(in crate::runtime) fn resume(
        &mut self,
        context: &mut Context,
        input: ResumeValue,
    ) -> Result<GeneratorStep> {
        let realm = self.realm.clone();
        let callee = self
            .activation
            .callee
            .clone()
            .expect("generator has a callee");
        context.with_host_realm(&realm, |context| {
            context
                .with_active_function(callee, None, |context| self.resume_in_realm(context, input))
        })
    }

    fn resume_in_realm(
        &mut self,
        context: &mut Context,
        input: ResumeValue,
    ) -> Result<GeneratorStep> {
        context.check_call_depth(0).map_err(Control::Throw)?;
        let delivered = if let Some(target) = self.target.take() {
            Some((target, input))
        } else {
            // The first next() supplies no value to the generator body.
            if let Err(completion) = input {
                return match completion {
                    Control::Ret(value) => Ok(GeneratorStep::Completed(value)),
                    error => Err(error),
                };
            }
            None
        };
        let code = self.activation.function.clone();
        context.call_depth += 1;
        let (debugger_depth, action) = context.debugger.as_mut().map_or((None, None), |debugger| {
            let (previous_depth, resumed) =
                debugger.enter_generator(context.call_depth, self.debugger_owner.as_ref());
            let action = resumed
                .then(|| debugger.pause_at_resume(&context.trace_sources, context.call_depth))
                .flatten();
            (previous_depth, action)
        });
        if let Some(profile) = &mut context.profile {
            profile.enter_function(&code, false);
        }
        let result = context
            .debugger_action(action)
            .and_then(|()| self.activation.run(context, &code, delivered));
        let origin = if self.activation.mode == ActivationMode::AsyncGenerator {
            match (&result, &mut context.debugger) {
                (Ok(Some(pending)), Some(debugger))
                    if !matches!(pending.target, ResumeTarget::AsyncYieldReady(_)) =>
                {
                    Some(debugger.schedule_at(
                        DebugAsyncKind::Await,
                        pending_position(&pending.target, &code),
                    ))
                }
                _ => None,
            }
        } else {
            None
        };
        if let Some(profile) = &mut context.profile {
            profile.leave();
        }
        if let Some(debugger) = &mut context.debugger {
            debugger.leave_generator(
                context.call_depth,
                debugger_depth,
                &mut self.debugger_owner,
                matches!(&result, Ok(Some(_))),
                self.activation.mode == ActivationMode::Generator
                    && matches!(&result, Err(Control::Throw(_))),
            );
        }
        context.call_depth -= 1;
        match result {
            Ok(Some(Pending { input, target })) => {
                if self.activation.mode == ActivationMode::AsyncGenerator {
                    use crate::runtime::execution::async_generator::GeneratorAwait;
                    if let ResumeTarget::AsyncYieldReady(complete) = target {
                        self.target = Some(*complete);
                        return Ok(GeneratorStep::AsyncYielded(input));
                    }
                    let (target, pause) = match target {
                        ResumeTarget::AsyncYield(complete) => (*complete, GeneratorAwait::Yield),
                        target if pending_from_sync_iterator(&target) => {
                            (target, GeneratorAwait::IteratorBridge)
                        }
                        target => (target, GeneratorAwait::Body),
                    };
                    self.target = Some(target);
                    return Ok(GeneratorStep::Awaiting(input, pause, origin));
                }
                let result = if matches!(target, ResumeTarget::Delegate(_)) {
                    input
                } else {
                    crate::runtime::builtins::iterator::iterator_result(context, input, false)
                };
                self.target = Some(target);
                Ok(GeneratorStep::Yielded(result))
            }
            Ok(None) => Ok(GeneratorStep::Completed(Value::Undefined)),
            Err(Control::Ret(value)) => Ok(GeneratorStep::Completed(value)),
            Err(error) => Err(error),
        }
    }

    pub(in crate::runtime) fn started(&self) -> bool {
        self.target.is_some()
    }

    pub(in crate::runtime) fn close_rejected_sync_iterator(
        &mut self,
        context: &mut Context,
        reason: &Value,
    ) -> Result<()> {
        let Some(target) = &mut self.target else {
            return Ok(());
        };
        context.with_host_realm(&self.realm, |context| {
            close_rejected_sync_iterator(context, target, reason)
        })
    }

    pub(in crate::runtime) fn finish(self, context: &mut Context) {
        let Self {
            activation,
            debugger_owner,
            realm,
            ..
        } = self;
        // A released realm has no debugger or frame cache left to update.
        let _ = context.with_host_realm(&realm, |context| {
            if let (Some(debugger), Some(owner)) = (&mut context.debugger, debugger_owner) {
                debugger.forget_generator(&owner);
            }
            let Activation {
                root_env, frames, ..
            } = activation;
            drop(frames);
            context.recycle_call_frame(root_env);
            Ok(())
        });
    }
}

fn iteration_scope(parent: &Env<Value>, binding: &BindingPattern) -> Env<Value> {
    let environment = scope(Some(parent), false);
    let mut local = environment.borrow_mut();
    binding.visit_names(&mut |name| local.declare_lexical(name.clone()));
    drop(local);
    environment
}

impl Context {
    pub(in crate::runtime) fn start_async(&mut self, function: Rc<Function>, env: Env<Value>) -> Result<Value> {
        let result = Promise::pending();
        let activation = Activation {
            function: function.definition.clone(),
            callee: Some(function),
            mode: ActivationMode::AsyncFunction,
            root_env: env,
            root_next: 0,
            frames: Vec::new(),
        };
        self.drive_async(activation, result.clone(), None)?;
        Ok(Value::Promise(result))
    }

    pub(crate) fn start_async_module(
        &mut self,
        function: Rc<FuncDef>,
        env: Env<Value>,
    ) -> Result<Rc<Promise>> {
        let result = Promise::pending();
        let activation = Activation {
            function,
            callee: None,
            mode: ActivationMode::Module,
            root_env: env,
            root_next: 0,
            frames: Vec::new(),
        };
        self.drive_async(activation, result.clone(), None)?;
        Ok(result)
    }

    pub(in crate::runtime) fn resume_async(
        &mut self,
        continuation: AsyncContinuation,
        outcome: std::result::Result<Value, Value>,
    ) -> Result<()> {
        let realm = continuation.realm.clone();
        let callee = continuation.activation.callee.clone();
        self.with_host_realm(&realm, |context| {
            let resume = |context: &mut Context| {
                if context.profile.is_some() {
                    return context.resume_profiled(continuation, outcome);
                }
                context.drive_async(
                    continuation.activation,
                    continuation.result,
                    Some((continuation.target, outcome.map_err(Control::Throw))),
                )
            };
            match callee {
                Some(callee) => context.with_active_function(callee, None, resume),
                None => resume(context),
            }
        })
    }

    #[cold]
    fn resume_profiled(
        &mut self,
        continuation: AsyncContinuation,
        outcome: std::result::Result<Value, Value>,
    ) -> Result<()> {
        self.profile
            .as_mut()
            .unwrap()
            .enter_function(&continuation.activation.function, true);
        let result = self.drive_async(
            continuation.activation,
            continuation.result,
            Some((continuation.target, outcome.map_err(Control::Throw))),
        );
        self.profile.as_mut().unwrap().leave();
        result
    }

    fn drive_async(
        &mut self,
        mut activation: Activation,
        result_promise: Rc<Promise>,
        delivered: Option<(ResumeTarget, ResumeValue)>,
    ) -> Result<()> {
        if let Err(reason) = self.check_call_depth(0) {
            return self.finish(&result_promise, Err(reason));
        }
        let code = activation.function.clone();
        self.call_depth += 1;
        let (debugger_depth, action) = self.debugger.as_mut().map_or((None, None), |debugger| {
            let (previous_depth, resumed) = debugger.enter_async(self.call_depth, &result_promise);
            let action = resumed
                .then(|| debugger.pause_at_resume(&self.trace_sources, self.call_depth))
                .flatten();
            (previous_depth, action)
        });
        let result = self.debugger_action(action).and_then(|()| {
            if delivered.is_none() && activation.mode == ActivationMode::AsyncFunction {
                let prepared = self.instantiate_function_parameters(&code, &activation.root_env);
                if let Err(Control::Throw(reason)) = &prepared {
                    self.debugger_async_exception(&activation.root_env, reason)?;
                }
                (activation.root_env, activation.root_next) = prepared?;
                self.hoist(&code.body[activation.root_next..], &activation.root_env);
            }
            activation.run(self, &code, delivered)
        });
        let origin = match (&result, &self.debugger) {
            (Ok(Some(pending)), Some(debugger)) => Some(debugger.schedule_at(
                DebugAsyncKind::Await,
                pending_position(&pending.target, &code),
            )),
            _ => None,
        };
        if let Some(debugger) = &mut self.debugger {
            debugger.leave_async(
                self.call_depth,
                debugger_depth,
                &result_promise,
                matches!(&result, Ok(Some(_))),
            );
        }
        self.call_depth -= 1;
        let completed = match result {
            Ok(Some(Pending { input, target })) => {
                let from_sync_iterator = pending_from_sync_iterator(&target);
                return self.schedule_async_resume(
                    input,
                    AsyncContinuation {
                        activation,
                        result: result_promise,
                        target,
                        realm: Rc::downgrade(&self.realm_anchor),
                    },
                    from_sync_iterator,
                    origin,
                );
            }
            completed => completed,
        };
        let Activation {
            root_env,
            frames,
            mode,
            ..
        } = activation;
        drop(frames);
        if mode != ActivationMode::Module {
            self.recycle_call_frame(root_env);
        }
        match completed {
            Ok(None) => self.finish(&result_promise, Ok(Value::Undefined)),
            Err(Control::Ret(value)) => self.finish(&result_promise, Ok(value)),
            Err(Control::Throw(reason)) => self.finish(&result_promise, Err(reason)),
            Err(error) => Err(error),
            Ok(Some(_)) => unreachable!("suspensions return before recycling call frames"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(context: &Context, name: &str) -> Option<std::result::Result<Value, Value>> {
        let Some(Value::Promise(promise)) = context.get_global(name) else {
            panic!("expected a Promise in {name}");
        };
        promise.result()
    }

    #[test]
    fn await_reads_a_native_constructor_once_and_adopts_only_when_it_differs() {
        let mut context = Context::new();
        context
            .eval(
                r#"
            let log = "";
            const same = Promise.resolve(7);
            Object.defineProperty(same, "constructor", {
                get() { log += "c"; return Promise; },
            });
            same.then = () => { log += "unexpected"; };
            const different = Promise.resolve(8);
            Object.defineProperty(different, "constructor", {
                get() { log += "d"; return function Alternate() {}; },
            });
            Object.defineProperty(different, "then", {
                get() {
                    log += "t";
                    return function (resolve) {
                        if (this !== different) throw "wrong receiver";
                        log += "r";
                        resolve(42);
                    };
                },
            });
            async function wait(value) { return await value; }
            const first = wait(same);
            const second = wait(different);
            "#,
            )
            .unwrap();

        assert!(matches!(context.get_global("log"), Some(Value::String(s)) if &*s == "cdt"));
        assert!(settled(&context, "first").is_none());
        assert!(settled(&context, "second").is_none());
        assert_eq!(context.run_jobs(1).unwrap(), 1);
        assert!(matches!(
            settled(&context, "first"),
            Some(Ok(Value::Number(7.0)))
        ));
        assert_eq!(context.run_jobs(1).unwrap(), 1);
        assert!(settled(&context, "second").is_none());
        assert_eq!(context.run_jobs(1).unwrap(), 1);
        assert!(matches!(
            settled(&context, "second"),
            Some(Ok(Value::Number(42.0)))
        ));
        assert!(matches!(context.get_global("log"), Some(Value::String(s)) if &*s == "cdtr"));
    }

    #[test]
    fn await_adopts_a_promise_subclass_through_its_overridden_then() {
        let mut context = Context::new();
        context
            .eval(
                r#"
            let called = 0;
            class Derived extends Promise {
                then(resolve) {
                    called += 1;
                    return super.then(value => resolve(value + 2));
                }
            }
            const input = new Derived(resolve => resolve(40));
            async function wait() { return await input; }
            const result = wait();
            "#,
            )
            .unwrap();
        assert!(matches!(
            context.get_global("called"),
            Some(Value::Number(0.0))
        ));
        assert!(settled(&context, "result").is_none());
        assert_eq!(context.run_jobs(10).unwrap(), 3);
        assert!(matches!(
            context.get_global("called"),
            Some(Value::Number(1.0))
        ));
        assert!(matches!(
            settled(&context, "result"),
            Some(Ok(Value::Number(42.0)))
        ));
    }

    #[test]
    fn await_constructor_getter_throws_into_the_active_async_frame() {
        let mut context = Context::new();
        let getter_stack = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = getter_stack.clone();
        context.set_debugger(move |frame| {
            if frame.line == 1 {
                frame.options.add_breakpoint(frame.script, 4);
            } else if frame.line == 4 {
                captured.borrow_mut().push((
                    frame
                        .stack
                        .iter()
                        .filter_map(|entry| entry.location)
                        .map(|location| location.line)
                        .collect::<Vec<_>>(),
                    frame.async_stack.len(),
                ));
            }
            crate::runtime::DebugAction::Run
        });
        context
            .eval(
                r#"let log = "";
const input = Promise.resolve(9);
Object.defineProperty(input, "constructor", {
    get() { throw "getter"; },
});
async function caught() {
    try { const unused = await input; log += "unexpected"; }
    catch (reason) { log += reason; }
}
async function uncaught() { return await input; }
const caughtResult = caught();
log += ":after";
const rejected = uncaught();"#,
            )
            .unwrap();
        assert_eq!(context.pending_jobs(), 0);
        assert!(
            matches!(context.get_global("log"), Some(Value::String(s)) if &*s == "getter:after")
        );
        assert!(matches!(
            settled(&context, "caughtResult"),
            Some(Ok(Value::Undefined))
        ));
        assert!(
            matches!(settled(&context, "rejected"), Some(Err(Value::String(s))) if &*s == "getter")
        );
        let stacks = getter_stack.borrow();
        assert_eq!(stacks.len(), 2);
        assert!(stacks[0].0.contains(&7));
        assert!(stacks[1].0.contains(&10));
        assert!(stacks.iter().all(|(_, async_depth)| *async_depth == 0));
    }

    #[test]
    fn recycles_completed_frames_when_no_closure_keeps_them() {
        let mut context = Context::new();
        context
            .eval(
                "async function plain(value) { return await value; }
                 async function capture(value) { const local = await value; return () => local; }",
            )
            .unwrap();

        let first = context
            .call_global("plain", vec![Value::Number(1.0)])
            .unwrap();
        assert!(context.idle_call_frames.is_empty());
        context.run_jobs(1).unwrap();
        assert_eq!(context.idle_call_frames.len(), 1);
        let Value::Promise(first) = first else {
            panic!("async call should return a promise");
        };
        assert!(matches!(first.result(), Some(Ok(Value::Number(1.0)))));

        let second = context
            .call_global("capture", vec![Value::Number(2.0)])
            .unwrap();
        context.run_jobs(1).unwrap();
        assert!(context.idle_call_frames.is_empty());
        let Value::Promise(second) = second else {
            panic!("async call should return a promise");
        };
        let closure = second.result().unwrap().unwrap();

        context
            .call_global("plain", vec![Value::Number(3.0)])
            .unwrap();
        context.run_jobs(1).unwrap();
        assert!(matches!(
            context.call(&closure, Vec::new()),
            Ok(Value::Number(2.0))
        ));
    }
}
