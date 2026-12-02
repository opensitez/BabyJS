use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value,
    builtins::array::array_index,
    builtins::symbol::{self, PropertyKey},
    builtins::typed_array,
    object::{Property, PropertyDescriptor, PropertyValue, Prototype},
    ordinary_object, unsupported,
};
use crate::Vm;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::runtime) enum ObjectBuiltin {
    Constructor,
    Create,
    Assign,
    Entries,
    FromEntries,
    GroupBy,
    Values,
    Is,
    HasOwn,
    Keys,
    GetOwnPropertyNames,
    GetOwnPropertySymbols,
    ReflectOwnKeys,
    ReflectApply,
    ReflectConstruct,
    ReflectGet,
    ReflectSet,
    ReflectHas,
    ReflectDeleteProperty,
    ReflectGetOwnPropertyDescriptor,
    GetOwnPropertyDescriptor,
    GetOwnPropertyDescriptors,
    DefineProperty,
    DefineProperties,
    ReflectDefineProperty,
    GetPrototypeOf,
    SetPrototypeOf,
    IsExtensible,
    PreventExtensions,
    Freeze,
    Seal,
    IsFrozen,
    IsSealed,
    ReflectGetPrototypeOf,
    ReflectSetPrototypeOf,
    ReflectIsExtensible,
    ReflectPreventExtensions,
    LegacyGetPrototype,
    LegacySetPrototype,
    LegacyDefineGetter,
    LegacyDefineSetter,
    LegacyLookupGetter,
    LegacyLookupSetter,
    Call,
    Apply,
    Bind,
    FunctionToString,
    HasInstance,
    HasOwnProperty,
    PropertyIsEnumerable,
    IsPrototypeOf,
    ToString,
    ToLocaleString,
    ValueOf,
}

impl ObjectBuiltin {
    pub(in crate::runtime) const STATIC_NAMES: &'static [&'static str] = &[
        "assign",
        "create",
        "defineProperties",
        "defineProperty",
        "entries",
        "freeze",
        "fromEntries",
        "getOwnPropertyDescriptor",
        "getOwnPropertyDescriptors",
        "getOwnPropertyNames",
        "getOwnPropertySymbols",
        "getPrototypeOf",
        "groupBy",
        "hasOwn",
        "is",
        "keys",
        "isExtensible",
        "isFrozen",
        "isSealed",
        "preventExtensions",
        "seal",
        "setPrototypeOf",
        "values",
    ];

    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("Object", 1),
            Self::Create => ("create", 2),
            Self::Assign => ("assign", 2),
            Self::Entries => ("entries", 1),
            Self::FromEntries => ("fromEntries", 1),
            Self::GroupBy => ("groupBy", 2),
            Self::Values => ("values", 1),
            Self::Is => ("is", 2),
            Self::HasOwn => ("hasOwn", 2),
            Self::Keys => ("keys", 1),
            Self::GetOwnPropertyNames => ("getOwnPropertyNames", 1),
            Self::GetOwnPropertySymbols => ("getOwnPropertySymbols", 1),
            Self::ReflectOwnKeys => ("ownKeys", 1),
            Self::ReflectApply => ("apply", 3),
            Self::ReflectConstruct => ("construct", 2),
            Self::ReflectGet => ("get", 2),
            Self::ReflectSet => ("set", 3),
            Self::ReflectHas => ("has", 2),
            Self::ReflectDeleteProperty => ("deleteProperty", 2),
            Self::GetOwnPropertyDescriptor | Self::ReflectGetOwnPropertyDescriptor => {
                ("getOwnPropertyDescriptor", 2)
            }
            Self::GetOwnPropertyDescriptors => ("getOwnPropertyDescriptors", 1),
            Self::DefineProperty | Self::ReflectDefineProperty => ("defineProperty", 3),
            Self::DefineProperties => ("defineProperties", 2),
            Self::GetPrototypeOf | Self::ReflectGetPrototypeOf => ("getPrototypeOf", 1),
            Self::SetPrototypeOf | Self::ReflectSetPrototypeOf => ("setPrototypeOf", 2),
            Self::LegacyGetPrototype => ("get __proto__", 0),
            Self::LegacySetPrototype => ("set __proto__", 1),
            Self::LegacyDefineGetter => ("__defineGetter__", 2),
            Self::LegacyDefineSetter => ("__defineSetter__", 2),
            Self::LegacyLookupGetter => ("__lookupGetter__", 1),
            Self::LegacyLookupSetter => ("__lookupSetter__", 1),
            Self::Call => ("call", 1),
            Self::Apply => ("apply", 2),
            Self::Bind => ("bind", 1),
            Self::FunctionToString => ("toString", 0),
            Self::HasInstance => ("[Symbol.hasInstance]", 1),
            Self::HasOwnProperty => ("hasOwnProperty", 1),
            Self::PropertyIsEnumerable => ("propertyIsEnumerable", 1),
            Self::IsPrototypeOf => ("isPrototypeOf", 1),
            Self::IsExtensible | Self::ReflectIsExtensible => ("isExtensible", 1),
            Self::PreventExtensions | Self::ReflectPreventExtensions => ("preventExtensions", 1),
            Self::Freeze => ("freeze", 1),
            Self::Seal => ("seal", 1),
            Self::IsFrozen => ("isFrozen", 1),
            Self::IsSealed => ("isSealed", 1),
            Self::ToString => ("toString", 0),
            Self::ToLocaleString => ("toLocaleString", 0),
            Self::ValueOf => ("valueOf", 0),
        }
    }

    pub(in crate::runtime) fn member(name: &str) -> Option<Self> {
        Some(match name {
            "assign" => Self::Assign,
            "create" => Self::Create,
            "entries" => Self::Entries,
            "fromEntries" => Self::FromEntries,
            "groupBy" => Self::GroupBy,
            "values" => Self::Values,
            "is" => Self::Is,
            "hasOwn" => Self::HasOwn,
            "keys" => Self::Keys,
            "getOwnPropertyNames" => Self::GetOwnPropertyNames,
            "getOwnPropertySymbols" => Self::GetOwnPropertySymbols,
            "getOwnPropertyDescriptor" => Self::GetOwnPropertyDescriptor,
            "getOwnPropertyDescriptors" => Self::GetOwnPropertyDescriptors,
            "defineProperty" => Self::DefineProperty,
            "defineProperties" => Self::DefineProperties,
            "getPrototypeOf" => Self::GetPrototypeOf,
            "setPrototypeOf" => Self::SetPrototypeOf,
            "isExtensible" => Self::IsExtensible,
            "preventExtensions" => Self::PreventExtensions,
            "freeze" => Self::Freeze,
            "seal" => Self::Seal,
            "isFrozen" => Self::IsFrozen,
            "isSealed" => Self::IsSealed,
            _ => return None,
        })
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        if self == Self::Constructor {
            return construct(context, args);
        }
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        if self == Self::Call {
            return Vm::call(context, &this, first, args.collect());
        }
        if self == Self::Bind {
            return context.bind_function(this, first, args.collect());
        }
        if self == Self::FunctionToString {
            return context.function_source(this);
        }
        if self == Self::HasInstance {
            return context.ordinary_has_instance(&this, &first);
        }
        let second = args.next();
        if self == Self::Assign {
            return assign(context, first, second.into_iter().chain(args));
        }
        let second = second.unwrap_or(Value::Undefined);
        if self == Self::Apply {
            if !this.is_callable() {
                return context.type_error("apply requires a callable receiver");
            }
            let list = if matches!(second, Value::Null | Value::Undefined) {
                Vec::new()
            } else {
                argument_list(context, &second)?
            };
            return Vm::call(context, &this, first, list);
        }
        if self == Self::ReflectApply {
            if !first.is_callable() {
                return context.type_error("Reflect.apply requires a callable target");
            }
            let list = argument_list(context, &args.next().unwrap_or(Value::Undefined))?;
            return Vm::call(context, &first, second, list);
        }
        if self == Self::ReflectConstruct {
            if !crate::runtime::execution::class::is_superclass_constructor(&first) {
                return context.type_error("Reflect.construct requires a constructor");
            }
            let new_target = args.next();
            if new_target
                .as_ref()
                .is_some_and(|target| !crate::runtime::execution::class::is_superclass_constructor(target))
            {
                return context.type_error("Reflect.construct requires a constructor as newTarget");
            }
            let list = argument_list(context, &second)?;
            return context.construct_value(&first, new_target.as_ref(), list, 0);
        }
        match self {
            Self::LegacyDefineGetter | Self::LegacyDefineSetter => {
                return define_legacy_accessor(
                    context,
                    this,
                    first,
                    second,
                    self == Self::LegacyDefineGetter,
                );
            }
            Self::LegacyLookupGetter | Self::LegacyLookupSetter => {
                return lookup_legacy_accessor(
                    context,
                    this,
                    first,
                    self == Self::LegacyLookupGetter,
                );
            }
            _ => {}
        }
        let (target, argument) = if matches!(
            self,
            Self::HasOwnProperty
                | Self::PropertyIsEnumerable
                | Self::LegacyGetPrototype
                | Self::LegacySetPrototype
        ) {
            (this.clone(), first)
        } else {
            (first, second)
        };
        match self {
            Self::Constructor
            | Self::Assign
            | Self::Call
            | Self::Apply
            | Self::Bind
            | Self::FunctionToString
            | Self::HasInstance
            | Self::ReflectApply
            | Self::ReflectConstruct
            | Self::LegacyDefineGetter
            | Self::LegacyDefineSetter
            | Self::LegacyLookupGetter
            | Self::LegacyLookupSetter => unreachable!(),
            Self::GetPrototypeOf | Self::ReflectGetPrototypeOf | Self::LegacyGetPrototype => {
                if self == Self::ReflectGetPrototypeOf && !crate::runtime::is_object(&target) {
                    return context.type_error("cannot get prototype of this value");
                }
                context.prototype_value(&target)
            }
            Self::IsExtensible
            | Self::PreventExtensions
            | Self::Freeze
            | Self::Seal
            | Self::IsFrozen
            | Self::IsSealed
            | Self::ReflectIsExtensible
            | Self::ReflectPreventExtensions => {
                let prevent = matches!(
                    self,
                    Self::PreventExtensions
                        | Self::ReflectPreventExtensions
                        | Self::Freeze
                        | Self::Seal
                );
                let reflect = matches!(
                    self,
                    Self::ReflectIsExtensible | Self::ReflectPreventExtensions
                );
                if !crate::runtime::is_object(&target) {
                    if reflect {
                        return context.type_error("reflection requires an object");
                    }
                    return Ok(if prevent {
                        target
                    } else {
                        Value::Bool(matches!(self, Self::IsFrozen | Self::IsSealed))
                    });
                }
                if !prevent {
                    let extensible = context.is_extensible(&target)?;
                    let check_integrity = matches!(self, Self::IsFrozen | Self::IsSealed);
                    if check_integrity && !extensible {
                        context.ensure_deferred_own(&target, None)?;
                        let frozen = self == Self::IsFrozen;
                        for key in context.proxy_own_keys(&target)? {
                            if let Some(property) = context.proxy_target_property(&target, &key)? {
                                if property.configurable || frozen && property.writable {
                                    return Ok(Value::Bool(false));
                                }
                            }
                        }
                        return Ok(Value::Bool(true));
                    }
                    return Ok(Value::Bool(!check_integrity && extensible));
                }
                if !context.prevent_extensions(&target)? {
                    if reflect {
                        return Ok(Value::Bool(false));
                    }
                    return context.type_error("cannot prevent extensions on this object");
                }
                if matches!(self, Self::Freeze | Self::Seal) {
                    context.ensure_deferred_own(&target, None)?;
                    let frozen = self == Self::Freeze;
                    for key in context.proxy_own_keys(&target)? {
                        let writable = if frozen {
                            let Some(property) = context.proxy_target_property(&target, &key)?
                            else {
                                continue;
                            };
                            (!matches!(property.value, PropertyValue::Accessor { .. }))
                                .then_some(false)
                        } else {
                            None
                        };
                        let descriptor = PropertyDescriptor {
                            configurable: Some(false),
                            writable,
                            ..PropertyDescriptor::default()
                        };
                        if !define_property(context, &target, key, descriptor)? {
                            return context.type_error("cannot change property integrity");
                        }
                    }
                }
                Ok(if reflect { Value::Bool(true) } else { target })
            }
            Self::SetPrototypeOf | Self::ReflectSetPrototypeOf => {
                let reflect = self == Self::ReflectSetPrototypeOf;
                if matches!(target, Value::Null | Value::Undefined)
                    || (reflect && !crate::runtime::is_object(&target))
                {
                    return context.type_error("cannot set prototype of this value");
                }
                if !crate::runtime::is_object(&target) {
                    return if matches!(argument, Value::Null) || crate::runtime::is_object(&argument) {
                        Ok(target)
                    } else {
                        context.type_error("prototype must be an object or null")
                    };
                }
                let prototype = context.to_prototype(argument)?;
                let applied = context.set_object_prototype(&target, prototype)?;
                if reflect {
                    Ok(Value::Bool(applied))
                } else if applied {
                    Ok(target)
                } else {
                    context.type_error("cannot set object prototype")
                }
            }
            Self::LegacySetPrototype => {
                if matches!(target, Value::Null | Value::Undefined) {
                    return context.type_error("cannot set prototype of null or undefined");
                }
                if crate::runtime::is_object(&target)
                    && (crate::runtime::is_object(&argument) || matches!(argument, Value::Null))
                    && !context.set_object_prototype(&target, context.to_prototype(argument)?)?
                {
                    return context.type_error("cannot set object prototype");
                }
                Ok(Value::Undefined)
            }
            Self::IsPrototypeOf => {
                if !crate::runtime::is_object(&target) {
                    return Ok(Value::Bool(false));
                }
                let receiver = to_object(context, this)?;
                context.value_has_prototype(&target, &receiver).map(Value::Bool)
            }
            Self::ToLocaleString => context.call_method(&this, "toString", Vec::new()),
            Self::ToString => {
                let proxy = crate::runtime::builtins::proxy::ProxyState::of(&this).is_some();
                let proxy_array = proxy && context.is_array_value(&this)?;
                let tag = if crate::runtime::is_object(&this)
                    || (context.has_proxies && !Context::nullish(&this))
                {
                    let receiver = to_object(context, this.clone())?;
                    context.get_symbol(&receiver, &Symbol::to_string_tag())?
                } else if let Some(property) =
                    context.symbol_property(&this, &Symbol::to_string_tag())
                {
                    let receiver = context.box_primitive(this.clone())?;
                    context.read_property_value(&receiver, property.value)?
                } else {
                    Value::Undefined
                };
                if let Value::String(tag) = tag {
                    return Ok(Value::String(format!("[object {tag}]").into()));
                }
                if let Value::Utf16String(_) = tag {
                    let mut text: Vec<_> = "[object ".encode_utf16().collect();
                    crate::runtime::append_utf16(&mut text, &tag);
                    text.push(u16::from(b']'));
                    return Ok(crate::runtime::utf16_value(text.into()));
                }
                let text = match this {
                    _ if proxy_array => "[object Array]",
                    _ if proxy && this.is_callable() => "[object Function]",
                    _ if proxy => "[object Object]",
                    Value::Undefined => "[object Undefined]",
                    Value::Null => "[object Null]",
                    Value::Bool(_) => "[object Boolean]",
                    Value::Number(_) => "[object Number]",
                    Value::BigInt(_) | Value::Symbol(_) | Value::Promise(_) => "[object Object]",
                    Value::String(_) | Value::Utf16String(_) => "[object String]",
                    Value::Object(object) if object.is_error() => "[object Error]",
                    Value::Object(object) if object.date_value().is_some() => "[object Date]",
                    Value::Object(object) if object.regexp_program().is_some() => "[object RegExp]",
                    Value::Object(object) if object.is_arguments() => "[object Arguments]",
                    Value::Object(object) => match object.boxed_value() {
                        Some(Value::Bool(_)) => "[object Boolean]",
                        Some(Value::Number(_)) => "[object Number]",
                        Some(Value::String(_) | Value::Utf16String(_)) => "[object String]",
                        _ => "[object Object]",
                    },
                    Value::Array(_) => "[object Array]",
                    Value::Function(_) | Value::Native(_) => "[object Function]",
                };
                Ok(Value::String(text.into()))
            }
            Self::ValueOf => {
                if crate::runtime::is_object(&this) {
                    Ok(this)
                } else if matches!(this, Value::Null | Value::Undefined) {
                    context.type_error("Object.prototype.valueOf requires an object")
                } else {
                    context.box_primitive(this)
                }
            }
            Self::Create => {
                let prototype = context.to_prototype(target)?;
                let object = Value::Object(Object::with_prototype(prototype));
                if !matches!(argument, Value::Undefined) {
                    define_properties(context, &object, argument)?;
                }
                Ok(object)
            }
            Self::FromEntries => from_entries(context, &target),
            Self::GroupBy => crate::runtime::builtins::collection::group_by_object(context, target, argument),
            Self::Entries | Self::Values | Self::GetOwnPropertyDescriptors => {
                context.ensure_deferred_own(&target, None)?;
                let target = to_object(context, target)?;
                let keys = context.proxy_own_keys(&target)?;
                if self == Self::GetOwnPropertyDescriptors {
                    let descriptors = context.ordinary_object();
                    for key in keys {
                        if let Some(property) = context.proxy_target_property(&target, &key)? {
                            descriptors.define_key(key, descriptor(context, property), true);
                        }
                    }
                    return Ok(Value::Object(descriptors));
                }
                let mut values = Vec::new();
                for key in keys {
                    if matches!(key, PropertyKey::Symbol(_)) {
                        continue;
                    }
                    if context
                        .proxy_target_property(&target, &key)?
                        .is_some_and(|property| property.enumerable)
                    {
                        let value = context.get_key(&target, &key)?;
                        values.push(if self == Self::Entries {
                            context.create_array(vec![key.into_value(), value])
                        } else {
                            value
                        });
                    }
                }
                Ok(context.create_array(values))
            }
            Self::Is => Ok(Value::Bool(same_value(&target, &argument))),
            Self::DefineProperties => {
                if !crate::runtime::is_object(&target) {
                    return context.type_error("Object.defineProperties requires an object");
                }
                define_properties(context, &target, argument)?;
                Ok(target)
            }
            Self::DefineProperty | Self::ReflectDefineProperty => {
                if !crate::runtime::is_object(&target) {
                    return context.type_error("defineProperty requires an object");
                }
                let key = symbol::to_property_key(context, argument)?;
                let attributes = args.next().unwrap_or(Value::Undefined);
                let descriptor = to_property_descriptor(context, &attributes)?;
                let updated = define_property(context, &target, key, descriptor)?;
                if self == Self::ReflectDefineProperty {
                    return Ok(Value::Bool(updated));
                }
                if !updated {
                    return context.type_error("cannot redefine a non-configurable property");
                }
                Ok(target)
            }
            Self::ReflectGet
            | Self::ReflectSet
            | Self::ReflectHas
            | Self::ReflectDeleteProperty => {
                if !crate::runtime::is_object(&target) {
                    return context.type_error("reflection requires an object");
                }
                let key = symbol::to_property_key(context, argument)?;
                if self == Self::ReflectDeleteProperty {
                    return context.delete_property(&target, &key).map(Value::Bool);
                }
                if self == Self::ReflectSet {
                    let value = args.next().unwrap_or(Value::Undefined);
                    let receiver = args.next().unwrap_or_else(|| target.clone());
                    return reflect_set(context, &target, receiver, key, value).map(Value::Bool);
                }
                match self {
                    Self::ReflectGet => {
                        let receiver = args.next().unwrap_or_else(|| target.clone());
                        context.get_object_property_with_receiver(&target, &receiver, &key)
                    }

                    Self::ReflectHas => context.has_object_property(&target, &key).map(Value::Bool),
                    _ => unreachable!(),
                }
            }
            Self::GetOwnPropertySymbols | Self::ReflectOwnKeys => {
                context.ensure_deferred_own(&target, None)?;
                if matches!(target, Value::Null | Value::Undefined)
                    || self == Self::ReflectOwnKeys && !crate::runtime::is_object(&target)
                {
                    return context.type_error("property reflection requires an object");
                }
                if crate::runtime::builtins::proxy::ProxyState::of(&target).is_some() {
                    let keys = context
                        .proxy_own_keys(&target)?
                        .into_iter()
                        .filter(|key| {
                            self == Self::ReflectOwnKeys || matches!(key, PropertyKey::Symbol(_))
                        })
                        .map(PropertyKey::into_value)
                        .collect();
                    return Ok(context.create_array(keys));
                }
                let Some(target) = crate::runtime::is_object(&target)
                    .then(|| context.to_prototype(target))
                    .transpose()?
                    .flatten()
                else {
                    return Ok(context.create_array(Vec::new()));
                };
                let mut keys = if self == Self::ReflectOwnKeys {
                    target.own_keys(false)
                } else {
                    Vec::new()
                };
                keys.extend(target.own_symbol_keys());
                Ok(context.create_array(keys))
            }
            Self::Keys | Self::GetOwnPropertyNames => {
                context.ensure_deferred_own(&target, None)?;
                let enumerable = self == Self::Keys;
                if crate::runtime::builtins::proxy::ProxyState::of(&target).is_some() {
                    let mut keys = Vec::new();
                    for key in context.proxy_own_keys(&target)? {
                        if !matches!(key, PropertyKey::Symbol(_))
                            && (!enumerable
                                || context
                                    .proxy_target_property(&target, &key)?
                                    .is_some_and(|property| property.enumerable))
                        {
                            keys.push(key.into_value());
                        }
                    }
                    return Ok(context.create_array(keys));
                }
                let keys = match &target {
                    Value::Array(array) => array.own_keys(enumerable),
                    Value::String(_) | Value::Utf16String(_) => {
                        let mut keys: Vec<_> = (0..crate::runtime::string_length(&target).unwrap())
                            .map(|index| Value::String(index.to_string().into()))
                            .collect();
                        if !enumerable {
                            keys.push(Value::String("length".into()));
                        }
                        keys
                    }
                    Value::Null | Value::Undefined => {
                        return context.type_error("property reflection requires an object");
                    }
                    Value::Bool(_) | Value::Number(_) | Value::BigInt(_) | Value::Symbol(_) => {
                        Vec::new()
                    }
                    Value::Promise(promise) => promise
                        .backing()
                        .map_or_else(Vec::new, |backing| backing.own_keys(enumerable)),
                    Value::Object(object) => object.own_keys(enumerable),
                    Value::Function(function) => function.properties.own_keys(enumerable),
                    Value::Native(_) => context
                        .native_backing(&target)
                        .ok_or_else(|| crate::Control::Bail("own keys of this object kind".into()))?
                        .own_keys(enumerable),
                };
                if enumerable
                    && matches!(&target, Value::Object(object) if object.is_module_namespace())
                {
                    for key in &keys {
                        context.get_key(&target, &PropertyKey::from_value(key))?;
                    }
                }
                Ok(context.create_array(keys))
            }
            Self::HasOwn
            | Self::HasOwnProperty
            | Self::PropertyIsEnumerable
            | Self::GetOwnPropertyDescriptor
            | Self::ReflectGetOwnPropertyDescriptor => {
                let invalid_target = matches!(target, Value::Null | Value::Undefined)
                    || self == Self::ReflectGetOwnPropertyDescriptor && !crate::runtime::is_object(&target);
                let key_first = matches!(self, Self::HasOwnProperty | Self::PropertyIsEnumerable);
                if invalid_target && !key_first {
                    return context.type_error("property reflection requires an object");
                }
                let key = symbol::to_property_key(context, argument)?;
                if invalid_target {
                    return context.type_error("property reflection requires an object");
                }
                context.ensure_deferred_own(&target, Some(&key))?;
                let property = match (&target, &key) {
                    (
                        target @ (Value::String(_) | Value::Utf16String(_)),
                        PropertyKey::String(name),
                    ) => {
                        let data = if &**name == "length" {
                            Some((
                                Value::Number(crate::runtime::string_length(target).unwrap() as f64),
                                false,
                            ))
                        } else if let Some(unit) = array_index(name)
                            .and_then(|index| crate::runtime::string_units(target)?.nth(index as usize))
                        {
                            Some((crate::runtime::string_code_unit(unit), true))
                        } else {
                            None
                        };
                        data.map(|(value, enumerable)| Property {
                            value: PropertyValue::Data(value),
                            configurable: false,
                            enumerable,
                            writable: false,
                        })
                    }
                    (Value::Promise(promise), _) => promise
                        .backing()
                        .and_then(|object| object.own_property_key(&key)),
                    (value, key) if crate::runtime::is_object(value) => {
                        context.proxy_target_property(value, key)?
                    }
                    _ => None,
                };
                let property = property
                    .map(|property| reflected_property(context, property))
                    .transpose()?;
                if matches!(self, Self::HasOwn | Self::HasOwnProperty) {
                    return Ok(Value::Bool(property.is_some()));
                }
                if self == Self::PropertyIsEnumerable {
                    return Ok(Value::Bool(property.is_some_and(|prop| prop.enumerable)));
                }
                Ok(property.map_or(Value::Undefined, |property| descriptor(context, property)))
            }
        }
    }
}

pub(in crate::runtime) fn reflect_object(context: &Context) -> Rc<Object> {
    let object = context.ordinary_object();
    for (name, method) in [
        ("apply", ObjectBuiltin::ReflectApply),
        ("construct", ObjectBuiltin::ReflectConstruct),
        ("defineProperty", ObjectBuiltin::ReflectDefineProperty),
        ("deleteProperty", ObjectBuiltin::ReflectDeleteProperty),
        ("get", ObjectBuiltin::ReflectGet),
        (
            "getOwnPropertyDescriptor",
            ObjectBuiltin::ReflectGetOwnPropertyDescriptor,
        ),
        ("getPrototypeOf", ObjectBuiltin::ReflectGetPrototypeOf),
        ("has", ObjectBuiltin::ReflectHas),
        ("ownKeys", ObjectBuiltin::ReflectOwnKeys),
        ("set", ObjectBuiltin::ReflectSet),
        ("setPrototypeOf", ObjectBuiltin::ReflectSetPrototypeOf),
        ("isExtensible", ObjectBuiltin::ReflectIsExtensible),
        ("preventExtensions", ObjectBuiltin::ReflectPreventExtensions),
    ] {
        object.define(name.into(), NativeFunction::object_builtin(method), false);
    }
    object.apply_descriptor_key(
        PropertyKey::Symbol(Symbol::to_string_tag()),
        PropertyDescriptor {
            value: Some(Value::String("Reflect".into())),
            configurable: Some(true),
            ..PropertyDescriptor::default()
        },
    );
    object
}

fn argument_list(context: &mut Context, object: &Value) -> Result<Vec<Value>> {
    if !crate::runtime::is_object(object) {
        return context.type_error("argument list must be an object");
    }
    let length = context.get(object, "length")?;
    let length = context.coerce_number(length)?.max(0.0).trunc();
    if length > 1_000_000.0 {
        return unsupported("argument list exceeds the step limit");
    }
    let mut values = Vec::new();
    for index in 0..length as usize {
        context.tick()?;
        values.push(context.get(object, &index.to_string())?);
    }
    Ok(values)
}

pub(in crate::runtime) fn object_prototype() -> Rc<Object> {
    let prototype = Object::root_prototype();
    for (name, method) in [
        ("constructor", ObjectBuiltin::Constructor),
        ("__defineGetter__", ObjectBuiltin::LegacyDefineGetter),
        ("__defineSetter__", ObjectBuiltin::LegacyDefineSetter),
        ("__lookupGetter__", ObjectBuiltin::LegacyLookupGetter),
        ("__lookupSetter__", ObjectBuiltin::LegacyLookupSetter),
        ("hasOwnProperty", ObjectBuiltin::HasOwnProperty),
        ("propertyIsEnumerable", ObjectBuiltin::PropertyIsEnumerable),
        ("isPrototypeOf", ObjectBuiltin::IsPrototypeOf),
        ("toLocaleString", ObjectBuiltin::ToLocaleString),
        ("toString", ObjectBuiltin::ToString),
        ("valueOf", ObjectBuiltin::ValueOf),
    ] {
        prototype.define(name.into(), NativeFunction::object_builtin(method), false);
    }
    for (method, getter) in [
        (ObjectBuiltin::LegacyGetPrototype, true),
        (ObjectBuiltin::LegacySetPrototype, false),
    ] {
        prototype.define_accessor(
            "__proto__".into(),
            NativeFunction::object_builtin(method),
            getter,
            false,
        );
    }
    prototype
}

fn define_legacy_accessor(
    context: &mut Context,
    receiver: Value,
    key: Value,
    accessor: Value,
    getter: bool,
) -> Result<Value> {
    let object = to_object(context, receiver)?;
    if !accessor.is_callable() {
        return context.type_error("legacy property accessor must be callable");
    }
    let key = symbol::to_property_key(context, key)?;
    let mut descriptor = PropertyDescriptor {
        enumerable: Some(true),
        configurable: Some(true),
        ..PropertyDescriptor::default()
    };
    if getter {
        descriptor.get = Some(Some(accessor));
    } else {
        descriptor.set = Some(Some(accessor));
    }
    if !define_property(context, &object, key, descriptor)? {
        return context.type_error("cannot define legacy property accessor");
    }
    Ok(Value::Undefined)
}

fn lookup_legacy_accessor(
    context: &mut Context,
    receiver: Value,
    key: Value,
    getter: bool,
) -> Result<Value> {
    let mut object = to_object(context, receiver)?;
    let key = symbol::to_property_key(context, key)?;
    while !matches!(object, Value::Null) {
        context.tick()?;
        context.ensure_deferred_own(&object, Some(&key))?;
        if let Some(property) = context.proxy_target_property(&object, &key)? {
            return Ok(match property.value {
                PropertyValue::Accessor { get, set } => {
                    if getter { get } else { set }.unwrap_or(Value::Undefined)
                }
                _ => Value::Undefined,
            });
        }
        object = context.prototype_value(&object)?;
    }
    Ok(Value::Undefined)
}

pub(in crate::runtime) fn same_value(first: &Value, second: &Value) -> bool {
    match (first, second) {
        (Value::Number(a), Value::Number(b)) => {
            a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
        }
        (a, b) => Context::strict_eq(a, b),
    }
}

pub(in crate::runtime) fn reflect_set(
    context: &mut Context,
    target: &Value,
    receiver: Value,
    key: PropertyKey,
    value: Value,
) -> Result<bool> {
    if context.has_proxies
        && let Some(proxy) = context.proxy_on_property_path(target, &key)?
    {
        return context.proxy_set(&proxy, receiver, key, value);
    }
    if let PropertyKey::String(name) = &key
        && context.ignores_legacy_function_write(target, &receiver, name)
    {
        return Ok(true);
    }
    if matches!(target, Value::Object(object) if object.is_module_namespace()) {
        return Ok(false);
    }
    let object = context
        .to_prototype(target.clone())?
        .expect("property assignment target");
    if let PropertyKey::String(name) = &key
        && let Some((target, index)) = object.numeric_assignment_target(name)
    {
        let view = target.typed_array_state().unwrap();
        if view.immutable() {
            return Ok(false);
        }
        if matches!(&receiver, Value::Object(receiver) if Rc::ptr_eq(receiver, &target)) {
            view.set_element(context, index, value)?;
            return Ok(true);
        }
        if !view.has_index(index) {
            return Ok(true);
        }
    }
    if let Some(property) = object.property_key(&key) {
        if let PropertyValue::Accessor { set, .. } = property.value {
            let Some(setter) = set else {
                return Ok(false);
            };
            Vm::call(context, &setter, receiver, vec![value])?;
            return Ok(true);
        }
        if !property.writable {
            return Ok(false);
        }
    }
    if !crate::runtime::is_object(&receiver) {
        return Ok(false);
    }
    let mut descriptor = PropertyDescriptor {
        value: Some(value),
        ..PropertyDescriptor::default()
    };
    if let Some(own) = context.proxy_target_property(&receiver, &key)? {
        if !own.writable || matches!(own.value, PropertyValue::Accessor { .. }) {
            return Ok(false);
        }
    } else {
        descriptor.writable = Some(true);
        descriptor.enumerable = Some(true);
        descriptor.configurable = Some(true);
    }
    define_property(context, &receiver, key, descriptor)
}

pub(in crate::runtime) fn object_extensibility(
    context: &Context,
    target: &Value,
    prevent: bool,
) -> Result<bool> {
    if let Value::Array(array) = target {
        context.initialize_array_realm(array);
        if prevent {
            array.prevent_extensions();
        }
        return Ok(array.is_extensible());
    }
    let backing = context.property_backing(target);
    let Some(object) = ordinary_object(target).or(backing.as_deref()) else {
        return unsupported("extensibility of this object kind");
    };
    if prevent
        && object
            .typed_array_state()
            .is_none_or(|view| view.allow_prevent_extensions())
    {
        object.prevent_extensions();
    }
    Ok(object.is_extensible())
}

impl Context {
    pub(in crate::runtime) fn get_object_property_with_receiver(
        &mut self,
        target: &Value,
        receiver: &Value,
        key: &PropertyKey,
    ) -> Result<Value> {
        if self.has_proxies
            && let Some(proxy) = self.proxy_on_property_path(target, key)?
        {
            return self.proxy_get(&proxy, receiver, key);
        }
        self.ensure_deferred_lookup(target, key)?;
        if let PropertyKey::String(name) = key
            && let Some(value) = self.read_legacy_function_property(target, receiver, name)
        {
            return value;
        }
        let object = self
            .to_prototype(target.clone())?
            .expect("property target is an object");
        match object.property_key(key) {
            Some(property) => self.read_property_value(receiver, property.value),
            None => Ok(Value::Undefined),
        }
    }

    pub(in crate::runtime) fn has_object_property(
        &mut self,
        target: &Value,
        key: &PropertyKey,
    ) -> Result<bool> {
        if self.has_proxies
            && let Some(proxy) = self.proxy_on_property_path(target, key)?
        {
            return self.proxy_has(&proxy, key);
        }
        self.ensure_deferred_lookup(target, key)?;
        let object = self
            .to_prototype(target.clone())?
            .expect("property target is an object");
        Ok(object.property_key(key).is_some())
    }
}

pub(in crate::runtime) fn own_property_keys(object: &Prototype) -> impl Iterator<Item = PropertyKey> + use<> {
    object
        .own_keys(false)
        .into_iter()
        .chain(object.own_symbol_keys())
        .map(|key| PropertyKey::from_value(&key))
}

pub(in crate::runtime) fn to_object(context: &Context, value: Value) -> Result<Value> {
    if crate::runtime::is_object(&value) {
        Ok(value)
    } else {
        context.box_primitive(value)
    }
}

fn assign(
    context: &mut Context,
    target: Value,
    sources: impl Iterator<Item = Value>,
) -> Result<Value> {
    let target = to_object(context, target)?;
    for source in sources {
        if Context::nullish(&source) {
            continue;
        }
        let source = to_object(context, source)?;
        for key in context.proxy_own_keys(&source)? {
            if !context
                .proxy_target_property(&source, &key)?
                .is_some_and(|property| property.enumerable)
            {
                continue;
            }
            let value = context.get_key(&source, &key)?;
            if !reflect_set(context, &target, target.clone(), key, value)? {
                return context.type_error("cannot assign to destination property");
            }
        }
    }
    Ok(target)
}

fn from_entries(context: &mut Context, source: &Value) -> Result<Value> {
    let target = context.ordinary_object();
    let mut iterator = context.synchronous_iterator(source)?;
    while let Some(entry) = context.next_loop_item(&mut iterator)? {
        let completion = (|| {
            context.tick()?;
            if !crate::runtime::is_object(&entry) {
                return context.type_error("Object.fromEntries requires object entries");
            }
            let key = context.get(&entry, "0")?;
            let value = context.get(&entry, "1")?;
            let key = symbol::to_property_key(context, key)?;
            target.define_key(key, value, true);
            Ok(())
        })();
        if completion.is_err() {
            context.finish_iteration(&mut iterator, completion)?;
        }
    }
    Ok(Value::Object(target))
}

fn define_properties(context: &mut Context, target: &Value, source: Value) -> Result<()> {
    let source = to_object(context, source)?;
    let mut descriptors = Vec::new();
    for key in context.proxy_own_keys(&source)? {
        if context
            .proxy_target_property(&source, &key)?
            .is_some_and(|property| property.enumerable)
        {
            let attributes = context.get_key(&source, &key)?;
            descriptors.push((key, to_property_descriptor(context, &attributes)?));
        }
    }
    for (key, descriptor) in descriptors {
        if !define_property(context, target, key, descriptor)? {
            return context.type_error("cannot redefine a non-configurable property");
        }
    }
    Ok(())
}

pub(in crate::runtime) fn define_property(
    context: &mut Context,
    target: &Value,
    key: PropertyKey,
    descriptor: PropertyDescriptor,
) -> Result<bool> {
    if crate::runtime::builtins::proxy::ProxyState::of(target).is_some() {
        return context.proxy_define(target, key, descriptor);
    }
    context.ensure_deferred_own(target, Some(&key))?;
    let introduces_edge = matches!(descriptor.value, Some(Value::Object(_) | Value::Array(_)));
    let backing = context.property_backing(target);
    let updated = if let Value::Array(array) = target {
        array.apply_descriptor(context, key, descriptor)?
    } else {
        let Some(object) = ordinary_object(target).or(backing.as_deref()) else {
            return unsupported("defining a descriptor on this object kind");
        };
        if let Some(view) = object.typed_array_state()
            && let PropertyKey::String(name) = &key
            && let Some(index) = typed_array::numeric_index(name)
        {
            return view.define_element(context, index, descriptor);
        }
        if let Some(property) = object.own_property_key(&key)
            && property.value.is_module_export()
        {
            context.read_property_value(target, property.value)?;
        }
        object.apply_descriptor_key(key, descriptor)
    };
    if updated && introduces_edge {
        if let Some(backing) = backing {
            context.heap.record_mutation(&Value::Object(backing));
        } else {
            context.heap.record_mutation(target);
        }
    }
    Ok(updated)
}

pub(in crate::runtime) fn to_property_descriptor(
    context: &mut Context,
    attributes: &Value,
) -> Result<PropertyDescriptor> {
    if !crate::runtime::is_object(attributes) {
        return context.type_error("a property descriptor must be an object");
    }
    let field = |context: &mut Context, name| {
        if context.has_string_property(attributes, name)? {
            return context.get(attributes, name).map(Some);
        }
        Ok(None)
    };
    // Field reads are observable through descriptor getters.
    let enumerable = field(context, "enumerable")?.as_ref().map(Context::truthy);
    let configurable = field(context, "configurable")?
        .as_ref()
        .map(Context::truthy);
    let value = field(context, "value")?;
    let writable = field(context, "writable")?.as_ref().map(Context::truthy);
    let get = field(context, "get")?;
    let get = accessor(context, get)?;
    let set = field(context, "set")?;
    let set = accessor(context, set)?;
    let descriptor = PropertyDescriptor {
        value,
        writable,
        enumerable,
        configurable,
        get,
        set,
    };
    if descriptor.is_accessor() && descriptor.is_data() {
        return context.type_error("a property descriptor cannot mix data and accessors");
    }
    Ok(descriptor)
}

fn accessor(context: &Context, value: Option<Value>) -> Result<Option<Option<Value>>> {
    match value {
        None => Ok(None),
        Some(Value::Undefined) => Ok(Some(None)),
        Some(function) if function.is_callable() => Ok(Some(Some(function))),
        _ => context.type_error("a property getter or setter must be callable or undefined"),
    }
}

pub(in crate::runtime) fn construct(context: &Context, args: Vec<Value>) -> Result<Value> {
    match args.into_iter().next().unwrap_or(Value::Undefined) {
        Value::Undefined | Value::Null => Ok(Value::Object(context.ordinary_object())),
        value @ (Value::Array(_)
        | Value::Object(_)
        | Value::Function(_)
        | Value::Native(_)
        | Value::Promise(_)) => Ok(value),
        primitive => context.box_primitive(primitive),
    }
}

pub(in crate::runtime) fn reflected_property(
    context: &mut Context,
    mut property: Property,
) -> Result<Property> {
    if property.value.is_module_export() {
        property.value =
            PropertyValue::Data(context.read_property_value(&Value::Undefined, property.value)?);
        property.writable = true;
    }
    Ok(property)
}

fn descriptor(context: &Context, property: Property) -> Value {
    let object = context.ordinary_object();
    match property.value {
        PropertyValue::Accessor { get, set } => {
            object.define("get".into(), get.unwrap_or(Value::Undefined), true);
            object.define("set".into(), set.unwrap_or(Value::Undefined), true);
        }
        value => {
            object.define("value".into(), value.inspect(), true);
            object.define("writable".into(), Value::Bool(property.writable), true);
        }
    }
    object.define("enumerable".into(), Value::Bool(property.enumerable), true);
    object.define(
        "configurable".into(),
        Value::Bool(property.configurable),
        true,
    );
    Value::Object(object)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_functions_reflect_and_mutate_ordinary_own_properties() {
        let mut context = Context::new();
        let result = context.eval(
            r#"
            const before = Number.EPSILON;
            const keys = Object.keys;
            const name = Object.getOwnPropertyDescriptor(keys, "name");
            const prototype = Object.getOwnPropertyDescriptor(Object, "prototype");
            const epsilon = Object.getOwnPropertyDescriptor(Number, "EPSILON");
            const is = Object.is;
            keys.marker = 42;
            Object.is = (a, b) => a + b;
            Number.EPSILON = 0;
            name.value === "keys" && !name.writable && !name.enumerable && name.configurable &&
                keys.length === 1 && Object.keys.marker === 42 &&
                Object.hasOwn(keys, "marker") && "marker" in keys &&
                keys(keys).join(",") === "marker" &&
                prototype.value === Object.prototype && !prototype.configurable && !prototype.writable &&
                epsilon.value === before && !epsilon.writable && !epsilon.configurable &&
                Number.EPSILON === before && Object.is(3, 4) === 7 && is(3, 4) === false;
            "#,
        ).unwrap();
        assert!(matches!(result, Value::Bool(true)));

        let mut second = Context::new();
        assert!(matches!(
            second.eval("Object.keys.marker === undefined && Object.is(3, 4) === false"),
            Ok(Value::Bool(true))
        ));
    }

    #[test]
    fn native_backing_honors_prevent_extensions_for_properties_and_prototypes() {
        let mut context = Context::new();
        let result = context
            .eval(
                r#"
            const keys = Object.keys;
            const prototype = Object.getPrototypeOf(keys);
            const wasOpen = Object.isExtensible(keys);
            const prevented = Reflect.preventExtensions(keys);
            keys.extra = 3;
            wasOpen && prevented && !Reflect.isExtensible(keys) &&
                !Object.isExtensible(keys) && !Object.hasOwn(keys, "extra") &&
                Reflect.setPrototypeOf(keys, prototype) &&
                !Reflect.setPrototypeOf(keys, null) &&
                Reflect.getPrototypeOf(keys) === prototype;
            "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }

    #[test]
    fn dropping_a_context_reclaims_cycles_through_native_backing_objects() {
        let mut context = Context::new();
        context
            .eval("const item = Object.create(Object.keys); Object.keys.cycle = item;")
            .unwrap();
        let Some(Value::Object(item)) = context.get_global("item") else {
            panic!("expected an object with a native prototype");
        };
        let weak = Rc::downgrade(&item);
        drop(item);
        assert_eq!(context.collect_cycles().reclaimed, 0);
        assert!(weak.upgrade().is_some());
        drop(context);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn native_prototype_mutation_supports_inheritance_and_prevents_cycles() {
        let mut context = Context::new();
        let result = context
            .eval(
                r#"
            const fn = Object.keys;
            const parent = {
                get marker() { return this === fn; }
            };
            const child = Object.create(fn);
            const before = Reflect.getPrototypeOf(fn);
            Object.setPrototypeOf(fn, parent);
            before === Function.prototype &&
                Reflect.getPrototypeOf(fn) === parent &&
                Reflect.getPrototypeOf(child) === fn &&
                fn.marker && !child.marker &&
                !Reflect.setPrototypeOf(parent, child) &&
                fn({ x: 1 })[0] === "x" &&
                Object.setPrototypeOf(fn, null) === fn &&
                Reflect.getPrototypeOf(fn) === null && fn.marker === undefined;
            "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }
}
