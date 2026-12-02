use baby_js::{
    Context, EvalError, Expr, OptionalChainOperation, SourceKind, Stmt, Value, compile,
};

#[test]
fn chain_skips_computed_keys_arguments_and_later_steps() {
    let outcome = Context::new()
        .eval(
            r#"
            let hits = 0;
            function touched() { hits += 1; return "key"; }
            let nil = null;
            let noFunction;
            const first = nil?.[touched()].tail(touched()).never;
            const second = noFunction?.(touched()).beyond;
            const third = ({})?.missing?.[touched()];
            const fourth = (nil?.missing)?.(touched()).property;
            first === undefined && second === undefined && third === undefined
                && fourth === undefined ? hits + 42 : -1
            "#,
        )
        .unwrap();
    assert!(matches!(outcome, Value::Number(42.0)));
}

#[test]
fn calls_preserve_the_receiver_and_fetch_the_callee_before_arguments() {
    let outcome = Context::new()
        .eval(
            r#"
            let order = "";
            const receiver = {
                value: 40,
                get f() {
                    order += "g";
                    return function (arg) { return this.value + arg; };
                },
            };
            function key() { order += "k"; return "f"; }
            function arg() { order += "a"; return 2; }
            const one = receiver.f?.(arg());
            const two = receiver?.[key()](arg());
            const three = (receiver?.f)(arg());
            order + ":" + one + ":" + two + ":" + three
            "#,
        )
        .unwrap();
    assert!(matches!(outcome, Value::String(text) if text.as_ref() == "gakgaga:42:42:42"));
}

#[test]
fn optional_calls_preserve_super_and_private_receivers() {
    let value = Context::new()
        .eval(
            r#"
            class Parent { method(n) { return this.base + n; } }
            class Child extends Parent {
                base = 30;
                #private(n) { return this.base + n; }
                run() {
                    return super.method?.(2) + this?.#private?.(1) - 21;
                }
            }
            new Child().run()
            "#,
        )
        .unwrap();
    assert!(matches!(value, Value::Number(42.0)));
}

#[test]
fn grouping_and_unchecked_nullish_values_still_produce_errors() {
    for source in [
        "(null?.x).value",
        "(null?.x)()",
        "({ x: null })?.x.value",
        "({ x: null })?.x()",
        "({ x: 1 }).x?.()",
        "unknownBinding?.()",
    ] {
        assert!(
            matches!(Context::new().eval(source), Err(EvalError::Exception(_))),
            "{source}"
        );
    }
    let value = Context::new().eval("true?.5:2").unwrap();
    assert!(matches!(value, Value::Number(0.5)));
}

#[test]
fn optional_chains_have_distinct_steps_and_early_errors() {
    let statements = compile("root?.[key]?.(arg).tail;", SourceKind::Script, None).unwrap();
    let [Stmt::Expr(Expr::OptionalChain(_, steps))] = statements.as_slice() else {
        panic!("expected an optional chain");
    };
    assert_eq!(steps.len(), 3);
    assert!(steps[0].optional && matches!(steps[0].operation, OptionalChainOperation::Index(_)));
    assert!(steps[1].optional && matches!(steps[1].operation, OptionalChainOperation::Call(_)));
    assert!(!steps[2].optional && matches!(steps[2].operation, OptionalChainOperation::Member(_)));

    for source in [
        "new root?.value()",
        "new root?.[key]()",
        "new root?.()",
        "root?.[key] = 1",
        "root?.call().next += 1",
        "root?.[key].value++",
        "++root?.value",
        "root?.(arg)`template`",
        "root?.value\n`template`",
        "root?.`template`",
        "class C { #x; f(o) { delete o?.#x; } }",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_err(),
            "{source}"
        );
    }
    for source in [
        "new (root?.value)()",
        "new Root()?.value",
        "(root?.value).next = 1",
        "++(root?.value).next",
        "delete root?.[key]",
    ] {
        assert!(
            compile(source, SourceKind::Script, None).is_ok(),
            "{source}"
        );
    }
    assert!(matches!(
        Context::new().eval("delete unknown?.[sideEffect()]"),
        Err(EvalError::Exception(_))
    ));
}

#[test]
fn optional_chain_delete_deletes_the_reference_without_reading_it() {
    let result = Context::new().eval_ecmascript(
        r#"
        let read = 0;
        const target = { get key() { read++; } };
        const owner = {
            get nested() { read++; return target; },
            call(value) { if (this !== owner) throw Error('receiver'); read += value; },
        };
        Object.defineProperty(target, 'frozen', { configurable: false });
        const missing = null;
        const a = delete missing?.[(() => { throw Error('computed'); })()].tail;
        const b = delete owner?.nested.key;
        const c = delete owner.call?.(4);
        const d = delete target?.frozen;
        let strictError = false;
        try { (() => { 'use strict'; delete target?.frozen; })(); }
        catch (error) { strictError = error instanceof TypeError; }
        a && b && c && !d && strictError && read === 5 && !Object.hasOwn(target, 'key');
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn optional_chain_delete_skips_and_resumes_computed_keys_and_arguments() {
    let result = Context::new().eval_ecmascript(
        r#"
        let read = 0;
        const object = {
            get key() { read++; },
            call(value) { if (this !== object) throw Error('receiver'); read += value; },
        };
        function* remove(value) { return delete value?.[yield 'key']; }
        function* call(value) { return delete value?.call(yield 'arg'); }
        const removal = remove(object);
        const caller = call(object);
        removal.next().value === 'key' && removal.next('key').value === true &&
            !Object.hasOwn(object, 'key') && remove(null).next().value === true &&
            caller.next().value === 'arg' && caller.next(3).value === true &&
            call(null).next().value === true && read === 3;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
