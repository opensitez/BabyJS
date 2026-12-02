use crate::runtime::{
    Context, DebugScope, EvalError, NativeFunction, PropertyValue, Value, builtins::bigint,
    intrinsic, ordinary_object, to_number,
};
use crate::{Expr, OptionalChainOperation, SourceKind, Stmt, Vm, compile};

/// A JavaScript expression parsed for read-only inspection of a paused frame.
///
/// Values come from the frame's bindings and ordinary data properties.
/// Assignment, calls, construction and property getters cannot run here.
pub struct DebugExpression(Expr);

impl DebugExpression {
    pub fn parse(source: &str) -> Result<Self, String> {
        let framed = format!("({source}\n)");
        let statements = compile(&framed, SourceKind::Script, None)?;
        let mut statements = statements.into_iter();
        match (statements.next(), statements.next()) {
            (Some(Stmt::Expr(expression)), None) => Ok(Self(expression)),
            _ => Err("expected one debugger expression".into()),
        }
    }

    pub(in crate::runtime) fn evaluate(&self, bindings: &DebugScope) -> Result<Value, String> {
        evaluate(&self.0, bindings)
    }
}

fn binding(bindings: &DebugScope, name: &str, missing_as_undefined: bool) -> Result<Value, String> {
    match bindings.binary_search_by(|(binding, _)| binding.as_ref().cmp(name)) {
        Ok(index) => bindings[index]
            .1
            .clone()
            .ok_or_else(|| format!("{name} = <uninitialized>")),
        Err(_) => intrinsic(name)
            .or_else(|| missing_as_undefined.then_some(Value::Undefined))
            .ok_or_else(|| format!("{name} is not in scope")),
    }
}

fn evaluate(expression: &Expr, bindings: &DebugScope) -> Result<Value, String> {
    match expression {
        Expr::Num(number) => Ok(Value::Number(*number)),
        Expr::BigInt(magnitude) => Ok(bigint::literal(magnitude)),
        Expr::Str(text) => Ok(Value::String(text.clone())),
        Expr::Id(name) => binding(bindings, name, false),
        Expr::This => binding(bindings, "this", true),
        Expr::Member(receiver, name) => member(&evaluate(receiver, bindings)?, name),
        Expr::OptionalChain(base, steps) => {
            if steps
                .iter()
                .any(|step| matches!(step.operation, OptionalChainOperation::Call(_)))
            {
                return Err("calls are outside read-only debugger inspection".into());
            }
            let mut receiver = evaluate(base, bindings)?;
            for step in steps {
                if step.optional && Context::nullish(&receiver) {
                    return Ok(Value::Undefined);
                }
                receiver = match &step.operation {
                    OptionalChainOperation::Member(name) => member(&receiver, name)?,
                    OptionalChainOperation::Index(index) => {
                        let index = evaluate(index, bindings)?;
                        indexed_property(&receiver, &index)?
                    }
                    OptionalChainOperation::Call(_) => unreachable!("calls checked above"),
                };
            }
            Ok(receiver)
        }
        Expr::Index(receiver, index) => {
            let receiver = evaluate(receiver, bindings)?;
            let index = evaluate(index, bindings)?;
            indexed_property(&receiver, &index)
        }
        Expr::Bin(op, left, right) => {
            let left = evaluate(left, bindings)?;
            match *op {
                "&&" if !Context::truthy(&left) => Ok(left),
                "||" if Context::truthy(&left) => Ok(left),
                "??" if !Context::nullish(&left) => Ok(left),
                "&&" | "||" | "??" => evaluate(right, bindings),
                _ => {
                    let right = evaluate(right, bindings)?;
                    Context::binary(op, &left, &right)
                        .map_err(|error| EvalError::from_control(error).to_string())
                }
            }
        }
        Expr::Cond(test, yes, no) => {
            if Context::truthy(&evaluate(test, bindings)?) {
                evaluate(yes, bindings)
            } else {
                evaluate(no, bindings)
            }
        }
        Expr::Unary(op @ ("!" | "+" | "-" | "void"), argument) => {
            let value = evaluate(argument, bindings)?;
            if let Value::BigInt(number) = &value
                && matches!(*op, "+" | "-")
            {
                return match *op {
                    "-" => Ok(bigint::value(-number.as_ref())),
                    _ => Err("Uncaught TypeError: unary + cannot convert BigInt to Number".into()),
                };
            }
            Ok(match *op {
                "!" => Value::Bool(!Context::truthy(&value)),
                "+" => Value::Number(to_number(&value)),
                "-" => Value::Number(-to_number(&value)),
                _ => Value::Undefined,
            })
        }
        Expr::Unary("typeof", argument) => {
            let value = match argument.as_ref() {
                Expr::Id(name) => binding(bindings, name, true)?,
                _ => evaluate(argument, bindings)?,
            };
            let kind = match value {
                Value::Undefined => "undefined",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::BigInt(_) => "bigint",
                Value::Symbol(_) => "symbol",
                Value::String(_) => "string",
                Value::Function(_) | Value::Native(_) => "function",
                _ => "object",
            };
            Ok(Value::String(kind.into()))
        }
        _ => Err("expression is outside read-only debugger inspection".into()),
    }
}

fn member(receiver: &Value, name: &str) -> Result<Value, String> {
    if name.starts_with('#') {
        return Err("private property inspection is unavailable".into());
    }
    property(receiver, name)
}

fn indexed_property(receiver: &Value, index: &Value) -> Result<Value, String> {
    let Value::Symbol(symbol) = index else {
        if crate::runtime::is_object(index) {
            return Err("property key coercion is outside read-only debugger inspection".into());
        }
        return property(receiver, &Context::property_key(index));
    };
    let property = match receiver {
        Value::Array(array) => array.symbol_property(symbol),
        receiver => ordinary_object(receiver).and_then(|object| object.symbol_property(symbol)),
    };
    match property.map(|property| property.value) {
        Some(PropertyValue::Accessor { .. }) => Err(format!("{symbol} is an accessor property")),
        Some(value) => Ok(value.inspect()),
        None if Context::nullish(receiver) => Err(format!("cannot read {symbol} from {receiver}")),
        None => Ok(Value::Undefined),
    }
}

fn property(receiver: &Value, name: &str) -> Result<Value, String> {
    if let Some(object) = ordinary_object(receiver) {
        return match object.property(name).map(|property| property.value) {
            Some(PropertyValue::Accessor { .. }) => Err(format!("{name} is an accessor property")),
            Some(value) => Ok(value.inspect()),
            None => Ok(Value::Undefined),
        };
    }
    match receiver {
        Value::Array(array) => Ok(array.get_property(name).unwrap_or(Value::Undefined)),
        Value::String(text) if name == "length" => {
            Ok(Value::Number(text.encode_utf16().count() as f64))
        }
        Value::Promise(_) | Value::Native(_) => Ok(NativeFunction::property(receiver, name)),
        Value::Undefined | Value::Null => Err(format!("cannot read {name} from {receiver}")),
        _ => Err(format!("cannot inspect property {name}")),
    }
}
