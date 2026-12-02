use std::ops::Range;

use super::{
    Array, Context, Prototype, Result, Value, Vm, array_index, array_like, array_species_create,
    define_array_element,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum ArrayCallback {
    Every,
    Filter,
    Find,
    FindIndex,
    FindLast,
    FindLastIndex,
    ForEach,
    Map,
    Reduce,
    ReduceRight,
    Some,
}

impl ArrayCallback {
    pub(super) const METHODS: [Self; 11] = [
        Self::Every,
        Self::Filter,
        Self::Find,
        Self::FindIndex,
        Self::FindLast,
        Self::FindLastIndex,
        Self::ForEach,
        Self::Map,
        Self::Reduce,
        Self::ReduceRight,
        Self::Some,
    ];

    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Every => "every",
            Self::Filter => "filter",
            Self::Find => "find",
            Self::FindIndex => "findIndex",
            Self::FindLast => "findLast",
            Self::FindLastIndex => "findLastIndex",
            Self::ForEach => "forEach",
            Self::Map => "map",
            Self::Reduce => "reduce",
            Self::ReduceRight => "reduceRight",
            Self::Some => "some",
        }
    }

    fn is_find(self) -> bool {
        matches!(
            self,
            Self::Find | Self::FindIndex | Self::FindLast | Self::FindLastIndex
        )
    }

    fn reverse(self) -> bool {
        matches!(
            self,
            Self::FindLast | Self::FindLastIndex | Self::ReduceRight
        )
    }

    pub(super) fn call(
        self,
        context: &mut Context,
        source: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let (source, length) = array_like(context, source)?;
        let mut args = args.into_iter();
        let callback = args.next().unwrap_or(Value::Undefined);
        if !callback.is_callable() {
            return context.type_error("array callback must be callable");
        }
        if matches!(self, Self::Reduce | Self::ReduceRight) {
            return self.reduce(context, &source, length, &callback, args.next());
        }
        let this = args.next().unwrap_or(Value::Undefined);
        let result = match self {
            Self::Map => array_species_create(context, &source, length)?,
            Self::Filter => array_species_create(context, &source, 0)?,
            Self::Every => Value::Bool(true),
            Self::Some => Value::Bool(false),
            Self::FindIndex | Self::FindLastIndex => Value::Number(-1.0),
            _ => Value::Undefined,
        };
        let mut output_index = 0;
        let mut positions = 0..length;
        let access = if self.is_find() {
            ElementAccess::Get
        } else {
            ElementAccess::HasThenGet
        };
        while let Some((index, value)) =
            next_element(context, &source, &mut positions, self.reverse(), access)?
        {
            let mapped = Vm::call(
                context,
                &callback,
                this.clone(),
                vec![value.clone(), Value::Number(index as f64), source.clone()],
            )?;
            match self {
                Self::Map => define_array_element(context, &result, index, mapped)?,
                Self::Filter if Context::truthy(&mapped) => {
                    define_array_element(context, &result, output_index, value)?;
                    output_index += 1;
                }
                Self::Every if !Context::truthy(&mapped) => return Ok(Value::Bool(false)),
                Self::Some if Context::truthy(&mapped) => return Ok(Value::Bool(true)),
                Self::Find | Self::FindLast if Context::truthy(&mapped) => return Ok(value),
                Self::FindIndex | Self::FindLastIndex if Context::truthy(&mapped) => {
                    return Ok(Value::Number(index as f64));
                }
                _ => {}
            }
        }
        Ok(result)
    }

    fn reduce(
        self,
        context: &mut Context,
        source: &Value,
        length: u64,
        callback: &Value,
        mut accumulator: Option<Value>,
    ) -> Result<Value> {
        let mut positions = 0..length;
        while let Some((index, value)) = next_element(
            context,
            source,
            &mut positions,
            self.reverse(),
            ElementAccess::HasThenGet,
        )? {
            accumulator = Some(if let Some(previous) = accumulator {
                Vm::call(
                    context,
                    callback,
                    Value::Undefined,
                    vec![previous, value, Value::Number(index as f64), source.clone()],
                )?
            } else {
                value
            });
        }
        match accumulator {
            Some(value) => Ok(value),
            None => context.type_error("reduce of empty array without an initial value"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ElementAccess {
    Get,
    HasThenGet,
    Join,
}

fn element(
    context: &mut Context,
    source: &Value,
    index: u64,
    access: ElementAccess,
) -> Result<Option<Value>> {
    if let Value::Array(array) = source
        && let Ok(index) = u32::try_from(index)
        && let Some(value) = array.regular_index(index)
    {
        return Ok(Some(value));
    }
    let name = index.to_string();
    if access == ElementAccess::HasThenGet && !context.has_string_property(source, &name)? {
        return Ok(None);
    }
    let value = context.get(source, &name)?;
    if access == ElementAccess::Join && matches!(value, Value::Undefined) {
        return Ok(None);
    }
    Ok(Some(value))
}

pub(super) fn next_element(
    context: &mut Context,
    source: &Value,
    positions: &mut Range<u64>,
    reverse: bool,
    access: ElementAccess,
) -> Result<Option<(u64, Value)>> {
    while let Some(index) = if reverse {
        positions.next_back()
    } else {
        positions.next()
    } {
        context.tick()?;
        if let Some(value) = element(context, source, index, access)? {
            return Ok(Some((index, value)));
        }
        if let Value::Array(array) = source
            && !(context.has_proxies && context.has_proxy_in_chain(source)?)
        {
            // A proxy can answer HasProperty or Get for any index, even one
            // missing from its own keys. Only skip gaps in ordinary arrays,
            // consulting the live prototype chain after each JavaScript call.
            let range = positions.start as u32..positions.end as u32;
            let Some(index) = nearest_array_index(array, range, reverse) else {
                return Ok(None);
            };
            if reverse {
                positions.end = u64::from(index) + 1;
            } else {
                positions.start = u64::from(index);
            }
        }
    }
    Ok(None)
}

fn nearest_array_index(array: &Array, range: Range<u32>, reverse: bool) -> Option<u32> {
    let mut nearest = own_array_index(array, range.clone(), reverse);
    for prototype in std::iter::successors(array.prototype(), Prototype::prototype) {
        if let Prototype::Array(array) = prototype {
            nearest = closest(
                nearest,
                own_array_index(&array, range.clone(), reverse),
                reverse,
            );
            continue;
        }
        for key in prototype.own_keys(false) {
            if let Value::String(key) = key
                && let Some(index) = array_index(&key)
                && range.contains(&index)
            {
                nearest = closest(nearest, Some(index), reverse);
            }
        }
    }
    nearest
}

pub(super) fn own_array_index(array: &Array, range: Range<u32>, reverse: bool) -> Option<u32> {
    let indexed = array.indexed.borrow();
    let start = range.start as usize;
    let end = (range.end as usize).min(indexed.dense.len());
    let dense = indexed.dense.get(start..end).and_then(|slots| {
        let index = if reverse {
            slots.iter().rposition(Option::is_some)
        } else {
            slots.iter().position(Option::is_some)
        };
        index.map(|index| (start + index) as u32)
    });
    let mut sparse = indexed.sparse.range(range.clone());
    let sparse = if reverse {
        sparse.next_back()
    } else {
        sparse.next()
    }
    .map(|(&index, _)| index);
    let special = indexed.descriptors.as_ref().and_then(|descriptors| {
        let mut entries = descriptors.range(range);
        if reverse {
            entries.next_back()
        } else {
            entries.next()
        }
        .map(|(&index, _)| index)
    });
    closest(closest(dense, sparse, reverse), special, reverse)
}

fn closest(first: Option<u32>, second: Option<u32>, reverse: bool) -> Option<u32> {
    match (first, second) {
        (Some(first), Some(second)) => Some(if reverse {
            first.max(second)
        } else {
            first.min(second)
        }),
        (first, second) => first.or(second),
    }
}
