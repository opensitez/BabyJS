# Embedding BabyJS in Rust

Use one `Context` for scripts that share globals, functions, and module instances.
A rules engine might keep a context for the lifetime of a ruleset. A browser
host can create one per document and register that document's interfaces
before running page scripts.

## Call JavaScript from Rust and Rust from JavaScript

This program installs a Rust-backed `counter.next()` method, defines a
JavaScript function that uses it, then calls that function twice from Rust.
Both calls see the same counter and the same JavaScript bindings.

```rust
use baby_js::{Context, EvalError, Value};
use std::cell::Cell;

fn main() -> Result<(), EvalError> {
    let mut js = Context::new();
    let count = Cell::new(0_u32);
    let next = js.host_function("next", 0, move |_js, _this, _args| {
        count.set(count.get() + 1);
        Ok(Value::Number(f64::from(count.get())))
    });
    let counter = js.host_object([("next", next)]);
    js.define_host_global("counter", counter);

    js.eval_ecmascript("function ticket(prefix) { return prefix + counter.next(); }")?;
    for expected in ["T1", "T2"] {
        let result = js.call_global("ticket", vec![Value::String("T".into())])?;
        assert!(matches!(result, Value::String(s) if s.as_ref() == expected));
    }
    Ok(())
}
```

Use `set_global` for an application value and `define_host_global` for a
writable, configurable, non-enumerable API. A host function receives the
active context, the JavaScript receiver (`this`), and the supplied arguments.
Its arity sets the JavaScript `length` property. Check argument counts and
types in the callback before using them.

To invoke a saved JavaScript callback from your event loop, use `Context::call`
or `call_with_receiver` when the API specifies a receiver. When a Rust host
function calls back into JavaScript synchronously, use `Vm::call` to share the
current execution budget.

## Drive promises and host events

Script evaluation and function calls leave promise reactions and microtasks
queued. At a microtask checkpoint, call `run_jobs(limit)`. The limit counts
jobs, and the return value tells you how many ran. This example observes the
result both before and after a checkpoint.

```rust
use baby_js::{Context, EvalError, Value};

fn main() -> Result<(), EvalError> {
    let mut js = Context::new();
    js.eval_ecmascript("let answer = 0; Promise.resolve(21).then(n => { answer = 2 * n; });")?;
    assert!(matches!(js.get_global("answer"), Some(Value::Number(0.0))));

    js.run_jobs(64)?;
    assert!(matches!(js.get_global("answer"), Some(Value::Number(42.0))));
    Ok(())
}
```

If `pending_jobs()` is positive after a batch, continue the checkpoint within
your host's budget. A browser host drains microtasks before advancing to the
next task. Timers, I/O, and animation frames need a host scheduler. When one
of those events is ready, invoke its callback in the owning context and run
another checkpoint. An empty queue can coexist with a promise waiting for a
future event.

## Bind state owned by the application

A `host_function` callback can capture owned Rust data. Use `ScopedHost` when
the application lends the engine access to state only while JavaScript runs.
Here JavaScript retains a function across turns. Its queued callback reads the
host's updated value on the second turn.

```rust
use baby_js::{Context, EvalError, ScopedHost, Value};
use std::cell::Cell;

fn main() -> Result<(), EvalError> {
    let mut js = Context::new();
    let host = ScopedHost::default();
    js.define_host_global("readLevel", host.function(&js, "readLevel", 0, "level.read"));

    let level = Cell::new(1.0);
    let dispatch = |_js: &mut Context, operation, _this: Value, _args: Vec<Value>| {
        assert_eq!(operation, "level.read");
        Ok(Value::Number(level.get()))
    };
    host.with_dispatch(dispatch, || {
        js.eval_ecmascript("let seen = readLevel(); queueMicrotask(() => { seen = readLevel(); });")
    })?;
    assert!(matches!(js.get_global("seen"), Some(Value::Number(1.0))));

    level.set(2.0);
    host.with_dispatch(dispatch, || js.run_jobs(64))?;
    assert!(matches!(js.get_global("seen"), Some(Value::Number(2.0))));
    Ok(())
}
```

Activate the same `ScopedHost` around every entry point that might invoke the
binding, including event listeners, module evaluation, and job pumping. An
invocation outside its dispatch scope returns an unsupported-operation error.
If a binding can call back into JavaScript, release any mutable `RefCell`
borrow of application state before re-entry.

## Load ECMAScript modules

The host decides where a module comes from and assigns its canonical ID.
This in-memory example resolves a single relative specifier. It gives static
`import` and dynamic `import()` the same resolver, then reads an export after
top-level `await` completes.

```rust
use baby_js::{Context, EvalError, Value};
use baby_js::module::{ModuleContents, ModuleError, ModuleGraph, ModuleRequest, ModuleSource};

fn javascript(id: &str, source: &str) -> ModuleSource {
    ModuleSource { id: id.into(), contents: ModuleContents::JavaScript(source.into()) }
}

fn resolve(referrer: Option<&str>, request: &ModuleRequest) -> Result<ModuleSource, ModuleError> {
    if referrer == Some("app/main.mjs")
        && request.specifier.iter().copied().eq("./numbers.mjs".encode_utf16())
        && request.attributes.is_empty()
        && request.phase == baby_js::module::ModulePhase::Evaluation
    {
        return Ok(javascript("app/numbers.mjs", "export const base = 21;"));
    }
    Err(ModuleError::Load {
        module: String::from_utf16_lossy(&request.specifier),
        message: format!("unknown import from {referrer:?}"),
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut js = Context::new();
    js.set_module_loader(resolve);
    let entry = javascript("app/main.mjs", r#"
        import { base } from "./numbers.mjs";
        const again = await import("./numbers.mjs");
        export const answer = base + again.base;
    "#);
    let graph = ModuleGraph::link(entry, |from, request| resolve(Some(from), request))?;
    let evaluation = js.evaluate_module_async(&graph)?;
    js.run_jobs(64)?;

    match evaluation.completion.result() {
        Some(Ok(_)) => {}
        Some(Err(reason)) => return Err(EvalError::Exception(reason).into()),
        None => return Err("example module is still pending".into()),
    }
    js.set_global("entry", evaluation.namespace);
    assert!(matches!(js.eval_ecmascript("entry.answer")?, Value::Number(42.0)));
    Ok(())
}
```

For a file or URL loader, resolve each specifier relative to the importing
module's ID and return the same ID for every spelling of the same module.
BabyJS uses that ID to share evaluated instances within the context. Install
the loader once. If classic scripts use relative `import()`, call
`set_script_module_referrer` after installing the loader. Use
`set_module_meta_url` to supply `import.meta.url`.

Use `evaluate_module` for a synchronous graph. For top-level `await`, keep
the `ModuleEvaluation` while the host drives jobs and events. If
`completion.result()` returns `None` with an empty job queue, return control
to the host and check again after the next event. Read the namespace exports
after successful completion.

## Report failures at the host boundary

| Result | What the host should report |
| --- | --- |
| `EvalError::Syntax(message)` | A script parse or syntax error. Include the script name alongside the message. |
| `EvalError::Exception(value)` | An uncaught JavaScript throw. Preserve the thrown value, which can be any JavaScript value. |
| `EvalError::Unsupported(message)` | An interpreter or host limitation, including an inactive scoped binding or exhausted step budget. |
| `EvalError::Stopped` | Execution stopped by the debugger. |
| `ModuleError` from linking | The entry or dependency that failed to load, parse, or link. |

A host callback can return `Err(Control::Throw(value))` for a JavaScript
caller to catch. An exception in a standalone microtask surfaces from
`run_jobs` and leaves later jobs queued. A throw in a promise reaction
rejects the derived promise. Inspect a promise's `result()` when the host
owns that operation.

`set_step_limit` controls interpreter work per evaluation, top-level call,
or job pump. The default is one million steps. Choose a separate job count
for each checkpoint so self-scheduling microtasks cannot monopolize the host.

## How Webcore uses these APIs

In the Webcore checkout, `src/replay_context_host.rs` creates a context for
each document realm. It passes a scoped native dispatch function to
`src/replay_context_bindings.js`, which installs the JavaScript-facing
browser APIs. The Rust adapter borrows the document, renderer, and task
queues during dispatch. It supplies a page-relative module loader, delivers
events, and pumps BabyJS jobs at lifecycle checkpoints.

From the Webcore crate directory, run the integration fixture against a WPT
checkout containing `resources/testharness.js`. Substitute its path below.

```sh
cargo run --features replay --example wcdriver -- run \
  examples/replay_tests/replay-context-page.html \
  --wpt-root /path/to/wpt --fail-on-error --json
```

The fixture checks classic scripts, direct `eval`, tagged templates, native
DOM access, and load events. Its module subtest also checks dynamic imports,
timers, and top-level `await`. Both subtests should report `PASS`.
