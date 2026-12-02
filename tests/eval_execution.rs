use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn direct_eval_uses_lexical_scope_and_only_the_intrinsic_is_special() {
    check(
        r#"
        let value = 'global';
        function run(value) {
            const alias = eval;
            const evalArguments = eval('arguments[0]');
            const direct = (eval)('value');
            const indirect = alias('value');
            const optional = eval?.('value');
            function shadow(eval) { return eval('value'); }
            const unchanged = {};
            return direct === 'local' && evalArguments === 'local' &&
                indirect === 'global' && optional === 'global' &&
                shadow(input => input) === 'value' && eval(unchanged) === unchanged;
        }
        run('local');
        "#,
    );
    assert!(matches!(
        Context::new().eval_ecmascript("if (true) { 5; }"),
        Ok(Value::Number(5.0))
    ));
}

#[test]
fn eval_declarations_use_the_correct_variable_environment() {
    check(
        r#"
        let escaped;
        function sloppy(parameter) {
            let outer = 2;
            eval('var parameter = 3; var introduced = 4; let secret = 5; function read() { return secret + outer; }');
            escaped = read;
            return parameter === 3 && introduced === 4 && typeof secret === 'undefined' &&
                delete introduced && typeof introduced === 'undefined' && !delete parameter;
        }
        function strict() {
            'use strict';
            const value = eval('var hidden = 2; function read() { return hidden; }; read()');
            return value === 2 && typeof hidden === 'undefined' && typeof read === 'undefined';
        }
        let collision;
        function reject() {
            let name = 1;
            try { eval('var before; name = 2; var name;'); }
            catch (error) { collision = error instanceof SyntaxError && typeof before === 'undefined' && name === 1; }
        }
        reject();
        sloppy(0) && strict() && escaped() === 7 && collision === true;
        "#,
    );
}

#[test]
fn binding_recreated_by_block_function_in_eval_is_still_deletable() {
    check(
        r#"
        function run() {
            var removedBefore;
            eval("removedBefore = delete adopted; { function adopted() { return 2; } }");
            return removedBefore && adopted() === 2 && delete adopted && typeof adopted === "undefined";
        }
        run();
        "#,
    );
}

#[test]
fn eval_compiles_super_new_target_and_private_names_in_the_caller_context() {
    check(
        r#"
        class Base { read() { return 10; } }
        class Child extends Base {
            #secret = 7;
            constructor() { eval('super()'); }
            read() { return eval('super.read() + this.#secret'); }
        }
        function Store() { this.target = eval('new.target'); }
        const instance = new Child();
        let errors = 0;
        for (const source of ['return 1;', 'new.target', 'super()']) {
            try { (0, eval)(source); } catch (error) { if (error instanceof SyntaxError) errors++; }
        }
        instance.read() === 17 && (new Store()).target === Store && errors === 3;
        "#,
    );
}

#[test]
fn eval_reports_statement_completion_through_compound_statements() {
    check(
        r#"
        eval('1; {}') === 1 &&
            eval('1; if (false) 2;') === undefined &&
            eval('let i = 0; while (i < 3) { ++i; }') === 3 &&
            eval('switch (1) { case 1: 5; break; default: 0; }') === 5 &&
            eval('try { 7; } finally { 8; }') === 7 &&
            eval('try { throw 3; } catch (caught) { caught + 1; }') === 4 &&
            eval('outer: { 1; try { 2; } finally { 9; break outer; } }') === 9;
        "#,
    );
}

#[test]
fn resuming_a_generator_call_preserves_direct_eval() {
    check(
        r#"
        function* run() { let local = 42; return eval(yield 'source'); }
        const iterator = run();
        iterator.next().value === 'source' && iterator.next('local').value === 42;
        "#,
    );
}
