//! Dispatches native calls and applies their JavaScript calling conventions.

use super::{
    ArrayBuiltin, Capability, Context, Control, FinallyAction, FinallyHandler, Native,
    NativeFunction, NumberFormatBuiltin, ObjectBuiltin, Promise, RegExpBuiltin, RegExpInvocation,
    Result, Value, Vm, bigint,
};

impl NativeFunction {
    pub(in crate::runtime) fn call(
        &self,
        ctx: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        // Generator requests can synchronously resume another activation.
        // Keep that path out of the larger builtin-dispatch frame.
        match self.0 {
            Native::RealmBuiltin(ref binding) => binding.call(ctx, this, args),
            Native::Generator(method, asynchronous) => {
                let value = args.into_iter().next().unwrap_or(Value::Undefined);
                if asynchronous {
                    ctx.call_async_generator(method, this, value)
                } else {
                    method.call(ctx, this, value)
                }
            }
            _ => self.call_non_generator(ctx, this, args),
        }
    }

    #[inline(never)]
    fn call_non_generator(
        &self,
        ctx: &mut Context,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value> {
        match self.0 {
            Native::ShadowRealm(method) => return method.call(ctx, this, args),
            Native::Proxy(method) => return method.call(ctx, args),
            Native::Function | Native::SpecialFunction(_) => {
                return self.construct_dynamic(ctx, args, None);
            }
            Native::Error(kind) => return ctx.construct_error(kind, args, None),
            Native::ErrorToString => return ctx.format_error(this),
            Native::ErrorStack(false) => return ctx.get_error_stack(this),
            Native::ErrorStack(true) => {
                return ctx
                    .set_error_stack(this, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            Native::Stack(method) => return method.call(ctx, this, args),
            Native::HostFunction(ref function) => return (function.callback)(ctx, this, args),
            Native::Atomics(method) => return method.call(ctx, args),
            Native::Buffer(method) => return method.call(ctx, this, args),
            Native::Date(method) => return method.call(ctx, this, args),
            Native::PlainDate(method) => return method.call(ctx, this, args),
            Native::ZonedDateTime(method) => return method.call(ctx, this, args),
            Native::PlainMonthDay(method) => return method.call(ctx, this, args),
            Native::PlainYearMonth(method) => return method.call(ctx, this, args),
            Native::PlainDateTime(method) => return method.call(ctx, this, args),
            Native::PlainTime(method) => return method.call(ctx, this, args),
            Native::Instant(method) => return method.call(ctx, this, args),
            Native::Duration(method) => return method.call(ctx, this, args),
            Native::DataView(method) => return method.call(ctx, this, args),
            Native::Typed(method) => return method.call(ctx, this, args),
            Native::RegExp(RegExpBuiltin::Constructor) => {
                return ctx.construct_regexp(args, RegExpInvocation::Call);
            }
            Native::RegExp(method) => return method.call(ctx, this, args),
            Native::Collator(method) => return method.call(ctx, this, args),
            Native::PluralRules(method) => return method.call(ctx, this, args),
            Native::ListFormat(method) => return method.call(ctx, this, args),
            Native::NumberFormat(method) => return method.call(ctx, this, args),
            Native::DateTimeFormat(method) => return method.call(ctx, this, args),
            Native::DurationFormat(method) => return method.call(ctx, this, args),
            Native::Collection(method) => return method.call(ctx, this, args),
            Native::WeakCollection(method) => return method.call(ctx, this, args),
            Native::WeakRef(method) => return method.call(ctx, this),
            Native::FinalizationRegistry(method) => return method.call(ctx, this, args),
            Native::Iterator(method) => return method.call(ctx, this, args),
            Native::StringBuiltin(method) => return method.call(ctx, this, args),
            Native::Math(method) => return method.call(ctx, args),
            Native::Uri(method) => {
                return method.call(ctx, args.into_iter().next().unwrap_or(Value::Undefined));
            }
            _ => {}
        }
        if let Native::Object(method) = self.0 {
            return method.call(ctx, this, args);
        }
        if let Native::Array(method) = self.0 {
            if method == ArrayBuiltin::Constructor {
                return crate::runtime::builtins::array::construct(ctx, args)
                    .map(|array| ctx.attach_array_prototype(array));
            }
            if method == ArrayBuiltin::ToString {
                let join = ctx.get(&this, "join")?;
                if join.is_callable() {
                    return Vm::call(ctx, &join, this, Vec::new());
                }
                return ObjectBuiltin::ToString.call(ctx, this, Vec::new());
            }
            if method == ArrayBuiltin::Push
                && args
                    .iter()
                    .any(|value| matches!(value, Value::Object(_) | Value::Array(_)))
            {
                ctx.heap.record_mutation(&this);
            }
            return method.call(ctx, this, args);
        }
        let mut args = args.into_iter();
        let first = args.next();
        if let Native::Number(method) = self.0 {
            return method.call(ctx, this, first, args.next());
        }
        if matches!(self.0, Native::String) {
            return match first {
                None => Ok(Value::String("".into())),
                Some(value @ (Value::String(_) | Value::Utf16String(_))) => Ok(value),
                Some(
                    value @ (Value::Undefined
                    | Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::BigInt(_)
                    | Value::Symbol(_)),
                ) => Ok(Value::String(value.to_string().into())),
                Some(value) => ctx.coerce_string_value(value),
            };
        }
        let first = first.unwrap_or(Value::Undefined);
        match &self.0 {
            Native::Array(_) => unreachable!("Array methods dispatch before consuming arguments"),
            Native::StringBuiltin(_) => {
                unreachable!("String methods dispatch before consuming arguments")
            }
            Native::Error(_) | Native::ErrorToString | Native::ErrorStack(_) => {
                unreachable!("Error methods dispatch before consuming arguments")
            }
            Native::Object(_) => unreachable!("Object methods dispatch before consuming arguments"),
            Native::Function | Native::SpecialFunction(_) => {
                unreachable!("constructors dispatch before consuming arguments")
            }
            Native::ErrorIsError => Ok(Value::Bool(
                matches!(first, Value::Object(object) if object.is_error()),
            )),
            Native::Eval => ctx.perform_eval(first, None),
            Native::AbstractModuleSource => ctx.type_error("AbstractModuleSource is abstract"),
            Native::HostEvalScript => ctx.eval_host_script(first),
            Native::HostDetachArrayBuffer => {
                ctx.detach_host_buffer(first, args.next().unwrap_or(Value::Undefined))
            }
            Native::ModuleSourceTag => Ok(match this {
                Value::Object(object) => object
                    .module_source_data()
                    .map_or(Value::Undefined, |source| {
                        Value::String(source.class_name.clone())
                    }),
                _ => Value::Undefined,
            }),
            Native::JsonParse => crate::runtime::builtins::json::parse(
                ctx,
                first,
                args.next().unwrap_or(Value::Undefined),
            ),
            Native::JsonStringify => crate::runtime::builtins::json::stringify(
                ctx,
                first,
                args.next().unwrap_or(Value::Undefined),
                args.next().unwrap_or(Value::Undefined),
            ),
            Native::JsonRaw => crate::runtime::builtins::json::raw(ctx, first),
            Native::IntlSupportedValuesOf => {
                crate::runtime::intl::intl_supported_values::supported_values_of(ctx, first)
            }
            Native::RegExp(_) => unreachable!("RegExp methods are dispatched above"),
            Native::Collator(_) => unreachable!("Intl.Collator is dispatched above"),
            Native::PluralRules(_) => unreachable!("Intl.PluralRules is dispatched above"),
            Native::ListFormat(_) => unreachable!("Intl.ListFormat is dispatched above"),
            Native::NumberFormat(_) => unreachable!("Intl.NumberFormat is dispatched above"),
            Native::DateTimeFormat(_) => unreachable!("Intl.DateTimeFormat is dispatched above"),
            Native::DurationFormat(_) => unreachable!("Intl.DurationFormat is dispatched above"),
            Native::Proxy(_) => unreachable!("Proxy methods are dispatched above"),
            Native::ShadowRealm(_) => unreachable!("ShadowRealm methods are dispatched above"),
            Native::RealmBuiltin(_) => unreachable!("realm builtins are dispatched above"),
            Native::JsonIsRaw => Ok(Value::Bool(
                matches!(first, Value::Object(object) if object.is_raw_json()),
            )),
            Native::Math(_) => unreachable!("Math methods preserve argument presence"),
            Native::Uri(_) => unreachable!("URI functions are dispatched above"),
            Native::Boolean => Ok(Value::Bool(Context::truthy(&first))),
            Native::BigInt => bigint::convert(ctx, first),
            Native::Symbol(builtin) => builtin.call(ctx, this, first),
            Native::Iterator(_) => unreachable!("iterator methods preserve argument presence"),
            Native::Generator(..) => unreachable!("generator requests are dispatched separately"),
            Native::BigIntNarrow(signed) => {
                bigint::narrow(ctx, first, args.next().unwrap_or(Value::Undefined), *signed)
            }
            Native::PrimitiveMethod(kind, stringify) => kind.method(ctx, this, *stringify, first),
            Native::PrimitiveLocaleString(kind) => {
                let value = kind.method(ctx, this, false, Value::Undefined)?;
                let formatter = ctx.construct_number_format(
                    vec![first, args.next().unwrap_or(Value::Undefined)],
                    None,
                )?;
                NumberFormatBuiltin::Format.call(ctx, formatter, vec![value])
            }
            Native::String => unreachable!("String distinguishes missing arguments from undefined"),
            Native::Number(_) => {
                unreachable!("Number methods dispatch before defaulting arguments")
            }
            Native::Promise => ctx.type_error("Promise constructor requires new"),
            Native::Resolve if Self::is_promise_constructor(&this) => {
                Ok(Value::Promise(ctx.promise_for(first)?))
            }
            Native::Reject if Self::is_promise_constructor(&this) => {
                let promise = Promise::pending();
                ctx.settle(&promise, Err(first));
                Ok(Value::Promise(promise))
            }
            Native::Resolve => ctx.promise_resolve_for(&this, first),
            Native::PromiseSpecies => Ok(this),
            Native::Reject => {
                let capability = Capability::new(ctx, &this)?;
                capability.reject(ctx, first)?;
                Ok(capability.promise)
            }
            Native::Combinator(method) => method.call(ctx, this, first),
            Native::WithResolvers => Ok(Capability::new(ctx, &this)?.into_object(ctx)),
            Native::PromiseTry => {
                let capability = Capability::new(ctx, &this)?;
                match Vm::call(ctx, &first, Value::Undefined, args.collect()) {
                    Ok(value) => capability.resolve(ctx, value)?,
                    Err(Control::Throw(reason)) => capability.reject(ctx, reason)?,
                    Err(error) => return Err(error),
                };
                Ok(capability.promise)
            }
            Native::CapabilityExecutor(executor) => {
                executor.call(ctx, first, args.next().unwrap_or(Value::Undefined))
            }
            Native::CombinatorElement(element, reject) => element.call(ctx, first, *reject),
            Native::Catch => {
                let then = ctx.get(&this, "then")?;
                Vm::call(ctx, &then, this, vec![Value::Undefined, first])
            }
            Native::Then => ctx.promise_then(this, first, args.next().unwrap_or(Value::Undefined)),
            Native::Finally => ctx.promise_finally(this, first),
            Native::FinallyHandler(handler) => match &handler.action {
                FinallyAction::Cleanup {
                    callback,
                    constructor,
                } => {
                    let cleanup = Vm::call(ctx, callback, Value::Undefined, Vec::new())?;
                    let cleanup = ctx.promise_resolve_for(constructor, cleanup)?;
                    let thunk =
                        FinallyHandler::function(FinallyAction::Complete(first), handler.reject);
                    let then = ctx.get(&cleanup, "then")?;
                    Vm::call(ctx, &then, cleanup, vec![thunk])
                }
                FinallyAction::Complete(value) if handler.reject => {
                    Err(Control::Throw(value.clone()))
                }
                FinallyAction::Complete(value) => Ok(value.clone()),
            },
            Native::Settle { resolver, reject } => {
                ctx.use_resolver(resolver, *reject, first)?;
                Ok(Value::Undefined)
            }
            Native::Stack(_) => unreachable!("stack methods are dispatched above"),
            Native::HostFunction(_) => unreachable!("host functions are dispatched above"),
            Native::Atomics(_) => unreachable!("Atomics methods are dispatched above"),
            Native::Buffer(_) => unreachable!("buffer methods are dispatched above"),
            Native::Date(_) => unreachable!("Date methods are dispatched above"),
            Native::PlainDate(_) => unreachable!("Temporal.PlainDate methods are dispatched above"),
            Native::ZonedDateTime(_) => {
                unreachable!("Temporal.ZonedDateTime methods are dispatched above")
            }
            Native::PlainMonthDay(_) => {
                unreachable!("Temporal.PlainMonthDay methods are dispatched above")
            }
            Native::PlainYearMonth(_) => {
                unreachable!("Temporal.PlainYearMonth methods are dispatched above")
            }
            Native::PlainDateTime(_) => {
                unreachable!("Temporal.PlainDateTime methods are dispatched above")
            }
            Native::PlainTime(_) => unreachable!("Temporal.PlainTime methods are dispatched above"),
            Native::Instant(_) => unreachable!("Temporal.Instant methods are dispatched above"),
            Native::Duration(_) => unreachable!("Temporal.Duration methods are dispatched above"),
            Native::DataView(_) => unreachable!("DataView methods are dispatched above"),
            Native::Typed(_) => unreachable!("typed array methods are dispatched above"),
            Native::FinalizationRegistry(_) => unreachable!("finalization methods dispatch above"),
            Native::WeakRef(_) => unreachable!("WeakRef methods dispatch above"),
            Native::WeakCollection(_) => unreachable!("weak collection methods dispatch above"),
            Native::Collection(_) => unreachable!("collection methods are dispatched above"),
            Native::ThrowTypeError => ctx.type_error("restricted function property"),
            Native::QueueMicrotask => ctx.queue_microtask(first),
        }
    }
}
