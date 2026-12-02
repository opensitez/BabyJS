# BabyJS

BabyJS is an embeddable JavaScript engine written in Rust. It provides a
persistent JavaScript context, ECMAScript modules, and standard built-ins
including promises, typed arrays, `Intl`, and `Temporal`. Embedders can supply
host values and functions, resolve module sources, and drive the job queue.

Use the [integration guide](INTEGRATION.md) for runnable Rust examples of
host functions, borrowed state, promise jobs, and static and dynamic module
loading. The final section follows the same APIs into Webcore's `wcdriver`.

## Embed BabyJS in Rust

To use a published BabyJS release, add the [crates.io package](https://crates.io/crates/baby-js)
to your application's `Cargo.toml`. The package is `baby-js` and the Rust
import is `baby_js`.

```toml
[dependencies]
baby-js = "0.1.0"
```

Put this in `src/main.rs` and run `cargo run` from your application. The
script reads a Rust-supplied global and returns its result to Rust.

```rust
use baby_js::{Context, EvalError, Value};

fn main() -> Result<(), EvalError> {
    let mut context = Context::new();
    context.set_global("scale", Value::Number(7.0));

    let value = context.eval_ecmascript("const multiply = n => n * scale; multiply(6)")?;
    assert!(matches!(value, Value::Number(42.0)));
    Ok(())
}
```

Reuse the context to preserve bindings across scripts. The engine supplies
ECMAScript built-ins. Your application supplies its own APIs, resolves module
sources, and chooses when to run queued jobs. Run `cargo doc --open --no-deps`
from the BabyJS directory for the embedding guide and the public API offline.

### Use a local checkout during development

Keep the version dependency in `Cargo.toml`. To use the same override as
Webcore, clone the BabyJS repository into `baby-js/` under your project root.
Add this top-level key to your project's `.cargo/config.toml` (Cargo 1.94 or
later). The include path is relative to that config file.

```toml
include = [{ path = "../baby-js/.cargo/local-source.toml", optional = true }]
```

The checkout supplies a `[patch.crates-io]` entry for BabyJS. When the
checkout is absent, Cargo resolves the published version from crates.io.
Run `cargo tree -i baby-js` to see the selected version and, for a local
build, its path. When switching sources, let Cargo update `Cargo.lock`
before running builds with `--locked`.

## Use the `babyjs` command

Install the CLI from crates.io and run an expression.

```sh
cargo install baby-js --version 0.1.0 --locked
babyjs -e 'const square = n => n * n; square(7)'
# 49
```

To install a development build, run `cargo install --path . --locked` from
the BabyJS checkout.

Run a script with `babyjs script.js`, or pass `-` to read from standard input.
The command prints the final expression value for classic scripts when the
value is defined.

The command treats `.mjs` files as ECMAScript modules. Use `--module` to run
a `.js` file, inline source, or standard input as a module.

**`numbers.mjs`**

```js
export const answer = await Promise.resolve(42);
```

**`main.mjs`**

```js
import { answer } from "./numbers.mjs";

if (answer !== 42) {
  throw new Error("Unexpected answer");
}
```

```sh
babyjs main.mjs
```

The CLI resolves local imports relative to the importing file. Inline and
standard-input scripts resolve relative imports from the working directory.
Use `babyjs --help` for tracing, coverage, profiling, and debugger options.

## Engine source layout

| When working on | Start in |
| --- | --- |
| Standalone CLI and filesystem module resolution | `src/cli/` |
| Parsing and static syntax checks | `src/syntax.rs` and `src/syntax/` |
| Evaluating the syntax tree | `src/vm.rs` for the evaluator, `src/runtime/vm_impl.rs` for its concrete JavaScript operations |
| Persistent context and values | `src/runtime/mod.rs`, `realm.rs`, and `value.rs` |
| Calls, scopes, property access, and generators | `src/runtime/execution/` |
| Standard library and internationalization | `src/runtime/builtins/` and `src/runtime/intl/` |
| Native function identity, reflection, and dispatch | `src/runtime/native.rs` and `src/runtime/native/` |
| Promises, reactions, and queued jobs | `src/runtime/promise.rs` and `src/runtime/promise/` |
| Module linking and host bindings | `src/module.rs`, `src/module/`, and `src/runtime/host/` |
| Debugging, coverage, and profiling | `src/runtime/diagnostics/` |

## License

Copyright (c) 2026 OpenSitez.com and Youness El Andaloussi. All rights reserved.

BabyJS is dual-licensed under the [GNU General Public License version 3 or
later](LICENSE-GPL) or a commercial license. See
[OpenSitez](https://opensitez.com/) for commercial licensing details.

The package also includes the Unicode notices for its bundled
[locale data](src/runtime/intl/number_format/render/UNICODE-LICENSE) and
[Unicode data](src/regex/emoji/LICENSE-UNICODE).
