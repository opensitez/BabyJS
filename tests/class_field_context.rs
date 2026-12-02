use baby_js::{Context, SourceKind, Value, compile_ecmascript};

#[test]
fn class_field_initializers_do_not_inherit_await_or_yield_operators() {
    for kind in [SourceKind::Script, SourceKind::Module] {
        for source in [
            "async () => class { x = await 1 };",
            "async function f() { class C { static x = await 1; } }",
            "function* f() { class C { x = yield 1; } }",
        ] {
            assert!(
                compile_ecmascript(source, kind, None).is_err(),
                "{kind:?}: {source}"
            );
        }
        for source in [
            "async function f() { return class { [await 1] = 2 }; }",
            "function* f() { return class { [yield 1] = 2 }; }",
            "class C { handler = async () => await 1; }",
        ] {
            assert!(
                compile_ecmascript(source, kind, None).is_ok(),
                "{kind:?}: {source}"
            );
        }
    }
    assert!(compile_ecmascript("class C { x = await; }", SourceKind::Module, None).is_err());
    let value = Context::new().eval("let await = 7; class C { x = await; } new C().x");
    assert!(matches!(value, Ok(Value::Number(7.0))), "{value:?}");
}
