use std::{cell::RefCell, rc::Rc};

use baby_js::{Context, Script, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn dynamic_functions_capture_globals_and_apply_their_own_strictness() {
    check(
        r#"
        'use strict';
        let marker = 'global';
        function create() {
          let marker = 'local';
          return Function('return this === globalThis && marker');
        }
        const sloppy = create();
        const strict = new Function("'use strict'; return this;");
        sloppy() === 'global' && strict() === undefined &&
          sloppy.name === 'anonymous' && sloppy.length === 0 &&
          sloppy.toString() === 'function anonymous(\n) {\nreturn this === globalThis && marker\n}';
        "#,
    );
}

#[test]
fn parsed_methods_keep_exact_source_in_compiled_scripts_and_eval() {
    let mut context = Context::new();
    let script =
        Script::parse(r#"({ /* 😀 */[ { a(){} }.a ] /* arguments */(){ /* body */ } })['a(){}'];"#)
            .unwrap();
    let method = context.run(&script).unwrap();
    drop(script);
    context.set_global("parsedMethod", method);

    let result = context.eval_ecmascript(
        r#"
        const raw = String.fromCharCode(0xD800);
        const methodText = 'a /*' + raw + '*/(){ return 1; }';
        const evaluated = eval('/* 😀 */ ({ ' + methodText + ' }).a');
        const fromConstructor = Function('return { ["ö"] /* body */(){} }.ö')();
        const classText = 'class { get f() { return 1; } }';
        const klass = eval('(' + classText + ')');
        parsedMethod.toString() === '[ { a(){} }.a ] /* arguments */(){ /* body */ }' &&
          evaluated.toString() === methodText && evaluated() === 1 &&
          fromConstructor.toString() === '["ö"] /* body */(){}' &&
          klass.toString() === classText &&
          Object.getOwnPropertyDescriptor(klass.prototype, 'f').get.toString() ===
            'get f() { return 1; }';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn dynamic_formals_are_independent_and_arguments_coerce_in_order() {
    check(
        r#"
        let order = '', failures = 0;
        const fn = Function(
          {toString() { order += 'p'; return 'a'; }},
          {toString() { order += 'd'; return '{x} = {x: 5}'; }},
          {toString() { order += 'r'; return '...rest'; }},
          {toString() { order += 'b'; return 'return a + x + rest.length;'; }}
        );
        for (const [p, b] of [
          ['/*', '*/return 1'],
          ['a)', 'return 1'],
          ['a', '} {'],
          ['a, a', "'use strict'; return a"],
          ['a = 1', "'use strict'; return a"],
          ['a', 'return super.foo']
        ]) {
          try { Function(p, b); } catch (error) { if (error instanceof SyntaxError) failures++; }
        }
        order === 'pdrb' && fn.length === 1 && fn(2, undefined, 0) === 8 && failures === 6;
        "#,
    );
}

#[test]
fn reflection_preserves_new_target_and_validates_before_reading_arguments() {
    check(
        r#"
        function Actual(value) { this.target = new.target; this.value = value; }
        function Alternate() {}
        const alternate = Reflect.construct(Actual, {0: 4, length: 1}, Alternate);
        const native = Reflect.construct(Actual, [], Array);
        const dynamic = Reflect.construct(Function, ['v', 'return v + 1'], Alternate);
        let touches = 0;
        const list = { get length() { touches++; return 0; } };
        let errors = 0;
        try { Reflect.construct(() => {}, list); } catch (e) { if (e instanceof TypeError) errors++; }
        try { Reflect.construct(Actual, list, undefined); } catch (e) { if (e instanceof TypeError) errors++; }
        alternate.target === Alternate && alternate.value === 4 &&
          Object.getPrototypeOf(alternate) === Alternate.prototype &&
          native.target === Array && Object.getPrototypeOf(native) === Array.prototype &&
          dynamic(7) === 8 && Object.getPrototypeOf(dynamic) === Alternate.prototype &&
          Reflect.apply((x, y) => x + y, null, {0: 2, 1: 3, length: {valueOf(){return 2;}}}) === 5 &&
          supportsSubclass() && touches === 0 && errors === 2;
        function supportsSubclass() {
          class Derived extends Function {}
          const fn = new Derived('return 9');
          return fn() === 9 && Object.getPrototypeOf(fn) === Derived.prototype;
        }
        "#,
    );
}

#[test]
fn dynamic_generator_and_async_constructors_select_their_realm_prototypes() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const GeneratorFunction = (function* () {}).constructor;
        const AsyncFunction = (async function () {}).constructor;
        const AsyncGeneratorFunction = (async function* () {}).constructor;
        const generator = GeneratorFunction('value', 'yield value; return 6;');
        const asyncFn = new AsyncFunction('value', 'return await value;');
        const asyncGenerator = AsyncGeneratorFunction('value', 'yield await value;');
        const iterator = generator(5);
        let passed = iterator.next().value === 5 && iterator.next().value === 6 &&
          Object.getPrototypeOf(generator) === GeneratorFunction.prototype &&
          Object.getPrototypeOf(asyncFn) === AsyncFunction.prototype &&
          Object.getPrototypeOf(asyncGenerator) === AsyncGeneratorFunction.prototype &&
          generator.toString() === 'function* anonymous(value\n) {\nyield value; return 6;\n}';
        asyncFn(8).then(value => { passed = passed && value === 8; });
        asyncGenerator(9).next().then(result => { passed = passed && result.value === 9 && !result.done; });
        "#,
    );
    assert!(result.is_ok(), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.get_global("passed"),
        Some(Value::Bool(true))
    ));
}

#[test]
fn traces_use_the_generated_source_coordinates() {
    let mut context = Context::new();
    let location = Rc::new(RefCell::new(None));
    let seen = location.clone();
    context.set_statement_trace(move |script, line, column, snippet| {
        if script == 1 {
            *seen.borrow_mut() = Some((line, column, snippet.to_string()));
        }
    });
    let result = context.eval_ecmascript(r#"Function('π', 'return π;')(7);"#);
    assert!(matches!(result, Ok(Value::Number(7.0))));
    assert_eq!(*location.borrow(), Some((3, 1, "return π;".into())));
}
