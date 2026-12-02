use baby_js::{SourceKind, compile};

#[test]
fn async_bindings_and_formal_initializers_reserve_await() {
    for source in [
        "async function f(await) {}",
        "async function f() { function await() {} }",
        "async function f(x = await 1) {}",
        "const f = async function await() {};",
        "const f = async function() { var await; };",
        "const f = async () => { var await; };",
        "const f = async await => 0;",
        "const f = async (x = (await) => 0) => x;",
        "const f = async (x = (...await) => 0) => x;",
        "const f = async () => { (x = await/r/g) => 0; };",
        "class C { static async #m() { const {await} = x; } }",
        "const o = { async m(await) {} };",
        "async function f() { return {await}; }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "async function await() {}",
        "async function f() { return await 1; }",
        "async function f() { function ordinary(await) { return await; } }",
        "async function f() { const g = () => await; return g; }",
        "async function f() { const g = function await() {}; }",
        "const f = async (x = async () => await 1) => x;",
        "const o = { async await() { return this.await; } };",
        "await 1;",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn generator_formals_reserve_yield_while_nested_function_bodies_reset_it() {
    for source in [
        "function* f(x = yield) {}",
        "function* f() { (x = yield) => 0; }",
        "function* f() { async (x = yield) => 0; }",
        "const f = function* yield() {};",
        "const o = { *m(x = yield) {} };",
        "class C { static *m(x = yield) {} }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "function* f(x = (function() { return yield; })) { yield x; }",
        "function* f() { const g = () => yield; yield g; }",
        "function* yield() {}",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
}

#[test]
fn module_await_is_an_operator_only_at_module_level_or_inside_async_bodies() {
    for source in [
        "function f() { await 1; }",
        "function f(x = await 1) {}",
        "const f = () => await 1;",
        "const f = function() { let await; };",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "await 1;",
        "for await (const item of []) {}",
        "async function f() { return await 1; }",
    ] {
        assert!(
            compile(source, SourceKind::Module, None).is_ok(),
            "{source}"
        );
    }
}
