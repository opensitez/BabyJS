use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn set_operations_capture_size_has_and_keys_in_order() {
    check(
        r#"
        let log = "";
        const source = new Set([1]);
        const other = {
          get size() {
            log += "s";
            return { valueOf() { log += "n"; source.add(2); return 10; } };
          },
          get has() {
            log += "h";
            return function(key) { log += this === other ? key : "!"; return true; };
          },
          get keys() { log += "k"; return () => { throw "unexpected"; }; }
        };
        let invalid;
        try {
          source.union({
            get size() { log += "r"; return -Infinity; },
            get has() { throw "unexpected"; }
          });
        } catch (error) { invalid = error instanceof RangeError; }
        invalid && source.isSubsetOf(other) && log === "rsnhk12"
        "#,
    );
}

#[test]
fn difference_uses_a_copy_and_intersection_scans_the_live_source() {
    check(
        r#"
        const first = new Set([1, 2, 3]);
        const second = new Set([1, 2, 3]);
        function other(source) {
          return {
            size: Infinity,
            keys() { throw "unexpected"; },
            has(value) {
              if (value === 1) { source.delete(2); source.add(4); }
              return value === 1;
            }
          };
        }
        const difference = first.difference(other(first));
        const intersection = second.intersection({
          size: Infinity,
          keys() { throw "unexpected"; },
          has(value) { other(second).has(value); return true; }
        });
        [...first].join() === "1,3,4" && [...difference].join() === "2,3" &&
          [...intersection].join() === "1,3,4"
        "#,
    );
}

#[test]
fn keys_iteration_closes_early_and_propagates_normal_close_errors() {
    check(
        r#"
        const source = new Set([1, 2]);
        let log = "", caught;
        const other = {
          size: 1,
          has() { throw "unexpected"; },
          keys() {
            return {
              next() { log += "n"; return {value: 2}; },
              return() { log += "r"; throw "close"; }
            };
          }
        };
        try { source.isDisjointFrom(other); } catch (error) { caught = error; }
        other.keys = function() {
          return {
            next() { log += "n"; return {value: 3}; },
            return() { log += "r"; return {}; }
          };
        };
        caught === "close" && !source.isSupersetOf(other) && log === "nrnr"
        "#,
    );
}

#[test]
fn result_order_and_copy_timing_follow_the_selected_iterators() {
    check(
        r#"
        class Derived extends Set {
          static get [Symbol.species]() { throw "unexpected"; }
        }
        const source = new Derived([1, 2]);
        const other = {
          size: 1,
          has() { throw "unexpected"; },
          keys() {
            source.add(3);
            return {
              get next() {
                source.add(4);
                const iterator = [2, 5, 5].values();
                return iterator.next.bind(iterator);
              }
            };
          }
        };
        const union = source.union(other);
        const symmetric = source.symmetricDifference(other);
        const intersection = source.intersection(new Map([[4, 0], [2, 0]]));
        Object.getPrototypeOf(union) === Set.prototype &&
          [...union].join() === "1,2,3,4,5" && [...symmetric].join() === "1,3,4,5" &&
          [...intersection].join() === "4,2"
        "#,
    );
}
