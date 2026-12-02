use std::{
    borrow::Borrow,
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet, hash_map::Entry},
    fmt,
    hash::{Hash, Hasher},
    rc::{Rc, Weak},
};

use crate::vm::ParameterSlot;

use crate::runtime::{
    Array, Context, Function, NativeFunction, Promise, Value,
    builtins::array::array_index,
    builtins::array_buffer::ArrayBuffer,
    builtins::collection::{Collection, CollectionCursor},
    builtins::data_view::DataView,
    builtins::disposable_stack::DisposableStack,
    builtins::iterator::BuiltinIterator,
    builtins::symbol::{PropertyKey, Symbol},
    builtins::typed_array::{self, TypedArray},
    collector::Edge,
    execution::async_generator::AsyncGenerator,
    execution::generator::GeneratorState,
};

/// An ordinary JavaScript object with insertion-ordered own properties and
/// an optional prototype. Multiple values may refer to the same object.
pub struct Object {
    own: RefCell<Properties>,
    extra_properties: OnceCell<Box<RefCell<ExtraProperties>>>,
    prototype: RefCell<Option<Prototype>>,
    private_members: RefCell<Option<Box<InstancePrivateMembers>>>,
    internal: Option<Box<InternalSlot>>,
    immutable_prototype: bool,
    extensible: Cell<bool>,
}

enum InternalSlot {
    Error(String),
    RegExp(Box<crate::runtime::builtins::regexp::RegExpState>),
    Collator(crate::runtime::intl::intl_collator::CollatorState),
    PluralRules(Box<crate::runtime::intl::intl_plural_rules::PluralRulesState>),
    ListFormat(Box<crate::runtime::intl::intl_list_format::ListFormatState>),
    NumberFormat(Box<crate::runtime::intl::number_format::NumberFormatState>),
    DateTimeFormat(Box<crate::runtime::intl::date_time_format::DateTimeFormatState>),
    DurationFormat(Box<crate::runtime::intl::duration_format::DurationFormatState>),
    ModuleSource(crate::module::ModuleSourceData),
    Boxed(Value),
    Date(Cell<f64>),
    PlainDate(crate::runtime::builtins::temporal::PlainDate),
    ZonedDateTime(crate::runtime::builtins::temporal::ZonedDateTime),
    PlainMonthDay(crate::runtime::builtins::temporal::PlainMonthDay),
    PlainYearMonth(crate::runtime::builtins::temporal::PlainYearMonth),
    PlainDateTime(crate::runtime::builtins::temporal::PlainDateTime),
    PlainTime(crate::runtime::builtins::temporal::PlainTime),
    Instant(crate::runtime::builtins::temporal::Instant),
    Duration(crate::runtime::builtins::temporal::Duration),
    Proxy(crate::runtime::builtins::proxy::ProxyState),
    ShadowRealm(Rc<crate::runtime::execution::shadow_realm::ShadowRealm>),
    RawJson,
    ModuleNamespace,
    DeferredNamespace(crate::module::runtime::DeferredPlan),
    Arguments,
    FunctionPrototype,
    DisposableStack(DisposableStack),
    ArrayBuffer(ArrayBuffer),
    DataView(DataView),
    TypedArray(TypedArray),
    Collection(Collection),
    WeakCollection(crate::runtime::builtins::weak_collection::WeakCollection),
    WeakReference(RefCell<Option<crate::runtime::builtins::weak_collection::WeakKey>>),
    FinalizationRegistry(crate::runtime::builtins::finalization::Registry),
    CollectionCursor(RefCell<CollectionCursor>),
    Iterator(RefCell<BuiltinIterator>),
    Generator(Box<RefCell<GeneratorState>>),
    AsyncGenerator(Box<RefCell<AsyncGenerator>>),
}

#[derive(Clone)]
pub(super) enum Prototype {
    Object(Rc<Object>),
    Function(Rc<Function>),
    Array(Rc<Array>),
    /// A native callable's identity and its ordinary storage in this context.
    Native(NativeFunction, Rc<Object>),
    Promise(Rc<Promise>),
}

impl Prototype {
    pub(super) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Object(a), Self::Object(b)) => Rc::ptr_eq(a, b),
            (Self::Function(a), Self::Function(b)) => Rc::ptr_eq(a, b),
            (Self::Array(a), Self::Array(b)) => Rc::ptr_eq(a, b),
            (Self::Promise(a), Self::Promise(b)) => Rc::ptr_eq(a, b),
            (Self::Native(_, a), Self::Native(_, b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub(super) fn from_value(context: &Context, value: Value) -> super::Result<Option<Self>> {
        match value {
            Value::Object(object) => Ok(Some(Self::Object(object))),
            Value::Function(function) => Ok(Some(Self::Function(function))),
            Value::Array(array) => Ok(Some(Self::Array(array))),
            Value::Null => Ok(None),
            value if super::is_object(&value) => {
                super::unsupported("prototype of this object kind")
            }
            _ => context.type_error("prototype must be an object or null"),
        }
    }

    pub(super) fn backing(&self) -> Option<&Object> {
        match self {
            Self::Object(object) | Self::Native(_, object) => Some(object),
            Self::Function(function) => Some(&function.properties),
            Self::Promise(promise) => promise.backing().map(Rc::as_ref),
            Self::Array(_) => None,
        }
    }

    pub(super) fn prototype(&self) -> Option<Self> {
        match self {
            Self::Array(array) => array.prototype(),
            value => value.backing()?.prototype(),
        }
    }

    pub(super) fn own_property(&self, name: &str) -> Option<Property> {
        match self {
            Self::Array(array) => array.own_property(name),
            value => value.backing()?.own_property(name),
        }
    }

    pub(super) fn symbol_property(&self, symbol: &Symbol) -> Option<Property> {
        std::iter::successors(Some(self.clone()), Self::prototype).find_map(|parent| match parent {
            Self::Array(array) => array.own_symbol_property(symbol),
            parent => parent.backing()?.own_symbol_property(symbol),
        })
    }

    pub(super) fn property_key(&self, key: &PropertyKey) -> Option<Property> {
        match key {
            PropertyKey::String(name) => self.property(name),
            PropertyKey::Symbol(symbol) => self.symbol_property(symbol),
            PropertyKey::Utf16(_) => std::iter::successors(Some(self.clone()), Self::prototype)
                .find_map(|parent| parent.own_property_key(key)),
        }
    }

    pub(super) fn own_property_key(&self, key: &PropertyKey) -> Option<Property> {
        match key {
            PropertyKey::String(name) => self.own_property(name),
            PropertyKey::Symbol(symbol) => match self {
                Self::Array(array) => array.own_symbol_property(symbol),
                value => value.backing()?.own_symbol_property(symbol),
            },
            PropertyKey::Utf16(name) => match self {
                Self::Array(array) => array.own_named_property(key),
                value => value.backing()?.own_utf16_property(name),
            },
        }
    }

    pub(super) fn stops_property_lookup(&self, key: &PropertyKey) -> bool {
        self.own_property_key(key).is_some()
            // A typed array handles canonical numeric keys even when its
            // buffer is detached or the key is outside its current bounds.
            || matches!(key, PropertyKey::String(name) if self.typed_numeric_index(name).is_some())
    }

    pub(super) fn own_symbol_keys(&self) -> Vec<Value> {
        match self {
            Self::Array(array) => array.own_symbol_keys(false),
            value => value
                .backing()
                .map_or_else(Vec::new, |object| object.own_symbol_keys(false)),
        }
    }

    pub(super) fn own_keys(&self, enumerable: bool) -> Vec<Value> {
        match self {
            Self::Array(array) => array.own_keys(enumerable),
            value => value
                .backing()
                .map_or_else(Vec::new, |object| object.own_keys(enumerable)),
        }
    }

    pub(super) fn property(&self, name: &str) -> Option<Property> {
        for prototype in std::iter::successors(Some(self.clone()), Self::prototype) {
            let property = prototype.own_property(name);
            if property.is_some() || prototype.typed_numeric_index(name).is_some() {
                return property;
            }
        }
        None
    }

    fn typed_numeric_index(&self, name: &str) -> Option<(&TypedArray, f64)> {
        let view = self.backing()?.typed_array_state()?;
        Some((view, typed_array::numeric_index(name)?))
    }

    pub(super) fn numeric_assignment_target(&self, name: &str) -> Option<(Rc<Object>, f64)> {
        let index = typed_array::numeric_index(name)?;
        for prototype in std::iter::successors(Some(self.clone()), Self::prototype) {
            if let Self::Object(object) = &prototype
                && object.typed_array_state().is_some()
            {
                return Some((object.clone(), index));
            }
            if prototype.own_property(name).is_some() {
                break;
            }
        }
        None
    }

    pub(super) fn inherited_numeric_assignment(&self, name: &str) -> Option<bool> {
        let (object, index) = self.numeric_assignment_target(name)?;
        let view = object.typed_array_state().unwrap();
        if view.immutable() {
            return Some(false);
        }
        (!view.has_index(index)).then_some(true)
    }

    pub(super) fn trace_edge(&self) -> Option<Edge<'_>> {
        match self {
            Self::Object(object) | Self::Native(_, object) => Some(Edge::Object(object)),
            Self::Array(array) => Some(Edge::Array(array)),
            Self::Function(function) => Some(Edge::Function(function)),
            Self::Promise(promise) => Some(Edge::Promise(promise)),
        }
    }

    pub(super) fn into_value(self) -> Value {
        match self {
            Self::Object(object) => Value::Object(object),
            Self::Function(function) => Value::Function(function),
            Self::Array(array) => Value::Array(array),
            Self::Native(function, _) => Value::Native(function),
            Self::Promise(promise) => Value::Promise(promise),
        }
    }
}

#[derive(Clone)]
pub(super) struct PrivateKey(pub(super) Rc<()>);

impl PartialEq for PrivateKey {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PrivateKey {}

impl Hash for PrivateKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state);
    }
}

#[derive(Clone)]
pub(super) enum PrivateMember {
    Field(Value),
    Method(Value),
    Accessor {
        get: Option<Value>,
        set: Option<Value>,
    },
}

impl PrivateMember {
    pub(super) fn visit_heap_edges(&self, internal: bool, mut visitor: impl FnMut(Edge<'_>)) {
        match self {
            Self::Field(value) => {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            }
            Self::Method(method) if internal => {
                if let Some(edge) = Edge::from_value(method) {
                    visitor(edge);
                }
            }
            Self::Accessor { get, set } if internal => {
                for method in get.iter().chain(set.iter()) {
                    if let Some(edge) = Edge::from_value(method) {
                        visitor(edge);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) type PrivateMembers = HashMap<PrivateKey, PrivateMember>;

enum InstancePrivateMembers {
    Pair([Option<(PrivateKey, PrivateMember)>; 2]),
    Table(PrivateMembers),
}

impl InstancePrivateMembers {
    fn insert(&mut self, key: PrivateKey, member: PrivateMember) -> bool {
        match self {
            Self::Pair(slots) => {
                for slot in slots.iter_mut() {
                    match slot {
                        Some((existing, _)) if *existing == key => return false,
                        None => {
                            *slot = Some((key, member));
                            return true;
                        }
                        _ => {}
                    }
                }
                let mut entries = PrivateMembers::with_capacity(slots.len() + 1);
                entries.extend(slots.iter_mut().filter_map(Option::take));
                entries.insert(key, member);
                *self = Self::Table(entries);
                true
            }
            Self::Table(entries) => match entries.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert(member);
                    true
                }
                Entry::Occupied(_) => false,
            },
        }
    }

    fn get(&self, key: &PrivateKey) -> Option<&PrivateMember> {
        match self {
            Self::Pair(slots) => slots
                .iter()
                .flatten()
                .find_map(|(existing, member)| (existing == key).then_some(member)),
            Self::Table(entries) => entries.get(key),
        }
    }

    fn get_mut(&mut self, key: &PrivateKey) -> Option<&mut PrivateMember> {
        match self {
            Self::Pair(slots) => slots
                .iter_mut()
                .flatten()
                .find_map(|(existing, member)| (&*existing == key).then_some(member)),
            Self::Table(entries) => entries.get_mut(key),
        }
    }

    fn visit(&self, mut visitor: impl FnMut(&PrivateMember)) {
        match self {
            Self::Pair(slots) => {
                for (_, member) in slots.iter().flatten() {
                    visitor(member);
                }
            }
            Self::Table(entries) => {
                for member in entries.values() {
                    visitor(member);
                }
            }
        }
    }
}

const SMALL_PROPERTY_LIMIT: usize = 4;

enum Properties<K = Rc<str>> {
    Small(Vec<(K, Property)>),
    Large {
        order: Vec<K>,
        entries: HashMap<K, Property>,
    },
}

#[derive(Default)]
struct ExtraProperties {
    symbols: Properties<Symbol>,
    utf16: Option<Box<Utf16Properties>>,
}

impl ExtraProperties {
    fn get_mut(&mut self, key: &PropertyKey) -> Option<&mut Property> {
        match key {
            PropertyKey::Symbol(symbol) => self.symbols.get_mut(symbol),
            PropertyKey::Utf16(name) => self.utf16.as_mut()?.entries.get_mut(&**name),
            PropertyKey::String(_) => None,
        }
    }

    fn visit_values(&self, mut visit: impl FnMut(&Property)) {
        self.symbols.visit_values(&mut visit);
        if let Some(utf16) = &self.utf16 {
            utf16.entries.visit_values(&mut visit);
        }
    }
}

#[derive(Default)]
struct Utf16Properties {
    // Once a non-scalar name exists, retain insertion order across both
    // string tables. Array indices and symbols have their own ordering.
    order: Vec<PropertyKey>,
    entries: Properties<Rc<[u16]>>,
}

impl<K> Default for Properties<K> {
    fn default() -> Self {
        Self::Small(Vec::new())
    }
}

impl<K: Clone + Eq + Hash> Properties<K> {
    #[inline(always)]
    fn get<Q: Eq + Hash + ?Sized>(&self, name: &Q) -> Option<&Property>
    where
        K: Borrow<Q>,
    {
        match self {
            Self::Small(properties) => properties.iter().find_map(|(key, property)| {
                (<K as Borrow<Q>>::borrow(key) == name).then_some(property)
            }),
            Self::Large { entries, .. } => entries.get(name),
        }
    }

    fn get_mut<Q: Eq + Hash + ?Sized>(&mut self, name: &Q) -> Option<&mut Property>
    where
        K: Borrow<Q>,
    {
        match self {
            Self::Small(properties) => properties.iter_mut().find_map(|(key, property)| {
                (<K as Borrow<Q>>::borrow(key) == name).then_some(property)
            }),
            Self::Large { entries, .. } => entries.get_mut(name),
        }
    }

    fn insert(&mut self, name: K, value: Property) {
        match self {
            Self::Small(properties) => {
                if let Some((_, property)) = properties.iter_mut().find(|(key, _)| *key == name) {
                    *property = value;
                    return;
                }
                if properties.len() < SMALL_PROPERTY_LIMIT {
                    properties.push((name, value));
                    return;
                }
                let mut order = Vec::with_capacity(properties.len() + 1);
                let mut entries = HashMap::with_capacity(properties.len() + 1);
                for (key, property) in std::mem::take(properties) {
                    order.push(key.clone());
                    entries.insert(key, property);
                }
                order.push(name.clone());
                entries.insert(name, value);
                *self = Self::Large { order, entries };
            }
            Self::Large { order, entries } => match entries.entry(name) {
                Entry::Occupied(mut entry) => {
                    entry.insert(value);
                }
                Entry::Vacant(entry) => {
                    order.push(entry.key().clone());
                    entry.insert(value);
                }
            },
        }
    }

    fn delete<Q: Eq + Hash + ?Sized>(&mut self, name: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        if self
            .get(name)
            .is_some_and(|property| !property.configurable)
        {
            return false;
        }
        self.remove(name);
        true
    }

    fn remove<Q: Eq + Hash + ?Sized>(&mut self, name: &Q)
    where
        K: Borrow<Q>,
    {
        match self {
            Self::Small(properties) => {
                if let Some(index) = properties.iter().position(|(key, _)| key.borrow() == name) {
                    properties.remove(index);
                }
            }
            Self::Large { order, entries } => {
                if entries.remove(name).is_some() {
                    order.retain(|key| key.borrow() != name);
                }
            }
        }
    }

    fn visit_ordered(&self, mut visitor: impl FnMut(&K, &Property)) {
        match self {
            Self::Small(properties) => {
                for (name, property) in properties {
                    visitor(name, property);
                }
            }
            Self::Large { order, entries } => {
                for name in order {
                    visitor(
                        name,
                        &entries.get::<K>(name).expect("ordered property is present"),
                    );
                }
            }
        }
    }

    fn visit_owned_keys(&self, mut visitor: impl FnMut(&K)) {
        match self {
            Self::Small(properties) => {
                for (key, _) in properties {
                    visitor(key);
                }
            }
            Self::Large { order, entries } => {
                for key in order.iter().chain(entries.keys()) {
                    visitor(key);
                }
            }
        }
    }

    fn visit_values(&self, mut visitor: impl FnMut(&Property)) {
        match self {
            Self::Small(properties) => {
                for (_, property) in properties {
                    visitor(property);
                }
            }
            Self::Large { entries, .. } => {
                for property in entries.values() {
                    visitor(property);
                }
            }
        }
    }
}

struct DebugKeys<'a>(&'a Properties);

impl fmt::Debug for DebugKeys<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_list();
        match self.0 {
            Properties::Small(properties) => debug.entries(properties.iter().map(|(name, _)| name)),
            Properties::Large { order, .. } => debug.entries(order),
        };
        debug.finish()
    }
}

#[derive(Clone)]
pub(super) struct Property {
    pub(super) value: PropertyValue,
    pub(super) enumerable: bool,
    pub(super) writable: bool,
    pub(super) configurable: bool,
}

#[derive(Default)]
pub(super) struct PropertyDescriptor {
    pub(super) value: Option<Value>,
    pub(super) writable: Option<bool>,
    pub(super) enumerable: Option<bool>,
    pub(super) configurable: Option<bool>,
    pub(super) get: Option<Option<Value>>,
    pub(super) set: Option<Option<Value>>,
}

impl PropertyDescriptor {
    pub(super) fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub(super) fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

#[derive(Clone)]
pub(super) enum PropertyValue {
    Data(Value),
    ModuleBinding(crate::Env<Value>, Rc<str>),
    ModuleNamespace(Value),
    MappedParameter(ParameterSlot<Value>),
    // The initial prototype's constructor points back to the function.
    Constructor(Weak<Function>),
    RealmIntrinsic {
        bound: super::native::WeakNative,
        original: NativeFunction,
    },
    SelfReference(Weak<Object>),
    Accessor {
        get: Option<Value>,
        set: Option<Value>,
    },
}

pub(super) enum Assignment {
    Written,
    ReadOnly,
    Setter(Value, Value),
}

impl Property {
    pub(super) fn visit_heap_edges(&self, internal: bool, mut visitor: impl FnMut(Edge<'_>)) {
        let mut visit_value = |value: &Value| {
            if let Some(edge) = Edge::from_value(value) {
                visitor(edge);
            }
        };
        match &self.value {
            PropertyValue::Data(value) | PropertyValue::ModuleNamespace(value) => {
                visit_value(value)
            }
            PropertyValue::ModuleBinding(environment, _) if internal => {
                visitor(Edge::Environment(environment));
            }
            PropertyValue::MappedParameter(slot) if internal => visitor(Edge::Parameter(slot)),
            // A separately rooted call frame may share this storage.
            PropertyValue::MappedParameter(slot) if Rc::strong_count(slot) == 1 => {
                visit_value(&slot.as_ref().borrow());
            }
            PropertyValue::Accessor { get, set } if internal => {
                for value in get.iter().chain(set.iter()) {
                    visit_value(value);
                }
            }
            _ => {}
        }
    }

    pub(super) fn allows_update(&self, descriptor: &PropertyDescriptor) -> bool {
        if self.value.is_module_export() {
            return !descriptor.is_accessor()
                && descriptor.configurable != Some(true)
                && descriptor.enumerable != Some(false)
                && descriptor.writable != Some(false)
                && descriptor
                    .value
                    .as_ref()
                    .is_none_or(|new| crate::runtime::builtins::reflection::same_value(&self.value.inspect(), new));
        }
        if self.configurable {
            return true;
        }
        if descriptor.configurable == Some(true)
            || descriptor
                .enumerable
                .is_some_and(|enumerable| enumerable != self.enumerable)
        {
            return false;
        }
        match &self.value {
            PropertyValue::Accessor { get, set } => {
                !descriptor.is_data()
                    && descriptor
                        .get
                        .as_ref()
                        .is_none_or(|new| same_accessor(get, new))
                    && descriptor
                        .set
                        .as_ref()
                        .is_none_or(|new| same_accessor(set, new))
            }
            value => {
                !descriptor.is_accessor()
                    && (self.writable
                        || (descriptor.writable != Some(true)
                            && descriptor.value.as_ref().is_none_or(|new| {
                                crate::runtime::builtins::reflection::same_value(&value.inspect(), new)
                            })))
            }
        }
    }

    fn write_data(&mut self, value: Value) {
        if let PropertyValue::MappedParameter(slot) = &self.value {
            *slot.borrow_mut() = value;
        } else {
            self.value = PropertyValue::Data(value);
        }
    }

    pub(super) fn assign_read_only(&self, value: Value) -> Assignment {
        match &self.value {
            PropertyValue::Accessor { set: Some(set), .. } => {
                Assignment::Setter(set.clone(), value)
            }
            _ => Assignment::ReadOnly,
        }
    }
}

fn same_accessor(first: &Option<Value>, second: &Option<Value>) -> bool {
    match (first, second) {
        (None, None) => true,
        (Some(first), Some(second)) => crate::runtime::builtins::reflection::same_value(first, second),
        _ => false,
    }
}

impl PropertyValue {
    pub(super) fn is_module_export(&self) -> bool {
        matches!(self, Self::ModuleBinding(..) | Self::ModuleNamespace(_))
    }

    pub(super) fn inspect(&self) -> Value {
        match self {
            Self::Data(value) | Self::ModuleNamespace(value) => value.clone(),
            Self::ModuleBinding(env, name) => env
                .as_ref()
                .borrow()
                .initialized_local(name)
                .unwrap_or(Value::Undefined),
            Self::MappedParameter(value) => value.as_ref().borrow().clone(),
            Self::Constructor(function) => {
                function.upgrade().map_or(Value::Undefined, Value::Function)
            }
            Self::RealmIntrinsic { bound, original } => {
                Value::Native(bound.upgrade().unwrap_or_else(|| original.clone()))
            }
            Self::SelfReference(object) => object.upgrade().map_or(Value::Undefined, Value::Object),
            Self::Accessor { .. } => Value::Undefined,
        }
    }
}

impl fmt::Debug for Object {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Object")
            .field("own_keys", &DebugKeys(&self.own.borrow()))
            .finish_non_exhaustive()
    }
}

impl Object {
    pub(super) fn may_intercept_array_index(&self) -> bool {
        if self.internal.is_some() {
            return true;
        }
        let is_index = |name: &Rc<str>| array_index(name).is_some();
        match &*self.own.borrow() {
            Properties::Small(properties) => properties.iter().any(|(name, _)| is_index(name)),
            Properties::Large { order, .. } => order.iter().any(is_index),
        }
    }

    pub(super) fn regular_expression(
        prototype: Prototype,
        state: crate::runtime::builtins::regexp::RegExpState,
    ) -> Rc<Self> {
        let object = Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::RegExp(Box::new(state)))),
            false,
        );
        object.define_property(
            "lastIndex".into(),
            PropertyValue::Data(Value::Number(0.0)),
            false,
            true,
            false,
        );
        object
    }

    pub(super) fn collator(
        prototype: Prototype,
        state: crate::runtime::intl::intl_collator::CollatorState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Collator(state))),
            false,
        )
    }

    pub(super) fn collator_state(&self) -> Option<&crate::runtime::intl::intl_collator::CollatorState> {
        match self.internal.as_deref()? {
            InternalSlot::Collator(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn plural_rules(
        prototype: Prototype,
        state: crate::runtime::intl::intl_plural_rules::PluralRulesState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PluralRules(Box::new(state)))),
            false,
        )
    }

    pub(super) fn plural_rules_state(&self) -> Option<&crate::runtime::intl::intl_plural_rules::PluralRulesState> {
        match self.internal.as_deref()? {
            InternalSlot::PluralRules(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn list_format(
        prototype: Prototype,
        state: crate::runtime::intl::intl_list_format::ListFormatState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::ListFormat(Box::new(state)))),
            false,
        )
    }

    pub(super) fn list_format_state(&self) -> Option<&crate::runtime::intl::intl_list_format::ListFormatState> {
        match self.internal.as_deref()? {
            InternalSlot::ListFormat(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn number_format(
        prototype: Prototype,
        state: crate::runtime::intl::number_format::NumberFormatState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::NumberFormat(Box::new(state)))),
            false,
        )
    }

    pub(super) fn number_format_state(&self) -> Option<&crate::runtime::intl::number_format::NumberFormatState> {
        match self.internal.as_deref()? {
            InternalSlot::NumberFormat(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn date_time_format(
        prototype: Prototype,
        state: crate::runtime::intl::date_time_format::DateTimeFormatState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::DateTimeFormat(Box::new(state)))),
            false,
        )
    }

    pub(super) fn date_time_format_state(&self) -> Option<&crate::runtime::intl::date_time_format::DateTimeFormatState> {
        match self.internal.as_deref()? {
            InternalSlot::DateTimeFormat(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn duration_format(
        prototype: Prototype,
        state: crate::runtime::intl::duration_format::DurationFormatState,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::DurationFormat(Box::new(state)))),
            false,
        )
    }

    pub(super) fn duration_format_state(
        &self,
    ) -> Option<&crate::runtime::intl::duration_format::DurationFormatState> {
        match self.internal.as_deref()? {
            InternalSlot::DurationFormat(state) => Some(state),
            _ => None,
        }
    }

    fn intl_bound_function(&self) -> Option<&RefCell<Option<Value>>> {
        match self.internal.as_deref()? {
            InternalSlot::Collator(state) => Some(&state.bound_compare),
            InternalSlot::NumberFormat(state) => Some(&state.bound_format),
            InternalSlot::DateTimeFormat(state) => Some(&state.bound_format),
            _ => None,
        }
    }

    pub(super) fn regexp_state(&self) -> Option<&crate::runtime::builtins::regexp::RegExpState> {
        match self.internal.as_deref() {
            Some(InternalSlot::RegExp(state)) => Some(state),
            _ => None,
        }
    }

    pub(super) fn regexp_program(&self) -> Option<std::cell::Ref<'_, crate::regex::Regex>> {
        Some(self.regexp_state()?.program.borrow())
    }
    pub(super) fn new(prototype: Option<Rc<Self>>) -> Rc<Self> {
        Self::with_prototype(prototype.map(Prototype::Object))
    }

    pub(super) fn with_prototype(prototype: Option<Prototype>) -> Rc<Self> {
        Self::allocate(prototype, None, false)
    }

    pub(super) fn error(prototype: Prototype, stack: String) -> Rc<Self> {
        Self::allocate(Some(prototype), Some(Box::new(InternalSlot::Error(stack))), false)
    }

    pub(super) fn is_error(&self) -> bool {
        self.error_stack().is_some()
    }

    pub(super) fn error_stack(&self) -> Option<&str> {
        match self.internal.as_deref() {
            Some(InternalSlot::Error(stack)) => Some(stack),
            _ => None,
        }
    }

    pub(super) fn root_prototype() -> Rc<Self> {
        Self::allocate(None, None, true)
    }

    pub(super) fn boxed(prototype: Rc<Self>, value: Value) -> Rc<Self> {
        Self::allocate(
            Some(Prototype::Object(prototype)),
            Some(Box::new(InternalSlot::Boxed(value))),
            false,
        )
    }

    pub(super) fn duration(prototype: Prototype, duration: crate::runtime::builtins::temporal::Duration) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Duration(duration))),
            false,
        )
    }

    pub(super) fn duration_state(&self) -> Option<&crate::runtime::builtins::temporal::Duration> {
        match self.internal.as_deref()? {
            InternalSlot::Duration(duration) => Some(duration),
            _ => None,
        }
    }

    pub(super) fn instant(prototype: Prototype, instant: crate::runtime::builtins::temporal::Instant) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Instant(instant))),
            false,
        )
    }

    pub(super) fn instant_state(&self) -> Option<&crate::runtime::builtins::temporal::Instant> {
        match self.internal.as_deref()? {
            InternalSlot::Instant(instant) => Some(instant),
            _ => None,
        }
    }

    pub(super) fn plain_time(prototype: Prototype, time: crate::runtime::builtins::temporal::PlainTime) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PlainTime(time))),
            false,
        )
    }

    pub(super) fn plain_time_state(&self) -> Option<&crate::runtime::builtins::temporal::PlainTime> {
        match self.internal.as_deref()? {
            InternalSlot::PlainTime(time) => Some(time),
            _ => None,
        }
    }

    pub(super) fn plain_date(prototype: Prototype, date: crate::runtime::builtins::temporal::PlainDate) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PlainDate(date))),
            false,
        )
    }

    pub(super) fn plain_date_state(&self) -> Option<&crate::runtime::builtins::temporal::PlainDate> {
        match self.internal.as_deref()? {
            InternalSlot::PlainDate(date) => Some(date),
            _ => None,
        }
    }

    pub(super) fn zoned_date_time(prototype: Prototype, date: crate::runtime::builtins::temporal::ZonedDateTime) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::ZonedDateTime(date))),
            false,
        )
    }

    pub(super) fn zoned_date_time_state(&self) -> Option<&crate::runtime::builtins::temporal::ZonedDateTime> {
        match self.internal.as_deref()? {
            InternalSlot::ZonedDateTime(date) => Some(date),
            _ => None,
        }
    }

    pub(super) fn plain_month_day(prototype: Prototype, date: crate::runtime::builtins::temporal::PlainMonthDay) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PlainMonthDay(date))),
            false,
        )
    }

    pub(super) fn plain_month_day_state(&self) -> Option<&crate::runtime::builtins::temporal::PlainMonthDay> {
        match self.internal.as_deref()? {
            InternalSlot::PlainMonthDay(date) => Some(date),
            _ => None,
        }
    }

    pub(super) fn plain_year_month(prototype: Prototype, date: crate::runtime::builtins::temporal::PlainYearMonth) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PlainYearMonth(date))),
            false,
        )
    }

    pub(super) fn plain_year_month_state(&self) -> Option<&crate::runtime::builtins::temporal::PlainYearMonth> {
        match self.internal.as_deref()? {
            InternalSlot::PlainYearMonth(date) => Some(date),
            _ => None,
        }
    }

    pub(super) fn plain_date_time(
        prototype: Prototype,
        date: crate::runtime::builtins::temporal::PlainDateTime,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::PlainDateTime(date))),
            false,
        )
    }

    pub(super) fn plain_date_time_state(&self) -> Option<&crate::runtime::builtins::temporal::PlainDateTime> {
        match self.internal.as_deref()? {
            InternalSlot::PlainDateTime(date) => Some(date),
            _ => None,
        }
    }

    pub(super) fn date(prototype: Prototype, value: f64) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Date(Cell::new(value)))),
            false,
        )
    }

    pub(super) fn date_value(&self) -> Option<&Cell<f64>> {
        match self.internal.as_deref()? {
            InternalSlot::Date(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn proxy(state: crate::runtime::builtins::proxy::ProxyState) -> Rc<Self> {
        Self::allocate(None, Some(Box::new(InternalSlot::Proxy(state))), false)
    }

    pub(super) fn proxy_state(&self) -> Option<&crate::runtime::builtins::proxy::ProxyState> {
        match self.internal.as_deref()? {
            InternalSlot::Proxy(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn new_shadow_realm(
        prototype: Prototype,
        state: Rc<crate::runtime::execution::shadow_realm::ShadowRealm>,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::ShadowRealm(state))),
            false,
        )
    }

    pub(super) fn shadow_realm(&self) -> Option<&Rc<crate::runtime::execution::shadow_realm::ShadowRealm>> {
        match self.internal.as_deref()? {
            InternalSlot::ShadowRealm(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn raw_json(text: Value) -> Rc<Self> {
        let object = Self::allocate(None, Some(Box::new(InternalSlot::RawJson)), false);
        object.define_frozen("rawJSON".into(), text, true);
        object.prevent_extensions();
        object
    }

    pub(super) fn module_source(
        prototype: Rc<Self>,
        source: crate::module::ModuleSourceData,
    ) -> Rc<Self> {
        Self::allocate(
            Some(Prototype::Object(prototype)),
            Some(Box::new(InternalSlot::ModuleSource(source))),
            false,
        )
    }

    /// Return the host payload if this is a module-source object.
    pub fn module_source_data(&self) -> Option<&crate::module::ModuleSourceData> {
        match self.internal.as_deref()? {
            InternalSlot::ModuleSource(source) => Some(source),
            _ => None,
        }
    }

    pub(super) fn is_raw_json(&self) -> bool {
        matches!(self.internal.as_deref(), Some(InternalSlot::RawJson))
    }

    pub(crate) fn module_namespace(plan: Option<crate::module::runtime::DeferredPlan>) -> Rc<Self> {
        let tag = if plan.is_some() {
            "Deferred Module"
        } else {
            "Module"
        };
        let internal = plan.map_or(
            InternalSlot::ModuleNamespace,
            InternalSlot::DeferredNamespace,
        );
        let object = Self::allocate(None, Some(Box::new(internal)), false);
        object.apply_symbol_descriptor(
            Symbol::to_string_tag(),
            PropertyDescriptor {
                value: Some(Value::String(tag.into())),
                ..Default::default()
            },
            true,
        );
        object.prevent_extensions();
        object
    }

    pub(crate) fn define_module_binding(
        &self,
        name: Rc<str>,
        env: crate::Env<Value>,
        local: Rc<str>,
    ) {
        self.define_property(
            name,
            PropertyValue::ModuleBinding(env, local),
            true,
            false,
            false,
        );
    }

    pub(crate) fn define_module_namespace(&self, name: Rc<str>, namespace: Value) {
        self.define_property(
            name,
            PropertyValue::ModuleNamespace(namespace),
            true,
            false,
            false,
        );
    }

    pub(super) fn is_module_namespace(&self) -> bool {
        matches!(
            self.internal.as_deref(),
            Some(InternalSlot::ModuleNamespace | InternalSlot::DeferredNamespace(_))
        )
    }

    pub(super) fn deferred_namespace(&self) -> Option<&crate::module::runtime::DeferredPlan> {
        match self.internal.as_deref()? {
            InternalSlot::DeferredNamespace(plan) => Some(plan),
            _ => None,
        }
    }

    pub(super) fn deferred_trigger(&self, key: &PropertyKey) -> bool {
        self.deferred_namespace().is_some()
            && match key {
                PropertyKey::Symbol(_) => false,
                PropertyKey::String(name) => name.as_ref() != "then",
                PropertyKey::Utf16(_) => true,
            }
    }

    pub(super) fn arguments(prototype: Rc<Self>) -> Rc<Self> {
        Self::allocate(
            Some(Prototype::Object(prototype)),
            Some(Box::new(InternalSlot::Arguments)),
            false,
        )
    }

    pub(super) fn is_arguments(&self) -> bool {
        matches!(self.internal.as_deref(), Some(InternalSlot::Arguments))
    }

    pub(super) fn function_prototype(prototype: Rc<Self>) -> Rc<Self> {
        Self::allocate(
            Some(Prototype::Object(prototype)),
            Some(Box::new(InternalSlot::FunctionPrototype)),
            false,
        )
    }

    pub(super) fn is_function_prototype(&self) -> bool {
        matches!(self.internal.as_deref(), Some(InternalSlot::FunctionPrototype))
    }

    pub(super) fn boxed_value(&self) -> Option<&Value> {
        match self.internal.as_deref()? {
            InternalSlot::Boxed(value) => Some(value),
            _ => None,
        }
    }

    pub(super) fn iterator(prototype: Rc<Self>, state: BuiltinIterator) -> Rc<Self> {
        Self::allocate(
            Some(Prototype::Object(prototype)),
            Some(Box::new(InternalSlot::Iterator(RefCell::new(state)))),
            false,
        )
    }

    pub(super) fn generator(prototype: Prototype, state: GeneratorState) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Generator(Box::new(RefCell::new(
                state,
            ))))),
            false,
        )
    }

    pub(super) fn async_generator(prototype: Prototype, state: AsyncGenerator) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::AsyncGenerator(Box::new(
                RefCell::new(state),
            )))),
            false,
        )
    }

    pub(super) fn disposable_stack(prototype: Prototype, state: DisposableStack) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::DisposableStack(state))),
            false,
        )
    }

    pub(super) fn typed_array(prototype: Prototype, view: TypedArray) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::TypedArray(view))),
            false,
        )
    }

    pub(super) fn typed_array_state(&self) -> Option<&TypedArray> {
        match self.internal.as_deref()? {
            InternalSlot::TypedArray(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn data_view(prototype: Prototype, view: DataView) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::DataView(view))),
            false,
        )
    }

    pub(super) fn data_view_state(&self) -> Option<&DataView> {
        match self.internal.as_deref()? {
            InternalSlot::DataView(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn viewed_array_buffer(&self) -> Option<&RefCell<Option<Rc<Object>>>> {
        match self.internal.as_deref()? {
            InternalSlot::DataView(view) => Some(&view.buffer),
            InternalSlot::TypedArray(view) => Some(&view.buffer),
            _ => None,
        }
    }

    pub(super) fn array_buffer(prototype: Prototype, state: ArrayBuffer) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::ArrayBuffer(state))),
            false,
        )
    }

    pub(super) fn array_buffer_state(&self) -> Option<&ArrayBuffer> {
        match self.internal.as_deref()? {
            InternalSlot::ArrayBuffer(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn collection(prototype: Prototype, state: Collection) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::Collection(state))),
            false,
        )
    }

    pub(super) fn finalization_registry(
        prototype: Prototype,
        state: crate::runtime::builtins::finalization::Registry,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::FinalizationRegistry(state))),
            false,
        )
    }

    pub(super) fn finalization_registry_state(&self) -> Option<&crate::runtime::builtins::finalization::Registry> {
        match self.internal.as_deref()? {
            InternalSlot::FinalizationRegistry(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn weak_reference(
        prototype: Prototype,
        key: crate::runtime::builtins::weak_collection::WeakKey,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::WeakReference(RefCell::new(Some(
                key,
            ))))),
            false,
        )
    }

    pub(super) fn weak_reference_target(
        &self,
    ) -> Option<&RefCell<Option<crate::runtime::builtins::weak_collection::WeakKey>>> {
        match self.internal.as_deref()? {
            InternalSlot::WeakReference(target) => Some(target),
            _ => None,
        }
    }

    pub(super) fn weak_collection(
        prototype: Prototype,
        state: crate::runtime::builtins::weak_collection::WeakCollection,
    ) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::WeakCollection(state))),
            false,
        )
    }

    pub(super) fn weak_collection_state(&self) -> Option<&crate::runtime::builtins::weak_collection::WeakCollection> {
        match self.internal.as_deref()? {
            InternalSlot::WeakCollection(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn collection_iterator(prototype: Prototype, state: CollectionCursor) -> Rc<Self> {
        Self::allocate(
            Some(prototype),
            Some(Box::new(InternalSlot::CollectionCursor(RefCell::new(
                state,
            )))),
            false,
        )
    }

    pub(super) fn collection_state(&self) -> Option<&Collection> {
        match self.internal.as_deref()? {
            InternalSlot::Collection(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn collection_cursor(&self) -> Option<&RefCell<CollectionCursor>> {
        match self.internal.as_deref()? {
            InternalSlot::CollectionCursor(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn disposable_stack_state(&self) -> Option<&DisposableStack> {
        match self.internal.as_deref()? {
            InternalSlot::DisposableStack(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn async_generator_state(&self) -> Option<&RefCell<AsyncGenerator>> {
        match self.internal.as_deref()? {
            InternalSlot::AsyncGenerator(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn generator_state(&self) -> Option<&RefCell<GeneratorState>> {
        match self.internal.as_deref()? {
            InternalSlot::Generator(state) => Some(state),
            _ => None,
        }
    }

    pub(super) fn iterator_state(&self) -> Option<&RefCell<BuiltinIterator>> {
        match self.internal.as_deref()? {
            InternalSlot::Iterator(state) => Some(state),
            _ => None,
        }
    }

    fn allocate(
        prototype: Option<Prototype>,
        internal: Option<Box<InternalSlot>>,
        immutable_prototype: bool,
    ) -> Rc<Self> {
        let object = Rc::new(Self {
            own: RefCell::default(),
            extra_properties: OnceCell::new(),
            prototype: RefCell::new(prototype),
            private_members: RefCell::new(None),
            internal,
            immutable_prototype,
            extensible: Cell::new(true),
        });
        #[cfg(feature = "heap-allocation-counts")]
        crate::memory::record_object();
        object
    }

    pub(super) fn add_private(&self, key: PrivateKey, member: PrivateMember) -> bool {
        let mut storage = self.private_members.borrow_mut();
        if let Some(storage) = storage.as_deref_mut() {
            storage.insert(key, member)
        } else {
            *storage = Some(Box::new(InstancePrivateMembers::Pair([
                Some((key, member)),
                None,
            ])));
            true
        }
    }

    pub(super) fn private_member(&self, key: &PrivateKey) -> Option<PrivateMember> {
        self.private_members.borrow().as_ref()?.get(key).cloned()
    }

    pub(super) fn has_private(&self, key: &PrivateKey) -> bool {
        self.private_members
            .borrow()
            .as_ref()
            .is_some_and(|members| members.get(key).is_some())
    }

    pub(super) fn assign_private(&self, key: &PrivateKey, value: Value) -> Option<Assignment> {
        let mut members = self.private_members.borrow_mut();
        Some(match members.as_mut()?.get_mut(key)? {
            PrivateMember::Field(field) => {
                *field = value;
                Assignment::Written
            }
            PrivateMember::Accessor { set: Some(set), .. } => {
                Assignment::Setter(set.clone(), value)
            }
            _ => Assignment::ReadOnly,
        })
    }

    pub(super) fn map_argument(&self, index: Rc<str>, slot: ParameterSlot<Value>) {
        self.define_property(
            index,
            PropertyValue::MappedParameter(slot),
            true,
            true,
            true,
        );
    }

    pub(super) fn define(&self, name: Rc<str>, value: Value, enumerable: bool) {
        self.define_property(name, PropertyValue::Data(value), enumerable, true, true);
    }

    pub(super) fn define_self_reference(self: &Rc<Self>, name: Rc<str>) {
        self.define_property(
            name,
            PropertyValue::SelfReference(Rc::downgrade(self)),
            false,
            true,
            true,
        );
    }

    pub(super) fn define_read_only(&self, name: Rc<str>, value: Value) {
        self.define_property(name, PropertyValue::Data(value), false, false, true);
    }

    pub(super) fn define_frozen(&self, name: Rc<str>, value: Value, enumerable: bool) {
        self.define_property(name, PropertyValue::Data(value), enumerable, false, false);
    }

    pub(super) fn define_function_prototype(&self, value: Value, writable: bool) {
        self.define_property(
            "prototype".into(),
            PropertyValue::Data(value),
            false,
            writable,
            false,
        );
    }

    pub(super) fn define_constructor(&self, function: Weak<Function>) {
        self.define_property(
            "constructor".into(),
            PropertyValue::Constructor(function),
            false,
            true,
            true,
        );
    }

    pub(super) fn define_realm_intrinsic(&self, name: Rc<str>, value: &Value) {
        let Value::Native(function) = value else {
            unreachable!("native intrinsic property")
        };
        let binding = function.realm_builtin_binding().expect("realm intrinsic");
        self.define_property(
            name,
            PropertyValue::RealmIntrinsic {
                // The context owns this binding. Its backing references the
                // realm's prototypes and must not root a detached graph.
                bound: function.downgrade(),
                original: binding.callable.clone(),
            },
            false,
            true,
            true,
        );
    }

    pub(super) fn define_accessor(
        &self,
        name: Rc<str>,
        function: Value,
        getter: bool,
        enumerable: bool,
    ) {
        let (mut get, mut set) = match self.own.borrow().get(&name) {
            Some(Property {
                value: PropertyValue::Accessor { get, set },
                ..
            }) => (get.clone(), set.clone()),
            _ => (None, None),
        };
        if getter {
            get = Some(function);
        } else {
            set = Some(function);
        }
        self.define_property(
            name,
            PropertyValue::Accessor { get, set },
            enumerable,
            false,
            true,
        );
    }

    fn define_property(
        &self,
        name: Rc<str>,
        value: PropertyValue,
        enumerable: bool,
        writable: bool,
        configurable: bool,
    ) {
        self.insert_string_property(
            &mut self.own.borrow_mut(),
            name,
            Property {
                value,
                enumerable,
                writable,
                configurable,
            },
        );
    }

    #[inline]
    fn insert_string_property(&self, own: &mut Properties, name: Rc<str>, property: Property) {
        if let Some(extra) = self.extra_properties.get()
            && let Some(utf16) = extra.borrow_mut().utf16.as_mut()
            && own.get(&name).is_none()
        {
            utf16.order.push(PropertyKey::String(name.clone()));
        }
        own.insert(name, property);
    }

    fn insert_utf16_property(&self, name: Rc<[u16]>, property: Property) {
        let mut extra = self.extra_properties.get_or_init(Box::default).borrow_mut();
        let utf16 = extra.utf16.get_or_insert_with(|| {
            let mut utf16 = Box::<Utf16Properties>::default();
            self.own.borrow().visit_ordered(|name, _| {
                utf16.order.push(PropertyKey::String(name.clone()));
            });
            utf16
        });
        if utf16.entries.get(&name).is_none() {
            utf16.order.push(PropertyKey::Utf16(name.clone()));
        }
        utf16.entries.insert(name, property);
    }

    pub(super) fn set(&self, name: Rc<str>, value: Value) {
        let mut own = self.own.borrow_mut();
        if let Some(property) = own.get_mut(&name) {
            property.write_data(value);
            return;
        }
        self.insert_string_property(
            &mut own,
            name,
            Property {
                value: PropertyValue::Data(value),
                enumerable: true,
                writable: true,
                configurable: true,
            },
        );
    }

    pub(super) fn assign(&self, name: &Rc<str>, value: Value) -> Assignment {
        let mut own = self.own.borrow_mut();
        if let Some(property) = own.get_mut(name) {
            if property.writable {
                property.write_data(value);
                return Assignment::Written;
            }
            return property.assign_read_only(value);
        }
        if let Some(inherited) = self
            .prototype
            .borrow()
            .as_ref()
            .and_then(|prototype| prototype.property(name))
        {
            if !inherited.writable {
                return inherited.assign_read_only(value);
            }
        }
        if !self.is_extensible() {
            return Assignment::ReadOnly;
        }
        self.insert_string_property(
            &mut own,
            name.clone(),
            Property {
                value: PropertyValue::Data(value),
                enumerable: true,
                writable: true,
                configurable: true,
            },
        );
        Assignment::Written
    }

    /// Inspect a property through the prototype chain without executing code.
    /// Accessors and properties set to undefined return `Some(Value::Undefined)`.
    pub fn get(&self, name: &str) -> Option<Value> {
        self.property(name).map(|property| property.value.inspect())
    }

    pub(super) fn property(&self, name: &str) -> Option<Property> {
        if let Some(view) = self.typed_array_state()
            && let Some(index) = typed_array::numeric_index(name)
        {
            return view.property(index);
        }
        self.own_property(name)
            .or_else(|| self.prototype()?.property(name))
    }

    pub(super) fn own_property(&self, name: &str) -> Option<Property> {
        if let Some(view) = self.typed_array_state()
            && let Some(index) = typed_array::numeric_index(name)
        {
            return view.property(index);
        }
        self.own.borrow().get(name).cloned()
    }

    pub(super) fn inherited_numeric_assignment(&self, name: &str) -> Option<bool> {
        typed_array::numeric_index(name)?;
        if self.own_property(name).is_some() {
            return None;
        }
        self.prototype()?.inherited_numeric_assignment(name)
    }

    pub(super) fn delete_own_property(&self, key: &PropertyKey) -> bool {
        match key {
            PropertyKey::String(name) => {
                if let Some(view) = self.typed_array_state()
                    && let Some(index) = typed_array::numeric_index(name)
                {
                    return !view.has_index(index);
                }
                let deleted = self.own.borrow_mut().delete(&**name);
                if deleted
                    && let Some(extra) = self.extra_properties.get()
                    && let Some(utf16) = extra.borrow_mut().utf16.as_mut()
                {
                    utf16.order.retain(|entry| entry != key);
                }
                deleted
            }
            PropertyKey::Utf16(name) => self.extra_properties.get().is_none_or(|extra| {
                extra.borrow_mut().utf16.as_mut().is_none_or(|utf16| {
                    let deleted = utf16.entries.delete(&**name);
                    if deleted {
                        utf16.order.retain(|entry| entry != key);
                    }
                    deleted
                })
            }),
            PropertyKey::Symbol(symbol) => self
                .extra_properties
                .get()
                .is_none_or(|extra| extra.borrow_mut().symbols.delete(symbol)),
        }
    }

    pub(super) fn own_property_key(&self, key: &PropertyKey) -> Option<Property> {
        match key {
            PropertyKey::String(name) => self.own_property(name),
            PropertyKey::Utf16(name) => self.own_utf16_property(name),
            PropertyKey::Symbol(symbol) => self.own_symbol_property(symbol),
        }
    }

    pub(super) fn own_symbol_property(&self, symbol: &Symbol) -> Option<Property> {
        self.extra_properties
            .get()?
            .as_ref()
            .borrow()
            .symbols
            .get(symbol)
            .cloned()
    }

    fn own_utf16_property(&self, name: &[u16]) -> Option<Property> {
        self.extra_properties
            .get()?
            .as_ref()
            .borrow()
            .utf16
            .as_ref()?
            .entries
            .get(name)
            .cloned()
    }

    pub(super) fn symbol_property(&self, symbol: &Symbol) -> Option<Property> {
        self.own_symbol_property(symbol)
            .or_else(|| self.prototype()?.symbol_property(symbol))
    }

    pub(super) fn own_symbol_keys(&self, enumerable: bool) -> Vec<Value> {
        let mut keys = Vec::new();
        if let Some(extra) = self.extra_properties.get() {
            extra
                .as_ref()
                .borrow()
                .symbols
                .visit_ordered(|symbol, property| {
                    if !enumerable || property.enumerable {
                        keys.push(Value::Symbol(symbol.clone()));
                    }
                });
        }
        keys
    }

    pub(super) fn define_key(&self, key: PropertyKey, value: Value, enumerable: bool) {
        match key {
            PropertyKey::String(name) => self.define(name, value, enumerable),
            PropertyKey::Symbol(symbol) => self.define_symbol(symbol, value, enumerable),
            PropertyKey::Utf16(name) => self.insert_utf16_property(
                name,
                Property {
                    value: PropertyValue::Data(value),
                    enumerable,
                    writable: true,
                    configurable: true,
                },
            ),
        }
    }

    pub(super) fn define_symbol(&self, symbol: Symbol, value: Value, enumerable: bool) {
        self.extra_properties
            .get_or_init(Box::default)
            .borrow_mut()
            .symbols
            .insert(
                symbol,
                Property {
                    value: PropertyValue::Data(value),
                    enumerable,
                    writable: true,
                    configurable: true,
                },
            );
    }

    pub(super) fn define_accessor_key(
        &self,
        key: PropertyKey,
        function: Value,
        getter: bool,
        enumerable: bool,
    ) {
        match key {
            PropertyKey::String(name) => self.define_accessor(name, function, getter, enumerable),
            key => {
                let (mut get, mut set) =
                    match self.own_property_key(&key).map(|property| property.value) {
                        Some(PropertyValue::Accessor { get, set }) => (get, set),
                        _ => (None, None),
                    };
                if getter {
                    get = Some(function);
                } else {
                    set = Some(function);
                }
                let property = Property {
                    value: PropertyValue::Accessor { get, set },
                    enumerable,
                    writable: false,
                    configurable: true,
                };
                match key {
                    PropertyKey::Symbol(symbol) => self
                        .extra_properties
                        .get_or_init(Box::default)
                        .borrow_mut()
                        .symbols
                        .insert(symbol, property),
                    PropertyKey::Utf16(name) => self.insert_utf16_property(name, property),
                    PropertyKey::String(_) => unreachable!("scalar accessor is handled above"),
                }
            }
        }
    }

    pub(super) fn assign_extra(
        &self,
        key: &PropertyKey,
        value: Value,
        prototype: Option<Prototype>,
        extensible: bool,
    ) -> Assignment {
        if let Some(extra) = self.extra_properties.get()
            && let Some(property) = extra.borrow_mut().get_mut(key)
        {
            if property.writable {
                property.write_data(value);
                return Assignment::Written;
            }
            return property.assign_read_only(value);
        }
        if let Some(inherited) = prototype.and_then(|parent| parent.property_key(key))
            && !inherited.writable
        {
            return inherited.assign_read_only(value);
        }
        if !extensible {
            return Assignment::ReadOnly;
        }
        self.define_key(key.clone(), value, true);
        Assignment::Written
    }

    pub(super) fn apply_descriptor_key(
        &self,
        key: PropertyKey,
        descriptor: PropertyDescriptor,
    ) -> bool {
        match key {
            PropertyKey::String(name) => self.apply_descriptor(name, descriptor),
            PropertyKey::Utf16(name) => {
                self.apply_utf16_descriptor(name, descriptor, self.is_extensible())
            }
            PropertyKey::Symbol(symbol) => {
                self.apply_symbol_descriptor(symbol, descriptor, self.is_extensible())
            }
        }
    }

    pub(super) fn apply_symbol_descriptor(
        &self,
        symbol: Symbol,
        descriptor: PropertyDescriptor,
        extensible: bool,
    ) -> bool {
        let mut extra = self.extra_properties.get_or_init(Box::default).borrow_mut();
        let symbols = &mut extra.symbols;
        let Some(property) = Self::updated_property(symbols.get(&symbol), descriptor, extensible)
        else {
            return false;
        };
        symbols.insert(symbol, property);
        true
    }

    pub(super) fn apply_utf16_descriptor(
        &self,
        name: Rc<[u16]>,
        descriptor: PropertyDescriptor,
        extensible: bool,
    ) -> bool {
        let existing = self.own_utf16_property(&name);
        let Some(property) = Self::updated_property(existing.as_ref(), descriptor, extensible)
        else {
            return false;
        };
        self.insert_utf16_property(name, property);
        true
    }

    pub(super) fn apply_descriptor(&self, name: Rc<str>, descriptor: PropertyDescriptor) -> bool {
        self.apply_string_descriptor(name, descriptor, self.is_extensible())
    }

    pub(super) fn apply_string_descriptor(
        &self,
        name: Rc<str>,
        descriptor: PropertyDescriptor,
        extensible: bool,
    ) -> bool {
        let mut own = self.own.borrow_mut();
        let Some(property) = Self::updated_property(own.get(&name), descriptor, extensible) else {
            return false;
        };
        self.insert_string_property(&mut own, name, property);
        true
    }

    pub(super) fn updated_property(
        existing: Option<&Property>,
        descriptor: PropertyDescriptor,
        extensible: bool,
    ) -> Option<Property> {
        if existing.is_none() && !extensible {
            return None;
        }
        if existing.is_some_and(|property| !property.allows_update(&descriptor)) {
            return None;
        }
        if let Some(property) = existing
            && property.value.is_module_export()
        {
            return Some(property.clone());
        }
        let mut property = existing.cloned().unwrap_or(Property {
            value: PropertyValue::Data(Value::Undefined),
            writable: false,
            enumerable: false,
            configurable: false,
        });
        match &mut property.value {
            PropertyValue::Accessor { .. } if descriptor.is_data() => {
                property.value = PropertyValue::Data(Value::Undefined);
                property.writable = false;
            }
            PropertyValue::Accessor { .. } => {}
            _ if descriptor.is_accessor() => {
                property.value = PropertyValue::Accessor {
                    get: None,
                    set: None,
                };
                property.writable = false;
            }
            _ => {}
        }
        match &mut property.value {
            PropertyValue::Accessor { get, set } => {
                if let Some(updated) = descriptor.get {
                    *get = updated;
                }
                if let Some(updated) = descriptor.set {
                    *set = updated;
                }
            }
            stored => {
                if let Some(value) = descriptor.value {
                    if !matches!(
                        stored,
                        PropertyValue::Constructor(_)
                            | PropertyValue::RealmIntrinsic { .. }
                            | PropertyValue::SelfReference(_)
                    ) || !crate::runtime::builtins::reflection::same_value(&stored.inspect(), &value)
                    {
                        if let PropertyValue::MappedParameter(slot) = stored {
                            *slot.borrow_mut() = value;
                        } else {
                            *stored = PropertyValue::Data(value);
                        }
                    }
                }
                property.writable = descriptor.writable.unwrap_or(property.writable);
                if !property.writable
                    && let PropertyValue::MappedParameter(slot) = stored
                {
                    let value = slot.as_ref().borrow().clone();
                    *stored = PropertyValue::Data(value);
                }
            }
        }
        property.enumerable = descriptor.enumerable.unwrap_or(property.enumerable);
        property.configurable = descriptor.configurable.unwrap_or(property.configurable);
        Some(property)
    }

    pub(super) fn prototype(&self) -> Option<Prototype> {
        self.prototype.borrow().clone()
    }

    pub(super) fn is_extensible(&self) -> bool {
        self.extensible.get()
    }

    pub(super) fn prevent_extensions(&self) {
        self.extensible.set(false);
    }

    pub(super) fn set_prototype(&self, prototype: Option<Prototype>) -> bool {
        if self.immutable_prototype {
            return prototype.is_none();
        }
        if !self.is_extensible() {
            return match (self.prototype.borrow().as_ref(), &prototype) {
                (None, None) => true,
                (Some(current), Some(proposed)) => current.same(proposed),
                _ => false,
            };
        }
        if std::iter::successors(prototype.clone(), Prototype::prototype).any(|parent| {
            parent
                .backing()
                .is_some_and(|object| std::ptr::eq(object, self))
        }) {
            return false;
        }
        *self.prototype.borrow_mut() = prototype;
        true
    }

    pub(super) fn prototype_chain(&self) -> impl Iterator<Item = Prototype> {
        std::iter::successors(self.prototype(), Prototype::prototype)
    }

    pub(super) fn visit_data_values(&self, mut visit: impl FnMut(&Value)) {
        let mut property = |property: &Property| {
            if let PropertyValue::Data(value) | PropertyValue::ModuleNamespace(value) =
                &property.value
            {
                visit(value);
            }
        };
        self.own.borrow().visit_values(&mut property);
        if let Some(extra) = self.extra_properties.get() {
            extra.as_ref().borrow().visit_values(&mut property);
        }
    }

    pub(super) fn visit_edges(&self, internal: bool, mut visitor: impl FnMut(Edge<'_>)) {
        if let Some(edge) = self
            .prototype
            .borrow()
            .as_ref()
            .and_then(Prototype::trace_edge)
        {
            visitor(edge);
        }
        let mut visit_property =
            |property: &Property| property.visit_heap_edges(internal, &mut visitor);
        self.own.borrow().visit_values(&mut visit_property);
        if let Some(extra) = self.extra_properties.get() {
            let extra = extra.as_ref().borrow();
            extra.visit_values(&mut visit_property);
            if internal {
                extra
                    .symbols
                    .visit_owned_keys(|key| visitor(Edge::Symbol(key)));
            }
        }
        if internal && let Some(edge) = self.boxed_value().and_then(Edge::from_value) {
            visitor(edge);
        }
        if internal
            && let Some(function) = self.intl_bound_function()
            && let Some(edge) = function.borrow().as_ref().and_then(Edge::from_value)
        {
            visitor(edge);
        }
        if let Some(state) = self.iterator_state() {
            state.borrow().visit_values(|value| {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            });
        }
        if let Some(state) = self.disposable_stack_state() {
            state.visit_values(|value| {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            });
        }
        if let Some(state) = self.finalization_registry_state() {
            state.visit_values(|value| {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            });
        }
        if let Some(state) = self.collection_state() {
            state.visit_values(|value| {
                if let Some(edge) = Edge::from_value(value) {
                    visitor(edge);
                }
            });
        }
        if let Some(state) = self.proxy_state() {
            state.visit_edges(&mut visitor);
        }
        if let Some(viewed_buffer) = self.viewed_array_buffer()
            && let Some(buffer) = viewed_buffer.borrow().as_ref()
        {
            visitor(Edge::Object(buffer));
        }
        if let Some(cursor) = self.collection_cursor()
            && let Some(target) = cursor.borrow().target.as_ref()
            && let Some(edge) = Edge::from_value(target)
        {
            visitor(edge);
        }
        if let Some(members) = self.private_members.borrow().as_ref() {
            members.visit(|member| member.visit_heap_edges(internal, &mut visitor));
        }
    }

    pub(super) fn clear_properties(&self) {
        *self.own.borrow_mut() = Properties::default();
        if let Some(extra) = self.extra_properties.get() {
            *extra.borrow_mut() = ExtraProperties::default();
        }
        self.private_members.borrow_mut().take();
        if let Some(state) = self.disposable_stack_state() {
            state.clear();
        }
        if let Some(state) = self.collection_state() {
            state.clear();
        }
        if let Some(state) = self.weak_collection_state() {
            state.clear();
        }
        if let Some(state) = self.finalization_registry_state() {
            state.clear();
        }
        if let Some(state) = self.proxy_state() {
            state.revoke();
        }
        if let Some(viewed_buffer) = self.viewed_array_buffer() {
            viewed_buffer.borrow_mut().take();
        }
        if let Some(cursor) = self.collection_cursor() {
            cursor.borrow_mut().target = None;
        }
        if let Some(function) = self.intl_bound_function() {
            function.borrow_mut().take();
        }
        if let Some(state) = self.iterator_state() {
            state.borrow_mut().clear_target();
        }
    }

    pub(super) fn enumerable_keys(&self) -> Vec<Value> {
        let mut seen = self.prototype.borrow().as_ref().map(|_| HashSet::new());
        let mut keys = Vec::new();
        let mut numbered = Vec::new();
        let mut include = |name: &PropertyKey, property: &Property| {
            !seen.as_mut().is_some_and(|seen| !seen.insert(name.clone())) && property.enumerable
        };
        self.append_ordered_keys(&mut keys, &mut numbered, &mut include);
        for prototype in self.prototype_chain() {
            if let Some(object) = prototype.backing() {
                object.append_ordered_keys(&mut keys, &mut numbered, &mut include);
            } else {
                for key in prototype.own_keys(false) {
                    let name = PropertyKey::from_value(&key);
                    if let Some(property) = prototype.own_property_key(&name)
                        && include(&name, &property)
                    {
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }

    pub(super) fn own_keys(&self, enumerable: bool) -> Vec<Value> {
        let mut keys = Vec::new();
        let mut numbered = Vec::new();
        if self.typed_array_state().is_some()
            || self
                .extra_properties
                .get()
                .is_some_and(|extra| extra.as_ref().borrow().utf16.is_some())
        {
            self.append_ordered_keys(&mut keys, &mut numbered, |_, property| {
                !enumerable || property.enumerable
            });
        } else {
            self.own.borrow().visit_ordered(|name, property| {
                if !enumerable || property.enumerable {
                    if let Some(index) = array_index(name) {
                        numbered.push((index, Value::String(name.clone())));
                    } else {
                        keys.push(Value::String(name.clone()));
                    }
                }
            });
            Self::finish_numbered_keys(&mut keys, &mut numbered, 0);
        }
        if self.is_module_namespace() {
            keys.sort_unstable_by(|left, right| {
                let (Value::String(left), Value::String(right)) = (left, right) else {
                    unreachable!("module names are strings");
                };
                left.encode_utf16().cmp(right.encode_utf16())
            });
        }
        keys
    }

    fn append_ordered_keys(
        &self,
        keys: &mut Vec<Value>,
        numbered: &mut Vec<(u32, Value)>,
        mut include: impl FnMut(&PropertyKey, &Property) -> bool,
    ) {
        if let Some(view) = self.typed_array_state() {
            let flags = Property {
                value: PropertyValue::Data(Value::Undefined),
                writable: true,
                enumerable: true,
                configurable: true,
            };
            for index in 0..view.element_count() {
                let key = PropertyKey::String(index.to_string().into());
                if include(&key, &flags) {
                    keys.push(key.into_value());
                }
            }
        }
        let start = keys.len();
        let mut append = |name: PropertyKey, property: &Property| {
            if include(&name, property) {
                let index = match &name {
                    PropertyKey::String(name) => array_index(name),
                    _ => None,
                };
                if let Some(index) = index {
                    numbered.push((index, name.into_value()));
                } else {
                    keys.push(name.into_value());
                }
            }
        };
        let own = self.own.borrow();
        let extra = self
            .extra_properties
            .get()
            .map(|extra| extra.as_ref().borrow());
        if let Some(utf16) = extra.as_ref().and_then(|extra| extra.utf16.as_ref()) {
            for name in &utf16.order {
                let property = match name {
                    PropertyKey::String(name) => own.get(&**name),
                    PropertyKey::Utf16(name) => utf16.entries.get(&**name),
                    PropertyKey::Symbol(_) => None,
                };
                if let Some(property) = property {
                    append(name.clone(), property);
                }
            }
        } else {
            own.visit_ordered(|name, property| append(PropertyKey::String(name.clone()), property));
        }
        Self::finish_numbered_keys(keys, numbered, start);
    }

    #[inline]
    fn finish_numbered_keys(keys: &mut Vec<Value>, numbered: &mut Vec<(u32, Value)>, start: usize) {
        if !numbered.is_empty() {
            numbered.sort_unstable_by_key(|&(index, _)| index);
            let count = numbered.len();
            keys.extend(numbered.drain(..).map(|(_, key)| key));
            keys[start..].rotate_right(count);
        }
    }
}
