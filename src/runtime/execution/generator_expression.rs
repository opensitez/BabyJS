use std::rc::Rc;

use crate::runtime::{
    Context, LoopItems, Object, Reference, Result, Value,
    builtins::symbol::{self, PropertyKey},
    execution::class::{
        ClassDecorator, ClassElementDecorations, ClassParents, EvaluatedElementDecorators,
        PreparedSuperCall,
    },
    execution::template::{TemplateText, cooked_value},
    unsupported,
};
use crate::module::ModulePhase;
use crate::{
    AssignmentElement, AssignmentPattern, BindingElement, BindingPattern, BranchKind, ClassDef,
    ClassElement, ClassElementExtension, ClassElementName, Control, Env, Expr, ExtendedClass,
    FuncDef, ObjectLiteralPart, ObjectProperty, OptionalChainOperation, OptionalChainStep,
    TemplateSegment, VarKind, Vm,
};

/// Only generator expressions containing a yield use this stack. Evaluate
/// unaffected subexpressions through the normal interpreter.
pub(in crate::runtime) fn may_suspend(expression: &Expr, await_allowed: bool) -> bool {
    match expression {
        Expr::Yield(..) => true,
        Expr::Await(_) => await_allowed,
        Expr::Branch(_, _, input)
        | Expr::Unary(_, input)
        | Expr::Update(_, _, input)
        | Expr::Spread(input)
        | Expr::SuperProperty(input)
        | Expr::Member(input, _) => may_suspend(input, await_allowed),
        Expr::Assign(_, left, right)
        | Expr::Bin(_, left, right)
        | Expr::DefaultValue(left, right)
        | Expr::Index(left, right) => {
            may_suspend(left, await_allowed) || may_suspend(right, await_allowed)
        }
        Expr::AssignPattern(pattern, value) => {
            may_suspend(value, await_allowed) || assignment_pattern_suspends(pattern, await_allowed)
        }
        Expr::Cond(test, yes, no) => {
            may_suspend(test, await_allowed)
                || may_suspend(yes, await_allowed)
                || may_suspend(no, await_allowed)
        }
        Expr::Arr(expressions)
        | Expr::Seq(expressions)
        | Expr::Tpl(_, expressions)
        | Expr::TplUtf16(_, expressions)
        | Expr::SuperCall(expressions)
        | Expr::ImportCall(expressions)
        | Expr::ImportDeferredCall(expressions) => expressions
            .iter()
            .any(|expression| may_suspend(expression, await_allowed)),
        Expr::ImportSourceCall(expression) => may_suspend(expression, await_allowed),
        Expr::TaggedTemplate {
            tag, expressions, ..
        } => {
            may_suspend(tag, await_allowed)
                || expressions
                    .iter()
                    .any(|expression| may_suspend(expression, await_allowed))
        }
        Expr::Call(target, args) | Expr::New(target, args) => {
            may_suspend(target, await_allowed)
                || args
                    .iter()
                    .any(|expression| may_suspend(expression, await_allowed))
        }
        Expr::Class(definition) => class_may_suspend(definition, await_allowed),
        Expr::ExtendedClass(class) => {
            class
                .decorators
                .iter()
                .any(|expr| may_suspend(expr, await_allowed))
                || class.element_extensions.iter().any(|element| {
                    element
                        .decorators
                        .iter()
                        .any(|expr| may_suspend(expr, await_allowed))
                })
                || class_may_suspend(&class.definition, await_allowed)
        }
        Expr::OptionalChain(base, steps) => {
            may_suspend(base, await_allowed)
                || steps.iter().any(|step| match &step.operation {
                    OptionalChainOperation::Member(_) => false,
                    OptionalChainOperation::Index(key) => may_suspend(key, await_allowed),
                    OptionalChainOperation::Call(args) => args
                        .iter()
                        .any(|expression| may_suspend(expression, await_allowed)),
                })
        }
        Expr::Obj(properties) => properties
            .iter()
            .any(|(_, value)| may_suspend(value, await_allowed)),
        Expr::ObjComputed(properties) => properties.iter().any(|(key, value)| {
            may_suspend(key, await_allowed) || may_suspend(value, await_allowed)
        }),
        Expr::ObjWithAccessors { properties, .. } => properties
            .iter()
            .any(|(key, property)| property_suspends(key, property, await_allowed)),
        Expr::ObjWithSpread { parts, .. } => parts.iter().any(|part| match part {
            ObjectLiteralPart::Property { name, property } => {
                property_suspends(name, property, await_allowed)
            }
            ObjectLiteralPart::Spread(value) => may_suspend(value, await_allowed),
        }),
        _ => false,
    }
}

fn class_may_suspend(definition: &ClassDef, await_allowed: bool) -> bool {
    definition
        .extends
        .as_ref()
        .is_some_and(|base| may_suspend(base, await_allowed))
        || definition
            .elements
            .iter()
            .filter_map(computed_class_element)
            .any(|(name, _)| may_suspend(name, await_allowed))
}

fn assignment_pattern_suspends(pattern: &AssignmentPattern, await_allowed: bool) -> bool {
    let element = |element: &AssignmentElement| {
        element
            .default
            .as_ref()
            .is_some_and(|expr| may_suspend(expr, await_allowed))
            || assignment_pattern_suspends(&element.pattern, await_allowed)
    };
    match pattern {
        AssignmentPattern::Reference(target) => may_suspend(target, await_allowed),
        AssignmentPattern::Object(properties, rest) => {
            properties
                .iter()
                .any(|(key, assignment)| may_suspend(key, await_allowed) || element(assignment))
                || rest
                    .as_ref()
                    .is_some_and(|target| may_suspend(target, await_allowed))
        }
        AssignmentPattern::Array(elements, rest) => {
            elements.iter().flatten().any(element)
                || rest
                    .as_deref()
                    .is_some_and(|pattern| assignment_pattern_suspends(pattern, await_allowed))
        }
    }
}

pub(in crate::runtime) fn binding_suspends(pattern: &BindingPattern, await_allowed: bool) -> bool {
    let element = |element: &BindingElement| {
        element
            .default
            .as_ref()
            .is_some_and(|expr| may_suspend(expr, await_allowed))
            || binding_suspends(&element.pattern, await_allowed)
    };
    match pattern {
        BindingPattern::Name(_) => false,
        BindingPattern::Object(properties, _) => properties
            .iter()
            .any(|(key, binding)| may_suspend(key, await_allowed) || element(binding)),
        BindingPattern::Array(elements, rest) => {
            elements.iter().flatten().any(element)
                || rest
                    .as_deref()
                    .is_some_and(|rest| binding_suspends(rest, await_allowed))
        }
    }
}

fn computed_class_element(element: &ClassElement) -> Option<(&Expr, bool)> {
    match element {
        ClassElement::Field {
            name: ClassElementName::Computed(name),
            is_static,
            ..
        }
        | ClassElement::Method {
            name: ClassElementName::Computed(name),
            is_static,
            ..
        } => Some((name, *is_static)),
        _ => None,
    }
}

fn property_suspends(key: &Expr, property: &ObjectProperty, await_allowed: bool) -> bool {
    may_suspend(key, await_allowed)
        || match property {
            ObjectProperty::Data(value) | ObjectProperty::Prototype(value) => {
                may_suspend(value, await_allowed)
            }
            ObjectProperty::Getter(_) | ObjectProperty::Setter(_) => false,
        }
}

enum Test {
    Truthy,
    Falsy,
    NotNullish,
    Defined,
}

impl Test {
    fn matches(&self, value: &Value) -> bool {
        match self {
            Self::Truthy => Context::truthy(value),
            Self::Falsy => !Context::truthy(value),
            Self::NotNullish => !Context::nullish(value),
            Self::Defined => !matches!(value, Value::Undefined),
        }
    }
}

enum InferredClassName {
    Identifier(Rc<str>),
    ObjectProperty,
}

enum Instruction {
    Tick,
    Evaluate(Box<Expr>),
    EvaluateNamed(Rc<str>, Box<Expr>),
    LoadReference(Box<Expr>),
    Literal(Value),
    Member(Rc<str>),
    Index,
    SuperReceiver,
    SuperReference,
    ReadReference,
    DuplicateReferenceValue,
    WriteReference,
    StoreReference,
    DiscardReference,
    Update(&'static str, bool),
    Delete,
    CallTarget,
    RemoveValue,
    CopyValue,
    Swap,
    JumpIf(Test, usize),
    JumpIfShortChain {
        destination: usize,
        deleting: bool,
    },
    Jump(usize),
    Observe(u64, BranchKind),
    Unary(&'static str),
    Binary(&'static str),
    PrivateIn(Rc<str>),
    StartList,
    PushItem,
    PushHole,
    SpreadItems,
    Array,
    Call { direct_eval: bool },
    Construct,
    PrepareSuperCall,
    ConstructSuper,
    DynamicImport(ModulePhase),
    BeginClass(Rc<ClassDef>, usize),
    ClassParents(bool),
    ClassElementDecorators {
        index: usize,
        is_auto_accessor: bool,
        count: usize,
    },
    ClassKey(bool),
    FinishClass(Option<InferredClassName>),
    BindName(Rc<str>, VarKind),
    PrepareObjectVarBinding(Rc<str>),
    BindObjectVar(Rc<str>),
    BeginObjectBinding,
    ReadBindingProperty,
    ConvertBindingKey,
    ReadAssignedProperty,
    EndObjectBinding,
    BindingObjectRest,
    BeginArrayBinding,
    ReadBindingItem,
    BindingArrayRest,
    EndArrayBinding,
    StartObject,
    ObjectKey,
    ObjectData,
    EvaluatePropertyInitializer(Box<Expr>),
    ObjectMethod(Rc<FuncDef>),
    ObjectAccessor(Rc<FuncDef>, bool),
    ObjectPrototype,
    ObjectSpread,
    FinishObject,
    StartTemplate(Value),
    TemplateValue(Value),
    FinishTemplate,
    TemplateObject(Rc<[TemplateSegment]>),
    Yield { delegate: bool },
    Await,
}

struct Program {
    instructions: Vec<Instruction>,
    await_allowed: bool,
}

impl Program {
    fn assign_pattern(&mut self, pattern: &AssignmentPattern) -> Result<()> {
        match pattern {
            AssignmentPattern::Reference(target) => {
                self.reference(target)?;
                self.add(Instruction::Swap);
                self.add(Instruction::StoreReference);
            }
            AssignmentPattern::Object(properties, rest) => {
                self.add(Instruction::BeginObjectBinding);
                for (key, element) in properties {
                    self.expression(key)?;
                    self.add(Instruction::ConvertBindingKey);
                    self.assign_element(
                        &element.pattern,
                        element.default.as_ref(),
                        Instruction::ReadAssignedProperty,
                    )?;
                }
                if let Some(target) = rest {
                    self.add(Instruction::Tick);
                    self.reference(target)?;
                    self.add(Instruction::BindingObjectRest);
                    self.add(Instruction::StoreReference);
                } else {
                    self.add(Instruction::EndObjectBinding);
                }
            }
            AssignmentPattern::Array(elements, rest) => {
                self.add(Instruction::BeginArrayBinding);
                for element in elements {
                    if let Some(element) = element {
                        self.assign_element(
                            &element.pattern,
                            element.default.as_ref(),
                            Instruction::ReadBindingItem,
                        )?;
                    } else {
                        self.add(Instruction::Tick);
                        self.add(Instruction::ReadBindingItem);
                        self.add(Instruction::RemoveValue);
                    }
                }
                if let Some(rest) = rest {
                    self.assign_element(rest, None, Instruction::BindingArrayRest)?;
                }
                self.add(Instruction::EndArrayBinding);
            }
        }
        Ok(())
    }

    fn assign_element(
        &mut self,
        pattern: &AssignmentPattern,
        default: Option<&Expr>,
        read: Instruction,
    ) -> Result<()> {
        self.add(Instruction::Tick);
        let reference = if let AssignmentPattern::Reference(target) = pattern {
            self.reference(target)?;
            Some(target)
        } else {
            None
        };
        self.add(read);
        if let Some(default) = default {
            let skip = self.add(Instruction::JumpIf(Test::Defined, 0));
            self.add(Instruction::RemoveValue);
            match (reference, default) {
                (Some(Expr::Id(name)), _) if !may_suspend(default, self.await_allowed) => {
                    self.add(Instruction::EvaluateNamed(
                        name.clone(),
                        Box::new(default.clone()),
                    ));
                }
                (Some(Expr::Id(name)), Expr::Class(def)) if def.name.is_none() => {
                    self.class(
                        def,
                        &[],
                        &[],
                        Some(InferredClassName::Identifier(name.clone())),
                    )?;
                }
                (Some(Expr::Id(name)), Expr::ExtendedClass(class))
                    if class.definition.name.is_none() =>
                {
                    self.extended_class(class, Some(InferredClassName::Identifier(name.clone())))?;
                }
                _ => self.expression(default)?,
            }
            self.end_jump(skip);
        }
        if reference.is_some() {
            self.add(Instruction::StoreReference);
        } else {
            self.assign_pattern(pattern)?;
        }
        Ok(())
    }

    fn bind(&mut self, pattern: &BindingPattern, kind: VarKind) -> Result<()> {
        match pattern {
            BindingPattern::Name(name) => {
                self.add(Instruction::BindName(name.clone(), kind));
            }
            BindingPattern::Object(properties, rest) => {
                self.add(Instruction::BeginObjectBinding);
                for (key, binding) in properties {
                    self.expression(key)?;
                    if kind == VarKind::Var
                        && let BindingPattern::Name(name) = &binding.pattern
                    {
                        self.add(Instruction::ConvertBindingKey);
                        self.add(Instruction::PrepareObjectVarBinding(name.clone()));
                        self.add(Instruction::ReadAssignedProperty);
                        self.binding_default(binding.default.as_ref())?;
                        self.add(Instruction::BindObjectVar(name.clone()));
                    } else {
                        self.add(Instruction::ReadBindingProperty);
                        self.bind_element(binding, kind)?;
                    }
                }
                if let Some(rest) = rest {
                    self.add(Instruction::BindingObjectRest);
                    self.add(Instruction::BindName(rest.clone(), kind));
                } else {
                    self.add(Instruction::EndObjectBinding);
                }
            }
            BindingPattern::Array(elements, rest) => {
                self.add(Instruction::BeginArrayBinding);
                for binding in elements {
                    self.add(Instruction::ReadBindingItem);
                    if let Some(binding) = binding {
                        self.bind_element(binding, kind)?;
                    } else {
                        self.add(Instruction::RemoveValue);
                    }
                }
                if let Some(rest) = rest {
                    self.add(Instruction::BindingArrayRest);
                    self.bind(rest, kind)?;
                }
                self.add(Instruction::EndArrayBinding);
            }
        }
        Ok(())
    }

    fn bind_element(&mut self, binding: &BindingElement, kind: VarKind) -> Result<()> {
        self.binding_default(binding.default.as_ref())?;
        self.bind(&binding.pattern, kind)
    }

    fn binding_default(&mut self, default: Option<&Expr>) -> Result<()> {
        if let Some(default) = default {
            let skip = self.add(Instruction::JumpIf(Test::Defined, 0));
            self.add(Instruction::RemoveValue);
            self.expression(default)?;
            self.end_jump(skip);
        }
        Ok(())
    }

    fn class(
        &mut self,
        definition: &Rc<ClassDef>,
        decorators: &[Expr],
        element_extensions: &[ClassElementExtension],
        inferred_name: Option<InferredClassName>,
    ) -> Result<()> {
        for decorator in decorators {
            self.call_target(decorator)?;
        }
        self.add(Instruction::BeginClass(
            definition.clone(),
            decorators.len(),
        ));
        if let Some(base) = &definition.extends {
            self.expression(base)?;
        }
        self.add(Instruction::ClassParents(definition.extends.is_some()));
        let mut extensions = element_extensions.iter().peekable();
        for (index, element) in definition.elements.iter().enumerate() {
            if extensions
                .peek()
                .is_some_and(|extension| extension.index == index)
            {
                let extension = extensions.next().expect("class element extension");
                for decorator in &extension.decorators {
                    self.call_target(decorator)?;
                }
                self.add(Instruction::ClassElementDecorators {
                    index,
                    is_auto_accessor: extension.is_auto_accessor,
                    count: extension.decorators.len(),
                });
            }
            if let Some((key, is_static)) = computed_class_element(element) {
                self.expression(key)?;
                self.add(Instruction::ClassKey(is_static));
            }
        }
        self.add(Instruction::FinishClass(inferred_name));
        Ok(())
    }

    fn extended_class(
        &mut self,
        class: &ExtendedClass,
        inferred_name: Option<InferredClassName>,
    ) -> Result<()> {
        self.class(
            &class.definition,
            &class.decorators,
            &class.element_extensions,
            inferred_name,
        )
    }

    fn add(&mut self, instruction: Instruction) -> usize {
        let index = self.instructions.len();
        self.instructions.push(instruction);
        index
    }

    fn end_jump(&mut self, index: usize) {
        let destination = self.instructions.len();
        match &mut self.instructions[index] {
            Instruction::JumpIf(_, position)
            | Instruction::JumpIfShortChain {
                destination: position,
                ..
            }
            | Instruction::Jump(position) => *position = destination,
            _ => unreachable!("patching a non-jump"),
        }
    }

    fn reference(&mut self, expression: &Expr) -> Result<()> {
        if !may_suspend(expression, self.await_allowed) {
            self.add(Instruction::LoadReference(Box::new(expression.clone())));
            return Ok(());
        }
        match expression {
            Expr::Member(receiver, name) => {
                self.expression(receiver)?;
                self.add(Instruction::Member(name.clone()));
            }
            Expr::Index(receiver, key) => {
                self.expression(receiver)?;
                self.expression(key)?;
                self.add(Instruction::Index);
            }
            Expr::SuperProperty(key) => {
                self.add(Instruction::SuperReceiver);
                self.expression(key)?;
                self.add(Instruction::SuperReference);
            }
            _ => return unsupported("yield in this kind of reference"),
        }
        Ok(())
    }

    fn list(&mut self, expressions: &[Expr]) -> Result<()> {
        self.add(Instruction::StartList);
        for expression in expressions {
            match expression {
                Expr::Spread(expression) => {
                    self.expression(expression)?;
                    self.add(Instruction::SpreadItems);
                }
                Expr::Hole => {
                    self.add(Instruction::PushHole);
                }
                expression => {
                    self.expression(expression)?;
                    self.add(Instruction::PushItem);
                }
            }
        }
        Ok(())
    }

    fn template(
        &mut self,
        mut chunks: impl Iterator<Item = Value>,
        expressions: &[Expr],
    ) -> Result<()> {
        let first = chunks.next().expect("a template has at least one chunk");
        self.add(Instruction::StartTemplate(first));
        for (expression, chunk) in expressions.iter().zip(chunks) {
            self.expression(expression)?;
            self.add(Instruction::TemplateValue(chunk));
        }
        self.add(Instruction::FinishTemplate);
        Ok(())
    }

    fn call_target(&mut self, target: &Expr) -> Result<()> {
        match target {
            Expr::Id(_)
            | Expr::ParenthesizedAssignmentIdentifier(_)
            | Expr::Member(..)
            | Expr::Index(..)
            | Expr::SuperProperty(..) => {
                self.reference(target)?;
                self.add(Instruction::CallTarget);
            }
            Expr::OptionalChain(base, steps) => self.optional_chain(base, steps, false)?,
            _ => {
                self.expression(target)?;
                self.add(Instruction::Literal(Value::Undefined));
            }
        }
        Ok(())
    }

    fn assignment_value(&mut self, target: &Expr, right: &Expr) -> Result<()> {
        match (target, right) {
            (
                Expr::Id(name) | Expr::ParenthesizedAssignmentIdentifier(name),
                Expr::ExtendedClass(class),
            ) if class.definition.name.is_none() => {
                self.extended_class(class, Some(InferredClassName::Identifier(name.clone())))
            }
            _ => self.expression(right),
        }
    }

    fn optional_chain(
        &mut self,
        base: &Expr,
        steps: &[OptionalChainStep],
        deleting: bool,
    ) -> Result<()> {
        self.call_target(base)?;
        let mut skipped = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            if step.optional {
                skipped.push(self.add(Instruction::JumpIfShortChain {
                    destination: 0,
                    deleting,
                }));
            }
            let last_delete = deleting && index + 1 == steps.len();
            match &step.operation {
                OptionalChainOperation::Member(name) => {
                    self.add(Instruction::RemoveValue);
                    self.add(Instruction::Member(name.clone()));
                }
                OptionalChainOperation::Index(key) => {
                    self.add(Instruction::RemoveValue);
                    self.expression(key)?;
                    self.add(Instruction::Index);
                }
                OptionalChainOperation::Call(args) => {
                    self.list(args)?;
                    self.add(Instruction::Call { direct_eval: false });
                    if last_delete {
                        self.add(Instruction::RemoveValue);
                        self.add(Instruction::Literal(Value::Bool(true)));
                    } else {
                        self.add(Instruction::Literal(Value::Undefined));
                    }
                    continue;
                }
            }
            self.add(if last_delete {
                Instruction::Delete
            } else {
                Instruction::CallTarget
            });
        }
        for jump in skipped {
            self.end_jump(jump);
        }
        Ok(())
    }

    fn object_property(&mut self, name: &Expr, property: &ObjectProperty) -> Result<()> {
        self.expression(name)?;
        self.add(Instruction::ObjectKey);
        match property {
            ObjectProperty::Data(value) => self.object_data(value)?,
            ObjectProperty::Prototype(value) => {
                self.expression(value)?;
                self.add(Instruction::ObjectPrototype);
            }
            ObjectProperty::Getter(function) | ObjectProperty::Setter(function) => {
                self.add(Instruction::ObjectAccessor(
                    function.clone(),
                    matches!(property, ObjectProperty::Getter(_)),
                ));
            }
        }
        Ok(())
    }

    fn object_data(&mut self, value: &Expr) -> Result<()> {
        if let Expr::ObjectMethod(function) = value {
            self.add(Instruction::ObjectMethod(function.clone()));
            return Ok(());
        }
        match value {
            Expr::Func(_) => {
                self.add(Instruction::EvaluatePropertyInitializer(Box::new(
                    value.clone(),
                )));
            }
            Expr::Class(definition) if definition.name.is_none() => {
                if may_suspend(value, self.await_allowed) {
                    self.class(
                        definition,
                        &[],
                        &[],
                        Some(InferredClassName::ObjectProperty),
                    )?;
                } else {
                    self.add(Instruction::EvaluatePropertyInitializer(Box::new(
                        value.clone(),
                    )));
                }
            }
            Expr::ExtendedClass(class) if class.definition.name.is_none() => {
                if may_suspend(value, self.await_allowed) {
                    self.extended_class(class, Some(InferredClassName::ObjectProperty))?;
                } else {
                    self.add(Instruction::EvaluatePropertyInitializer(Box::new(value.clone())));
                }
            }
            value => self.expression(value)?,
        }
        self.add(Instruction::ObjectData);
        Ok(())
    }

    fn expression(&mut self, expression: &Expr) -> Result<()> {
        if !may_suspend(expression, self.await_allowed) {
            self.add(Instruction::Evaluate(Box::new(expression.clone())));
            return Ok(());
        }
        match expression {
            Expr::Await(value) => {
                self.expression(value)?;
                self.add(Instruction::Await);
            }
            Expr::Yield(value, delegate) => {
                if let Some(value) = value {
                    self.expression(value)?;
                } else {
                    self.add(Instruction::Literal(Value::Undefined));
                }
                self.add(Instruction::Yield {
                    delegate: *delegate,
                });
            }
            Expr::Branch(position, kind, input) => {
                self.expression(input)?;
                self.add(Instruction::Observe(*position, *kind));
            }
            Expr::Arr(expressions) => {
                self.list(expressions)?;
                self.add(Instruction::Array);
            }
            Expr::Obj(properties) => {
                self.add(Instruction::StartObject);
                for (key, value) in properties {
                    self.add(Instruction::Literal(Value::String(key.clone())));
                    self.add(Instruction::ObjectKey);
                    self.object_data(value)?;
                }
                self.add(Instruction::FinishObject);
            }
            Expr::ObjComputed(properties) => {
                self.add(Instruction::StartObject);
                for (key, value) in properties {
                    self.expression(key)?;
                    self.add(Instruction::ObjectKey);
                    self.object_data(value)?;
                }
                self.add(Instruction::FinishObject);
            }
            Expr::ObjWithAccessors { properties, .. } => {
                self.add(Instruction::StartObject);
                for (key, property) in properties {
                    self.object_property(key, property)?;
                }
                self.add(Instruction::FinishObject);
            }
            Expr::ObjWithSpread { parts, .. } => {
                self.add(Instruction::StartObject);
                for part in parts {
                    match part {
                        ObjectLiteralPart::Property { name, property } => {
                            self.object_property(name, property)?;
                        }
                        ObjectLiteralPart::Spread(source) => {
                            self.expression(source)?;
                            self.add(Instruction::ObjectSpread);
                        }
                    }
                }
                self.add(Instruction::FinishObject);
            }
            Expr::Seq(expressions) => {
                for (index, expression) in expressions.iter().enumerate() {
                    if index > 0 {
                        self.add(Instruction::RemoveValue);
                    }
                    self.expression(expression)?;
                }
            }
            Expr::Tpl(parts, expressions) => {
                self.template(parts.iter().cloned().map(Value::String), expressions)?;
            }
            Expr::TplUtf16(parts, expressions) => {
                self.template(parts.iter().map(cooked_value), expressions)?;
            }
            Expr::TaggedTemplate {
                tag,
                segments,
                expressions,
            } => {
                self.call_target(tag)?;
                self.add(Instruction::StartList);
                self.add(Instruction::TemplateObject(segments.clone()));
                self.add(Instruction::PushItem);
                for expression in expressions {
                    self.expression(expression)?;
                    self.add(Instruction::PushItem);
                }
                self.add(Instruction::Call { direct_eval: false });
            }
            Expr::Member(..) | Expr::Index(..) | Expr::SuperProperty(..) => {
                self.reference(expression)?;
                self.add(Instruction::ReadReference);
            }
            Expr::OptionalChain(base, steps) => {
                self.optional_chain(base, steps, false)?;
                self.add(Instruction::RemoveValue);
            }
            Expr::Call(target, args) => {
                self.call_target(target)?;
                self.list(args)?;
                let direct_eval =
                    matches!(target.as_ref(), Expr::Id(name) if name.as_ref() == "eval");
                self.add(Instruction::Call { direct_eval });
            }
            Expr::New(target, args) => {
                self.expression(target)?;
                self.list(args)?;
                self.add(Instruction::Construct);
            }
            Expr::SuperCall(args) => {
                self.add(Instruction::PrepareSuperCall);
                self.list(args)?;
                self.add(Instruction::ConstructSuper);
            }
            Expr::ImportCall(args) | Expr::ImportDeferredCall(args) => {
                self.list(args)?;
                let phase = if matches!(expression, Expr::ImportCall(_)) {
                    ModulePhase::Evaluation
                } else {
                    ModulePhase::Defer
                };
                self.add(Instruction::DynamicImport(phase));
            }
            Expr::ImportSourceCall(argument) => {
                self.list(std::slice::from_ref(&**argument))?;
                self.add(Instruction::DynamicImport(ModulePhase::Source));
            }
            Expr::Class(definition) => self.class(definition, &[], &[], None)?,
            Expr::ExtendedClass(class) => self.extended_class(class, None)?,
            Expr::Unary("delete", input) => match input.as_ref() {
                Expr::Member(..) | Expr::Index(..) | Expr::SuperProperty(..) => {
                    self.reference(input)?;
                    self.add(Instruction::Delete);
                }
                Expr::OptionalChain(base, steps) => self.optional_chain(base, steps, true)?,
                _ => {
                    self.expression(input)?;
                    self.add(Instruction::RemoveValue);
                    self.add(Instruction::Literal(Value::Bool(true)));
                }
            },
            Expr::Unary(operator, input) => {
                self.expression(input)?;
                self.add(Instruction::Unary(operator));
            }
            Expr::Update(operator, prefix, target) => {
                self.reference(target)?;
                self.add(Instruction::Update(operator, *prefix));
            }
            Expr::Bin("in", left, right) if matches!(left.as_ref(), Expr::PrivateName(_)) => {
                let Expr::PrivateName(name) = left.as_ref() else {
                    unreachable!("private names matched above");
                };
                self.expression(right)?;
                self.add(Instruction::PrivateIn(name.clone()));
            }
            Expr::Bin(operator, left, right) => {
                self.expression(left)?;
                if let Some(test) = short_circuit(operator) {
                    let skip = self.add(Instruction::JumpIf(test, 0));
                    self.add(Instruction::RemoveValue);
                    self.expression(right)?;
                    self.end_jump(skip);
                } else {
                    self.expression(right)?;
                    self.add(Instruction::Binary(operator));
                }
            }
            Expr::Cond(condition, yes, no) => {
                self.expression(condition)?;
                let otherwise = self.add(Instruction::JumpIf(Test::Falsy, 0));
                self.add(Instruction::RemoveValue);
                self.expression(yes)?;
                let end = self.add(Instruction::Jump(0));
                self.end_jump(otherwise);
                self.add(Instruction::RemoveValue);
                self.expression(no)?;
                self.end_jump(end);
            }
            Expr::DefaultValue(left, right) => {
                self.expression(left)?;
                let skip = self.add(Instruction::JumpIf(Test::Defined, 0));
                self.add(Instruction::RemoveValue);
                self.expression(right)?;
                self.end_jump(skip);
            }
            Expr::Assign(operator, left, right) => {
                self.reference(left)?;
                if *operator == "=" {
                    self.assignment_value(left, right)?;
                    self.add(Instruction::WriteReference);
                } else {
                    let operator = operator.strip_suffix('=').expect("assignment operator");
                    self.add(Instruction::DuplicateReferenceValue);
                    if let Some(test) = short_circuit(operator) {
                        let skip = self.add(Instruction::JumpIf(test, 0));
                        self.add(Instruction::RemoveValue);
                        self.assignment_value(left, right)?;
                        self.add(Instruction::WriteReference);
                        let end = self.add(Instruction::Jump(0));
                        self.end_jump(skip);
                        self.add(Instruction::DiscardReference);
                        self.end_jump(end);
                    } else {
                        self.expression(right)?;
                        self.add(Instruction::Binary(operator));
                        self.add(Instruction::WriteReference);
                    }
                }
            }
            Expr::AssignPattern(pattern, value) => {
                self.expression(value)?;
                self.add(Instruction::CopyValue);
                self.assign_pattern(pattern)?;
            }
            _ => return unsupported("yield in this kind of expression"),
        }
        Ok(())
    }
}

fn short_circuit(operator: &str) -> Option<Test> {
    match operator {
        "&&" => Some(Test::Falsy),
        "||" => Some(Test::Truthy),
        "??" => Some(Test::NotNullish),
        _ => None,
    }
}

struct ObjectLiteral {
    target: Rc<Object>,
    home: Option<Env<Value>>,
}

struct ClassLiteral {
    definition: Rc<ClassDef>,
    outer: Env<Value>,
    parents: Option<ClassParents>,
    keys: Vec<PropertyKey>,
    decorators: Vec<ClassDecorator>,
    element_decorations: Vec<EvaluatedElementDecorators>,
}

enum Saved {
    Value(Value),
    Reference(Reference),
    List(Vec<Option<Value>>),
    Text(TemplateText),
    Object(Box<ObjectLiteral>),
    Class(Box<ClassLiteral>),
    SuperCall(Box<PreparedSuperCall>),
    ObjectBinding(Box<(Value, Vec<Value>)>),
    ArrayBinding(Box<LoopItems>),
    PropertyKey(PropertyKey),
}

pub(in crate::runtime) struct ExpressionState {
    program: Program,
    next: usize,
    stack: Vec<Saved>,
    env: Env<Value>,
}

pub(in crate::runtime) enum ExpressionProgress {
    Yield { value: Value, delegate: bool },
    Await(Value),
    Complete(Value),
}

impl ExpressionState {
    pub(in crate::runtime) fn binding(
        pattern: &BindingPattern,
        value: Value,
        kind: VarKind,
        env: Env<Value>,
        await_allowed: bool,
    ) -> Result<Self> {
        let mut program = Program {
            instructions: Vec::new(),
            await_allowed,
        };
        program.bind(pattern, kind)?;
        program.add(Instruction::Literal(Value::Undefined));
        Ok(Self {
            program,
            next: 0,
            stack: vec![Saved::Value(value)],
            env,
        })
    }

    pub(in crate::runtime) fn new(
        expression: &Expr,
        env: Env<Value>,
        await_allowed: bool,
        inferred_name: Option<Rc<str>>,
    ) -> Result<Self> {
        let mut program = Program {
            instructions: Vec::new(),
            await_allowed,
        };
        match (expression, inferred_name.map(InferredClassName::Identifier)) {
            (Expr::Class(definition), name @ Some(_)) => {
                program.class(definition, &[], &[], name)?
            }
            (Expr::ExtendedClass(class), name @ Some(_)) => program.extended_class(class, name)?,
            _ => program.expression(expression)?,
        }
        Ok(Self {
            program,
            next: 0,
            stack: Vec::new(),
            env,
        })
    }

    pub(in crate::runtime) fn run(
        &mut self,
        context: &mut Context,
        resumed: Value,
    ) -> Result<ExpressionProgress> {
        match self.run_inner(context, resumed) {
            Ok(progress) => Ok(progress),
            Err(error) => Err(self.abrupt(context, error)),
        }
    }

    pub(in crate::runtime) fn abrupt(
        &mut self,
        context: &mut Context,
        mut error: Control<Value>,
    ) -> Control<Value> {
        while let Some(frame) = self.stack.pop() {
            if let Saved::ArrayBinding(mut items) = frame {
                error = context
                    .finish_iteration::<()>(&mut items, Err(error))
                    .expect_err("closing an abrupt binding stays abrupt");
            }
        }
        error
    }

    fn run_inner(&mut self, context: &mut Context, resumed: Value) -> Result<ExpressionProgress> {
        // A new expression starts at its first instruction. Resumed expressions
        // continue after Yield and use next(value) as that yield's value.
        if self.next != 0 {
            self.stack.push(Saved::Value(resumed));
        }
        while let Some(instruction) = self.program.instructions.get(self.next) {
            self.next += 1;
            let stack = &mut self.stack;
            let value = match instruction {
                Instruction::Tick => {
                    context.tick()?;
                    continue;
                }
                Instruction::Evaluate(expression) => Vm::eval(context, expression, &self.env)?,
                Instruction::EvaluateNamed(name, expression) => {
                    context.eval_named_initializer(name, expression, &self.env)?
                }
                Instruction::LoadReference(target) => {
                    stack.push(Saved::Reference(context.reference(target, &self.env)?));
                    continue;
                }
                Instruction::Literal(value) => value.clone(),
                Instruction::Member(name) => {
                    let receiver = pop_value(stack);
                    stack.push(Saved::Reference(
                        context.member_reference(receiver, name, &self.env)?,
                    ));
                    continue;
                }
                Instruction::Index => {
                    let key = pop_value(stack);
                    let receiver = pop_value(stack);
                    stack.push(Saved::Reference(Context::index_reference(receiver, key)));
                    continue;
                }
                Instruction::SuperReceiver => context.read_this(&self.env)?,
                Instruction::SuperReference => {
                    let key = pop_value(stack);
                    let receiver = pop_value(stack);
                    let reference = context.super_reference_with_key(receiver, key, &self.env)?;
                    stack.push(Saved::Reference(Reference::Super(Box::new(reference))));
                    continue;
                }
                Instruction::ReadReference => {
                    context.read_reference(&pop_reference(stack), &self.env)?
                }
                Instruction::DuplicateReferenceValue => {
                    let Some(Saved::Reference(reference)) = stack.last() else {
                        unreachable!("reference must remain on the expression stack");
                    };
                    context.read_reference(reference, &self.env)?
                }
                Instruction::WriteReference => {
                    let value = pop_value(stack);
                    context.write_reference(pop_reference(stack), value.clone(), &self.env)?;
                    value
                }
                Instruction::StoreReference => {
                    let value = pop_value(stack);
                    context.write_reference(pop_reference(stack), value, &self.env)?;
                    continue;
                }
                Instruction::DiscardReference => {
                    let value = pop_value(stack);
                    pop_reference(stack);
                    value
                }
                Instruction::Update(operator, prefix) => {
                    context.update_runtime(pop_reference(stack), operator, *prefix, &self.env)?
                }
                Instruction::Delete => context.delete_reference(pop_reference(stack), &self.env)?,
                Instruction::CallTarget => {
                    let reference = pop_reference(stack);
                    let receiver = reference.call_receiver();
                    let target = context.read_reference(&reference, &self.env)?;
                    stack.push(Saved::Value(target));
                    receiver
                }
                Instruction::RemoveValue => {
                    pop_value(stack);
                    continue;
                }
                Instruction::CopyValue => top_value(stack).clone(),
                Instruction::Swap => {
                    let length = stack.len();
                    stack.swap(length - 2, length - 1);
                    continue;
                }
                Instruction::JumpIf(test, destination) => {
                    if test.matches(top_value(stack)) {
                        self.next = *destination;
                    }
                    continue;
                }
                Instruction::JumpIfShortChain {
                    destination,
                    deleting,
                } => {
                    let [.., Saved::Value(value), Saved::Value(_)] = stack.as_slice() else {
                        unreachable!("chain value and receiver must be on the expression stack");
                    };
                    if Context::nullish(value) {
                        stack.truncate(stack.len() - 2);
                        if *deleting {
                            stack.push(Saved::Value(Value::Bool(true)));
                        } else {
                            stack.extend([
                                Saved::Value(Value::Undefined),
                                Saved::Value(Value::Undefined),
                            ]);
                        }
                        self.next = *destination;
                    }
                    continue;
                }
                Instruction::Jump(destination) => {
                    self.next = *destination;
                    continue;
                }
                Instruction::Observe(position, kind) => {
                    context.observe_branch(*position, *kind, top_value(stack));
                    continue;
                }
                Instruction::Unary(operator) => {
                    context.unary_runtime(operator, pop_value(stack))?
                }
                Instruction::Binary(operator) => {
                    let right = pop_value(stack);
                    let left = pop_value(stack);
                    match *operator {
                        "in" => context.in_values(left, right)?,
                        "instanceof" => context.instanceof_values(left, right)?,
                        operator => context.binary_runtime(operator, &left, &right)?,
                    }
                }
                Instruction::PrivateIn(name) => {
                    let receiver = pop_value(stack);
                    context
                        .has_private(&receiver, &crate::runtime::private_key(context, &self.env, name)?)?
                }
                Instruction::StartList => {
                    stack.push(Saved::List(Vec::new()));
                    continue;
                }
                Instruction::PushItem => {
                    let value = pop_value(stack);
                    top_list(stack).push(Some(value));
                    continue;
                }
                Instruction::PushHole => {
                    top_list(stack).push(None);
                    continue;
                }
                Instruction::SpreadItems => {
                    let value = pop_value(stack);
                    let list = top_list(stack);
                    context.spread_value(value, |value| list.push(Some(value)))?;
                    continue;
                }
                Instruction::Array => context
                    .attach_array_prototype(crate::runtime::Array::from_slots(pop_list(stack).into_iter())),
                Instruction::Call { direct_eval } => {
                    let args = pop_list(stack).into_iter().flatten().collect();
                    let receiver = pop_value(stack);
                    let target = pop_value(stack);
                    if *direct_eval {
                        context.call_eval_identifier(&target, receiver, args, &self.env)?
                    } else {
                        Vm::call(context, &target, receiver, args)?
                    }
                }
                Instruction::Construct => {
                    let args = pop_list(stack).into_iter().flatten().collect();
                    let target = pop_value(stack);
                    context.construct_value(&target, None, args, 0)?
                }
                Instruction::PrepareSuperCall => {
                    let call = context.prepare_super_call(&self.env)?;
                    stack.push(Saved::SuperCall(Box::new(call)));
                    continue;
                }
                Instruction::ConstructSuper => {
                    let args = pop_list(stack).into_iter().flatten().collect();
                    let Some(Saved::SuperCall(call)) = stack.pop() else {
                        unreachable!("prepared super call must be on the expression stack");
                    };
                    context.finish_super_call(*call, args)?
                }
                Instruction::DynamicImport(phase) => {
                    let args = pop_list(stack).into_iter().flatten().collect();
                    context.dynamic_import_values(args, &self.env, *phase)?
                }
                Instruction::StartObject => {
                    stack.push(Saved::Object(Box::new(ObjectLiteral {
                        target: context.ordinary_object(),
                        home: None,
                    })));
                    continue;
                }
                Instruction::BeginClass(definition, decorator_count) => {
                    let decorators = pop_decorators(stack, *decorator_count);
                    let environment = context.class_environment(definition, &self.env);
                    let outer = std::mem::replace(&mut self.env, environment);
                    stack.push(Saved::Class(Box::new(ClassLiteral {
                        definition: definition.clone(),
                        outer,
                        parents: None,
                        keys: Vec::new(),
                        decorators,
                        element_decorations: Vec::new(),
                    })));
                    continue;
                }
                Instruction::BindName(name, kind) => {
                    context.bind_pattern(
                        &BindingPattern::Name(name.clone()),
                        Some(pop_value(stack)),
                        *kind,
                        &self.env,
                    )?;
                    continue;
                }
                Instruction::PrepareObjectVarBinding(name) => {
                    let pattern = BindingPattern::Name(name.clone());
                    if let Some(reference) =
                        context.object_var_initializer(VarKind::Var, &pattern, &self.env)?
                    {
                        stack.push(Saved::Reference(reference));
                    }
                    continue;
                }
                Instruction::BindObjectVar(name) => {
                    let value = pop_value(stack);
                    if let Some(reference) = pop_binding_reference(stack) {
                        context.write_reference(reference, value, &self.env)?;
                    } else {
                        context.bind_pattern(
                            &BindingPattern::Name(name.clone()),
                            Some(value),
                            VarKind::Var,
                            &self.env,
                        )?;
                    }
                    continue;
                }
                Instruction::BeginObjectBinding => {
                    let value = pop_value(stack);
                    if Context::nullish(&value) {
                        return context.type_error("cannot destructure null or undefined");
                    }
                    stack.push(Saved::ObjectBinding(Box::new((value, Vec::new()))));
                    continue;
                }
                Instruction::ReadBindingProperty => {
                    let key = pop_value(stack);
                    let Some(Saved::ObjectBinding(state)) = stack.last_mut() else {
                        unreachable!("object binding source");
                    };
                    let (key, value) = context.read_binding_property(&state.0, key)?;
                    state.1.push(key);
                    value
                }
                Instruction::ConvertBindingKey => {
                    let key = symbol::to_property_key(context, pop_value(stack))?;
                    stack.push(Saved::PropertyKey(key));
                    continue;
                }
                Instruction::ReadAssignedProperty => {
                    let reference = pop_binding_reference(stack);
                    let key = pop_property_key(stack);
                    let Some(Saved::ObjectBinding(state)) = stack.last_mut() else {
                        unreachable!("object binding source");
                    };
                    let value = context.get_key(&state.0, &key)?;
                    state.1.push(key.into_value());
                    stack.extend(reference.map(Saved::Reference));
                    value
                }
                Instruction::BindingObjectRest => {
                    let reference = pop_binding_reference(stack);
                    let Some(Saved::ObjectBinding(state)) = stack.pop() else {
                        unreachable!("object binding source");
                    };
                    stack.extend(reference.map(Saved::Reference));
                    context.object_rest_with_keys(&state.0, &state.1)?
                }
                Instruction::EndObjectBinding => {
                    stack.pop();
                    continue;
                }
                Instruction::BeginArrayBinding => {
                    let source = pop_value(stack);
                    stack.push(Saved::ArrayBinding(Box::new(
                        context.binding_items(&source)?,
                    )));
                    continue;
                }
                Instruction::ReadBindingItem => context
                    .next_loop_item(top_binding_items(stack))?
                    .unwrap_or(Value::Undefined),
                Instruction::BindingArrayRest => {
                    let items = top_binding_items(stack);
                    let mut values = Vec::new();
                    while let Some(value) = context.next_loop_item(items)? {
                        context.tick()?;
                        values.push(value);
                    }
                    context.create_array(values)
                }
                Instruction::EndArrayBinding => {
                    let Some(Saved::ArrayBinding(mut items)) = stack.pop() else {
                        unreachable!("array binding iterator");
                    };
                    context.finish_iteration(&mut items, Ok(()))?;
                    continue;
                }
                Instruction::ClassParents(has_base) => {
                    let base = has_base.then(|| pop_value(stack));
                    let builder = top_class(stack);
                    builder.parents = Some(context.class_parents(base)?);
                    context.prepare_class_members(&builder.definition, &self.env);
                    continue;
                }
                Instruction::ClassElementDecorators {
                    index,
                    is_auto_accessor,
                    count,
                } => {
                    let decorators = pop_decorators(stack, *count);
                    top_class(stack)
                        .element_decorations
                        .push(EvaluatedElementDecorators {
                            index: *index,
                            is_auto_accessor: *is_auto_accessor,
                            decorators,
                        });
                    continue;
                }
                Instruction::ClassKey(is_static) => {
                    let value = pop_value(stack);
                    let key = context.computed_class_key(value, *is_static)?;
                    top_class(stack).keys.push(key);
                    continue;
                }
                Instruction::FinishClass(inferred_name) => {
                    let Some(Saved::Class(builder)) = stack.pop() else {
                        unreachable!("class builder must be on the expression stack");
                    };
                    let environment = std::mem::replace(&mut self.env, builder.outer);
                    let name = inferred_name.as_ref().map(|source| match source {
                        InferredClassName::Identifier(name) => Value::String(name.clone()),
                        InferredClassName::ObjectProperty => {
                            let Some(Saved::PropertyKey(key)) = stack.last() else {
                                unreachable!("object literal property key");
                            };
                            key.function_name("")
                        }
                    });
                    context.finish_class(
                        &builder.definition,
                        name,
                        environment,
                        builder.parents.expect("evaluated class heritage"),
                        Some(builder.keys.into_iter()),
                        builder.decorators,
                        ClassElementDecorations::Evaluated(builder.element_decorations),
                    )?
                }
                Instruction::ObjectKey => {
                    let value = pop_value(stack);
                    let key = symbol::to_property_key(context, value)?;
                    stack.push(Saved::PropertyKey(key));
                    continue;
                }
                Instruction::EvaluatePropertyInitializer(initializer) => {
                    let Some(Saved::PropertyKey(key)) = stack.last() else {
                        unreachable!("object literal property key");
                    };
                    context.eval_initializer_with_name(
                        initializer,
                        || key.function_name(""),
                        &self.env,
                    )?
                }
                Instruction::ObjectData => {
                    let value = pop_value(stack);
                    let key = pop_property_key(stack);
                    top_object(stack).target.define_key(key, value, true);
                    continue;
                }
                Instruction::ObjectMethod(function) => {
                    let key = pop_property_key(stack);
                    let builder = top_object(stack);
                    let method = context.literal_method(
                        &builder.target,
                        &mut builder.home,
                        function,
                        key.function_name(""),
                        &self.env,
                    );
                    builder.target.define_key(key, method, true);
                    continue;
                }
                Instruction::ObjectAccessor(function, getter) => {
                    let key = pop_property_key(stack);
                    let builder = top_object(stack);
                    context.define_literal_accessor(
                        &builder.target,
                        &mut builder.home,
                        function,
                        key,
                        *getter,
                        &self.env,
                    );
                    continue;
                }
                Instruction::ObjectPrototype => {
                    let value = pop_value(stack);
                    pop_property_key(stack);
                    context.set_literal_prototype(&top_object(stack).target, value)?;
                    continue;
                }
                Instruction::ObjectSpread => {
                    let value = pop_value(stack);
                    context.copy_data_properties(&top_object(stack).target, &value, &[])?;
                    continue;
                }
                Instruction::FinishObject => match stack.pop() {
                    Some(Saved::Object(builder)) => Value::Object(builder.target),
                    _ => unreachable!("object literal must be on the expression stack"),
                },
                Instruction::StartTemplate(text) => {
                    let mut accumulator = TemplateText::default();
                    accumulator.push(text);
                    stack.push(Saved::Text(accumulator));
                    continue;
                }
                Instruction::TemplateValue(text) => {
                    let value = context.coerce_string_value(pop_value(stack))?;
                    let Some(Saved::Text(result)) = stack.last_mut() else {
                        unreachable!("template accumulator must be on the expression stack");
                    };
                    result.push(&value);
                    result.push(text);
                    continue;
                }
                Instruction::FinishTemplate => match stack.pop() {
                    Some(Saved::Text(text)) => text.into_value(),
                    _ => unreachable!("template accumulator must be on the expression stack"),
                },
                Instruction::TemplateObject(segments) => context.template_object(segments)?,
                Instruction::Await => return Ok(ExpressionProgress::Await(pop_value(stack))),
                Instruction::Yield { delegate } => {
                    return Ok(ExpressionProgress::Yield {
                        value: pop_value(stack),
                        delegate: *delegate,
                    });
                }
            };
            stack.push(Saved::Value(value));
        }
        let value = pop_value(&mut self.stack);
        debug_assert!(
            self.stack.is_empty(),
            "expression must leave exactly one value"
        );
        Ok(ExpressionProgress::Complete(value))
    }
}

fn top_binding_items(stack: &mut [Saved]) -> &mut LoopItems {
    match stack {
        [.., Saved::ArrayBinding(items)]
        | [.., Saved::ArrayBinding(items), Saved::Reference(_)] => items,
        _ => unreachable!("array binding iterator"),
    }
}

fn pop_binding_reference(stack: &mut Vec<Saved>) -> Option<Reference> {
    matches!(stack.last(), Some(Saved::Reference(_))).then(|| pop_reference(stack))
}

fn pop_decorators(stack: &mut Vec<Saved>, count: usize) -> Vec<ClassDecorator> {
    let mut decorators = Vec::with_capacity(count);
    for _ in 0..count {
        let receiver = pop_value(stack);
        let function = pop_value(stack);
        decorators.push(ClassDecorator { function, receiver });
    }
    decorators.reverse();
    decorators
}

fn top_class(stack: &mut [Saved]) -> &mut ClassLiteral {
    match stack.last_mut() {
        Some(Saved::Class(builder)) => builder,
        _ => unreachable!("class builder must be on the expression stack"),
    }
}

fn top_value(stack: &[Saved]) -> &Value {
    match stack.last() {
        Some(Saved::Value(value)) => value,
        _ => unreachable!("value must be on the expression stack"),
    }
}

fn pop_value(stack: &mut Vec<Saved>) -> Value {
    match stack.pop() {
        Some(Saved::Value(value)) => value,
        _ => unreachable!("value must be on the expression stack"),
    }
}

fn pop_reference(stack: &mut Vec<Saved>) -> Reference {
    match stack.pop() {
        Some(Saved::Reference(reference)) => reference,
        _ => unreachable!("reference must be on the expression stack"),
    }
}

fn top_list(stack: &mut [Saved]) -> &mut Vec<Option<Value>> {
    match stack.last_mut() {
        Some(Saved::List(values)) => values,
        _ => unreachable!("list must be on the expression stack"),
    }
}

fn pop_list(stack: &mut Vec<Saved>) -> Vec<Option<Value>> {
    match stack.pop() {
        Some(Saved::List(values)) => values,
        _ => unreachable!("list must be on the expression stack"),
    }
}

fn top_object(stack: &mut [Saved]) -> &mut ObjectLiteral {
    match stack.last_mut() {
        Some(Saved::Object(builder)) => builder,
        _ => unreachable!("object literal must be on the expression stack"),
    }
}

fn pop_property_key(stack: &mut Vec<Saved>) -> PropertyKey {
    match stack.pop() {
        Some(Saved::PropertyKey(key)) => key,
        _ => unreachable!("property key must be on the expression stack"),
    }
}
