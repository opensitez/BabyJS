use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn concat_respects_spreadability_and_copies_inherited_indices_with_holes() {
    check(
        r#"
        const first = [0, , ,];
        const parent = Object.create(Array.prototype, {1: {value: undefined}});
        Object.setPrototypeOf(first, parent);
        const second = {__proto__: {0: 7}, length: 2, [Symbol.isConcatSpreadable]: true};
        const third = [9];
        third[Symbol.isConcatSpreadable] = false;
        const result = first.concat(second, third, 1);
        result.length === 7 && result[0] === 0 && Object.hasOwn(result, 1) &&
          result[1] === undefined && !Object.hasOwn(result, 2) && result[3] === 7 &&
          !Object.hasOwn(result, 4) && result[5] === third && result[6] === 1
        "#,
    );
}

#[test]
fn concat_constructs_species_before_reading_elements_and_sets_final_length() {
    check(
        r#"
        let log = "";
        const result = { set length(value) { log += "l" + value; } };
        const input = [2, ,];
        input.constructor = {
          get [Symbol.species]() {
            log += "s";
            return function(value) { log += "c" + value; return result; };
          }
        };
        Object.defineProperty(input, Symbol.isConcatSpreadable, {
          get() { log += "d"; return true; }
        });
        const returned = input.concat(3);
        returned === result && log === "sc0dl3" && result[0] === 2 &&
          !Object.hasOwn(result, 1) && result[2] === 3
        "#,
    );
}

#[test]
fn concat_boxes_primitive_receivers_and_rejects_length_overflow_before_reading_indices() {
    check(
        r#"
        const values = Array.prototype.concat.call(123, 456);
        const huge = {
          [Symbol.isConcatSpreadable]: true,
          length: Number.MAX_SAFE_INTEGER,
          get 0() { throw "must not read"; }
        };
        let overflow = false;
        try { [1].concat(huge); } catch (error) { overflow = error instanceof TypeError; }
        typeof values[0] === "object" && values[0].valueOf() === 123 &&
          values[1] === 456 && overflow
        "#,
    );
}
