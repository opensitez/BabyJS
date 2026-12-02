use std::{collections::HashMap, ops::Range, rc::Rc};

use crate::runtime::{
    Context, NativeFunction, Object, Result, Symbol, Value,
    builtins::reflection::{define_property, same_value},
    builtins::symbol::PropertyKey,
    is_object,
    object::PropertyDescriptor,
    string_units, utf16_value,
};
use crate::{
    Vm,
    json::{Data, Node},
};

mod stringify;
pub(in crate::runtime) use stringify::stringify;

pub(in crate::runtime) fn object(context: &Context) -> Rc<Object> {
    let object = context.ordinary_object();
    object.define("parse".into(), NativeFunction::json_parse(), false);
    object.define("stringify".into(), NativeFunction::json_stringify(), false);
    object.define("rawJSON".into(), NativeFunction::json_raw(), false);
    object.define("isRawJSON".into(), NativeFunction::json_is_raw(), false);
    object.apply_symbol_descriptor(
        Symbol::to_string_tag(),
        PropertyDescriptor {
            value: Some(Value::String("JSON".into())),
            configurable: Some(true),
            ..Default::default()
        },
        true,
    );
    object
}

pub(in crate::runtime) fn raw(context: &mut Context, text: Value) -> Result<Value> {
    let text = context.coerce_string_value(text)?;
    let source: Vec<_> = string_units(&text)
        .expect("coercion produced a string")
        .collect();
    let result = crate::json::parse(&source);
    if !matches!(
        result,
        Ok(Node {
            value: Data::Null | Data::Boolean(_) | Data::Number(_) | Data::String(_),
            span,
        }) if span.start == 0 && span.end == source.len()
    ) {
        return context
            .syntax_error("JSON.rawJSON requires a primitive JSON value without outer whitespace");
    }
    Ok(Value::Object(Object::raw_json(text)))
}

pub(in crate::runtime) fn parse(context: &mut Context, text: Value, reviver: Value) -> Result<Value> {
    let text = context.coerce_string_value(text)?;
    let source: Vec<_> = string_units(&text)
        .expect("coercion produced a string")
        .collect();
    let node = match crate::json::parse(&source) {
        Ok(node) => node,
        Err(error) => return context.syntax_error(error),
    };
    let record = materialize(context, node)?;
    if !reviver.is_callable() {
        return Ok(record.value);
    }
    let holder = context.ordinary_object();
    holder.define("".into(), record.value.clone(), true);
    internalize(
        context,
        &reviver,
        &Value::Object(holder),
        PropertyKey::String("".into()),
        Some(&record),
        &source,
        0,
    )
}

struct ParseRecord {
    value: Value,
    children: Children,
    span: Range<usize>,
}

enum Children {
    Primitive,
    Array(Vec<ParseRecord>),
    Object(HashMap<PropertyKey, ParseRecord>),
}

fn materialize(context: &Context, node: Node) -> Result<ParseRecord> {
    let (value, children) = match node.value {
        Data::Null => (Value::Null, Children::Primitive),
        Data::Boolean(value) => (Value::Bool(value), Children::Primitive),
        Data::Number(value) => (Value::Number(value), Children::Primitive),
        Data::String(value) => (utf16_value(value.into()), Children::Primitive),
        Data::Array(elements) => {
            let records = elements
                .into_iter()
                .map(|node| materialize(context, node))
                .collect::<Result<Vec<_>>>()?;
            let values = records.iter().map(|record| record.value.clone()).collect();
            (context.create_array(values), Children::Array(records))
        }
        Data::Object(properties) => {
            let object = context.ordinary_object();
            let mut records = HashMap::with_capacity(properties.len());
            for (key, value) in properties {
                let key = match String::from_utf16(&key) {
                    Ok(text) => PropertyKey::String(text.into()),
                    Err(_) => PropertyKey::Utf16(key.into()),
                };
                let record = materialize(context, value)?;
                object.define_key(key.clone(), record.value.clone(), true);
                records.insert(key, record);
            }
            (Value::Object(object), Children::Object(records))
        }
    };
    Ok(ParseRecord {
        value,
        children,
        span: node.span,
    })
}

pub(in crate::runtime) fn materialize_module(context: &Context, node: &Node) -> Result<Value> {
    materialize(context, node.clone()).map(|record| record.value)
}

fn enumerable_string_keys(context: &mut Context, value: &Value) -> Result<Vec<PropertyKey>> {
    if crate::runtime::builtins::proxy::ProxyState::of(value).is_some() {
        let mut keys = Vec::new();
        for key in context.proxy_own_keys(value)? {
            if !matches!(key, PropertyKey::Symbol(_))
                && context
                    .proxy_target_property(value, &key)?
                    .is_some_and(|property| property.enumerable)
            {
                keys.push(key);
            }
        }
        return Ok(keys);
    }
    let object = context
        .to_prototype(value.clone())?
        .expect("JSON value is an object");
    Ok(object
        .own_keys(true)
        .into_iter()
        .map(|key| PropertyKey::from_value(&key))
        .collect())
}

fn internalize(
    context: &mut Context,
    reviver: &Value,
    holder: &Value,
    name: PropertyKey,
    record: Option<&ParseRecord>,
    source: &[u16],
    depth: usize,
) -> Result<Value> {
    context.tick()?;
    if depth > 512 {
        return context.range_error("JSON reviver nesting limit exceeded");
    }
    let value = context.get_key(holder, &name)?;
    let record = record.filter(|record| same_value(&record.value, &value));
    if is_object(&value) {
        let visit =
            |context: &mut Context, key: PropertyKey, child: Option<&ParseRecord>| -> Result<()> {
                let revived = internalize(
                    context,
                    reviver,
                    &value,
                    key.clone(),
                    child,
                    source,
                    depth + 1,
                )?;
                if matches!(revived, Value::Undefined) {
                    context.delete_property(&value, &key)?;
                } else {
                    define_property(
                        context,
                        &value,
                        key,
                        PropertyDescriptor {
                            value: Some(revived),
                            writable: Some(true),
                            enumerable: Some(true),
                            configurable: Some(true),
                            ..Default::default()
                        },
                    )?;
                }
                Ok(())
            };
        if context.is_array_value(&value)? {
            let (_, length) = crate::runtime::builtins::array::array_like(context, value.clone())?;
            // A proxy can return a length larger than any actual array. Keep
            // iteration lazy so the ordinary execution budget bounds the walk.
            for index in 0..length {
                let child = record.and_then(|record| match &record.children {
                    Children::Array(elements) => usize::try_from(index)
                        .ok()
                        .and_then(|index| elements.get(index)),
                    _ => None,
                });
                visit(
                    context,
                    PropertyKey::String(index.to_string().into()),
                    child,
                )?;
            }
        } else {
            for key in enumerable_string_keys(context, &value)? {
                let child = record.and_then(|record| match &record.children {
                    Children::Object(properties) => properties.get(&key),
                    _ => None,
                });
                visit(context, key, child)?;
            }
        }
    }
    let details = context.ordinary_object();
    if let Some(record) = record
        && matches!(record.children, Children::Primitive)
    {
        details.define(
            "source".into(),
            utf16_value(source[record.span.clone()].into()),
            true,
        );
    }
    Vm::call(
        context,
        reviver,
        holder.clone(),
        vec![name.into_value(), value, Value::Object(details)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviver_observes_exact_source_and_only_the_last_duplicate() {
        let result = Context::new()
            .eval_ecmascript(
                r#"
                let log = [];
                let result = JSON.parse('{"x": 0,"x":1e+02,"lone":"\\uD800"}',
                    function(key, value, details) {
                        log.push(key + "=" + details.source);
                        return value;
                    });
                log.join("|") === 'x=1e+02|lone="\\uD800"|=undefined' &&
                    result.x === 100 && result.lone.charCodeAt(0) === 0xd800;
                "#,
            )
            .unwrap();
        assert!(matches!(result, Value::Bool(true)));
    }
}
