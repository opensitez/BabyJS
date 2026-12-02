use super::{
    Collection, CollectionKind, Context, Object, Prototype, Result, Value, callable, is_object,
};
use crate::Vm;
use crate::runtime::LoopItems;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum SetMethod {
    Difference,
    Intersection,
    IsDisjointFrom,
    IsSubsetOf,
    IsSupersetOf,
    SymmetricDifference,
    Union,
}

struct SetRecord {
    object: Value,
    size: f64,
    has: Value,
    keys: Value,
}

impl SetRecord {
    fn get(context: &mut Context, object: Value) -> Result<Self> {
        if !is_object(&object) {
            return context.type_error("Set operand must be an object");
        }
        let raw_size = context.get(&object, "size")?;
        let size = context.coerce_number(raw_size)?.trunc();
        if size.is_nan() {
            return context.type_error("Set operand size is NaN");
        }
        if size < 0.0 {
            return context.range_error("Set operand size is negative");
        }
        let has = context.get(&object, "has")?;
        if !callable(&has) {
            return context.type_error("Set operand has method must be callable");
        }
        let keys = context.get(&object, "keys")?;
        if !callable(&keys) {
            return context.type_error("Set operand keys method must be callable");
        }
        Ok(Self {
            object,
            size,
            has,
            keys,
        })
    }

    fn contains(&self, context: &mut Context, key: &Value) -> Result<bool> {
        Vm::call(context, &self.has, self.object.clone(), vec![key.clone()])
            .map(|value| Context::truthy(&value))
    }

    fn iterator(&self, context: &mut Context) -> Result<LoopItems> {
        context.create_iterator_record(&self.object, self.keys.clone())
    }
}

impl SetMethod {
    pub(super) const METHODS: [Self; 7] = [
        Self::Difference,
        Self::Intersection,
        Self::IsDisjointFrom,
        Self::IsSubsetOf,
        Self::IsSupersetOf,
        Self::SymmetricDifference,
        Self::Union,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Difference => "difference",
            Self::Intersection => "intersection",
            Self::IsDisjointFrom => "isDisjointFrom",
            Self::IsSubsetOf => "isSubsetOf",
            Self::IsSupersetOf => "isSupersetOf",
            Self::SymmetricDifference => "symmetricDifference",
            Self::Union => "union",
        }
    }

    pub(super) fn call(
        self,
        context: &mut Context,
        source: &Collection,
        other: Value,
    ) -> Result<Value> {
        let other = SetRecord::get(context, other)?;
        let size = source.size() as f64;
        let result = match self {
            Self::Difference => difference(context, source, &other, size <= other.size)?,
            Self::Intersection => intersection(context, source, &other, size <= other.size)?,
            Self::IsDisjointFrom if size <= other.size => {
                return every_source_key(context, source, &other, false).map(Value::Bool);
            }
            Self::IsDisjointFrom => {
                return every_other_key(context, source, &other, false).map(Value::Bool);
            }
            Self::IsSubsetOf if size > other.size => return Ok(Value::Bool(false)),
            Self::IsSubsetOf => {
                return every_source_key(context, source, &other, true).map(Value::Bool);
            }
            Self::IsSupersetOf if size < other.size => return Ok(Value::Bool(false)),
            Self::IsSupersetOf => {
                return every_other_key(context, source, &other, true).map(Value::Bool);
            }
            Self::SymmetricDifference | Self::Union => {
                let mut keys = other.iterator(context)?;
                // Acquiring the iterator, including its next getter, can mutate source.
                let result = copy_set(source);
                while let Some(key) = next_key(context, &mut keys)? {
                    if self == Self::SymmetricDifference && source.has(&key) {
                        result.delete(key);
                    } else {
                        result.insert(key, Value::Undefined);
                    }
                }
                result
            }
        };
        Ok(set_object(context, result))
    }
}

fn copy_set(source: &Collection) -> Collection {
    Collection {
        kind: CollectionKind::Set,
        data: source.data.clone(),
    }
}

fn set_object(context: &Context, result: Collection) -> Value {
    let mut has_edges = false;
    result.visit_values(|value| has_edges |= matches!(value, Value::Object(_) | Value::Array(_)));
    let result = Value::Object(Object::collection(
        Prototype::Object(context.collection_prototype(CollectionKind::Set).clone()),
        result,
    ));
    if has_edges {
        context.heap.record_mutation(&result);
    }
    result
}

fn next_key(context: &mut Context, iterator: &mut LoopItems) -> Result<Option<Value>> {
    context.tick()?;
    context.next_loop_item(iterator)
}

fn difference(
    context: &mut Context,
    source: &Collection,
    other: &SetRecord,
    prefer_source: bool,
) -> Result<Collection> {
    let result = copy_set(source);
    if prefer_source {
        let mut cursor = 0;
        while let Some((key, _)) = result.next(&mut cursor) {
            context.tick()?;
            if other.contains(context, &key)? {
                result.delete(key);
            }
        }
    } else {
        let mut keys = other.iterator(context)?;
        while let Some(key) = next_key(context, &mut keys)? {
            result.delete(key);
        }
    }
    Ok(result)
}

fn intersection(
    context: &mut Context,
    source: &Collection,
    other: &SetRecord,
    prefer_source: bool,
) -> Result<Collection> {
    let result = Collection::new(CollectionKind::Set);
    if prefer_source {
        let mut cursor = 0;
        while let Some((key, _)) = source.next(&mut cursor) {
            context.tick()?;
            if other.contains(context, &key)? {
                result.insert(key, Value::Undefined);
            }
        }
    } else {
        let mut keys = other.iterator(context)?;
        while let Some(key) = next_key(context, &mut keys)? {
            if source.has(&key) {
                result.insert(key, Value::Undefined);
            }
        }
    }
    Ok(result)
}

fn every_source_key(
    context: &mut Context,
    source: &Collection,
    other: &SetRecord,
    must_contain: bool,
) -> Result<bool> {
    let mut cursor = 0;
    while let Some((key, _)) = source.next(&mut cursor) {
        context.tick()?;
        if other.contains(context, &key)? != must_contain {
            return Ok(false);
        }
    }
    Ok(true)
}

fn every_other_key(
    context: &mut Context,
    source: &Collection,
    other: &SetRecord,
    must_contain: bool,
) -> Result<bool> {
    let mut keys = other.iterator(context)?;
    while let Some(key) = next_key(context, &mut keys)? {
        if source.has(&key) != must_contain {
            context.close_synchronous_iterator(&mut keys)?;
            return Ok(false);
        }
    }
    Ok(true)
}
