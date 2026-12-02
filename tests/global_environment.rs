use baby_js::{Context, EvalError, Value};

fn check(context: &mut Context, source: &str) {
    let result = context.eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn legacy_escapes_round_trip_utf16_and_recover_after_malformed_sequences() {
    check(
        &mut Context::new(),
        r#"
        const text = "@中\uD800/%\uDC00";
        escape(text) === "@%u4E2D%uD800/%25%uDC00" &&
            unescape(escape(text)) === text &&
            unescape("%u12%41%%42%") === "%u12A%B%"
        "#,
    );
}

#[test]
fn global_properties_share_one_object_and_lexical_bindings_shadow_them() {
    let mut context = Context::new();
    context.set_global("hostValue", Value::Number(5.0));
    check(
        &mut context,
        r#"
        var count = hostValue;
        let hidden = 7;
        globalThis.count += 1;
        Object.defineProperty(globalThis, 'hidden', {value: 10, configurable: true});
        let hits = 0;
        Object.defineProperty(this, 'computed', {
          get() { hits++; return this.count; },
          set(value) { this.count = value; },
          configurable: true
        });
        computed = computed + 2;
        const descriptor = Object.getOwnPropertyDescriptor(this, 'count');
        const evalDescriptor = Object.getOwnPropertyDescriptor(this, 'eval');
        this === globalThis && hits === 1 && hidden === 7 && this.hidden === 10 &&
          count === 8 && descriptor.value === 8 &&
          descriptor.writable && descriptor.enumerable && !descriptor.configurable &&
          evalDescriptor.value === eval && !evalDescriptor.enumerable &&
          evalDescriptor.configurable && typeof null === 'object';
        "#,
    );
    assert!(matches!(
        context.get_global("count"),
        Some(Value::Number(8.0))
    ));
    assert!(matches!(
        context.get_global("hidden"),
        Some(Value::Number(7.0))
    ));
}

#[test]
fn direct_and_indirect_eval_can_declare_deletable_global_properties() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        eval('var transient = 1; function read() { return transient; }');
        (0, eval)('var indirect = 3;');
        const descriptor = Object.getOwnPropertyDescriptor(this, 'transient');
        descriptor.configurable && this.read() === 1 && indirect === 3 &&
          delete transient && delete read && typeof transient === 'undefined' && !('read' in this);
        "#,
    );
    check(
        &mut context,
        "let transient = 9; transient === 9 && !('transient' in this)",
    );
}

#[test]
fn global_lexical_declarations_shadow_configurable_eval_bindings() {
    let mut context = Context::new();
    context
        .eval_ecmascript("eval('var fromEval = 1; function fromFunction() { return 2; }');")
        .unwrap();
    check(
        &mut context,
        "let fromEval = 3; const fromFunction = 4; fromEval === 3 && fromFunction === 4 &&
        globalThis.fromEval === 1 && globalThis.fromFunction() === 2",
    );
}

#[test]
fn global_declaration_validation_precedes_binding_creation() {
    let mut context = Context::new();
    assert!(matches!(
        context.eval_ecmascript("var before = 1; let undefined;"),
        Err(EvalError::Exception(Value::Object(error)))
            if matches!(error.get("name"), Some(Value::String(name)) if &*name == "SyntaxError")
    ));
    check(&mut context, "!('before' in this)");
    context
        .eval_ecmascript("let lexical = 3; var shared = 4;")
        .unwrap();
    assert!(context.eval_ecmascript("var lexical;").is_err());
    assert!(context.eval_ecmascript("let shared;").is_err());
    check(
        &mut context,
        r#"
        Object.preventExtensions(globalThis);
        let failed = false;
        try { eval('var absent;'); } catch (error) { failed = error instanceof TypeError; }
        failed && lexical === 3 && shared === 4 && !('absent' in this);
        "#,
    );
}

#[test]
fn strict_assignment_retains_the_resolved_reference_across_the_rhs() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        'use strict';
        let caught = false;
        try { undeclared = (this.undeclared = 5); }
        catch (error) { caught = error instanceof ReferenceError; }
        caught && this.undeclared === 5;
        "#,
    );
}

#[test]
fn ordinary_function_receivers_follow_the_callees_strictness() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        function sloppy() { return this; }
        function strict() { 'use strict'; return this; }
        sloppy() === globalThis && sloppy.call(null) === globalThis &&
          sloppy.call(7).valueOf() === 7 && strict() === undefined && strict.call(7) === 7;
        "#,
    );
}

#[test]
fn numeric_parsers_consume_prefixes_in_ill_formed_utf16_strings() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        parseInt('42\uD800') === 42 &&
          Number.parseInt(' \uFEFF-0x10\uDFFF', 0) === -16 &&
          Number.isNaN(parseInt('\uD80042')) &&
          parseFloat('2.5\uDFFF') === 2.5 &&
          Number.parseFloat({ toString() { return '1e2\uD800'; } }) === 100 &&
          Number.isNaN(parseFloat('\uDFFF2.5'));
        "#,
    );
}

#[test]
fn object_reflection_preserves_key_conversion_order_and_string_tags() {
    let mut context = Context::new();
    check(
        &mut context,
        r#"
        let prototypeCalls = 0;
        const key = { [Symbol.toPrimitive](hint) {
          if (hint === 'string') prototypeCalls++;
          throw 'key';
        } };
        for (const method of ['hasOwnProperty', 'propertyIsEnumerable']) {
          try { Object.prototype[method].call(null, key); }
          catch (error) { if (error !== 'key') throw error; }
        }
        let staticTypeError = false;
        try { Object.hasOwn(null, key); }
        catch (error) { staticTypeError = error instanceof TypeError; }
        const toString = Object.prototype.toString;
        const tagged = { [Symbol.toStringTag]: '\uD800' };
        prototypeCalls === 2 && staticTypeError &&
          toString.call(tagged) === '[object \uD800]' &&
          toString.call(new Proxy(tagged, {})) === '[object \uD800]';
        "#,
    );
}
