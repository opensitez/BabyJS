use std::rc::Rc;

use crate::{
    AssignmentElement, AssignmentPattern, BindingElement, BindingPattern, BranchKind, ClassElement,
    ClassElementName, Expr, FuncDef, Stmt,
};

pub(in crate::runtime) fn visit_source(
    body: &[Stmt],
    mark: impl FnMut(u64),
    function: impl FnMut(&Rc<FuncDef>, Option<&str>),
) {
    SourceVisitor {
        mark,
        function,
        branch: |_, _| {},
        arguments_reference: None,
    }
    .statements(body);
}

pub(in crate::runtime) fn visit_branches(body: &[Stmt], branch: impl FnMut(u64, BranchKind)) {
    SourceVisitor {
        mark: |_| {},
        function: |_: &Rc<FuncDef>, _: Option<&str>| {},
        branch,
        arguments_reference: None,
    }
    .statements(body);
}

pub(in crate::runtime) fn references_arguments(body: &[Stmt]) -> bool {
    let mut visitor = SourceVisitor {
        mark: |_| {},
        function: |_: &Rc<FuncDef>, _: Option<&str>| {},
        branch: |_, _| {},
        arguments_reference: Some(false),
    };
    visitor.statements(body);
    visitor.arguments_reference == Some(true)
}

struct SourceVisitor<M, F, B> {
    mark: M,
    function: F,
    branch: B,
    arguments_reference: Option<bool>,
}

impl<M: FnMut(u64), F: FnMut(&Rc<FuncDef>, Option<&str>), B: FnMut(u64, BranchKind)>
    SourceVisitor<M, F, B>
{
    fn function(&mut self, definition: &Rc<FuncDef>, name: Option<&str>) {
        if self.arguments_reference.is_some() && !definition.arrow {
            return;
        }
        (self.function)(definition, name);
        self.statements(&definition.body);
    }

    fn statements(&mut self, body: &[Stmt]) {
        for statement in body {
            self.statement(statement);
        }
    }

    fn expressions(&mut self, expressions: &[Expr]) {
        for expression in expressions {
            self.expression(expression);
        }
    }

    fn statement(&mut self, statement: &Stmt) {
        if self.arguments_reference == Some(true) {
            return;
        }
        match statement {
            Stmt::At(position, inner) => {
                (self.mark)(*position);
                self.statement(inner);
            }
            Stmt::Export(inner, _) | Stmt::Labeled(_, inner) | Stmt::ModuleAttributes(inner, _) => {
                self.statement(inner)
            }
            Stmt::Expr(expression) | Stmt::Throw(expression) => self.expression(expression),
            Stmt::Var(_, declarations) | Stmt::Using(_, declarations) => {
                for (binding, initializer) in declarations {
                    self.binding(binding);
                    match (binding, initializer) {
                        (BindingPattern::Name(name), Some(Expr::Func(definition))) => {
                            self.function(definition, Some(name));
                        }
                        (_, Some(initializer)) => self.expression(initializer),
                        _ => {}
                    }
                }
            }
            Stmt::Func(name, definition) => self.function(definition, Some(name)),
            Stmt::Ret(expression) => self.expressions(expression.as_slice()),
            Stmt::With(object, body) => {
                self.expression(object);
                self.statement(body);
            }
            Stmt::If(test, yes, no) => {
                self.expression(test);
                self.statement(yes);
                if let Some(no) = no {
                    self.statement(no);
                }
            }
            Stmt::For(init, test, increment, body) => {
                if let Some(init) = init {
                    self.statement(init);
                }
                self.expressions(test.as_slice());
                self.expressions(increment.as_slice());
                self.statement(body);
            }
            Stmt::ForOf(_, binding, iterator, body, _)
            | Stmt::ForAwaitOf(_, binding, iterator, body)
            | Stmt::ForUsingOf {
                binding,
                iterable: iterator,
                body,
                ..
            } => {
                self.binding(binding);
                self.expression(iterator);
                self.statement(body);
            }
            Stmt::While(test, body) | Stmt::DoWhile(body, test) => {
                self.expression(test);
                self.statement(body);
            }
            Stmt::Switch(value, cases) => {
                self.expression(value);
                for (test, body) in cases {
                    self.expressions(test.as_slice());
                    self.statements(body);
                }
            }
            Stmt::Block(body) => self.statements(body),
            Stmt::Try(body, catch, finally) => {
                self.statements(body);
                if let Some((binding, body)) = catch {
                    if let Some(binding) = binding {
                        self.binding(binding);
                    }
                    self.statements(body);
                }
                if let Some(finally) = finally {
                    self.statements(finally);
                }
            }
            Stmt::Break
            | Stmt::Continue
            | Stmt::BreakTo(_)
            | Stmt::ContinueTo(_)
            | Stmt::Empty
            | Stmt::Debugger
            | Stmt::Import(..)
            | Stmt::ImportWithStarName(..)
            | Stmt::ImportDeferred(..)
            | Stmt::ImportSource(..)
            | Stmt::ExportFrom(..)
            | Stmt::ExportFromWithStarName(..)
            | Stmt::ExportNamespaceAsStar(..) => {}
        }
    }

    fn assignment_pattern(&mut self, pattern: &AssignmentPattern) {
        match pattern {
            AssignmentPattern::Reference(target) => self.expression(target),
            AssignmentPattern::Array(elements, rest) => {
                for element in elements.iter().flatten() {
                    self.assignment_element(element);
                }
                if let Some(rest) = rest {
                    self.assignment_pattern(rest);
                }
            }
            AssignmentPattern::Object(properties, rest) => {
                for (key, element) in properties {
                    self.expression(key);
                    self.assignment_element(element);
                }
                self.expressions(rest.as_slice());
            }
        }
    }

    fn assignment_element(&mut self, element: &AssignmentElement) {
        self.assignment_pattern(&element.pattern);
        self.expressions(element.default.as_slice());
    }

    fn binding(&mut self, pattern: &BindingPattern) {
        match pattern {
            BindingPattern::Name(_) => {}
            BindingPattern::Array(elements, rest) => {
                for element in elements.iter().flatten() {
                    self.binding_element(element);
                }
                if let Some(rest) = rest {
                    self.binding(rest);
                }
            }
            BindingPattern::Object(properties, _) => {
                for (key, element) in properties {
                    self.expression(key);
                    self.binding_element(element);
                }
            }
        }
    }

    fn binding_element(&mut self, element: &BindingElement) {
        self.binding(&element.pattern);
        self.expressions(element.default.as_slice());
    }

    fn object_property(&mut self, key: &Expr, property: &crate::ObjectProperty) {
        self.expression(key);
        match property {
            crate::ObjectProperty::Data(value) | crate::ObjectProperty::Prototype(value) => {
                self.expression(value);
            }
            crate::ObjectProperty::Getter(function) | crate::ObjectProperty::Setter(function) => {
                if self.arguments_reference.is_none() {
                    self.statements(&function.body);
                }
            }
        }
    }

    fn expression(&mut self, expression: &Expr) {
        if let Some(found) = &mut self.arguments_reference {
            *found |= matches!(expression, Expr::Id(name) | Expr::ParenthesizedAssignmentIdentifier(name) if &**name == "arguments");
            if *found {
                return;
            }
        }
        match expression {
            Expr::AssignPattern(pattern, source) => {
                self.assignment_pattern(pattern);
                self.expression(source);
            }

            Expr::Branch(position, kind, predicate) => {
                (self.branch)(*position, *kind);
                self.expression(predicate);
            }
            Expr::Func(definition) | Expr::ObjectMethod(definition) => {
                self.function(definition, None)
            }
            Expr::NamedFunc(name, definition) => self.function(definition, Some(name)),
            Expr::Class(_) | Expr::ExtendedClass(_) => {
                let (definition, extensions) = match expression {
                    Expr::Class(definition) => (definition, &[][..]),
                    Expr::ExtendedClass(class) => {
                        self.expressions(&class.decorators);
                        (&class.definition, class.element_extensions.as_slice())
                    }
                    _ => unreachable!(),
                };
                let mut extensions = extensions.iter().peekable();
                self.expressions(definition.extends.as_slice());
                if let Some(constructor) = &definition.ctor {
                    self.function(constructor, Some("constructor"));
                }
                for (index, element) in definition.elements.iter().enumerate() {
                    if let Some(extension) =
                        extensions.next_if(|extension| extension.index == index)
                    {
                        self.expressions(&extension.decorators);
                    }
                    let (name, function) = match element {
                        ClassElement::Method { name, function, .. } => (Some(name), Some(function)),
                        ClassElement::Field {
                            name, initializer, ..
                        } => (Some(name), initializer.as_ref()),
                        ClassElement::StaticBlock(function) => (None, Some(function)),
                    };
                    if let Some(ClassElementName::Computed(name)) = name {
                        self.expression(name);
                    }
                    if let Some(function) = function {
                        let name = match name {
                            Some(
                                ClassElementName::Literal(name) | ClassElementName::Private(name),
                            ) => Some(name.as_ref()),
                            _ => None,
                        };
                        self.function(function, name);
                    }
                }
            }
            Expr::TaggedTemplate {
                tag, expressions, ..
            } => {
                self.expression(tag);
                self.expressions(expressions);
            }
            Expr::Tpl(_, parts)
            | Expr::TplUtf16(_, parts)
            | Expr::Arr(parts)
            | Expr::Seq(parts)
            | Expr::SuperCall(parts)
            | Expr::ImportDeferredCall(parts)
            | Expr::ImportCall(parts) => self.expressions(parts),
            Expr::Obj(properties) => {
                for (_, value) in properties {
                    self.expression(value);
                }
            }
            Expr::ObjComputed(properties) => {
                for (key, value) in properties {
                    self.expression(key);
                    self.expression(value);
                }
            }
            Expr::ObjWithAccessors { properties, .. } => {
                for (key, property) in properties {
                    self.object_property(key, property);
                }
            }
            Expr::ObjWithSpread { parts, .. } => {
                for part in parts {
                    match part {
                        crate::ObjectLiteralPart::Property { name, property } => {
                            self.object_property(name, property);
                        }
                        crate::ObjectLiteralPart::Spread(source) => self.expression(source),
                    }
                }
            }
            Expr::Call(callee, args) => {
                if matches!(callee.as_ref(), Expr::Id(name) if name.as_ref() == "eval")
                    && let Some(reference) = &mut self.arguments_reference
                {
                    *reference = true;
                }
                self.expression(callee);
                self.expressions(args);
            }
            Expr::New(callee, args) => {
                self.expression(callee);
                self.expressions(args);
            }
            Expr::OptionalChain(base, steps) => {
                self.expression(base);
                for step in steps {
                    match &step.operation {
                        crate::OptionalChainOperation::Index(key) => self.expression(key),
                        crate::OptionalChainOperation::Call(args) => self.expressions(args),
                        crate::OptionalChainOperation::Member(_) => {}
                    }
                }
            }
            Expr::Member(receiver, _)
            | Expr::Unary(_, receiver)
            | Expr::Update(_, _, receiver)
            | Expr::Spread(receiver)
            | Expr::Await(receiver)
            | Expr::ImportSourceCall(receiver)
            | Expr::SuperProperty(receiver) => self.expression(receiver),
            Expr::Index(left, right)
            | Expr::Bin(_, left, right)
            | Expr::DefaultValue(left, right)
            | Expr::Assign(_, left, right) => {
                self.expression(left);
                self.expression(right);
            }
            Expr::Cond(test, yes, no) => {
                self.expression(test);
                self.expression(yes);
                self.expression(no);
            }
            Expr::Yield(value, _) => {
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            Expr::Num(_)
            | Expr::BigInt(_)
            | Expr::Str(_)
            | Expr::Utf16String(_)
            | Expr::StrictDirective(_)
            | Expr::Id(_)
            | Expr::ParenthesizedAssignmentIdentifier(_)
            | Expr::This
            | Expr::Hole
            | Expr::Regex(_)
            | Expr::RegexUtf16(_)
            | Expr::NewTarget
            | Expr::ImportMeta
            | Expr::PrivateName(_) => {}
        }
    }
}
