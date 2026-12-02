use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn for_each_captures_length_then_observes_inherited_and_mutated_elements() {
    check(
        r#"
        let log = "";
        const parent = { get 1() { log += "g"; return this[0] + 1; } };
        const source = Object.create(parent);
        Object.defineProperty(source, "length", {
          get() { log += "l"; return 4; }
        });
        source[0] = 1;
        source[2] = 3;
        const receiver = {};
        let valid = true;
        Array.prototype.forEach.call(source, function(value, index, array) {
          valid = valid && this === receiver && array === source;
          log += index + ":" + value + ";";
          if (index === 0) {
            delete source[2];
            source[3] = 4;
            source[4] = 5;
          }
        }, receiver);
        valid && log === "l0:1;g1:2;3:4;"
        "#,
    );
}

#[test]
fn map_keeps_holes_and_filter_packs_values_without_assigning_result_length() {
    check(
        r#"
        const lengths = [];
        class Derived extends Array {
          static get [Symbol.species]() {
            return function(length) {
              lengths.push(length);
              this.marker = true;
            };
          }
        }
        const source = new Derived(4);
        source[1] = 2;
        source[3] = 4;
        const mapped = source.map(n => n * 2);
        const filtered = source.filter(n => n > 2);
        lengths.join() === "4,0" && mapped.marker && !Object.hasOwn(mapped, "length") &&
          !Object.hasOwn(mapped, "0") && mapped[1] === 4 && mapped[3] === 8 &&
          filtered.marker && !Object.hasOwn(filtered, "length") && filtered[0] === 4
        "#,
    );
}

#[test]
fn predicates_and_reducers_follow_distinct_hole_and_direction_rules() {
    check(
        r#"
        const array = [, 1, , 3];
        let visits = "";
        const every = array.every(value => { visits += value; return value < 2; });
        const some = array.some(value => value === 1);
        const firstHole = array.findIndex(value => value === undefined);
        const lastHole = array.findLastIndex(value => value === undefined);
        const reverse = array.reduceRight((a, b, index) => a + index + b, "");
        const forward = array.reduce((a, b) => String(a) + b, undefined);
        let empty;
        try { Array(2).reduce((a, b) => a + b); }
        catch (error) { empty = error instanceof TypeError; }
        !every && some && visits === "13" && firstHole === 0 && lastHole === 2 &&
          reverse === "3311" && forward === "undefined13" && empty
        "#,
    );
}

#[test]
fn sparse_iteration_rechecks_inherited_and_own_indexes_after_each_callback() {
    check(
        r#"
        const source = new Array(3000000);
        const parent = Object.create(Array.prototype);
        Object.defineProperty(parent, "1000000", {get() { return 1; }});
        Object.setPrototypeOf(source, parent);
        source[2999999] = 3;
        let ascending = "";
        source.forEach((value, index) => {
          ascending += value;
          if (index === 1000000) {
            source[2000000] = 2;
            delete source[2999999];
          }
        });
        const descending = source.reduceRight((sum, value) => sum + value, "");
        ascending === "12" && descending === "21"
        "#,
    );
}
