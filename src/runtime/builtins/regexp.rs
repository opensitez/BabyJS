use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

use crate::{Vm, regex, scope};

use crate::runtime::{
    Context, NativeFunction, Object, Reference, Result, Symbol, Value, append_utf16,
    builtins::reflection::same_value,
    builtins::text_replace::{Replacement, ReplacementMatch, ReplacementOutput},
    execution::shadow_realm::RealmAnchor,
    host::host_realm::RealmBuiltin,
    is_object,
    object::Prototype,
    primitive::split_limit,
    string_length, string_units, utf16_value,
};

mod legacy;

pub(in crate::runtime) use legacy::LegacyRegExp;

const FLAG_PROPERTIES: [(&str, char, &str); 8] = [
    ("hasIndices", 'd', "get hasIndices"),
    ("global", 'g', "get global"),
    ("ignoreCase", 'i', "get ignoreCase"),
    ("multiline", 'm', "get multiline"),
    ("dotAll", 's', "get dotAll"),
    ("unicode", 'u', "get unicode"),
    ("unicodeSets", 'v', "get unicodeSets"),
    ("sticky", 'y', "get sticky"),
];

pub(in crate::runtime) struct RegExpState {
    pub(in crate::runtime) program: RefCell<regex::Regex>,
    realm: Weak<RealmAnchor>,
    legacy: bool,
}

pub(in crate::runtime) enum RegExpInvocation<'a> {
    Call,
    Construct(Option<&'a Value>),
}

impl RegExpState {
    fn is_in_realm(&self, context: &Context) -> bool {
        self.realm.as_ptr() == Rc::as_ptr(&context.realm_anchor)
    }

    fn update_legacy(&self, context: &mut Context, text: Value, captures: regex::Caps) {
        if self.is_in_realm(context) {
            if self.legacy {
                context.regexp_legacy.update(text, captures);
            } else {
                context.regexp_legacy.invalidate();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::runtime) enum RegExpBuiltin {
    Constructor,
    Compile,
    LegacyGet(u8),
    LegacySetInput(bool),
    Escape,
    Exec,
    Test,
    Match,
    MatchAll,
    Replace,
    Search,
    Split,
    Species,
    IteratorNext,
    Source,
    Flags,
    Flag(u8),
    ToString,
}

impl RegExpBuiltin {
    pub(in crate::runtime) fn name_length(self) -> (&'static str, u8) {
        match self {
            Self::Constructor => ("RegExp", 2),
            Self::Compile => ("compile", 2),
            Self::LegacyGet(index) => (legacy::getter_name(index), 0),
            Self::LegacySetInput(alias) => (if alias { "set $_" } else { "set input" }, 1),
            Self::Escape => ("escape", 1),
            Self::Exec => ("exec", 1),
            Self::Test => ("test", 1),
            Self::Match => ("[Symbol.match]", 1),
            Self::MatchAll => ("[Symbol.matchAll]", 1),
            Self::Replace => ("[Symbol.replace]", 2),
            Self::Search => ("[Symbol.search]", 1),
            Self::Split => ("[Symbol.split]", 2),
            Self::Species => ("get [Symbol.species]", 0),
            Self::IteratorNext => ("next", 0),
            Self::Source => ("get source", 0),
            Self::Flags => ("get flags", 0),
            Self::Flag(index) => (FLAG_PROPERTIES[usize::from(index)].2, 0),
            Self::ToString => ("toString", 0),
        }
    }

    pub(in crate::runtime) fn call(
        self,
        context: &mut Context,
        receiver: Value,
        arguments: Vec<Value>,
    ) -> Result<Value> {
        let mut arguments = arguments.into_iter();
        let argument = arguments.next().unwrap_or(Value::Undefined);
        match self {
            Self::Constructor => unreachable!("RegExp constructor is dispatched before methods"),
            Self::Compile => context.regexp_compile(
                receiver,
                argument,
                arguments.next().unwrap_or(Value::Undefined),
            ),
            Self::LegacyGet(index) => legacy::get(context, receiver, index),
            Self::LegacySetInput(_) => legacy::set_input(context, receiver, argument),
            Self::Escape => regexp_escape(context, argument),
            Self::Exec => exec::<true>(context, &receiver, argument),
            Self::Test => {
                if !is_object(&receiver) {
                    return context.type_error("RegExp.prototype.test requires an object");
                }
                let text = context.coerce_string_value(argument)?;
                let method = context.get(&receiver, "exec")?;
                if !method.is_callable() || context.is_current_regexp_builtin(&method, Self::Exec) {
                    exec::<false>(context, &receiver, text)
                } else {
                    let matched = call_regexp_exec(context, &receiver, text, &method)?;
                    Ok(Value::Bool(!matches!(matched, Value::Null)))
                }
            }
            Self::Match => regexp_match(context, &receiver, argument),
            Self::MatchAll => regexp_match_all(context, &receiver, argument),
            Self::Replace => regexp_replace(
                context,
                &receiver,
                argument,
                arguments.next().unwrap_or(Value::Undefined),
            ),
            Self::Search => regexp_search(context, &receiver, argument),
            Self::Split => regexp_split(
                context,
                &receiver,
                argument,
                arguments.next().unwrap_or(Value::Undefined),
            ),
            Self::Species => Ok(receiver),
            Self::IteratorNext => regexp_iterator_next(context, &receiver),
            Self::Source | Self::Flag(_) => {
                if let Value::Object(object) = &receiver {
                    if let Some(regexp) = object.regexp_program() {
                        return Ok(match self {
                            Self::Source => regexp.original_utf16().map_or_else(
                                || Value::String("(?:)".into()),
                                |source| escape_regexp_source(source),
                            ),
                            Self::Flag(index) => Value::Bool(
                                regexp.flags.contains(FLAG_PROPERTIES[usize::from(index)].1),
                            ),
                            _ => unreachable!(),
                        });
                    }
                    if Rc::ptr_eq(object, context.regexp_prototype()) {
                        return Ok(if self == Self::Source {
                            Value::String("(?:)".into())
                        } else {
                            Value::Undefined
                        });
                    }
                }
                context.type_error("RegExp getter requires a regular expression")
            }
            Self::Flags => {
                if !is_object(&receiver) {
                    return context.type_error("RegExp.prototype.flags requires an object");
                }
                let mut flags = String::new();
                for (name, flag, _) in FLAG_PROPERTIES {
                    if Context::truthy(&context.get(&receiver, name)?) {
                        flags.push(flag);
                    }
                }
                Ok(Value::String(flags.into()))
            }
            Self::ToString => {
                if !is_object(&receiver) {
                    return context.type_error("RegExp.prototype.toString requires an object");
                }
                let source = context.get(&receiver, "source")?;
                let source = context.coerce_string_value(source)?;
                let flags = context.get(&receiver, "flags")?;
                let flags = context.coerce_string_value(flags)?;
                let mut out = vec![u16::from(b'/')];
                append_utf16(&mut out, &source);
                out.push(u16::from(b'/'));
                append_utf16(&mut out, &flags);
                Ok(utf16_value(out.into()))
            }
        }
    }

    pub(in crate::runtime) fn define_legacy_properties(backing: &Object) {
        legacy::define_properties(backing);
    }

    pub(in crate::runtime) fn is_legacy_property(name: &str) -> bool {
        legacy::is_property(name)
    }
}

impl Context {
    // Preserve a caller's raw intrinsic identity during foreign RegExp allocation.
    pub(in crate::runtime) fn bind_regexp_new_target(&self, value: &Value) -> Option<Value> {
        let Value::Native(constructor) = value else {
            return None;
        };
        if self.is_host_realm || !NativeFunction::is_regexp_constructor(value) {
            return None;
        }
        Some(NativeFunction::realm_builtin(Rc::new(RealmBuiltin {
            callable: constructor.clone(),
            backing: self.native_backing(value)?.into(),
            realm: Rc::downgrade(&self.realm_anchor),
        })))
    }

    fn is_current_regexp_constructor(&self, value: &Value) -> bool {
        self.is_current_regexp_builtin(value, RegExpBuiltin::Constructor)
    }

    fn is_current_regexp_builtin(&self, value: &Value, method: RegExpBuiltin) -> bool {
        let Value::Native(native) = value else {
            return false;
        };
        if let Some(binding) = native.realm_builtin_binding() {
            binding.realm.as_ptr() == Rc::as_ptr(&self.realm_anchor)
                && binding.callable.is_regexp_builtin(method)
        } else {
            !self.is_host_realm && native.is_regexp_builtin(method)
        }
    }

    pub(in crate::runtime) fn regexp_prototype(&self) -> &Rc<Object> {
        self.regexp_prototype.get_or_init(|| {
            let prototype = self.ordinary_object();
            for (name, method) in [
                ("constructor", RegExpBuiltin::Constructor),
                ("compile", RegExpBuiltin::Compile),
                ("exec", RegExpBuiltin::Exec),
                ("test", RegExpBuiltin::Test),
                ("toString", RegExpBuiltin::ToString),
            ] {
                prototype.define(name.into(), NativeFunction::regexp_builtin(method), false);
            }
            for (symbol, method) in [
                (Symbol::regexp_match(), RegExpBuiltin::Match),
                (Symbol::regexp_match_all(), RegExpBuiltin::MatchAll),
                (Symbol::regexp_replace(), RegExpBuiltin::Replace),
                (Symbol::regexp_search(), RegExpBuiltin::Search),
                (Symbol::regexp_split(), RegExpBuiltin::Split),
            ] {
                prototype.define_symbol(symbol, NativeFunction::regexp_builtin(method), false);
            }
            for (name, getter) in [
                ("source", RegExpBuiltin::Source),
                ("flags", RegExpBuiltin::Flags),
            ]
            .into_iter()
            .chain(
                FLAG_PROPERTIES
                    .into_iter()
                    .enumerate()
                    .map(|(index, (name, _, _))| (name, RegExpBuiltin::Flag(index as u8))),
            ) {
                prototype.define_accessor(
                    name.into(),
                    NativeFunction::regexp_builtin(getter),
                    true,
                    false,
                );
            }
            prototype
        })
    }

    pub(in crate::runtime) fn is_regexp(&mut self, value: &Value) -> Result<bool> {
        if !is_object(value) {
            return Ok(false);
        }
        let matcher = self.get_symbol(value, &Symbol::regexp_match())?;
        if matches!(matcher, Value::Undefined) {
            Ok(matches!(value, Value::Object(object) if object.regexp_state().is_some()))
        } else {
            Ok(Self::truthy(&matcher))
        }
    }

    pub(in crate::runtime) fn construct_regexp(
        &mut self,
        args: Vec<Value>,
        invocation: RegExpInvocation<'_>,
    ) -> Result<Value> {
        let mut args = args.into_iter();
        let pattern = args.next().unwrap_or(Value::Undefined);
        let mut flags = args.next().unwrap_or(Value::Undefined);
        let is_regexp = self.is_regexp(&pattern)?;
        if matches!(invocation, RegExpInvocation::Call)
            && is_regexp
            && matches!(flags, Value::Undefined)
        {
            let constructor = self.get(&pattern, "constructor")?;
            if self.is_current_regexp_constructor(&constructor) {
                return Ok(pattern);
            }
        }
        let original = branded_regexp_source_flags(&pattern);
        let source = if let Some((source, original_flags)) = original {
            if matches!(flags, Value::Undefined) {
                flags = original_flags;
            }
            source
        } else if is_regexp {
            let source = self.get(&pattern, "source")?;
            if matches!(flags, Value::Undefined) {
                flags = self.get(&pattern, "flags")?;
            }
            source
        } else {
            pattern
        };
        let new_target = match invocation {
            RegExpInvocation::Call => None,
            RegExpInvocation::Construct(target) => target,
        };
        let prototype = self.prototype_from_constructor(new_target, |context| {
            Prototype::Object(context.regexp_prototype().clone())
        })?;
        let legacy = new_target.is_none_or(|target| self.is_current_regexp_constructor(target));
        self.regexp_create(source, flags, prototype, legacy)
    }

    fn regexp_create(
        &mut self,
        source: Value,
        flags: Value,
        prototype: Prototype,
        legacy: bool,
    ) -> Result<Value> {
        let program = self.compile_regexp_program(source, flags)?;
        let state = self.regexp_state(program, legacy);
        Ok(Value::Object(Object::regular_expression(prototype, state)))
    }

    fn regexp_state(&self, program: regex::Regex, legacy: bool) -> RegExpState {
        RegExpState {
            program: RefCell::new(program),
            realm: Rc::downgrade(&self.realm_anchor),
            legacy,
        }
    }

    fn regexp_compile(&mut self, receiver: Value, pattern: Value, flags: Value) -> Result<Value> {
        let Value::Object(object) = &receiver else {
            return self.type_error("RegExp.prototype.compile requires a regular expression");
        };
        let Some(state) = object.regexp_state() else {
            return self.type_error("RegExp.prototype.compile requires a regular expression");
        };
        if !state.legacy || !state.is_in_realm(self) {
            return self
                .type_error("RegExp.prototype.compile requires a direct instance in this realm");
        }
        let (source, flags) =
            if let Some((source, original_flags)) = branded_regexp_source_flags(&pattern) {
                if !matches!(flags, Value::Undefined) {
                    return self.type_error(
                    "RegExp.prototype.compile flags must be undefined when the pattern is a RegExp",
                );
                }
                (source, original_flags)
            } else {
                (pattern, flags)
            };
        let program = self.compile_regexp_program(source, flags)?;
        *state.program.borrow_mut() = program;
        set_last_index(self, object, 0)?;
        Ok(receiver)
    }

    fn compile_regexp_program(&mut self, source: Value, flags: Value) -> Result<regex::Regex> {
        let source = if matches!(source, Value::Undefined) {
            Vec::new()
        } else {
            let text = self.coerce_string_value(source)?;
            string_units(&text)
                .expect("RegExp source is a string")
                .collect()
        };
        let flags: Rc<str> = if matches!(flags, Value::Undefined) {
            "".into()
        } else {
            match self.coerce_string_value(flags)? {
                Value::String(flags) => flags,
                Value::Utf16String(units) => match String::from_utf16(&units) {
                    Ok(flags) => flags.into(),
                    Err(_) => return self.syntax_error("invalid regular expression flag"),
                },
                _ => unreachable!("RegExp flags are a string"),
            }
        };
        if let Err(error) = crate::syntax::validate_regexp_pattern_utf16(&source, &flags) {
            return self.syntax_error(error);
        }
        regex::Regex::new_utf16(&source, &flags).map_err(crate::Control::Bail)
    }

    pub(in crate::runtime) fn regexp_literal(&self, literal: &[u16]) -> Result<Value> {
        let regexp = regex::parse_literal_utf16(literal).map_err(crate::Control::Bail)?;
        Ok(Value::Object(Object::regular_expression(
            Prototype::Object(self.regexp_prototype().clone()),
            self.regexp_state(regexp, true),
        )))
    }
}

fn branded_regexp_source_flags(value: &Value) -> Option<(Value, Value)> {
    let Value::Object(object) = value else {
        return None;
    };
    let regexp = object.regexp_program()?;
    let source = regexp
        .original_utf16()
        .map_or(Value::Undefined, |source| utf16_value(source.into()));
    let flags = Value::String(regexp.flags.as_str().into());
    Some((source, flags))
}

pub(in crate::runtime) fn string_pattern(
    context: &mut Context,
    receiver: Value,
    pattern: Value,
    method: RegExpBuiltin,
) -> Result<Value> {
    if Context::nullish(&receiver) {
        return context.type_error("String pattern methods require a receiver");
    }
    let symbol = match method {
        RegExpBuiltin::Match => Symbol::regexp_match(),
        RegExpBuiltin::MatchAll => Symbol::regexp_match_all(),
        RegExpBuiltin::Search => Symbol::regexp_search(),
        _ => unreachable!("String pattern operation"),
    };
    if is_object(&pattern) {
        if method == RegExpBuiltin::MatchAll {
            require_global_if_regexp(context, &pattern)?;
        }
        let matcher = context.get_symbol(&pattern, &symbol)?;
        if !Context::nullish(&matcher) {
            return Vm::call(context, &matcher, pattern, vec![receiver]);
        }
    }
    let text = context.coerce_string_value(receiver)?;
    let prototype = Prototype::Object(context.regexp_prototype().clone());
    let flags = if method == RegExpBuiltin::MatchAll {
        Value::String("g".into())
    } else {
        Value::Undefined
    };
    let regexp = context.regexp_create(pattern, flags, prototype, true)?;
    let matcher = context.get_symbol(&regexp, &symbol)?;
    Vm::call(context, &matcher, regexp, vec![text])
}

pub(in crate::runtime) fn require_global_if_regexp(context: &mut Context, pattern: &Value) -> Result<()> {
    if context.is_regexp(pattern)? {
        let flags = context.get(pattern, "flags")?;
        if Context::nullish(&flags) {
            return context.type_error("RegExp flags are null or undefined");
        }
        let flags = context.coerce_string_value(flags)?;
        if !string_units(&flags).unwrap().any(|unit| unit == 0x67) {
            return context.type_error("method requires a global RegExp");
        }
    }
    Ok(())
}

fn regexp_exec(context: &mut Context, receiver: &Value, text: Value) -> Result<Value> {
    let method = context.get(receiver, "exec")?;
    if method.is_callable() {
        call_regexp_exec(context, receiver, text, &method)
    } else {
        exec::<true>(context, receiver, text)
    }
}

fn call_regexp_exec(
    context: &mut Context,
    receiver: &Value,
    text: Value,
    method: &Value,
) -> Result<Value> {
    let result = Vm::call(context, method, receiver.clone(), vec![text])?;
    if !is_object(&result) && !matches!(result, Value::Null) {
        return context.type_error("RegExp exec must return an object or null");
    }
    Ok(result)
}

fn regexp_replace(
    context: &mut Context,
    receiver: &Value,
    argument: Value,
    replacement: Value,
) -> Result<Value> {
    if !is_object(receiver) {
        return context.type_error("RegExp replace requires an object");
    }
    let text = context.coerce_string_value(argument)?;
    let replacement = Replacement::new(context, replacement)?;
    let flags = context.get(receiver, "flags")?;
    let flags = context.coerce_string_value(flags)?;
    let flags = string_units(&flags).unwrap();
    let global = flags.clone().any(|unit| unit == 0x67);
    let unicode = flags.clone().any(|unit| matches!(unit, 0x75 | 0x76));
    let env = scope(None, false);
    env.borrow_mut().strict = true;
    let index = || Reference::Property(receiver.clone(), "lastIndex".into());
    if global {
        context.write_reference(index(), Value::Number(0.0), &env)?;
    }
    let units: Vec<_> = string_units(&text).unwrap().collect();
    let mut results = Vec::new();
    loop {
        context.tick()?;
        let result = regexp_exec(context, receiver, text.clone())?;
        if matches!(result, Value::Null) {
            break;
        }
        if global {
            let matched = context.get(&result, "0")?;
            let matched = context.coerce_string_value(matched)?;
            if string_length(&matched) == Some(0) {
                let at = read_last_index(context, receiver)?;
                let next = advance_string_index(&units, at, unicode);
                context.write_reference(index(), Value::Number(next as f64), &env)?;
            }
        }
        results.push(result);
        if !global {
            break;
        }
    }
    if results.is_empty() {
        return Ok(text);
    }
    let mut out = ReplacementOutput::new();
    let mut next = 0;
    for result in results {
        let length = context.get(&result, "length")?;
        let length = context
            .coerce_number(length)?
            .clamp(0.0, 9_007_199_254_740_991.0) as u64;
        let value = context.get(&result, "0")?;
        let value = context.coerce_string_value(value)?;
        let span = string_length(&value).unwrap();
        let position = context.get(&result, "index")?;
        let position = context
            .coerce_number(position)?
            .clamp(0.0, units.len() as f64) as usize;
        let mut captures = Vec::new();
        for capture in 1..length {
            context.tick()?;
            let value = context.get(&result, &capture.to_string())?;
            captures.push(if matches!(value, Value::Undefined) {
                value
            } else {
                context.coerce_string_value(value)?
            });
        }
        let groups = context.get(&result, "groups")?;
        let matched = ReplacementMatch {
            value,
            position,
            captures,
            groups,
        };
        if position >= next {
            out.append(context, &units[next..position])?;
            replacement.apply(context, &mut out, &text, &units, matched)?;
            next = position + span;
        } else {
            replacement.apply(
                context,
                &mut ReplacementOutput::new(),
                &text,
                &units,
                matched,
            )?;
        }
    }
    out.append(context, &units[next.min(units.len())..])?;
    Ok(out.finish())
}

fn regexp_search(context: &mut Context, receiver: &Value, argument: Value) -> Result<Value> {
    if !is_object(receiver) {
        return context.type_error("RegExp search requires an object");
    }
    let text = context.coerce_string_value(argument)?;
    let previous = context.get(receiver, "lastIndex")?;
    let zero = Value::Number(0.0);
    let env = scope(None, false);
    env.borrow_mut().strict = true;
    let index = || Reference::Property(receiver.clone(), "lastIndex".into());
    if !same_value(&previous, &zero) {
        context.write_reference(index(), zero, &env)?;
    }
    let result = regexp_exec(context, receiver, text)?;
    let current = context.get(receiver, "lastIndex")?;
    if !same_value(&current, &previous) {
        context.write_reference(index(), previous, &env)?;
    }
    if matches!(result, Value::Null) {
        Ok(Value::Number(-1.0))
    } else {
        context.get(&result, "index")
    }
}

fn advance_string_index(units: &[u16], position: u64, unicode: bool) -> u64 {
    let surrogate_pair = unicode
        && usize::try_from(position)
            .ok()
            .and_then(|position| units.get(position..))
            .is_some_and(|units| matches!(units, [0xd800..=0xdbff, 0xdc00..=0xdfff, ..]));
    position + if surrogate_pair { 2 } else { 1 }
}

fn regexp_match_all(context: &mut Context, receiver: &Value, argument: Value) -> Result<Value> {
    use crate::runtime::builtins::iterator::BuiltinIterator;
    if !is_object(receiver) {
        return context.type_error("RegExp matchAll requires an object");
    }
    let text = context.coerce_string_value(argument)?;
    let constructor = crate::runtime::execution::class::species_constructor(
        context,
        receiver,
        NativeFunction::regexp_builtin(RegExpBuiltin::Constructor),
    )?;
    let flags = context.get(receiver, "flags")?;
    let flags = context.coerce_string_value(flags)?;
    let matcher =
        context.construct_value(&constructor, None, vec![receiver.clone(), flags.clone()], 0)?;
    let last_index = read_last_index(context, receiver)?;
    write_last_index(context, &matcher, Value::Number(last_index as f64))?;
    let flags = string_units(&flags).unwrap();
    let global = flags.clone().any(|unit| unit == 0x67);
    let unicode_units = (global && flags.clone().any(|unit| matches!(unit, 0x75 | 0x76)))
        .then(|| string_units(&text).unwrap().collect());
    let state = BuiltinIterator::RegExpString {
        matcher,
        text,
        unicode_units,
        global,
        done: false,
    };
    Ok(Value::Object(Object::iterator(
        context.regexp_string_iterator_prototype().clone(),
        state,
    )))
}

fn regexp_iterator_next(context: &mut Context, receiver: &Value) -> Result<Value> {
    use crate::runtime::builtins::iterator::{BuiltinIterator, iterator_result};
    let Value::Object(object) = receiver else {
        return context.type_error("RegExp iterator next called on an incompatible receiver");
    };
    let Some(state) = object.iterator_state() else {
        return context.type_error("RegExp iterator next called on an incompatible receiver");
    };
    let (matcher, text, unicode_units, global) = {
        let state = state.borrow();
        let BuiltinIterator::RegExpString {
            matcher,
            text,
            unicode_units,
            global,
            done,
        } = &*state
        else {
            return context.type_error("RegExp iterator next called on an incompatible receiver");
        };
        if *done {
            return Ok(iterator_result(context, Value::Undefined, true));
        }
        (
            matcher.clone(),
            text.clone(),
            unicode_units.clone(),
            *global,
        )
    };
    let result = regexp_exec(context, &matcher, text)?;
    let exhausted = matches!(result, Value::Null);
    if exhausted || !global {
        state.borrow_mut().clear_target();
        return Ok(if exhausted {
            iterator_result(context, Value::Undefined, true)
        } else {
            iterator_result(context, result, false)
        });
    }
    let value = context.get(&result, "0")?;
    let value = context.coerce_string_value(value)?;
    if string_length(&value) == Some(0) {
        let index = read_last_index(context, &matcher)?;
        let next = match unicode_units {
            Some(units) => advance_string_index(&units, index, true),
            None => index + 1,
        };
        write_last_index(context, &matcher, Value::Number(next as f64))?;
    }
    Ok(iterator_result(context, result, false))
}

fn write_last_index(context: &mut Context, matcher: &Value, value: Value) -> Result<()> {
    let env = scope(None, false);
    env.borrow_mut().strict = true;
    let index = Reference::Property(matcher.clone(), "lastIndex".into());
    context.write_reference(index, value, &env)
}

fn regexp_split(
    context: &mut Context,
    receiver: &Value,
    argument: Value,
    limit: Value,
) -> Result<Value> {
    if !is_object(receiver) {
        return context.type_error("RegExp split requires an object");
    }
    let text = context.coerce_string_value(argument)?;
    let constructor = crate::runtime::execution::class::species_constructor(
        context,
        receiver,
        NativeFunction::regexp_builtin(RegExpBuiltin::Constructor),
    )?;
    let flags = context.get(receiver, "flags")?;
    let flags = context.coerce_string_value(flags)?;
    let mut flags: Vec<_> = string_units(&flags).expect("flags are a string").collect();
    let unicode = flags.iter().any(|unit| matches!(unit, 0x75 | 0x76));
    if !flags.contains(&u16::from(b'y')) {
        flags.push(u16::from(b'y'));
    }
    let splitter = context.construct_value(
        &constructor,
        None,
        vec![receiver.clone(), utf16_value(flags.into())],
        0,
    )?;
    let limit = split_limit(context, limit)?;
    let mut parts = Vec::new();
    if limit == 0 {
        return Ok(context.create_array(parts));
    }
    let units: Vec<_> = string_units(&text).expect("text is a string").collect();
    if units.is_empty() {
        if matches!(regexp_exec(context, &splitter, text.clone())?, Value::Null) {
            parts.push(text);
        }
        return Ok(context.create_array(parts));
    }
    let env = scope(None, false);
    env.borrow_mut().strict = true;
    let (mut start, mut cursor) = (0, 0);
    while cursor < units.len() {
        context.tick()?;
        let index = Reference::Property(splitter.clone(), "lastIndex".into());
        context.write_reference(index, Value::Number(cursor as f64), &env)?;
        let matched = regexp_exec(context, &splitter, text.clone())?;
        if !matches!(matched, Value::Null) {
            let end = read_last_index(context, &splitter)?.min(units.len() as u64) as usize;
            if end != start {
                parts.push(utf16_value(Rc::from(&units[start..cursor])));
                if parts.len() == limit {
                    return Ok(context.create_array(parts));
                }
                let captures = context.get(&matched, "length")?;
                let captures = context
                    .coerce_number(captures)?
                    .clamp(0.0, 9_007_199_254_740_991.0) as u64;
                for index in 1..captures {
                    context.tick()?;
                    parts.push(context.get(&matched, &index.to_string())?);
                    if parts.len() == limit {
                        return Ok(context.create_array(parts));
                    }
                }
                start = end;
                cursor = start;
                continue;
            }
        }
        cursor = advance_string_index(&units, cursor as u64, unicode) as usize;
    }
    parts.push(utf16_value(Rc::from(&units[start..])));
    Ok(context.create_array(parts))
}

fn regexp_match(context: &mut Context, receiver: &Value, argument: Value) -> Result<Value> {
    if !is_object(receiver) {
        return context.type_error("RegExp match requires an object");
    }
    let text = context.coerce_string_value(argument)?;
    let flags = context.get(receiver, "flags")?;
    let flags = context.coerce_string_value(flags)?;
    let mut global = false;
    let mut unicode = false;
    for unit in string_units(&flags).expect("RegExp flags are a string") {
        global |= unit == u16::from(b'g');
        unicode |= matches!(unit, 0x75 | 0x76);
    }
    if !global {
        return regexp_exec(context, receiver, text);
    }
    let env = scope(None, false);
    env.borrow_mut().strict = true;
    let index = Reference::Property(receiver.clone(), "lastIndex".into());
    context.write_reference(index, Value::Number(0.0), &env)?;
    let mut matches = Vec::new();
    let mut units = None;
    loop {
        context.tick()?;
        let matched = regexp_exec(context, receiver, text.clone())?;
        if matches!(matched, Value::Null) {
            break;
        }
        let value = context.get(&matched, "0")?;
        let value = context.coerce_string_value(value)?;
        if string_units(&value).is_some_and(|mut units| units.next().is_none()) {
            let at = read_last_index(context, receiver)?;
            let next = if unicode {
                let units = units.get_or_insert_with(|| {
                    string_units(&text)
                        .expect("RegExp input is a string")
                        .collect::<Vec<_>>()
                });
                advance_string_index(units, at, unicode)
            } else {
                at + 1
            };
            let index = Reference::Property(receiver.clone(), "lastIndex".into());
            context.write_reference(index, Value::Number(next as f64), &env)?;
        }
        matches.push(value);
    }
    if matches.is_empty() {
        Ok(Value::Null)
    } else {
        Ok(context.create_array(matches))
    }
}

fn read_last_index(context: &mut Context, receiver: &Value) -> Result<u64> {
    let value = context.get(receiver, "lastIndex")?;
    Ok(context
        .coerce_number(value)?
        .clamp(0.0, 9_007_199_254_740_991.0) as u64)
}

fn regexp_escape(context: &Context, argument: Value) -> Result<Value> {
    let Some(mut input) = string_units(&argument).map(Iterator::peekable) else {
        return context.type_error("RegExp.escape requires a string");
    };
    let mut out = Vec::new();
    while let Some(unit) = input.next() {
        if (0xd800..=0xdbff).contains(&unit)
            && input
                .peek()
                .is_some_and(|next| (0xdc00..=0xdfff).contains(next))
        {
            out.push(unit);
            out.push(input.next().unwrap());
            continue;
        }
        let byte = u8::try_from(unit).ok();
        if byte.is_some_and(|ch| b"^$\\.*+?()[]{}|/".contains(&ch)) {
            out.push(u16::from(b'\\'));
            out.push(unit);
        } else if let Some(escape) = match unit {
            0x09 => Some(b't'),
            0x0a => Some(b'n'),
            0x0b => Some(b'v'),
            0x0c => Some(b'f'),
            0x0d => Some(b'r'),
            _ => None,
        } {
            out.extend([u16::from(b'\\'), u16::from(escape)]);
        } else if byte.is_some_and(|ch| {
            (out.is_empty() && ch.is_ascii_alphanumeric()) || b",-=<>#&!%:;@~'`\"".contains(&ch)
        }) || char::from_u32(u32::from(unit)).is_none_or(crate::runtime::js_whitespace)
        {
            let (kind, digits) = if unit < 0x100 { (b'x', 2) } else { (b'u', 4) };
            out.extend([u16::from(b'\\'), u16::from(kind)]);
            for shift in (0..digits).rev() {
                let digit = usize::from((unit >> (4 * shift)) & 0xf);
                out.push(u16::from(b"0123456789abcdef"[digit]));
            }
        } else {
            out.push(unit);
        }
    }
    Ok(utf16_value(out.into()))
}

fn escape_regexp_source(source: &[u16]) -> Value {
    const SLASH: u16 = b'/' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    const LEFT_BRACKET: u16 = b'[' as u16;
    const RIGHT_BRACKET: u16 = b']' as u16;
    fn line_escape(unit: u16) -> Option<&'static str> {
        match unit {
            0x0a => Some(r"\n"),
            0x0d => Some(r"\r"),
            0x2028 => Some(r"\u2028"),
            0x2029 => Some(r"\u2029"),
            _ => None,
        }
    }
    if source.is_empty() {
        return Value::String("(?:)".into());
    }
    let mut out = Vec::with_capacity(source.len());
    let mut class = false;
    let mut units = source.iter().copied();
    while let Some(unit) = units.next() {
        match unit {
            BACKSLASH => {
                let next = units.next().expect("parsed regular expression escape");
                if let Some(escape) = line_escape(next) {
                    out.extend(escape.encode_utf16());
                } else {
                    out.extend([unit, next]);
                }
            }
            SLASH if !class => out.extend([BACKSLASH, unit]),
            _ => {
                if unit == LEFT_BRACKET {
                    class = true;
                } else if unit == RIGHT_BRACKET {
                    class = false;
                }
                if let Some(escape) = line_escape(unit) {
                    out.extend(escape.encode_utf16());
                } else {
                    out.push(unit);
                }
            }
        }
    }
    utf16_value(out.into())
}

fn set_last_index(context: &Context, object: &Object, index: usize) -> Result<()> {
    if !object
        .own_property("lastIndex")
        .is_some_and(|property| property.writable)
    {
        return context.type_error("cannot write RegExp lastIndex");
    }
    object.set("lastIndex".into(), Value::Number(index as f64));
    Ok(())
}

fn exec<const RETURN_ARRAY: bool>(
    context: &mut Context,
    receiver: &Value,
    argument: Value,
) -> Result<Value> {
    let Value::Object(object) = receiver else {
        return context.type_error("RegExp.prototype.exec requires a regular expression");
    };
    let Some(state) = object.regexp_state() else {
        return context.type_error("RegExp.prototype.exec requires a regular expression");
    };
    let text = context.coerce_string_value(argument)?;
    let units: Vec<u16> = string_units(&text)
        .expect("RegExp input is a string")
        .collect();
    let last_index = usize::try_from(read_last_index(context, receiver)?).unwrap_or(usize::MAX);
    let regexp = state.program.borrow();
    let advances = regexp.global || regexp.flags.contains('y');
    let start = if advances { last_index } else { 0 };
    let captures = regexp
        .exec_at_utf16(&units, start)
        .map_err(|message| crate::Control::Bail(message.into()))?;
    let Some(captures) = captures else {
        if advances {
            set_last_index(context, object, 0)?;
        }
        return Ok(if RETURN_ARRAY {
            Value::Null
        } else {
            Value::Bool(false)
        });
    };
    let (start, end) = captures
        .first()
        .and_then(|span| *span)
        .expect("match has a full capture");
    if advances {
        set_last_index(context, object, end)?;
    }
    if !RETURN_ARRAY {
        state.update_legacy(context, text, captures);
        return Ok(Value::Bool(true));
    }
    let indices = regexp.flags.contains('d').then(|| {
        let values: Vec<_> = captures
            .iter()
            .map(|span| match span {
                Some((start, end)) => context.create_array(vec![
                    Value::Number(*start as f64),
                    Value::Number(*end as f64),
                ]),
                None => Value::Undefined,
            })
            .collect();
        let groups = capture_groups(&regexp, &values);
        let indices = context.create_array(values);
        if let Value::Array(array) = &indices {
            array
                .named_properties()
                .define("groups".into(), groups, true);
        }
        indices
    });
    let values: Vec<_> = captures
        .iter()
        .map(|&span| match span {
            Some((start, end)) => utf16_value(units[start..end].into()),
            None => Value::Undefined,
        })
        .collect();
    let groups = capture_groups(&regexp, &values);
    let result = context.create_array(values);
    if let Value::Array(array) = &result {
        let properties = array.named_properties();
        properties.define("index".into(), Value::Number(start as f64), true);
        properties.define("input".into(), text.clone(), true);
        properties.define("groups".into(), groups, true);
        if let Some(indices) = indices {
            properties.define("indices".into(), indices, true);
        }
    }
    state.update_legacy(context, text, captures);
    Ok(result)
}

fn capture_groups(regexp: &regex::Regex, values: &[Value]) -> Value {
    let mut captures = regexp.named_captures().peekable();
    if captures.peek().is_none() {
        return Value::Undefined;
    }
    let groups = Object::new(None);
    for (name, slots) in captures {
        let value = slots
            .iter()
            .map(|&slot| &values[slot])
            .find(|value| !matches!(value, Value::Undefined))
            .cloned()
            .unwrap_or(Value::Undefined);
        groups.define(name.into(), value, true);
    }
    Value::Object(groups)
}
