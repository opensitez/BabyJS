use std::{cell::OnceCell, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, Value, builtins::collection::define_tag,
    execution::generator::GeneratorMethod, host::host_realm::RealmBuiltin, object::Prototype,
};
use crate::FuncDef;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum FunctionFlavor {
    Async,
    Generator,
    AsyncGenerator,
}

impl FunctionFlavor {
    pub(in crate::runtime) fn of(definition: &FuncDef) -> Option<Self> {
        match (definition.is_async, definition.is_generator) {
            (true, false) => Some(Self::Async),
            (false, true) => Some(Self::Generator),
            (true, true) => Some(Self::AsyncGenerator),
            (false, false) => None,
        }
    }

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Async => "AsyncFunction",
            Self::Generator => "GeneratorFunction",
            Self::AsyncGenerator => "AsyncGeneratorFunction",
        }
    }
}

pub(in crate::runtime) struct SpecialFunctionRealm {
    function_prototype: Rc<Object>,
    generator_prototype: Option<Rc<Object>>,
    constructor_backing: Rc<Object>,
}

impl Drop for SpecialFunctionRealm {
    fn drop(&mut self) {
        // Break the constructor and prototype cycle through the native backing.
        self.constructor_backing.clear_properties();
    }
}

impl Context {
    fn special_function_realm(&self, flavor: FunctionFlavor) -> &SpecialFunctionRealm {
        self.special_functions[flavor as usize].get_or_init(|| {
            let function_prototype = Object::with_prototype(Some(Prototype::Function(
                self.function_prototype().clone(),
            )));
            let callable = NativeFunction::special_function_constructor(flavor);
            let parent = self
                .host_function_constructor
                .get()
                .cloned()
                .unwrap_or_else(|| callable.default_parent(self));
            let backing = Object::with_prototype(Some(parent));
            let (name, length) = callable.name_length();
            backing.define_read_only("length".into(), Value::Number(length.into()));
            backing.define_read_only("name".into(), Value::String(name.into()));
            backing.define_function_prototype(Value::Object(function_prototype.clone()), false);
            function_prototype.define_read_only(
                "constructor".into(),
                NativeFunction::realm_builtin(Rc::new(RealmBuiltin {
                    callable,
                    backing: OnceCell::from(backing.clone()),
                    realm: Rc::downgrade(&self.realm_anchor),
                })),
            );
            define_tag(&function_prototype, flavor.name());
            let generator_prototype = (flavor != FunctionFlavor::Async).then(|| {
                let asynchronous = flavor == FunctionFlavor::AsyncGenerator;
                let parent = if asynchronous {
                    self.async_iterator_prototype()
                } else {
                    self.iterator_prototype()
                };
                let generator = Object::new(Some(parent.clone()));
                define_tag(
                    &generator,
                    if asynchronous {
                        "AsyncGenerator"
                    } else {
                        "Generator"
                    },
                );
                for method in [
                    GeneratorMethod::Next,
                    GeneratorMethod::Return,
                    GeneratorMethod::Throw,
                ] {
                    generator.define(
                        method.name().into(),
                        NativeFunction::generator_method(method, asynchronous),
                        false,
                    );
                }
                generator.define_read_only(
                    "constructor".into(),
                    Value::Object(function_prototype.clone()),
                );
                function_prototype
                    .define_read_only("prototype".into(), Value::Object(generator.clone()));
                self.heap.record_mutation(&Value::Object(generator.clone()));
                generator
            });
            SpecialFunctionRealm {
                function_prototype,
                generator_prototype,
                constructor_backing: backing,
            }
        })
    }

    pub(in crate::runtime) fn special_function_prototype(&self, flavor: FunctionFlavor) -> &Rc<Object> {
        &self.special_function_realm(flavor).function_prototype
    }

    pub(in crate::runtime) fn generator_prototype(&self, flavor: FunctionFlavor) -> &Rc<Object> {
        self.special_function_realm(flavor)
            .generator_prototype
            .as_ref()
            .expect("generator flavor")
    }

    pub(in crate::runtime) fn function_parent(&self, definition: &FuncDef) -> Prototype {
        match FunctionFlavor::of(definition) {
            Some(flavor) => Prototype::Object(self.special_function_prototype(flavor).clone()),
            None => Prototype::Function(self.function_prototype().clone()),
        }
    }

    pub(in crate::runtime) fn initialize_generator_prototype(&self, object: &Object, definition: &FuncDef) {
        if !definition.is_generator {
            return;
        }
        let flavor = FunctionFlavor::of(definition).expect("generator function");
        let prototype = self.generator_prototype(flavor).clone();
        object.define_function_prototype(Value::Object(Object::new(Some(prototype))), true);
    }
}
