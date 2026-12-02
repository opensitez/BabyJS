use super::{Access, Context, Result, TypedArray, Value, require_view};
use crate::Vm;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum Callback {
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

impl Callback {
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

    pub(super) fn name(self) -> &'static str {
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

    pub(super) fn call(
        self,
        context: &mut Context,
        view: &TypedArray,
        source: &Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        let length = view.valid_length(context)?;
        let mut args = args.into_iter();
        let callback = args.next().unwrap_or(Value::Undefined);
        if !callback.is_callable() {
            return context.type_error("typed array callback must be callable");
        }
        let argument = args.next();
        if matches!(self, Self::Reduce | Self::ReduceRight) {
            return self.reduce(context, view, source, callback, length, argument);
        }
        let receiver = argument.unwrap_or(Value::Undefined);
        let mapped = if self == Self::Map {
            Some(view.create_species(
                context,
                source,
                vec![Value::Number(length as f64)],
                Access::Write,
            )?)
        } else {
            None
        };
        let target = mapped
            .as_ref()
            .map(|result| require_view(context, result))
            .transpose()?;
        let mut selected = Vec::new();
        let mut indices = 0..length;
        while let Some(index) = if self.reversed() {
            indices.next_back()
        } else {
            indices.next()
        } {
            context.tick()?;
            let index = index as f64;
            let value = view.value(index).unwrap_or(Value::Undefined);
            let result = Vm::call(
                context,
                &callback,
                receiver.clone(),
                vec![value.clone(), Value::Number(index), source.clone()],
            )?;
            match self {
                Self::ForEach => {}
                Self::Map => target
                    .expect("map target")
                    .set_element(context, index, result)?,
                Self::Filter if Context::truthy(&result) => selected.push(value),
                Self::Every if !Context::truthy(&result) => return Ok(Value::Bool(false)),
                Self::Some if Context::truthy(&result) => return Ok(Value::Bool(true)),
                Self::Find | Self::FindLast if Context::truthy(&result) => return Ok(value),
                Self::FindIndex | Self::FindLastIndex if Context::truthy(&result) => {
                    return Ok(Value::Number(index));
                }
                _ => {}
            }
        }
        match self {
            Self::Map => Ok(mapped.expect("map result")),
            Self::Filter => {
                let length = selected.len();
                let result = view.create_species(
                    context,
                    source,
                    vec![Value::Number(length as f64)],
                    Access::Write,
                )?;
                let target = require_view(context, &result)?;
                for (index, value) in selected.into_iter().enumerate() {
                    target.set_element(context, index as f64, value)?;
                }
                Ok(result)
            }
            Self::Every => Ok(Value::Bool(true)),
            Self::Some => Ok(Value::Bool(false)),
            Self::FindIndex | Self::FindLastIndex => Ok(Value::Number(-1.0)),
            Self::Find | Self::FindLast | Self::ForEach => Ok(Value::Undefined),
            Self::Reduce | Self::ReduceRight => unreachable!(),
        }
    }

    fn reversed(self) -> bool {
        matches!(
            self,
            Self::FindLast | Self::FindLastIndex | Self::ReduceRight
        )
    }

    fn reduce(
        self,
        context: &mut Context,
        view: &TypedArray,
        source: &Value,
        callback: Value,
        length: u64,
        mut accumulator: Option<Value>,
    ) -> Result<Value> {
        let mut indices = 0..length;
        while let Some(index) = if self.reversed() {
            indices.next_back()
        } else {
            indices.next()
        } {
            context.tick()?;
            let index = index as f64;
            let value = view.value(index).unwrap_or(Value::Undefined);
            accumulator = Some(match accumulator {
                Some(previous) => Vm::call(
                    context,
                    &callback,
                    Value::Undefined,
                    vec![previous, value, Value::Number(index), source.clone()],
                )?,
                None => value,
            });
        }
        match accumulator {
            Some(value) => Ok(value),
            None => context.type_error("reduce of empty typed array without an initial value"),
        }
    }
}
