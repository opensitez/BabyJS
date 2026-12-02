use crate::Vm;

use super::{Context, CopyOrder, Result, TypedArray, Value, relative_index, require_view};

impl TypedArray {
    pub(super) fn at(&self, context: &mut Context, index: Value) -> Result<Value> {
        let length = self.valid_length(context)? as f64;
        let index = absolute_index(context, index, length)?;
        if index < 0.0 || index >= length {
            return Ok(Value::Undefined);
        }
        Ok(self.value(index).unwrap_or(Value::Undefined))
    }

    pub(super) fn copy_within(&self, context: &mut Context, args: Vec<Value>) -> Result<()> {
        let length = self.valid_writable_length(context)?;
        let mut args = args.into_iter();
        let target = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
        let start = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
        let end = args.next().unwrap_or(Value::Undefined);
        let end = if matches!(end, Value::Undefined) {
            length
        } else {
            relative_index(context, end, length)?
        };
        let count = end.saturating_sub(start).min(length - target);
        if count != 0 {
            let current = self.valid_length(context)?;
            let count = count.min(current.saturating_sub(start.max(target)));
            self.copy_elements(context, self, start, target, count, CopyOrder::Snapshot)?;
        }
        Ok(())
    }

    pub(super) fn reverse(&self, context: &Context) -> Result<()> {
        let length = self.valid_writable_length(context)? as usize;
        let buffer = self.buffer_object();
        let size = self.element.size();
        let start = self.byte_offset as usize;
        let mut bytes = Self::backing(&buffer).borrow_bytes_mut(context)?;
        let bytes = &mut bytes[start..start + length * size];
        for lower in 0..length / 2 {
            let upper = length - 1 - lower;
            for byte in 0..size {
                bytes.swap(lower * size + byte, upper * size + byte);
            }
        }
        Ok(())
    }

    pub(super) fn to_reversed(&self, context: &mut Context) -> Result<Value> {
        let length = self.valid_length(context)?;
        let result = self.create_same_type(context, length)?;
        let target = require_view(context, &result)?;
        target.copy_elements(context, self, 0, 0, length, CopyOrder::Snapshot)?;
        target.reverse(context)?;
        Ok(result)
    }

    pub(super) fn with(&self, context: &mut Context, args: Vec<Value>) -> Result<Value> {
        let length = self.valid_length(context)?;
        let mut args = args.into_iter();
        let index = absolute_index(
            context,
            args.next().unwrap_or(Value::Undefined),
            length as f64,
        )?;
        let replacement = self
            .element
            .encode(context, args.next().unwrap_or(Value::Undefined))?;
        if !self.has_index(index) {
            return context.range_error("typed array replacement index is out of range");
        }
        let result = self.create_same_type(context, length)?;
        let target = require_view(context, &result)?;
        for current in 0..length {
            context.tick()?;
            let current = current as f64;
            if index == current {
                target.set_bits(current, replacement);
            } else if let Some(bits) = self.bits(current) {
                target.set_bits(current, bits);
            } else {
                target.set_element(context, current, Value::Undefined)?;
            }
        }
        Ok(result)
    }
}

fn absolute_index(context: &mut Context, index: Value, length: f64) -> Result<f64> {
    let offset = context.coerce_number(index)?.trunc();
    Ok(if offset == 0.0 || offset.is_nan() {
        0.0
    } else if offset < 0.0 {
        length + offset
    } else {
        offset
    })
}
