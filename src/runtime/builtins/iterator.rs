mod helpers;
mod lazy;

use std::{cell::RefCell, rc::Rc};

use crate::runtime::{Array, Context, NativeFunction, Object, Result, Value, is_object};
use crate::Vm;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum IteratorBuiltin {
    Constructor,
    From,
    Concat,
    Zip,
    ZipKeyed,
    GetConstructor,
    SetConstructor,
    GetTag,
    SetTag,
    Dispose,
    AsyncDispose,
    WrapperNext,
    WrapperReturn,
    ToArray,
    ForEach,
    Some,
    Every,
    Find,
    Reduce,
    Map,
    Filter,
    FlatMap,
    Take,
    Drop,
    HelperNext,
    HelperReturn,
    Identity,
    AsyncIdentity,
    ArrayKeys,
    ArrayValues,
    ArrayEntries,
    StringIterator,
    ArrayNext,
    StringNext,
}

impl IteratorBuiltin {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Constructor => "Iterator",
            Self::From => "from",
            Self::Concat => "concat",
            Self::Zip => "zip",
            Self::ZipKeyed => "zipKeyed",
            Self::GetConstructor => "get constructor",
            Self::SetConstructor => "set constructor",
            Self::GetTag => "get [Symbol.toStringTag]",
            Self::SetTag => "set [Symbol.toStringTag]",
            Self::Dispose => "[Symbol.dispose]",
            Self::AsyncDispose => "[Symbol.asyncDispose]",
            Self::WrapperNext => "next",
            Self::WrapperReturn => "return",
            Self::ToArray => "toArray",
            Self::ForEach => "forEach",
            Self::Some => "some",
            Self::Every => "every",
            Self::Find => "find",
            Self::Reduce => "reduce",
            Self::Map => "map",
            Self::Filter => "filter",
            Self::FlatMap => "flatMap",
            Self::Take => "take",
            Self::Drop => "drop",
            Self::HelperNext => "next",
            Self::HelperReturn => "return",
            Self::Identity | Self::StringIterator => "[Symbol.iterator]",
            Self::AsyncIdentity => "[Symbol.asyncIterator]",
            Self::ArrayKeys => "keys",
            Self::ArrayValues => "values",
            Self::ArrayEntries => "entries",
            Self::ArrayNext | Self::StringNext => "next",
        }
    }

    pub(in crate::runtime) fn length(self) -> u8 {
        match self {
            Self::From
            | Self::Zip
            | Self::ZipKeyed
            | Self::SetConstructor
            | Self::SetTag
            | Self::ForEach
            | Self::Some
            | Self::Every
            | Self::Find
            | Self::Reduce
            | Self::Map
            | Self::Filter
            | Self::FlatMap
            | Self::Take
            | Self::Drop => 1,
            _ => 0,
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        match self {
            Self::Constructor => context.type_error("Iterator is an abstract constructor"),
            Self::From => {
                context.iterator_from(arguments.into_iter().next().unwrap_or(Value::Undefined))
            }
            Self::Concat => lazy::concat(context, arguments),
            Self::Zip | Self::ZipKeyed => {
                lazy::zip::create(context, arguments, self == Self::ZipKeyed)
            }
            Self::GetConstructor => Ok(NativeFunction::iterator_method(Self::Constructor)),
            Self::GetTag => Ok(Value::String("Iterator".into())),
            Self::SetConstructor | Self::SetTag => {
                let key = if self == Self::SetConstructor {
                    crate::runtime::PropertyKey::String("constructor".into())
                } else {
                    crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::to_string_tag())
                };
                let value = arguments.into_iter().next().unwrap_or(Value::Undefined);
                helpers::set_iterator_property(context, receiver, key, value)
            }
            Self::Dispose => {
                let method = context.get(&receiver, "return")?;
                if !Context::nullish(&method) {
                    Vm::call(context, &method, receiver, Vec::new())?;
                }
                Ok(Value::Undefined)
            }
            Self::AsyncDispose => context.dispose_async_iterator(receiver),
            Self::WrapperNext | Self::WrapperReturn => {
                helpers::forward_wrapper(context, &receiver, self == Self::WrapperReturn)
            }
            Self::ToArray
            | Self::ForEach
            | Self::Some
            | Self::Every
            | Self::Find
            | Self::Reduce => helpers::consume(context, receiver, self, arguments),
            Self::Map | Self::Filter | Self::FlatMap | Self::Take | Self::Drop => lazy::create(
                context,
                receiver,
                self,
                arguments.into_iter().next().unwrap_or(Value::Undefined),
            ),
            Self::HelperNext | Self::HelperReturn => {
                lazy::resume(context, receiver, self == Self::HelperReturn)
            }
            Self::Identity | Self::AsyncIdentity => Ok(receiver),
            Self::ArrayKeys | Self::ArrayValues | Self::ArrayEntries => {
                let kind = match self {
                    Self::ArrayKeys => IndexedIteration::Key,
                    Self::ArrayValues => IndexedIteration::Value,
                    Self::ArrayEntries => IndexedIteration::Entry,
                    _ => unreachable!(),
                };
                let target = if is_object(&receiver) {
                    receiver
                } else {
                    context.box_primitive(receiver)?
                };
                Ok(Value::Object(Object::iterator(
                    context.array_iterator_prototype().clone(),
                    BuiltinIterator::Array {
                        target,
                        index: 0,
                        kind,
                    },
                )))
            }
            Self::StringIterator => {
                if Context::nullish(&receiver) {
                    return context.type_error("string iterator requires a receiver");
                }
                let state = match context.coerce_string_value(receiver)? {
                    Value::String(text) => BuiltinIterator::String { text, offset: 0 },
                    Value::Utf16String(text) => BuiltinIterator::Utf16String { text, offset: 0 },
                    _ => unreachable!("string coercion returns a string"),
                };
                Ok(Value::Object(Object::iterator(
                    context.string_iterator_prototype().clone(),
                    state,
                )))
            }
            Self::ArrayNext | Self::StringNext => {
                let value = self.next_value(context, &receiver)?;
                let done = value.is_none();
                Ok(iterator_result(
                    context,
                    value.unwrap_or(Value::Undefined),
                    done,
                ))
            }
        }
    }

    pub(in crate::runtime) fn next_value(
        self,
        context: &mut Context,
        receiver: &Value,
    ) -> Result<Option<Value>> {
        let Value::Object(iterator) = receiver else {
            return context.type_error("iterator next called on an incompatible receiver");
        };
        let Some(state) = iterator.iterator_state() else {
            return context.type_error("iterator next called on an incompatible receiver");
        };
        if self == Self::ArrayNext {
            return array_next(context, state);
        }
        let mut state = state.borrow_mut();
        match &mut *state {
            BuiltinIterator::String { text, offset } => Ok(next_string_character(text, offset)),
            BuiltinIterator::Utf16String { text, offset } => Ok(next_utf16_character(text, offset)),
            _ => context.type_error("iterator next called on an incompatible receiver"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::runtime) enum IndexedIteration {
    Key,
    Value,
    Entry,
}

pub(in crate::runtime) enum BuiltinIterator {
    Helper(Box<lazy::State>),
    Wrapper {
        iterator: Value,
        next: Value,
    },
    Array {
        target: Value,
        index: u64,
        kind: IndexedIteration,
    },
    String {
        text: Rc<str>,
        offset: usize,
    },
    Utf16String {
        text: Rc<[u16]>,
        offset: usize,
    },
    RegExpString {
        matcher: Value,
        text: Value,
        unicode_units: Option<Rc<[u16]>>,
        global: bool,
        done: bool,
    },
}

impl BuiltinIterator {
    pub(in crate::runtime) fn next_without_context(&mut self, method: IteratorBuiltin) -> Option<Value> {
        match (self, method) {
            (
                Self::Array {
                    target,
                    index,
                    kind,
                },
                IteratorBuiltin::ArrayNext,
            ) => {
                let Value::Array(array) = target else {
                    return None;
                };
                if *index >= u64::from(array.len()) {
                    *target = Value::Undefined;
                    return None;
                }
                let position = *index;
                *index += 1;
                let key = Value::Number(position as f64);
                if *kind == IndexedIteration::Key {
                    return Some(key);
                }
                let value = array.get(position as u32).unwrap_or(Value::Undefined);
                Some(if *kind == IndexedIteration::Entry {
                    Value::Array(Array::from_values(vec![key, value]))
                } else {
                    value
                })
            }
            (Self::String { text, offset }, IteratorBuiltin::StringNext) => {
                next_string_character(text, offset)
            }
            (Self::Utf16String { text, offset }, IteratorBuiltin::StringNext) => {
                next_utf16_character(text, offset)
            }
            _ => None,
        }
    }

    pub(in crate::runtime) fn visit_values(&self, mut visit: impl FnMut(&Value)) {
        match self {
            Self::Helper(state) => state.visit_values(visit),
            Self::Array { target, .. } => visit(target),
            Self::Wrapper { iterator, next } => {
                visit(iterator);
                visit(next);
            }
            Self::RegExpString { matcher, .. } => visit(matcher),
            _ => {}
        }
    }

    pub(in crate::runtime) fn clear_target(&mut self) {
        match self {
            Self::Helper(state) => **state = lazy::State::Complete,
            Self::Array { target, .. } => *target = Value::Undefined,
            Self::Wrapper { iterator, next } => {
                *iterator = Value::Undefined;
                *next = Value::Undefined;
            }
            Self::RegExpString { matcher, done, .. } => {
                *matcher = Value::Undefined;
                *done = true;
            }
            _ => {}
        }
    }
}

fn next_string_character(text: &str, offset: &mut usize) -> Option<Value> {
    let character = text[*offset..].chars().next()?;
    *offset += character.len_utf8();
    Some(Value::String(character.to_string().into()))
}

fn next_utf16_character(text: &[u16], offset: &mut usize) -> Option<Value> {
    match char::decode_utf16(text[*offset..].iter().copied()).next()? {
        Ok(character) => {
            *offset += character.len_utf16();
            Some(Value::String(character.to_string().into()))
        }
        Err(error) => {
            *offset += 1;
            Some(crate::runtime::string_code_unit(error.unpaired_surrogate()))
        }
    }
}

fn array_next(context: &mut Context, state: &RefCell<BuiltinIterator>) -> Result<Option<Value>> {
    let (target, index, kind) = {
        let state = state.borrow();
        let BuiltinIterator::Array {
            target,
            index,
            kind,
        } = &*state
        else {
            return context.type_error("iterator next called on an incompatible receiver");
        };
        (target.clone(), *index, *kind)
    };
    if matches!(target, Value::Undefined) {
        return Ok(None);
    }
    let length = match &target {
        Value::Array(array) => u64::from(array.len()),
        Value::Object(object) if object.typed_array_state().is_some() => {
            object.typed_array_state().unwrap().valid_length(context)?
        }
        _ => {
            let length = context.get(&target, "length")?;
            context
                .coerce_number(length)?
                .clamp(0.0, 9_007_199_254_740_991.0) as u64
        }
    };
    if index >= length {
        state.borrow_mut().clear_target();
        return Ok(None);
    }
    if let BuiltinIterator::Array { index: next, .. } = &mut *state.borrow_mut() {
        *next = index + 1;
    }
    let key = Value::Number(index as f64);
    if kind == IndexedIteration::Key {
        return Ok(Some(key));
    }
    let item = context.get_index(&target, &key)?;
    Ok(Some(if kind == IndexedIteration::Entry {
        context.create_array(vec![key, item])
    } else {
        item
    }))
}

pub(in crate::runtime) fn iterator_result(context: &Context, value: Value, done: bool) -> Value {
    let result = context.ordinary_object();
    result.define("value".into(), value, true);
    result.define("done".into(), Value::Bool(done), true);
    Value::Object(result)
}

impl Context {
    pub(in crate::runtime) fn iterator_prototype(&self) -> &Rc<Object> {
        self.iterator_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            prototype.define_symbol(
                crate::runtime::Symbol::iterator(),
                NativeFunction::iterator_method(IteratorBuiltin::Identity),
                false,
            );
            prototype.define_symbol(
                crate::runtime::Symbol::dispose(),
                NativeFunction::iterator_method(IteratorBuiltin::Dispose),
                false,
            );
            for (key, getter, setter) in [
                (
                    crate::runtime::PropertyKey::String("constructor".into()),
                    IteratorBuiltin::GetConstructor,
                    IteratorBuiltin::SetConstructor,
                ),
                (
                    crate::runtime::PropertyKey::Symbol(crate::runtime::Symbol::to_string_tag()),
                    IteratorBuiltin::GetTag,
                    IteratorBuiltin::SetTag,
                ),
            ] {
                prototype.define_accessor_key(
                    key.clone(),
                    NativeFunction::iterator_method(getter),
                    true,
                    false,
                );
                prototype.define_accessor_key(
                    key,
                    NativeFunction::iterator_method(setter),
                    false,
                    false,
                );
            }
            for method in [
                IteratorBuiltin::ToArray,
                IteratorBuiltin::ForEach,
                IteratorBuiltin::Some,
                IteratorBuiltin::Every,
                IteratorBuiltin::Find,
                IteratorBuiltin::Reduce,
                IteratorBuiltin::Map,
                IteratorBuiltin::Filter,
                IteratorBuiltin::FlatMap,
                IteratorBuiltin::Take,
                IteratorBuiltin::Drop,
            ] {
                prototype.define(
                    method.name().into(),
                    NativeFunction::iterator_method(method),
                    false,
                );
            }
            prototype
        })
    }

    pub(in crate::runtime) fn async_iterator_prototype(&self) -> &Rc<Object> {
        self.async_iterator_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            prototype.define_symbol(
                crate::runtime::Symbol::async_iterator(),
                NativeFunction::iterator_method(IteratorBuiltin::AsyncIdentity),
                false,
            );
            prototype.define_symbol(
                crate::runtime::Symbol::async_dispose(),
                NativeFunction::iterator_method(IteratorBuiltin::AsyncDispose),
                false,
            );
            prototype
        })
    }

    fn array_iterator_prototype(&self) -> &Rc<Object> {
        self.array_iterator_prototype.get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            prototype.define(
                "next".into(),
                NativeFunction::iterator_method(IteratorBuiltin::ArrayNext),
                false,
            );
            helpers::define_tag(&prototype, "Array Iterator");
            prototype
        })
    }

    fn string_iterator_prototype(&self) -> &Rc<Object> {
        self.string_iterator_prototype.get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            prototype.define(
                "next".into(),
                NativeFunction::iterator_method(IteratorBuiltin::StringNext),
                false,
            );
            helpers::define_tag(&prototype, "String Iterator");
            prototype
        })
    }

    pub(in crate::runtime) fn regexp_string_iterator_prototype(&self) -> &Rc<Object> {
        self.regexp_string_iterator_prototype.get_or_init(|| {
            let prototype = Object::new(Some(self.iterator_prototype().clone()));
            prototype.define(
                "next".into(),
                NativeFunction::regexp_builtin(crate::runtime::builtins::regexp::RegExpBuiltin::IteratorNext),
                false,
            );
            helpers::define_tag(&prototype, "RegExp String Iterator");
            prototype
        })
    }
}

impl Context {
    pub(in crate::runtime) fn synchronous_iterator(&mut self, target: &Value) -> Result<crate::runtime::LoopItems> {
        let method = self.get_symbol(target, &crate::runtime::Symbol::iterator())?;
        self.create_iterator_record(target, method)
    }

    pub(in crate::runtime) fn asynchronous_iterator(
        &mut self,
        target: &Value,
    ) -> Result<Option<crate::runtime::LoopItems>> {
        let method = self.get_symbol(target, &crate::runtime::Symbol::async_iterator())?;
        if Self::nullish(&method) {
            return Ok(None);
        }
        self.create_iterator_record(target, method).map(Some)
    }

    pub(in crate::runtime) fn create_iterator_record(
        &mut self,
        target: &Value,
        method: Value,
    ) -> Result<crate::runtime::LoopItems> {
        if !method.is_callable() {
            return self.type_error("value is not iterable");
        }
        let iterator = Vm::call(self, &method, target.clone(), Vec::new())?;
        if !is_object(&iterator) {
            return self.type_error("iterator method must return an object");
        }
        self.direct_iterator(iterator)
    }

    pub(in crate::runtime) fn next_protocol_value(
        &mut self,
        iterator: &Value,
        next: &Value,
    ) -> Result<Option<Value>> {
        let (value, done) = self.synchronous_result(iterator, next, false)?;
        Ok((!done).then_some(value))
    }

    fn synchronous_result(
        &mut self,
        iterator: &Value,
        next: &Value,
        read_done_value: bool,
    ) -> Result<(Value, bool)> {
        if let Value::Native(next) = next
            && let Some(method) = next.iterator_next()
        {
            return Ok(match method.next_value(self, iterator)? {
                Some(value) => (value, false),
                None => (Value::Undefined, true),
            });
        }
        let result = Vm::call(self, next, iterator.clone(), Vec::new())?;
        self.read_iterator_result(&result, read_done_value)
    }

    pub(in crate::runtime) fn read_iterator_result(
        &mut self,
        result: &Value,
        read_done_value: bool,
    ) -> Result<(Value, bool)> {
        if !is_object(result) {
            return self.type_error("iterator result must be an object");
        }
        let done = Self::truthy(&self.get(result, "done")?);
        let value = if !done || read_done_value {
            self.get(result, "value")?
        } else {
            Value::Undefined
        };
        Ok((value, done))
    }

    pub(in crate::runtime) fn async_iterator_step(&mut self, items: &crate::runtime::LoopItems) -> Result<Value> {
        let crate::runtime::LoopItems::Protocol { iterator, next, .. } = items else {
            unreachable!("async iterator needs a protocol record");
        };
        Vm::call(self, next, iterator.clone(), Vec::new())
    }

    pub(in crate::runtime) fn async_from_sync_iterator_step(
        &mut self,
        items: &mut crate::runtime::LoopItems,
    ) -> Result<(Value, bool)> {
        let crate::runtime::LoopItems::Protocol {
            iterator,
            next,
            done,
        } = items
        else {
            unreachable!("async-from-sync iterator needs a protocol record");
        };
        let result = self.synchronous_result(iterator, next, true);
        *done = !matches!(result, Ok((_, false)));
        result
    }

    pub(in crate::runtime) fn iterator_return(
        &mut self,
        items: &mut crate::runtime::LoopItems,
    ) -> Result<Option<Value>> {
        let crate::runtime::LoopItems::Protocol { iterator, done, .. } = items else {
            return Ok(None);
        };
        if *done {
            return Ok(None);
        }
        *done = true;
        let method = self.get(iterator, "return")?;
        if Self::nullish(&method) {
            return Ok(None);
        }
        Vm::call(self, &method, iterator.clone(), Vec::new()).map(Some)
    }

    pub(in crate::runtime) fn close_synchronous_iterator(
        &mut self,
        items: &mut crate::runtime::LoopItems,
    ) -> Result<()> {
        if let Some(result) = self.iterator_return(items)?
            && !is_object(&result)
        {
            return self.type_error("iterator return must return an object");
        }
        Ok(())
    }
}
