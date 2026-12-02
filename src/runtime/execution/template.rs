use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

use crate::{TemplateSegment, Vm};

use crate::runtime::{
    Context, Result, Value, builtins::reflection::ObjectBuiltin, builtins::symbol::PropertyKey,
    object::PropertyDescriptor, unsupported, utf16_value,
};

pub(in crate::runtime) type TemplateObjects = HashMap<*const TemplateSegment, (Weak<[TemplateSegment]>, Value)>;

pub(in crate::runtime) fn cooked_value(segment: &TemplateSegment) -> Value {
    if let Some(code_units) = &segment.cooked_utf16 {
        Value::Utf16String(code_units.clone())
    } else {
        segment
            .cooked
            .clone()
            .map_or(Value::Undefined, Value::String)
    }
}

fn raw_value(segment: &TemplateSegment) -> Value {
    match &segment.raw_utf16 {
        Some(units) => Value::Utf16String(units.clone()),
        None => Value::String(segment.raw.clone()),
    }
}

pub(in crate::runtime) enum TemplateText {
    Scalar(String),
    Utf16(Vec<u16>),
}

impl Default for TemplateText {
    fn default() -> Self {
        Self::Scalar(String::new())
    }
}

impl TemplateText {
    pub(in crate::runtime) fn push_scalar(&mut self, value: &str) {
        match self {
            Self::Scalar(text) => text.push_str(value),
            Self::Utf16(text) => text.extend(value.encode_utf16()),
        }
    }

    pub(in crate::runtime) fn push(&mut self, value: &Value) {
        match value {
            Value::String(text) => self.push_scalar(text),
            Value::Utf16String(units) => match self {
                Self::Scalar(text) => {
                    let mut exact: Vec<u16> = text.encode_utf16().collect();
                    exact.extend_from_slice(units);
                    *self = Self::Utf16(exact);
                }
                Self::Utf16(text) => text.extend_from_slice(units),
            },
            _ => unreachable!("an untagged template chunk must be a string"),
        }
    }

    pub(in crate::runtime) fn into_value(self) -> Value {
        match self {
            Self::Scalar(text) => Value::String(text.into()),
            Self::Utf16(text) => utf16_value(text.into()),
        }
    }
}

impl Context {
    pub(in crate::runtime) fn template_object(&mut self, segments: &Rc<[TemplateSegment]>) -> Result<Value> {
        let site = segments.as_ptr();
        if let Some((_, template)) = self.template_objects.get(&site) {
            return Ok(template.clone());
        }
        let count = self.template_objects.len();
        if count >= 64 && count.is_power_of_two() {
            self.template_objects
                .retain(|_, (site, _)| site.strong_count() > 0);
        }
        let raw = self.create_array(segments.iter().map(raw_value).collect());
        let raw = ObjectBuiltin::Freeze.call(self, Value::Undefined, vec![raw])?;
        let cooked = self.create_array(segments.iter().map(cooked_value).collect());
        let Value::Array(array) = &cooked else {
            unreachable!("template objects are arrays");
        };
        if !array.apply_descriptor(
            self,
            PropertyKey::String("raw".into()),
            PropertyDescriptor {
                value: Some(raw),
                ..PropertyDescriptor::default()
            },
        )? {
            return unsupported("cannot initialize the template object's raw property");
        }
        let template = ObjectBuiltin::Freeze.call(self, Value::Undefined, vec![cooked])?;
        // The weak site identity prevents a reused allocator address from
        // being mistaken for a previously evaluated site.
        self.template_objects
            .insert(site, (Rc::downgrade(segments), template.clone()));
        Ok(template)
    }
}
