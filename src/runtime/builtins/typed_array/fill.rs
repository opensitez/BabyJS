use super::{Context, Result, TypedArray, Value, relative_index};

impl TypedArray {
    pub(super) fn fill(&self, context: &mut Context, args: Vec<Value>) -> Result<()> {
        let length = self.valid_writable_length(context)?;
        let mut args = args.into_iter();
        let bits = self
            .element
            .encode(context, args.next().unwrap_or(Value::Undefined))?;
        let start = relative_index(context, args.next().unwrap_or(Value::Undefined), length)?;
        let end = args.next().unwrap_or(Value::Undefined);
        let end = if matches!(end, Value::Undefined) {
            length
        } else {
            relative_index(context, end, length)?
        };
        let end = end.min(self.valid_length(context)?);
        if start < end {
            let size = self.element.size();
            let base = self.byte_offset as usize;
            let data = bits.to_le_bytes();
            let buffer = self.buffer_object();
            let mut bytes = Self::backing(&buffer).borrow_bytes_mut(context)?;
            for element in bytes[base + start as usize * size..base + end as usize * size]
                .chunks_exact_mut(size)
            {
                element.copy_from_slice(&data[..size]);
            }
        }
        Ok(())
    }
}
