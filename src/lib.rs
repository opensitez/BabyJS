//! BabyJS is an embeddable JavaScript engine written in Rust.
//!
#![doc = include_str!("../INTEGRATION.md")]

mod runtime;
mod json;
#[cfg(feature = "heap-allocation-counts")]
mod memory;
pub mod module;
pub mod regex;
mod scoped_host;
mod syntax;
mod vm;

#[cfg(feature = "heap-allocation-counts")]
pub use memory::{HeapAllocationCounts, count_heap_allocations};

pub use runtime::{BranchCoverageEntry, SamplingProfile, StackSample};
pub use runtime::{HeapNodeKind, HeapNodeSnapshot, HeapSnapshot, TimedCycleStats};
pub use syntax::BranchKind;

pub use runtime::{
    Array, CallGraphProfile, Context, CycleHeap, CycleStats, DebugAction, DebugAsyncFrame,
    DebugAsyncKind, DebugExpression, DebugFrame, DebugLocation, DebugOptions, DebugReason,
    DebugScope, DebugStackFrame, EvalError, Function, LineCoverage, Object, ProfileCaller,
    ProfileEdge, ProfileEntry, ProfileTarget, Promise, Script, ScriptCoverage,
    SharedArrayBufferHandle, Symbol, Value,
};
pub use scoped_host::ScopedHost;
pub use syntax::{
    AssignmentElement, AssignmentPattern, BindingElement, BindingPattern, ClassDef, ClassElement,
    ClassElementExtension, ClassElementName, ClassMethodKind, Expr, ExtendedClass, FuncDef,
    ObjectLiteralPart, ObjectProperty, OptionalChainOperation, OptionalChainStep, SourceKind, Stmt,
    TemplateSegment, UsingMode, Utf16Literal, Utf16LiteralKind, VarKind, compile,
    compile_ecmascript, compile_ecmascript_with_utf16_literals,
};
pub use vm::{
    Control, Env, Scope, TailCall, Vm, VmResult, execute, lookup, root_scope, scope,
    visible_bindings,
};

pub fn num_to_str(n: f64) -> String {
    NumberDisplay(n).to_string()
}

pub(crate) struct NumberDisplay(pub(crate) f64);

impl std::fmt::Display for NumberDisplay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.0;
        let magnitude = n.abs();
        if n == 0.0 {
            formatter.write_str("0")
        } else if n.is_nan() {
            formatter.write_str("NaN")
        } else if n.is_infinite() {
            formatter.write_str(if n.is_sign_positive() {
                "Infinity"
            } else {
                "-Infinity"
            })
        } else if magnitude <= 9_007_199_254_740_992.0 && n == n.trunc() {
            write!(formatter, "{}", n as i64)
        } else {
            if n.is_sign_negative() {
                formatter.write_str("-")?;
            }
            format_finite_magnitude(magnitude, formatter)
        }
    }
}

fn format_finite_magnitude(
    magnitude: f64,
    formatter: &mut std::fmt::Formatter<'_>,
) -> std::fmt::Result {
    const ZEROS: &str = "000000000000000000000";
    let mut buffer = ryu::Buffer::new();
    let decimal = buffer.format_finite(magnitude);
    let Some((significand, exponent)) = decimal.split_once('e') else {
        return formatter.write_str(decimal.strip_suffix(".0").unwrap_or(decimal));
    };
    let power: i32 = exponent.parse().expect("Ryū generates a base-ten exponent");
    if !(-6..21).contains(&power) {
        return write!(formatter, "{significand}e{power:+}");
    }
    let (first, fraction) = significand.split_once('.').unwrap_or((significand, ""));
    if power < 0 {
        let zeros = &ZEROS[..(-power - 1) as usize];
        return write!(formatter, "0.{zeros}{first}{fraction}");
    }
    let power = power as usize;
    if fraction.len() <= power {
        let zeros = &ZEROS[..power - fraction.len()];
        write!(formatter, "{first}{fraction}{zeros}")
    } else {
        let (left, right) = fraction.split_at(power);
        write!(formatter, "{first}{left}.{right}")
    }
}
