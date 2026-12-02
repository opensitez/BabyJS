use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn sort_is_stable_and_places_undefined_before_holes() {
    check(
        r#"
        const source = [, {rank: 2, id: "a"}, undefined,
          {rank: 1, id: "b"}, {rank: 2, id: "c"}, ,];
        const compare = (a, b) => {
          if (a === undefined || b === undefined) throw "unexpected";
          return a.rank - b.rank;
        };
        const copy = source.toSorted(compare);
        const untouched = !Object.hasOwn(source, 0) && source[1].id === "a";
        const sorted = source.sort(compare);
        untouched && source === sorted && sorted.length === 6 &&
          sorted[0].id === "b" && sorted[1].id === "a" && sorted[2].id === "c" &&
          Object.hasOwn(sorted, 3) && sorted[3] === undefined &&
          !Object.hasOwn(sorted, 4) && !Object.hasOwn(sorted, 5) &&
          copy[0].id === "b" && copy[1].id === "a" && copy[2].id === "c" &&
          Object.hasOwn(copy, 4) && Object.hasOwn(copy, 5) && copy[5] === undefined
        "#,
    );
}

#[test]
fn default_order_is_utf16_and_to_sorted_ignores_species() {
    check(
        r#"
        class Derived extends Array {
          static get [Symbol.species]() { throw "unexpected"; }
        }
        const source = new Derived("\uE000", "\u{10000}", "a");
        const result = source.toSorted();
        result[0] === "a" && result[1] === "\u{10000}" && result[2] === "\uE000" &&
          Object.getPrototypeOf(result) === Array.prototype && source[0] === "\uE000"
        "#,
    );
}

#[test]
fn comparator_errors_stop_before_sort_writes_and_after_reading_elements() {
    check(
        r#"
        let log = "", caught;
        const receiver = {
          length: 2,
          get 0() { log += "a"; return 5; },
          set 0(_) { log += "!"; },
          get 1() { log += "b"; return 1; },
          set 1(_) { log += "!"; }
        };
        try {
          Array.prototype.sort.call(receiver, () => {
            log += "c";
            return {valueOf() { log += "v"; throw "compare"; }};
          });
        } catch (error) { caught = error; }
        caught === "compare" && log === "abcv"
        "#,
    );
}

#[test]
fn sort_skips_sparse_gaps_and_reads_inherited_values() {
    check(
        r#"
        const source = new Array(3000000);
        const prototype = Object.create(Array.prototype);
        prototype[1000000] = 3;
        Object.setPrototypeOf(source, prototype);
        source[2999999] = 1;
        source.sort((a, b) => a - b);
        source.length === 3000000 && source[0] === 1 && source[1] === 3 &&
          !Object.hasOwn(source, 2999999) && !Object.hasOwn(source, 1000000)
        "#,
    );
}
