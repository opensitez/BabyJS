use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn binary_operators_evaluate_both_expressions_before_left_to_right_coercion() {
    assert_script(
        r#"
        let log = '';
        const key = Symbol.toPrimitive;
        function left() {
            log += 'l';
            return { [key](hint) { log += 'L' + hint; return 3; } };
        }
        function right() {
            log += 'r';
            return { [key](hint) { log += 'R' + hint; return 2; } };
        }
        const sum = left() + right();
        const greater = left() > right();
        const atMost = left() <= right();
        const product = left() * right();
        const bits = left() << right();
        sum === 5 && greater && !atMost && product === 6 && bits === 12 &&
            log === 'lrLdefaultRdefaultlrLnumberRnumberlrLnumberRnumberlrLnumberRnumberlrLnumberRnumber';
        "#,
    );
}

#[test]
fn addition_and_ordering_convert_both_primitives_before_rejecting_symbols() {
    assert_script(
        r#"
        let log = '', caught = 0;
        const bad = Symbol();
        function right() {
            log += 'r';
            return {
                [Symbol.toPrimitive](hint) {
                    log += hint;
                    return hint === 'default' ? 'text' : 2;
                }
            };
        }
        try { bad - right(); } catch (reason) { caught++; }
        const numeric = log;
        log = '';
        try { bad + right(); } catch (reason) { caught++; }
        const add = log;
        log = '';
        try { bad >= right(); } catch (reason) { caught++; }
        const relational = log;
        log = '';
        const begins = { valueOf() { log += 'l'; throw 'left'; } };
        try { begins + right(); } catch (reason) { log += reason; }
        caught === 3 && numeric === 'r' && add === 'rdefault' &&
            relational === 'rnumber' && log === 'rlleft';
        "#,
    );
}

#[test]
fn loose_equality_converts_only_a_mixed_object_operand() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive;
        const token = Symbol();
        let hints = '';
        const wrapped = { [key](hint) { hints += hint; return token; } };
        const number = Object(3n);
        const text = Object('x');
        const yes = token == wrapped && wrapped == token && number == 3 && text == 'x';
        const identity = wrapped == wrapped && wrapped != {} && wrapped !== token;
        const nullish = wrapped != null && undefined != wrapped;
        const boolean = Object(1) == true && false == Object(0n);
        yes && identity && nullish && boolean && hints === 'defaultdefault';
        "#,
    );
}

#[test]
fn unary_and_update_operators_preserve_numeric_types_and_reference_order() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive;
        let log = '', written;
        const value = {
            [key](hint) { log += hint; return 12n; }
        };
        const target = {
            get item() { log += 'g'; return value; },
            set item(v) { log += 's'; written = v; }
        };
        function receiver() { log += 'r'; return target; }
        function property() { log += 'p'; return 'item'; }
        const previous = receiver()[property()]++;
        const afterPostfix = written;
        const next = --receiver()[property()];
        const initialLog = log;
        log = '';
        const negative = -value;
        const complement = ~value;
        const numeric = +Object('31');
        let rejected = false;
        try { +value; } catch (reason) { rejected = true; }
        const nonNumeric = !value || (void value) !== undefined;
        previous === 12n && afterPostfix === 13n && next === 11n && written === 11n &&
            initialLog === 'rpgnumbersrpgnumbers' && negative === -12n &&
            complement === -13n && numeric === 31 && rejected && !nonNumeric &&
            log === 'numbernumbernumber';
        "#,
    );
}

#[test]
fn compound_assignment_reuses_ordered_coercion_and_the_original_reference() {
    assert_script(
        r#"
        let log = '', actual;
        const lhs = { [Symbol.toPrimitive](hint) { log += 'L' + hint; return 3n; } };
        const rhs = { [Symbol.toPrimitive](hint) { log += 'R' + hint; return 4n; } };
        const target = {
            get result() { log += 'get'; return lhs; },
            set result(value) { log += 'set'; actual = value; }
        };
        function receiver() { log += 'receiver'; return target; }
        function right() { log += 'right'; return rhs; }
        const returned = receiver().result += right();
        const saved = log;
        const multiplied = Object(2n) * Object(3n);
        let rejected = false;
        try { Object(2n) ** Object(3); } catch (reason) { rejected = true; }
        returned === 7n && actual === 7n && multiplied === 6n && rejected &&
            saved === 'receivergetrightLdefaultRdefaultset';
        "#,
    );
}
