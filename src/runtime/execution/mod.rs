//! Function calls, environments, and resumable JavaScript execution.

pub(super) mod arguments;
pub(super) mod async_delegate;
pub(super) mod async_disposal;
pub(super) mod async_execution;
pub(super) mod async_generator;
pub(super) mod bound_function;
pub(super) mod class;
pub(super) mod dynamic_function;
pub(super) mod eval;
pub(super) mod function_realm;
pub(super) mod generator;
pub(super) mod generator_expression;
pub(super) mod global_environment;
pub(super) mod legacy_block_functions;
pub(super) mod legacy_function_reflection;
pub(super) mod shadow_realm;
pub(super) mod template;
mod calls;
mod references;
mod properties;
mod object_literals;
mod operators;
