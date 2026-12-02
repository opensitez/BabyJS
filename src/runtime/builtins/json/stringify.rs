use std::collections::HashSet;

use crate::runtime::{Context, PropertyKey, Result, Value, is_object, string_units, utf16_value};
use crate::{Vm, num_to_str};

pub(in crate::runtime) fn stringify(
    context: &mut Context,
    value: Value,
    replacer: Value,
    space: Value,
) -> Result<Value> {
    let mut serializer = Serializer {
        output: Vec::new(),
        ancestors: Vec::new(),
        gap: Vec::new(),
        properties: None,
        replacer: None,
    };
    if replacer.is_callable() {
        serializer.replacer = Some(replacer);
    } else if context.is_array_value(&replacer)? {
        let (_, length) = crate::runtime::builtins::array::array_like(context, replacer.clone())?;
        let mut seen = HashSet::new();
        let mut properties = Vec::new();
        for index in 0..length {
            context.tick()?;
            let value = context.get(&replacer, &index.to_string())?;
            let property = match &value {
                Value::String(_) | Value::Utf16String(_) | Value::Number(_) => {
                    context.coerce_string_value(value)?
                }
                Value::Object(object)
                    if matches!(
                        object.boxed_value(),
                        Some(Value::String(_) | Value::Utf16String(_) | Value::Number(_))
                    ) =>
                {
                    context.coerce_string_value(value)?
                }
                _ => continue,
            };
            let property = PropertyKey::from_value(&property);
            if seen.insert(property.clone()) {
                properties.push(property);
            }
        }
        serializer.properties = Some(properties);
    }
    let space = if let Value::Object(object) = &space {
        match object.boxed_value() {
            Some(Value::Number(_)) => Value::Number(context.coerce_number(space)?),
            Some(Value::String(_) | Value::Utf16String(_)) => context.coerce_string_value(space)?,
            _ => space,
        }
    } else {
        space
    };
    if let Value::Number(number) = space {
        serializer
            .gap
            .resize(number.clamp(0.0, 10.0) as usize, 0x20);
    } else if let Some(units) = string_units(&space) {
        serializer.gap.extend(units.take(10));
    }
    let holder = context.ordinary_object();
    holder.define("".into(), value, true);
    if serializer.property(
        context,
        &Value::Object(holder),
        &PropertyKey::String("".into()),
    )? {
        Ok(utf16_value(serializer.output.into()))
    } else {
        Ok(Value::Undefined)
    }
}

struct Serializer {
    output: Vec<u16>,
    ancestors: Vec<Value>,
    gap: Vec<u16>,
    properties: Option<Vec<PropertyKey>>,
    replacer: Option<Value>,
}

impl Serializer {
    fn text(&mut self, text: &str) {
        self.output.extend(text.encode_utf16());
    }

    fn indent(&mut self, depth: usize) {
        if self.gap.is_empty() {
            return;
        }
        self.output.push(0x0a);
        for _ in 0..depth {
            self.output.extend_from_slice(&self.gap);
        }
    }

    fn property(
        &mut self,
        context: &mut Context,
        holder: &Value,
        name: &PropertyKey,
    ) -> Result<bool> {
        context.tick()?;
        let mut value = context.get_key(holder, name)?;
        if is_object(&value) || matches!(value, Value::BigInt(_)) {
            let method = context.get(&value, "toJSON")?;
            if method.is_callable() {
                value = Vm::call(context, &method, value, vec![name.clone().into_value()])?;
            }
        }
        if let Some(replacer) = &self.replacer {
            value = Vm::call(
                context,
                replacer,
                holder.clone(),
                vec![name.clone().into_value(), value],
            )?;
        }
        if let Value::Object(object) = &value {
            if object.is_raw_json() {
                let text = object.get("rawJSON").expect("raw JSON text");
                self.output
                    .extend(string_units(&text).expect("raw JSON is a string"));
                return Ok(true);
            }
            match object.boxed_value() {
                Some(Value::Number(_)) => value = Value::Number(context.coerce_number(value)?),
                Some(Value::String(_) | Value::Utf16String(_)) => {
                    value = context.coerce_string_value(value)?;
                }
                Some(primitive @ (Value::Bool(_) | Value::BigInt(_))) => value = primitive.clone(),
                _ => {}
            }
        }
        match value {
            Value::Null => self.text("null"),
            Value::Bool(true) => self.text("true"),
            Value::Bool(false) => self.text("false"),
            Value::Number(number) if number.is_finite() => self.text(&num_to_str(number)),
            Value::Number(_) => self.text("null"),
            Value::String(_) | Value::Utf16String(_) => {
                self.quote(string_units(&value).unwrap());
            }
            Value::BigInt(_) => return context.type_error("cannot serialize BigInt as JSON"),
            Value::Undefined | Value::Symbol(_) => {
                return Ok(false);
            }
            value if value.is_callable() => return Ok(false),
            value => self.compound(context, value)?,
        }
        Ok(true)
    }

    fn compound(&mut self, context: &mut Context, value: Value) -> Result<()> {
        if self
            .ancestors
            .iter()
            .any(|parent| Context::strict_eq(parent, &value))
        {
            return context.type_error("cyclic value in JSON.stringify");
        }
        if self.ancestors.len() >= 512 {
            return context.range_error("JSON serialization nesting limit exceeded");
        }
        self.ancestors.push(value.clone());
        let depth = self.ancestors.len();
        if context.is_array_value(&value)? {
            self.output.push(0x5b);
            let (_, length) = crate::runtime::builtins::array::array_like(context, value.clone())?;
            for index in 0..length {
                if index != 0 {
                    self.output.push(0x2c);
                }
                self.indent(depth);
                if !self.property(
                    context,
                    &value,
                    &PropertyKey::String(index.to_string().into()),
                )? {
                    self.text("null");
                }
            }
            if length != 0 {
                self.indent(depth - 1);
            }
            self.output.push(0x5d);
        } else {
            self.output.push(0x7b);
            let keys = if let Some(keys) = &self.properties {
                keys.clone()
            } else {
                super::enumerable_string_keys(context, &value)?
            };
            let mut wrote = false;
            for key in keys {
                let before = self.output.len();
                if wrote {
                    self.output.push(0x2c);
                }
                self.indent(depth);
                match &key {
                    PropertyKey::String(text) => self.quote(text.encode_utf16()),
                    PropertyKey::Utf16(units) => self.quote(units.iter().copied()),
                    PropertyKey::Symbol(_) => unreachable!("JSON property keys are strings"),
                }
                self.output.push(0x3a);
                if !self.gap.is_empty() {
                    self.output.push(0x20);
                }
                if self.property(context, &value, &key)? {
                    wrote = true;
                } else {
                    self.output.truncate(before);
                }
            }
            if wrote {
                self.indent(depth - 1);
            }
            self.output.push(0x7d);
        }
        self.ancestors.pop();
        Ok(())
    }

    fn quote(&mut self, units: impl Iterator<Item = u16>) {
        let mut units = units.peekable();
        self.output.push(0x22);
        while let Some(unit) = units.next() {
            match unit {
                0x22 => self.text("\\\""),
                0x5c => self.text("\\\\"),
                0x08 => self.text("\\b"),
                0x09 => self.text("\\t"),
                0x0a => self.text("\\n"),
                0x0c => self.text("\\f"),
                0x0d => self.text("\\r"),
                0xd800..=0xdbff if matches!(units.peek(), Some(0xdc00..=0xdfff)) => {
                    self.output.push(unit);
                    self.output.push(units.next().unwrap());
                }
                0..=0x1f | 0xd800..=0xdfff => self.text(&format!("\\u{unit:04x}")),
                _ => self.output.push(unit),
            }
        }
        self.output.push(0x22);
    }
}
