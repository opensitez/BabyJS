use std::{
    cell::{OnceCell, RefCell},
    rc::{Rc, Weak},
};

use crate::runtime::object::{
    Assignment, PrivateKey, PrivateMember, PrivateMembers, PropertyDescriptor, Prototype,
};
use crate::runtime::{
    Context, Function, FunctionKind, NativeFunction, Object, Result, Symbol, Value,
    builtins::symbol::{self, PropertyKey},
    collector::Edge,
    unsupported,
};
use crate::syntax::{ParsedSource, parsed_class_source};
use crate::vm::{binding_environment, private_name, track_capture};
use crate::{
    ClassDef, ClassElement, ClassElementExtension, ClassElementName, ClassMethodKind, Control, Env,
    Expr, ExtendedClass, FuncDef, Vm, lookup, scope,
};

pub(in crate::runtime) const FIELD_INITIALIZER_NAME: &str = "*class-field-initializer-name*";

pub(in crate::runtime) struct ClassParents {
    instance_parent: Option<Prototype>,
    static_parent: Option<Prototype>,
}

enum ConstructorCompletion {
    Value(Value),
    DerivedThis(Env<Value>),
    InvalidDerivedReturn,
}

pub(in crate::runtime) struct ClassDecorator {
    pub(in crate::runtime) function: Value,
    pub(in crate::runtime) receiver: Value,
}

pub(in crate::runtime) enum ClassElementDecorations<'a> {
    Source(&'a [ClassElementExtension]),
    Evaluated(Vec<EvaluatedElementDecorators>),
}

pub(in crate::runtime) struct EvaluatedElementDecorators {
    pub(in crate::runtime) index: usize,
    pub(in crate::runtime) is_auto_accessor: bool,
    pub(in crate::runtime) decorators: Vec<ClassDecorator>,
}

pub(in crate::runtime) struct Class {
    pub(in crate::runtime) source: Option<ParsedSource>,
    derived: bool,
    explicit_constructor: bool,
    fields: Vec<Field>,
    method_initializers: Vec<Value>,
    private_methods: PrivateMembers,
}

impl Class {
    pub(in crate::runtime) fn visit_heap_edges(&self, mut visitor: impl FnMut(Edge<'_>)) {
        for field in &self.fields {
            if let ElementKey::Public(PropertyKey::Symbol(key)) = &field.name {
                visitor(Edge::Symbol(key));
            }
            if let Some(initializer) = &field.initializer {
                visitor(Edge::Function(initializer));
            }
            if let Some(effects) = &field.effects {
                for value in effects.transforms.iter().chain(&effects.extra_initializers) {
                    if let Some(edge) = Edge::from_value(value) {
                        visitor(edge);
                    }
                }
            }
        }
        for initializer in &self.method_initializers {
            if let Some(edge) = Edge::from_value(initializer) {
                visitor(edge);
            }
        }
        for member in self.private_methods.values() {
            member.visit_heap_edges(true, &mut visitor);
        }
    }
}

struct Field {
    name: ElementKey,
    initializer: Option<Rc<Function>>,
    inferred_name: Option<Value>,
    effects: Option<Box<FieldEffects>>,
}

#[derive(Default)]
struct FieldEffects {
    transforms: Vec<Value>,
    extra_initializers: Vec<Value>,
}

impl FieldEffects {
    fn into_field_effects(self) -> Option<Box<Self>> {
        (!self.transforms.is_empty() || !self.extra_initializers.is_empty()).then(|| Box::new(self))
    }
}

#[derive(Clone)]
enum ElementKey {
    Public(PropertyKey),
    Private(PrivateKey),
}

struct ElementDecorators {
    name: Value,
    decorators: Vec<ClassDecorator>,
}

enum ElementValue {
    Method(ClassMethodKind, Value),
    Accessor { get: Value, set: Value },
    Field,
}

impl ElementValue {
    fn kind(&self) -> &'static str {
        match self {
            Self::Method(ClassMethodKind::Method, _) => "method",
            Self::Method(ClassMethodKind::Getter, _) => "getter",
            Self::Method(ClassMethodKind::Setter, _) => "setter",
            Self::Accessor { .. } => "accessor",
            Self::Field => "field",
        }
    }
}

struct PendingMethod {
    key: ElementKey,
    value: ElementValue,
    decoration: Option<ElementDecorators>,
    accessor_field: Option<usize>,
}

struct PendingField {
    index: usize,
    decoration: ElementDecorators,
}

#[derive(Default)]
struct PendingDecorations {
    methods: Vec<PendingMethod>,
    fields: Vec<PendingField>,
}

pub(in crate::runtime) struct PreparedSuperCall {
    environment: Env<Value>,
    function: Rc<Function>,
    parent: Option<Value>,
    new_target: Value,
}

pub(in crate::runtime) struct SuperReference {
    pub(in crate::runtime) receiver: Value,
    base: Value,
    index: Value,
    key: OnceCell<PropertyKey>,
    strict: bool,
}

enum StaticInitializer {
    Field(Field),
    Block(Rc<Function>),
}

impl Function {
    pub(in crate::runtime) fn is_constructor(&self) -> bool {
        match &self.kind {
            FunctionKind::Class(_) => true,
            FunctionKind::Method => false,
            FunctionKind::Bound(bound) => bound.constructable,
            FunctionKind::Ordinary { .. } => {
                let def = &self.definition;
                !def.arrow && !def.is_async && !def.is_generator
            }
        }
    }
}

fn function_properties(
    definition: &FuncDef,
    name: Value,
    prototype: Option<Prototype>,
) -> Rc<Object> {
    let properties = Object::with_prototype(prototype);
    properties.define_read_only(
        "length".into(),
        Value::Number(crate::runtime::execution::arguments::expected_argument_count(definition) as f64),
    );
    properties.define_read_only("name".into(), name);
    properties
}

pub(in crate::runtime) fn method(
    context: &Context,
    definition: &Rc<FuncDef>,
    environment: &Env<Value>,
    name: Value,
) -> Rc<Function> {
    let properties =
        function_properties(definition, name, Some(context.function_parent(definition)));
    context.initialize_generator_prototype(&properties, definition);
    Rc::new(Function {
        realm: context.host_function_realm(),
        definition: definition.clone(),
        environment: environment.clone(),
        properties,
        kind: FunctionKind::Method,
        strict: environment.borrow().strict || crate::runtime::has_strict_directive(&definition.body),
        needs_arguments: Default::default(),
    })
}

pub(in crate::runtime) fn is_object(value: &Value) -> bool {
    matches!(
        value,
        Value::Object(_)
            | Value::Array(_)
            | Value::Function(_)
            | Value::Promise(_)
            | Value::Native(_)
    )
}

impl Value {
    /// Whether the value has an ECMAScript call operation.
    pub fn is_callable(&self) -> bool {
        matches!(self, Self::Function(_) | Self::Native(_))
            || crate::runtime::builtins::proxy::ProxyState::of(self).is_some_and(crate::runtime::builtins::proxy::ProxyState::callable)
    }
}

pub(in crate::runtime) fn private_key(
    context: &Context,
    environment: &Env<Value>,
    name: &str,
) -> Result<PrivateKey> {
    match private_name(environment, name) {
        Some(key) => Ok(PrivateKey(key)),
        None => context.reference_error(format!("undeclared private name {name}")),
    }
}

impl Context {
    pub(in crate::runtime) fn define_class(
        &mut self,
        definition: &ClassDef,
        inferred_name: Option<Value>,
        env: &Env<Value>,
    ) -> Result<Value> {
        self.define_class_with_decorators(definition, inferred_name, env, Vec::new(), &[])
    }

    pub(in crate::runtime) fn define_extended_class(
        &mut self,
        class: &ExtendedClass,
        inferred_name: Option<Value>,
        env: &Env<Value>,
    ) -> Result<Value> {
        let decorators = self.evaluate_decorator_expressions(&class.decorators, env)?;
        self.define_class_with_decorators(
            &class.definition,
            inferred_name,
            env,
            decorators,
            &class.element_extensions,
        )
    }

    fn evaluate_decorator_expressions(
        &mut self,
        expressions: &[Expr],
        env: &Env<Value>,
    ) -> Result<Vec<ClassDecorator>> {
        expressions
            .iter()
            .map(|expression| {
                let (function, receiver) = crate::vm::eval_chain_base(self, expression, env)?;
                Ok(ClassDecorator {
                    function,
                    receiver: receiver.unwrap_or(Value::Undefined),
                })
            })
            .collect()
    }

    fn define_class_with_decorators(
        &mut self,
        definition: &ClassDef,
        inferred_name: Option<Value>,
        env: &Env<Value>,
        decorators: Vec<ClassDecorator>,
        element_decorations: &[ClassElementExtension],
    ) -> Result<Value> {
        let environment = self.class_environment(definition, env);
        let base = definition
            .extends
            .as_ref()
            .map(|base| Vm::eval(self, base, &environment))
            .transpose()?;
        let parents = self.class_parents(base)?;
        self.prepare_class_members(definition, &environment);
        self.finish_class(
            definition,
            inferred_name,
            environment,
            parents,
            None,
            decorators,
            ClassElementDecorations::Source(element_decorations),
        )
    }

    pub(in crate::runtime) fn class_environment(&self, definition: &ClassDef, env: &Env<Value>) -> Env<Value> {
        let environment = scope(Some(env), false);
        {
            let mut class_scope = environment.borrow_mut();
            if let Some(name) = &definition.name {
                class_scope.declare_lexical(name.clone());
            }
            class_scope.strict = true;
        }
        environment
    }

    pub(in crate::runtime) fn class_parents(&mut self, base: Option<Value>) -> Result<ClassParents> {
        let function_prototype = || Some(Prototype::Function(self.function_prototype().clone()));
        let (instance_parent, static_parent) = match base {
            None => (
                Some(Prototype::Object(self.object_prototype().clone())),
                function_prototype(),
            ),
            Some(base) => match base {
                Value::Null => (
                    None,
                    Some(Prototype::Function(self.function_prototype().clone())),
                ),
                base if is_superclass_constructor(&base) => {
                    let prototype = self.get(&base, "prototype")?;
                    (self.to_prototype(prototype)?, self.to_prototype(base)?)
                }
                _ => return self.type_error("superclass is not a constructor"),
            },
        };
        Ok(ClassParents {
            instance_parent,
            static_parent,
        })
    }

    pub(in crate::runtime) fn prepare_class_members(&self, definition: &ClassDef, environment: &Env<Value>) {
        {
            let mut scope = environment.borrow_mut();
            for element in &definition.elements {
                if let ClassElement::Method {
                    name: ClassElementName::Private(name),
                    ..
                }
                | ClassElement::Field {
                    name: ClassElementName::Private(name),
                    ..
                } = element
                {
                    scope.declare_private_name(name.clone());
                }
            }
        }
        track_capture(environment);
    }

    pub(in crate::runtime) fn finish_class(
        &mut self,
        definition: &ClassDef,
        inferred_name: Option<Value>,
        environment: Env<Value>,
        parents: ClassParents,
        mut computed: Option<std::vec::IntoIter<PropertyKey>>,
        decorators: Vec<ClassDecorator>,
        element_decorations: ClassElementDecorations<'_>,
    ) -> Result<Value> {
        let ClassParents {
            instance_parent,
            static_parent,
        } = parents;
        let constructor = definition.ctor.clone().unwrap_or_else(|| {
            Rc::new(FuncDef {
                params: Vec::new(),
                rest: None,
                body: Vec::new(),
                arrow: false,
                is_async: false,
                is_generator: false,
            })
        });
        let name = definition
            .name
            .as_ref()
            .map(|name| Value::String(name.clone()))
            .or(inferred_name)
            .unwrap_or_else(|| Value::String("".into()));
        let properties = function_properties(&constructor, name.clone(), static_parent);
        let prototype = Object::with_prototype(instance_parent);
        let instance_home = scope(Some(&environment), false);
        let static_home = scope(Some(&environment), false);
        for (home, object) in [(&instance_home, &prototype), (&static_home, &properties)] {
            track_capture(home);
            home.borrow_mut()
                .vars
                .insert("*super-home*".into(), Value::Object(object.clone()));
        }
        properties.define_function_prototype(Value::Object(prototype.clone()), false);
        let mut class = Class {
            source: parsed_class_source(definition),
            derived: definition.extends.is_some(),
            explicit_constructor: definition.ctor.is_some(),
            fields: Vec::new(),
            method_initializers: Vec::new(),
            private_methods: PrivateMembers::new(),
        };
        let mut static_initializers = Vec::new();
        let mut static_private_methods = PrivateMembers::new();

        let (source, evaluated) = match element_decorations {
            ClassElementDecorations::Source(source) => (source, Vec::new()),
            ClassElementDecorations::Evaluated(evaluated) => (&[][..], evaluated),
        };
        let has_element_extensions = !source.is_empty() || !evaluated.is_empty();
        let mut source = source.iter().peekable();
        let mut evaluated = evaluated.into_iter().peekable();
        let mut static_decorations = PendingDecorations::default();
        let mut instance_decorations = PendingDecorations::default();

        // A computed prototype member named "constructor" can replace this property.
        prototype.define_constructor(Weak::new());
        let mut prototype_constructor = true;
        for (index, element) in definition.elements.iter().enumerate() {
            let (is_auto_accessor, decorators) = if source
                .peek()
                .is_some_and(|extension| extension.index == index)
            {
                let extension = source.next().expect("class element extension");
                (
                    extension.is_auto_accessor,
                    self.evaluate_decorator_expressions(&extension.decorators, &environment)?,
                )
            } else if evaluated
                .peek()
                .is_some_and(|extension| extension.index == index)
            {
                let extension = evaluated.next().expect("evaluated class element extension");
                (extension.is_auto_accessor, extension.decorators)
            } else {
                (false, Vec::new())
            };
            match element {
                ClassElement::Method {
                    name,
                    function,
                    kind,
                    is_static,
                } => {
                    let home = if *is_static {
                        &static_home
                    } else {
                        &instance_home
                    };
                    let key = self.class_key(name, *is_static, &environment, computed.as_mut())?;
                    if !is_static && key.is_constructor() {
                        prototype_constructor = false;
                    }
                    let prefix = match kind {
                        ClassMethodKind::Method => "",
                        ClassMethodKind::Getter => "get ",
                        ClassMethodKind::Setter => "set ",
                    };
                    let function_name = key.function_name(name, prefix);
                    let function = Value::Function(method(self, function, home, function_name));
                    let member = PendingMethod {
                        decoration: (!decorators.is_empty()).then(|| ElementDecorators {
                            name: key.decorator_name(name),
                            decorators,
                        }),
                        key,
                        value: ElementValue::Method(*kind, function),
                        accessor_field: None,
                    };
                    if has_element_extensions {
                        let pending = if *is_static {
                            &mut static_decorations
                        } else {
                            &mut instance_decorations
                        };
                        pending.methods.push(member);
                    } else if *is_static {
                        define_member(&properties, &mut static_private_methods, member);
                    } else {
                        define_member(&prototype, &mut class.private_methods, member);
                    }
                }
                ClassElement::Field {
                    name,
                    initializer,
                    is_static,
                } => {
                    let key = self.class_key(name, *is_static, &environment, computed.as_mut())?;
                    let inferred_name = initializer
                        .as_ref()
                        .filter(|definition| match definition.body.as_slice() {
                            [crate::Stmt::Ret(Some(Expr::Func(_)))] => true,
                            [crate::Stmt::Ret(Some(Expr::Class(definition)))] => {
                                definition.name.is_none()
                            }
                            [crate::Stmt::Ret(Some(Expr::ExtendedClass(class)))] => {
                                class.definition.name.is_none()
                            }
                            _ => false,
                        })
                        .map(|_| key.function_name(name, ""));
                    let home = if *is_static {
                        &static_home
                    } else {
                        &instance_home
                    };
                    let initializer = initializer
                        .as_ref()
                        .map(|f| method(self, f, home, Value::String("".into())));
                    let field_index = if *is_static {
                        static_initializers.len()
                    } else {
                        class.fields.len()
                    };
                    let pending = if *is_static {
                        &mut static_decorations
                    } else {
                        &mut instance_decorations
                    };
                    let decoration = (!decorators.is_empty()).then(|| ElementDecorators {
                        name: key.decorator_name(name),
                        decorators,
                    });
                    let key = if is_auto_accessor {
                        if !is_static && key.is_constructor() {
                            prototype_constructor = false;
                        }
                        let storage = PrivateKey(Rc::new(()));
                        let value = self.auto_accessor(&key, name, &storage);
                        pending.methods.push(PendingMethod {
                            key,
                            value,
                            decoration,
                            accessor_field: Some(field_index),
                        });
                        ElementKey::Private(storage)
                    } else {
                        if let Some(decoration) = decoration {
                            pending.fields.push(PendingField {
                                index: field_index,
                                decoration,
                            });
                        }
                        key
                    };
                    let field = Field {
                        name: key,
                        initializer,
                        inferred_name,
                        effects: None,
                    };
                    if *is_static {
                        static_initializers.push(StaticInitializer::Field(field));
                    } else {
                        class.fields.push(field);
                    }
                }
                ClassElement::StaticBlock(block) => {
                    static_initializers.push(StaticInitializer::Block(method(
                        self,
                        block,
                        &static_home,
                        Value::String("".into()),
                    )));
                }
            }
        }

        let mut static_method_initializers = Vec::new();
        for (is_static, pending) in [
            (true, &mut static_decorations),
            (false, &mut instance_decorations),
        ] {
            let (home, private_methods, initializers) = if is_static {
                (
                    &properties,
                    &mut static_private_methods,
                    &mut static_method_initializers,
                )
            } else {
                (
                    &prototype,
                    &mut class.private_methods,
                    &mut class.method_initializers,
                )
            };
            for mut member in pending.methods.drain(..) {
                if let Some(decoration) = member.decoration.take() {
                    let effects = self.apply_element_decorators(
                        &member.key,
                        &mut member.value,
                        decoration,
                        is_static,
                    )?;
                    if let Some(index) = member.accessor_field {
                        class_field_at(
                            is_static,
                            index,
                            &mut static_initializers,
                            &mut class.fields,
                        )
                        .effects = effects.into_field_effects();
                    } else {
                        initializers.extend(effects.extra_initializers);
                    }
                }
                define_member(home, private_methods, member);
            }
        }
        for (is_static, pending) in [(true, static_decorations), (false, instance_decorations)] {
            for PendingField { index, decoration } in pending.fields {
                let field = class_field_at(
                    is_static,
                    index,
                    &mut static_initializers,
                    &mut class.fields,
                );
                field.effects = self
                    .apply_element_decorators(
                        &field.name,
                        &mut ElementValue::Field,
                        decoration,
                        is_static,
                    )?
                    .into_field_effects();
            }
        }

        let function = Rc::new(Function {
            realm: self.host_function_realm(),
            definition: constructor,
            environment: instance_home,
            properties,
            kind: FunctionKind::Class(Box::new(class)),
            strict: true,
            needs_arguments: Default::default(),
        });
        let value = Value::Function(function);
        if prototype_constructor {
            prototype.define("constructor".into(), value.clone(), false);
            self.heap
                .record_internal_mutation(&Value::Object(prototype));
        }
        self.install_private_methods(&static_private_methods, &value)?;
        let (value, class_initializers) = self.apply_class_decorators(value, &name, decorators)?;
        if let Some(name) = &definition.name {
            environment
                .borrow_mut()
                .initialize_constant(name.clone(), value.clone());
        }
        self.run_class_initializers(&static_method_initializers, &value)?;
        for initializer in static_initializers {
            match initializer {
                StaticInitializer::Field(field) => self.initialize_field(&field, &value)?,
                StaticInitializer::Block(block) => {
                    self.call_function(&block, value.clone(), Vec::new())?;
                }
            }
        }
        self.run_class_initializers(&class_initializers, &value)?;
        Ok(value)
    }

    fn auto_accessor(
        &self,
        key: &ElementKey,
        name: &ClassElementName,
        storage: &PrivateKey,
    ) -> ElementValue {
        let getter_key = storage.clone();
        let get = self.host_function("", 0, move |ctx, receiver, _| {
            ctx.read_private(&receiver, &getter_key)
        });
        let setter_key = storage.clone();
        let set = self.host_function("", 1, move |ctx, receiver, args| {
            let value = args.into_iter().next().unwrap_or(Value::Undefined);
            ctx.write_private(receiver, &setter_key, value)?;
            Ok(Value::Undefined)
        });
        for (function, prefix) in [(&get, "get "), (&set, "set ")] {
            self.native_backing(function)
                .expect("auto-accessor function properties")
                .define_read_only("name".into(), key.function_name(name, prefix));
        }
        ElementValue::Accessor { get, set }
    }

    fn apply_element_decorators(
        &mut self,
        key: &ElementKey,
        value: &mut ElementValue,
        decoration: ElementDecorators,
        is_static: bool,
    ) -> Result<FieldEffects> {
        let mut effects = FieldEffects::default();
        for ClassDecorator { function, receiver } in decoration.decorators.into_iter().rev() {
            let (pending, add_initializer) = self.decorator_initializer();
            let context = self.ordinary_object();
            context.define("kind".into(), Value::String(value.kind().into()), true);
            context.define(
                "access".into(),
                Value::Object(self.decorator_access(key, value)),
                true,
            );
            context.define("static".into(), Value::Bool(is_static), true);
            context.define(
                "private".into(),
                Value::Bool(matches!(key, ElementKey::Private(_))),
                true,
            );
            context.define("name".into(), decoration.name.clone(), true);
            context.define("addInitializer".into(), add_initializer, true);
            let input = match value {
                ElementValue::Field => Value::Undefined,
                ElementValue::Method(_, value) => value.clone(),
                ElementValue::Accessor { get, set } => {
                    let pair = self.ordinary_object();
                    pair.define("get".into(), get.clone(), true);
                    pair.define("set".into(), set.clone(), true);
                    Value::Object(pair)
                }
            };
            let result = Vm::call(
                self,
                &function,
                receiver,
                vec![input, Value::Object(context)],
            );
            effects.extra_initializers.extend(
                pending
                    .borrow_mut()
                    .take()
                    .expect("decorator initializer list"),
            );
            let replacement = result?;
            if matches!(replacement, Value::Undefined) {
                continue;
            }
            match value {
                ElementValue::Field if replacement.is_callable() => {
                    effects.transforms.push(replacement);
                }
                ElementValue::Method(_, method) if replacement.is_callable() => {
                    *method = replacement;
                }
                ElementValue::Accessor { get, set } if is_object(&replacement) => {
                    for (name, target) in [("get", get), ("set", set)] {
                        let method = self.get(&replacement, name)?;
                        if method.is_callable() {
                            *target = method;
                        } else if !matches!(method, Value::Undefined) {
                            return self
                                .type_error(format!("accessor decorator {name} must be callable"));
                        }
                    }
                    let initializer = self.get(&replacement, "init")?;
                    if initializer.is_callable() {
                        effects.transforms.push(initializer);
                    } else if !matches!(initializer, Value::Undefined) {
                        return self.type_error("accessor decorator init must be callable");
                    }
                }
                _ => return self.type_error(format!("invalid {} decorator result", value.kind())),
            }
        }
        effects.transforms.reverse();
        Ok(effects)
    }

    fn decorator_access(&self, key: &ElementKey, value: &ElementValue) -> Rc<Object> {
        let access = self.ordinary_object();
        if !matches!(value, ElementValue::Method(ClassMethodKind::Setter, _)) {
            let key = key.clone();
            let get = self.host_function("", 1, move |ctx, _, args| {
                let object = decorator_access_target(ctx, args.into_iter().next())?;
                match &key {
                    ElementKey::Public(key) => ctx.get_key(&object, key),
                    ElementKey::Private(key) => ctx.read_private(&object, key),
                }
            });
            access.define("get".into(), get, true);
        }
        if !matches!(
            value,
            ElementValue::Method(ClassMethodKind::Getter | ClassMethodKind::Method, _)
        ) {
            let key = key.clone();
            let set = self.host_function("", 2, move |ctx, _, args| {
                let mut args = args.into_iter();
                let object = decorator_access_target(ctx, args.next())?;
                let value = args.next().unwrap_or(Value::Undefined);
                match &key {
                    ElementKey::Public(key) => {
                        if !crate::runtime::builtins::reflection::reflect_set(
                            ctx,
                            &object,
                            object.clone(),
                            key.clone(),
                            value,
                        )? {
                            return ctx.type_error("cannot assign to decorated property");
                        }
                    }
                    ElementKey::Private(key) => ctx.write_private(object, key, value)?,
                }
                Ok(Value::Undefined)
            });
            access.define("set".into(), set, true);
        }
        let key = key.clone();
        let has = self.host_function("has", 1, move |ctx, _, args| {
            let object = decorator_access_target(ctx, args.into_iter().next())?;
            match &key {
                ElementKey::Public(key) => ctx.has_object_property(&object, key).map(Value::Bool),
                ElementKey::Private(key) => ctx.has_private(&object, key),
            }
        });
        access.define("has".into(), has, true);
        access
    }

    fn decorator_initializer(&self) -> (Rc<RefCell<Option<Vec<Value>>>>, Value) {
        let local = Rc::new(RefCell::new(Some(Vec::new())));
        let pending = local.clone();
        let add_initializer = self.host_function("addInitializer", 1, move |ctx, _, args| {
            let mut open = pending.borrow_mut();
            let Some(initializers) = open.as_mut() else {
                return ctx.type_error("class decoration has finished");
            };
            let initializer = args.into_iter().next().unwrap_or(Value::Undefined);
            if !initializer.is_callable() {
                return ctx.type_error("decorator initializer must be callable");
            }
            initializers.push(initializer);
            Ok(Value::Undefined)
        });
        (local, add_initializer)
    }

    fn run_class_initializers(&mut self, initializers: &[Value], receiver: &Value) -> Result<()> {
        for initializer in initializers {
            Vm::call(self, initializer, receiver.clone(), Vec::new())?;
        }
        Ok(())
    }

    fn apply_class_decorators(
        &mut self,
        mut value: Value,
        name: &Value,
        decorators: Vec<ClassDecorator>,
    ) -> Result<(Value, Vec<Value>)> {
        let mut initializers = Vec::new();
        for ClassDecorator { function, receiver } in decorators.into_iter().rev() {
            let (local, add_initializer) = self.decorator_initializer();
            let context = self.ordinary_object();
            context.define("kind".into(), Value::String("class".into()), true);
            context.define("name".into(), name.clone(), true);
            context.define("addInitializer".into(), add_initializer, true);
            let result = Vm::call(
                self,
                &function,
                receiver,
                vec![value.clone(), Value::Object(context)],
            );
            initializers.extend(
                local
                    .borrow_mut()
                    .take()
                    .expect("decorator initializer list"),
            );
            let replacement = result?;
            if replacement.is_callable() {
                value = replacement;
            } else if !matches!(replacement, Value::Undefined) {
                return self
                    .type_error("class decorator must return a callable value or undefined");
            }
        }
        Ok((value, initializers))
    }

    pub(in crate::runtime) fn super_reference(
        &mut self,
        property: &Expr,
        env: &Env<Value>,
    ) -> Result<SuperReference> {
        let receiver = self.read_this(env)?;
        let index = Vm::eval(self, property, env)?;
        self.super_reference_with_key(receiver, index, env)
    }

    pub(in crate::runtime) fn super_reference_with_key(
        &self,
        receiver: Value,
        index: Value,
        env: &Env<Value>,
    ) -> Result<SuperReference> {
        let Some(Value::Object(home)) = lookup(env, "*super-home*") else {
            return unsupported("super property without a home object");
        };
        let base = home.prototype().map_or(Value::Null, Prototype::into_value);
        Ok(SuperReference {
            receiver,
            base,
            index,
            key: OnceCell::new(),
            strict: env.borrow().strict,
        })
    }

    pub(in crate::runtime) fn read_super(&mut self, reference: &SuperReference) -> Result<Value> {
        if matches!(reference.base, Value::Null) {
            return self.type_error("cannot read a property on a null super prototype");
        }
        let name =
            self.computed_reference_key(&reference.base, &reference.index, &reference.key)?;
        self.get_object_property_with_receiver(&reference.base, &reference.receiver, &name)
    }

    pub(in crate::runtime) fn write_super(&mut self, reference: SuperReference, value: Value) -> Result<()> {
        if matches!(reference.base, Value::Null) {
            return self.type_error("cannot set a property on a null super prototype");
        }
        let name =
            self.computed_reference_key(&reference.base, &reference.index, &reference.key)?;
        let assigned = crate::runtime::builtins::reflection::reflect_set(
            self,
            &reference.base,
            reference.receiver,
            name.clone(),
            value,
        )?;
        if !assigned && reference.strict {
            return self.type_error(format!("cannot assign to super.{name}"));
        }
        Ok(())
    }

    fn class_key(
        &mut self,
        name: &ClassElementName,
        is_static: bool,
        env: &Env<Value>,
        computed: Option<&mut std::vec::IntoIter<PropertyKey>>,
    ) -> Result<ElementKey> {
        let key = match name {
            ClassElementName::Private(name) => {
                return Ok(ElementKey::Private(private_key(self, env, name)?));
            }
            ClassElementName::Literal(name) => PropertyKey::String(name.clone()),
            ClassElementName::Computed(expr) => {
                if let Some(keys) = computed {
                    keys.next().expect("prepared computed class key")
                } else {
                    let key = Vm::eval(self, expr, env)?;
                    self.computed_class_key(key, is_static)?
                }
            }
        };
        self.validate_static_class_key(&key, is_static)?;
        Ok(ElementKey::Public(key))
    }

    pub(in crate::runtime) fn computed_class_key(
        &mut self,
        value: Value,
        is_static: bool,
    ) -> Result<PropertyKey> {
        let key = symbol::to_property_key(self, value)?;
        self.validate_static_class_key(&key, is_static)?;
        Ok(key)
    }

    fn validate_static_class_key(&self, key: &PropertyKey, is_static: bool) -> Result<()> {
        if is_static && matches!(key, PropertyKey::String(name) if &**name == "prototype") {
            return self.type_error("class cannot define a static prototype member");
        }
        Ok(())
    }

    fn initialize_field(&mut self, field: &Field, receiver: &Value) -> Result<()> {
        let mut value = match &field.initializer {
            Some(initializer) => {
                let invocation = self.prepare_call(initializer, Some(receiver.clone()), Vec::new());
                {
                    let mut scope = invocation.environment.borrow_mut();
                    scope.forbid_eval_arguments = true;
                    if let Some(name) = &field.inferred_name {
                        scope
                            .vars
                            .insert(FIELD_INITIALIZER_NAME.into(), name.clone());
                    }
                }
                self.invoke_prepared(initializer, invocation)?
            }
            None => Value::Undefined,
        };
        if let Some(effects) = &field.effects {
            for initialize in &effects.transforms {
                value = Vm::call(self, initialize, receiver.clone(), vec![value])?;
            }
        }
        if matches!(&value, Value::Object(_) | Value::Array(_)) {
            self.heap.record_mutation(receiver);
        }
        match &field.name {
            ElementKey::Public(name) => {
                let descriptor = PropertyDescriptor {
                    value: Some(value),
                    writable: Some(true),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..PropertyDescriptor::default()
                };
                let defined =
                    crate::runtime::builtins::reflection::define_property(self, receiver, name.clone(), descriptor)?;
                if !defined {
                    return self.type_error("cannot define class field");
                }
            }
            ElementKey::Private(key) => {
                self.add_private_member(receiver, key.clone(), PrivateMember::Field(value))?;
            }
        }
        if let Some(effects) = &field.effects {
            self.run_class_initializers(&effects.extra_initializers, receiver)?;
        }
        Ok(())
    }

    fn with_private_target<T>(
        &self,
        receiver: &Value,
        operation: impl FnOnce(&Object) -> T,
    ) -> Option<T> {
        match receiver {
            Value::Array(array) => Some(operation(array.named_properties())),
            Value::Object(object) => Some(operation(object)),
            Value::Function(function) => Some(operation(&function.properties)),
            _ => self.property_backing(receiver).as_deref().map(operation),
        }
    }

    fn add_private_member(
        &self,
        receiver: &Value,
        key: PrivateKey,
        member: PrivateMember,
    ) -> Result<()> {
        self.with_private_target(receiver, |object| {
            if object.is_module_namespace() {
                return self.type_error("cannot add private elements to a module namespace");
            }
            if !object.add_private(key, member) {
                return self.type_error("private element already exists");
            }
            Ok(())
        })
        .unwrap_or_else(|| unsupported("private element on this object kind"))
    }

    fn install_private_methods(&self, methods: &PrivateMembers, receiver: &Value) -> Result<()> {
        for (key, method) in methods {
            self.add_private_member(receiver, key.clone(), method.clone())?;
        }
        Ok(())
    }

    fn initialize_fields(&mut self, class: &Class, receiver: &Value) -> Result<()> {
        self.install_private_methods(&class.private_methods, receiver)?;
        self.run_class_initializers(&class.method_initializers, receiver)?;
        for field in &class.fields {
            self.initialize_field(field, receiver)?;
        }
        Ok(())
    }

    pub(in crate::runtime) fn read_private(&mut self, receiver: &Value, key: &PrivateKey) -> Result<Value> {
        match self
            .with_private_target(receiver, |object| object.private_member(key))
            .flatten()
        {
            Some(PrivateMember::Field(value)) => Ok(value),
            Some(PrivateMember::Method(function)) => Ok(function),
            Some(PrivateMember::Accessor { get: Some(get), .. }) => {
                Vm::call(self, &get, receiver.clone(), Vec::new())
            }
            Some(PrivateMember::Accessor { get: None, .. }) => {
                self.type_error("private accessor has no getter")
            }
            None => self.type_error("receiver does not have the private element"),
        }
    }

    pub(in crate::runtime) fn write_private(
        &mut self,
        receiver: Value,
        key: &PrivateKey,
        value: Value,
    ) -> Result<()> {
        if matches!(&value, Value::Object(_) | Value::Array(_)) {
            self.heap.record_mutation(&receiver);
        }
        match self
            .with_private_target(&receiver, |object| object.assign_private(key, value))
            .flatten()
        {
            Some(Assignment::Written) => Ok(()),
            Some(Assignment::Setter(set, value)) => {
                Vm::call(self, &set, receiver, vec![value])?;
                Ok(())
            }
            Some(Assignment::ReadOnly) => self.type_error("private element cannot be assigned"),
            None => self.type_error("receiver does not have the private element"),
        }
    }

    pub(in crate::runtime) fn has_private(&self, receiver: &Value, key: &PrivateKey) -> Result<Value> {
        if !is_object(receiver) {
            return self.type_error("private in requires an object");
        }
        Ok(Value::Bool(
            self.with_private_target(receiver, |object| object.has_private(key))
                .unwrap_or(false),
        ))
    }

    fn construct_function(
        &mut self,
        function: &Rc<Function>,
        new_target: &Value,
        args: Vec<Value>,
        depth: usize,
    ) -> Result<ConstructorCompletion> {
        self.check_call_depth(depth).map_err(Control::Throw)?;
        if let FunctionKind::Bound(bound) = &function.kind {
            let same_target =
                matches!(new_target, Value::Function(candidate) if Rc::ptr_eq(function, candidate));
            let new_target = (!same_target).then_some(new_target);
            return self
                .construct_value(
                    &bound.target,
                    new_target,
                    bound.prepend_arguments(args),
                    depth + 1,
                )
                .map(ConstructorCompletion::Value);
        }
        let FunctionKind::Class(class) = &function.kind else {
            let instance = self.allocate_instance(new_target)?;
            let result = self.call_constructor(function, instance.clone(), new_target, args)?;
            let value = if is_object(&result) { result } else { instance };
            return Ok(ConstructorCompletion::Value(value));
        };
        match class.derived {
            false => {
                let instance = self.allocate_instance(new_target)?;
                self.initialize_fields(class, &instance)?;
                if !class.explicit_constructor {
                    return Ok(ConstructorCompletion::Value(instance));
                }
                let result = self.call_constructor(function, instance.clone(), new_target, args)?;
                let value = if is_object(&result) { result } else { instance };
                Ok(ConstructorCompletion::Value(value))
            }
            true if !class.explicit_constructor => {
                let instance = self.construct_parent(function, new_target, args, depth + 1)?;
                self.initialize_fields(class, &instance)?;
                Ok(ConstructorCompletion::Value(instance))
            }
            true => {
                let invocation = self.prepare_call(function, None, args);
                let environment = invocation.environment.clone();
                set_new_target(&environment, new_target);
                environment
                    .borrow_mut()
                    .vars
                    .insert("*derived-class*".into(), Value::Function(function.clone()));
                let value = self.invoke_prepared(function, invocation)?;
                if is_object(&value) {
                    Ok(ConstructorCompletion::Value(value))
                } else if matches!(value, Value::Undefined) {
                    Ok(ConstructorCompletion::DerivedThis(environment))
                } else {
                    Ok(ConstructorCompletion::InvalidDerivedReturn)
                }
            }
        }
    }

    fn construct_parent(
        &mut self,
        function: &Function,
        new_target: &Value,
        args: Vec<Value>,
        depth: usize,
    ) -> Result<Value> {
        let Some(parent) = function.properties.prototype().map(Prototype::into_value) else {
            return self.type_error("superclass is not a constructor");
        };
        self.construct_value(&parent, Some(new_target), args, depth)
    }

    pub(in crate::runtime) fn construct_value(
        &mut self,
        target: &Value,
        new_target: Option<&Value>,
        args: Vec<Value>,
        depth: usize,
    ) -> Result<Value> {
        if let Value::Native(native) = target
            && let Some(binding) = native.realm_builtin_binding()
        {
            let raw = Value::Native(binding.callable.clone());
            if !is_superclass_constructor(&raw) {
                return self.type_error("value is not a constructor");
            }
            let new_target = new_target.filter(|value| !Self::strict_eq(value, target));
            let bound_target = if NativeFunction::is_regexp_constructor(&raw)
                && binding.realm.as_ptr() != Rc::as_ptr(&self.realm_anchor)
            {
                new_target.and_then(|target| self.bind_regexp_new_target(target))
            } else {
                None
            };
            let referrer = self.active_module_referrer.clone();
            return self.with_host_realm(&binding.realm, |context| {
                context.with_module_referrer(referrer, |context| {
                    context.construct_value(&raw, bound_target.as_ref().or(new_target), args, depth)
                })
            });
        }
        if crate::runtime::builtins::proxy::ProxyState::of(target).is_some_and(crate::runtime::builtins::proxy::ProxyState::constructor) {
            return self.proxy_construct(target, new_target.unwrap_or(target), args, depth);
        }
        if let Value::Native(constructor) = target
            && NativeFunction::is_function_constructor(target)
        {
            return constructor.construct_dynamic(self, args, new_target);
        }
        if let Value::Function(function) = target
            && function.is_constructor()
        {
            let new_target = new_target.unwrap_or(target);
            let completion = if !matches!(function.kind, FunctionKind::Bound(_))
                && let Some(realm) = &function.realm
                && !realm.ptr_eq(&Rc::downgrade(&self.realm_anchor))
            {
                self.with_host_realm(realm, |context| {
                    context.construct_function(function, new_target, args, depth)
                })?
            } else {
                self.construct_function(function, new_target, args, depth)?
            };
            // Post-construction errors use the caller's restored realm.
            return match completion {
                ConstructorCompletion::Value(value) => Ok(value),
                ConstructorCompletion::DerivedThis(environment) => self.read_this(&environment),
                ConstructorCompletion::InvalidDerivedReturn => {
                    self.type_error("derived constructor must return an object or undefined")
                }
            };
        }
        if NativeFunction::is_iterator_constructor(target) {
            let Some(constructor) =
                new_target.filter(|constructor| !Self::strict_eq(target, constructor))
            else {
                return self.type_error("Iterator is an abstract constructor");
            };
            let prototype = self.prototype_from_constructor(Some(constructor), |context| {
                Prototype::Object(context.iterator_prototype().clone())
            })?;
            return Ok(Value::Object(Object::with_prototype(Some(prototype))));
        }
        if NativeFunction::is_object_constructor(target) {
            return match new_target {
                Some(new_target) if !Self::strict_eq(target, new_target) => {
                    self.allocate_instance(new_target)
                }
                _ => crate::runtime::builtins::reflection::construct(self, args),
            };
        }
        if NativeFunction::is_promise_constructor(target) {
            let executor = args.into_iter().next().unwrap_or(Value::Undefined);
            if !executor.is_callable() {
                return self.type_error("Promise executor must be a function");
            }
            let prototype = self.prototype_from_constructor(new_target, |context| {
                Prototype::Object(context.promise_prototype().clone())
            })?;
            return self.construct_promise_with_prototype(executor, Some(prototype));
        }
        if let Some(kind) = NativeFunction::wrapper_kind(target) {
            let instance = self.construct_wrapper(target, args)?;
            if new_target.is_some()
                && let Value::Object(object) = &instance
            {
                let prototype = self.prototype_from_constructor(new_target, |context| {
                    Prototype::Object(context.primitive_prototype(kind).clone())
                })?;
                object.set_prototype(Some(prototype));
            }
            return Ok(instance);
        }
        // Symbol and BigInt admit a class heritage but reject a construction.
        if NativeFunction::is_symbol_or_bigint_constructor(target) {
            return self.type_error("value cannot be constructed");
        }
        if let Some(element) = NativeFunction::typed_constructor(target) {
            return self.construct_typed_array(element, args, new_target);
        }
        if NativeFunction::is_data_view_constructor(target) {
            return self.construct_data_view(args, new_target);
        }
        if let Some(kind) = NativeFunction::array_buffer_constructor(target) {
            return self.construct_array_buffer(args, new_target, kind);
        }
        if NativeFunction::is_plain_date_constructor(target) {
            return self.construct_plain_date(args, new_target);
        }
        if NativeFunction::is_zoned_date_time_constructor(target) {
            return self.construct_zoned_date_time(args, new_target);
        }
        if NativeFunction::is_plain_month_day_constructor(target) {
            return self.construct_plain_month_day(args, new_target);
        }
        if NativeFunction::is_plain_year_month_constructor(target) {
            return self.construct_plain_year_month(args, new_target);
        }
        if NativeFunction::is_plain_date_time_constructor(target) {
            return self.construct_plain_date_time(args, new_target);
        }
        if NativeFunction::is_plain_time_constructor(target) {
            return self.construct_plain_time(args, new_target);
        }
        if NativeFunction::is_instant_constructor(target) {
            return self.construct_instant(args, new_target);
        }
        if NativeFunction::is_duration_constructor(target) {
            return self.construct_duration(args, new_target);
        }
        if NativeFunction::is_date_constructor(target) {
            return self.construct_date(args, new_target);
        }
        if NativeFunction::is_proxy_constructor(target) {
            return self.create_proxy(args);
        }
        if NativeFunction::is_shadow_constructor(target) {
            return self.construct_shadow_realm(new_target);
        }
        if NativeFunction::is_plural_rules_constructor(target) {
            return self.construct_plural_rules(args, new_target);
        }
        if NativeFunction::is_list_format_constructor(target) {
            return self.construct_list_format(args, new_target);
        }
        if NativeFunction::is_number_format_constructor(target) {
            return self.construct_number_format(args, new_target);
        }
        if NativeFunction::is_date_time_format_constructor(target) {
            return self.construct_date_time_format(args, new_target);
        }
        if NativeFunction::is_duration_format_constructor(target) {
            return self.construct_duration_format(args, new_target);
        }
        if NativeFunction::is_collator_constructor(target) {
            return self.construct_collator(args, new_target);
        }
        if NativeFunction::is_regexp_constructor(target) {
            return self
                .construct_regexp(args, crate::runtime::builtins::regexp::RegExpInvocation::Construct(new_target));
        }
        if NativeFunction::is_finalization_registry_constructor(target) {
            let callback = args.into_iter().next().unwrap_or(Value::Undefined);
            return self.construct_finalization_registry(callback, new_target);
        }
        if NativeFunction::is_weak_ref_constructor(target) {
            let referent = args.into_iter().next().unwrap_or(Value::Undefined);
            return self.construct_weak_ref(referent, new_target);
        }
        let mut new_prototype = match new_target {
            Some(constructor) => self.constructor_prototype(constructor)?,
            None => None,
        };
        if new_prototype.is_none()
            && let Some(constructor) = new_target
            && let Value::Native(native) = target
            && let Some(realm) = self.function_realm(constructor)?
        {
            new_prototype = self.with_host_realm(&realm, |context| {
                native
                    .default_prototype_property(context)
                    .map(|prototype| context.to_prototype(prototype))
                    .transpose()
                    .map(Option::flatten)
            })?;
        }
        if let Some(kind) = NativeFunction::stack_constructor(target) {
            return Ok(kind.construct(self, new_prototype));
        }
        if let Some(kind) = NativeFunction::collection_constructor(target) {
            let iterable = args.into_iter().next().unwrap_or(Value::Undefined);
            return kind.construct(self, iterable, new_prototype);
        }
        if let Some(kind) = NativeFunction::weak_collection_constructor(target) {
            let iterable = args.into_iter().next().unwrap_or(Value::Undefined);
            return kind.construct(self, iterable, new_prototype);
        }
        if NativeFunction::is_array_constructor(target) {
            let array = crate::runtime::builtins::array::construct(self, args)?;
            let prototype =
                new_prototype.unwrap_or_else(|| Prototype::Array(self.array_prototype().clone()));
            array.initialize_prototype(prototype);
            return Ok(Value::Array(array));
        }
        if let Some(kind) = NativeFunction::error_kind(target) {
            return self.construct_error(kind, args, new_prototype);
        }
        self.type_error("value is not a constructor")
    }

    fn call_constructor(
        &mut self,
        function: &Rc<Function>,
        receiver: Value,
        new_target: &Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let invocation = self.prepare_call(function, Some(receiver), args);
        set_new_target(&invocation.environment, new_target);
        self.invoke_prepared(function, invocation)
    }

    pub(in crate::runtime) fn new_target(env: &Env<Value>) -> Value {
        binding_environment(env, "this")
            .and_then(|environment| environment.borrow().vars.get("*new-target*").cloned())
            .unwrap_or(Value::Undefined)
    }

    pub(in crate::runtime) fn construct_super(&mut self, args: &[Expr], env: &Env<Value>) -> Result<Value> {
        let call = self.prepare_super_call(env)?;
        let args = self.list(args, env)?;
        self.finish_super_call(call, args)
    }

    pub(in crate::runtime) fn prepare_super_call(&self, env: &Env<Value>) -> Result<PreparedSuperCall> {
        let Some(environment) = binding_environment(env, "this") else {
            return unsupported("super() outside an active derived constructor");
        };
        let (function, new_target) = {
            let scope = environment.borrow();
            match (
                scope.vars.get("*derived-class*"),
                scope.vars.get("*new-target*"),
            ) {
                (Some(Value::Function(function)), Some(new_target)) => {
                    (function.clone(), new_target.clone())
                }
                _ => return unsupported("super() outside a derived constructor environment"),
            }
        };
        let parent = function.properties.prototype().map(Prototype::into_value);
        Ok(PreparedSuperCall {
            environment,
            function,
            parent,
            new_target,
        })
    }

    pub(in crate::runtime) fn finish_super_call(
        &mut self,
        call: PreparedSuperCall,
        args: Vec<Value>,
    ) -> Result<Value> {
        let PreparedSuperCall {
            environment,
            function,
            parent,
            new_target,
        } = call;
        let Some(parent) = parent.filter(is_superclass_constructor) else {
            return self.type_error("superclass is not a constructor");
        };
        let FunctionKind::Class(class) = &function.kind else {
            unreachable!("lexical super call belongs to a derived class")
        };
        let instance = self.construct_value(&parent, Some(&new_target), args, 0)?;
        if lookup(&environment, "this").is_some() {
            return self.reference_error("super() has already initialized this");
        }
        environment
            .borrow_mut()
            .initialize_constant(self.this_key.clone(), instance.clone());
        self.initialize_fields(class, &instance)?;
        Ok(instance)
    }

    pub(in crate::runtime) fn constructor_prototype(
        &mut self,
        constructor: &Value,
    ) -> Result<Option<Prototype>> {
        let prototype = self.get(constructor, "prototype")?;
        if is_object(&prototype) {
            self.to_prototype(prototype)
        } else {
            Ok(None)
        }
    }

    fn allocate_instance(&mut self, new_target: &Value) -> Result<Value> {
        let prototype = self.prototype_from_constructor(Some(new_target), |context| {
            Prototype::Object(context.object_prototype().clone())
        })?;
        Ok(Value::Object(Object::with_prototype(Some(prototype))))
    }
}

pub(in crate::runtime) fn species_constructor(
    context: &mut Context,
    receiver: &Value,
    default: Value,
) -> Result<Value> {
    let constructor = context.get(receiver, "constructor")?;
    if matches!(constructor, Value::Undefined) {
        return Ok(default);
    }
    if !is_object(&constructor) {
        return context.type_error("constructor property must be an object");
    }
    let species = context.get_symbol(&constructor, &Symbol::species())?;
    if matches!(species, Value::Undefined | Value::Null) {
        return Ok(default);
    }
    if !is_superclass_constructor(&species) {
        return context.type_error("species must be a constructor");
    }
    Ok(species)
}

pub(in crate::runtime) fn is_superclass_constructor(value: &Value) -> bool {
    if let Value::Native(native) = value
        && let Some(binding) = native.realm_builtin_binding()
    {
        return is_superclass_constructor(&Value::Native(binding.callable.clone()));
    }
    matches!(value, Value::Function(function) if function.is_constructor())
        || crate::runtime::builtins::proxy::ProxyState::of(value).is_some_and(crate::runtime::builtins::proxy::ProxyState::constructor)
        || NativeFunction::is_object_constructor(value)
        || NativeFunction::is_abstract_module_source(value)
        || NativeFunction::is_array_constructor(value)
        || NativeFunction::array_buffer_constructor(value).is_some()
        || NativeFunction::is_date_constructor(value)
        || NativeFunction::is_plain_date_constructor(value)
        || NativeFunction::is_zoned_date_time_constructor(value)
        || NativeFunction::is_plain_month_day_constructor(value)
        || NativeFunction::is_plain_year_month_constructor(value)
        || NativeFunction::is_plain_date_time_constructor(value)
        || NativeFunction::is_plain_time_constructor(value)
        || NativeFunction::is_instant_constructor(value)
        || NativeFunction::is_duration_constructor(value)
        || NativeFunction::is_proxy_constructor(value)
        || NativeFunction::is_shadow_constructor(value)
        || NativeFunction::is_collator_constructor(value)
        || NativeFunction::is_plural_rules_constructor(value)
        || NativeFunction::is_list_format_constructor(value)
        || NativeFunction::is_number_format_constructor(value)
        || NativeFunction::is_date_time_format_constructor(value)
        || NativeFunction::is_duration_format_constructor(value)
        || NativeFunction::is_regexp_constructor(value)
        || NativeFunction::is_data_view_constructor(value)
        || NativeFunction::typed_constructor(value).is_some()
        || NativeFunction::is_iterator_constructor(value)
        || NativeFunction::stack_constructor(value).is_some()
        || NativeFunction::collection_constructor(value).is_some()
        || NativeFunction::weak_collection_constructor(value).is_some()
        || NativeFunction::is_weak_ref_constructor(value)
        || NativeFunction::is_finalization_registry_constructor(value)
        || NativeFunction::is_promise_constructor(value)
        || NativeFunction::error_kind(value).is_some()
        || NativeFunction::is_function_constructor(value)
        || NativeFunction::wrapper_kind(value).is_some()
        || NativeFunction::is_symbol_or_bigint_constructor(value)
}

fn set_new_target(env: &Env<Value>, constructor: &Value) {
    env.borrow_mut()
        .vars
        .insert("*new-target*".into(), constructor.clone());
}

impl ElementKey {
    fn is_constructor(&self) -> bool {
        matches!(self, Self::Public(PropertyKey::String(name)) if &**name == "constructor")
    }

    fn function_name(&self, name: &ClassElementName, prefix: &str) -> Value {
        match (self, name) {
            (Self::Public(key), _) => key.function_name(prefix),
            (Self::Private(_), ClassElementName::Private(name)) => {
                Value::String(if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}{name}").into()
                })
            }
            _ => unreachable!("class member has a private key without a private name"),
        }
    }

    fn decorator_name(&self, name: &ClassElementName) -> Value {
        match self {
            Self::Public(key) => key.clone().into_value(),
            Self::Private(_) => self.function_name(name, ""),
        }
    }
}

fn class_field_at<'a>(
    is_static: bool,
    index: usize,
    static_initializers: &'a mut [StaticInitializer],
    fields: &'a mut [Field],
) -> &'a mut Field {
    if is_static {
        let StaticInitializer::Field(field) = &mut static_initializers[index] else {
            unreachable!("class field index points to a static block")
        };
        field
    } else {
        &mut fields[index]
    }
}

fn define_member(home: &Object, private_methods: &mut PrivateMembers, member: PendingMethod) {
    match (member.key, member.value) {
        (ElementKey::Public(key), ElementValue::Method(ClassMethodKind::Method, function)) => {
            home.define_key(key, function, false);
        }
        (ElementKey::Public(key), ElementValue::Method(kind, function)) => {
            home.define_accessor_key(key, function, kind == ClassMethodKind::Getter, false);
        }
        (ElementKey::Public(key), ElementValue::Accessor { get, set }) => {
            home.define_accessor_key(key.clone(), get, true, false);
            home.define_accessor_key(key, set, false, false);
        }
        (ElementKey::Private(key), ElementValue::Method(kind, function)) => {
            define_private_method(private_methods, key, function, kind);
        }
        (ElementKey::Private(key), ElementValue::Accessor { get, set }) => {
            private_methods.insert(
                key,
                PrivateMember::Accessor {
                    get: Some(get),
                    set: Some(set),
                },
            );
        }
        (_, ElementValue::Field) => unreachable!("fields are initialized on their receiver"),
    }
}

fn define_private_method(
    methods: &mut PrivateMembers,
    key: PrivateKey,
    function: Value,
    kind: ClassMethodKind,
) {
    if kind == ClassMethodKind::Method {
        methods.insert(key, PrivateMember::Method(function));
        return;
    }
    if let PrivateMember::Accessor { get, set } =
        methods.entry(key).or_insert(PrivateMember::Accessor {
            get: None,
            set: None,
        })
    {
        if kind == ClassMethodKind::Getter {
            *get = Some(function);
        } else {
            *set = Some(function);
        }
    }
}

fn decorator_access_target(context: &Context, object: Option<Value>) -> Result<Value> {
    match object {
        Some(object) if is_object(&object) => Ok(object),
        _ => context.type_error("decorator access requires an object"),
    }
}
