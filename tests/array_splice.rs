use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn splice_moves_holes_in_both_directions_and_returns_sparse_removed_values() {
    check(
        r#"
        const source = [, 1, , 3];
        const removed = source.splice(1, 2, "a", "b", "c");
        const grew = removed.length === 2 && removed[0] === 1 &&
          !Object.hasOwn(removed, 1) && source.length === 5 &&
          !Object.hasOwn(source, 0) && source.join() === ",a,b,c,3";
        const earlier = source.splice(0, 2);
        grew && earlier.length === 2 && !Object.hasOwn(earlier, 0) &&
          earlier[1] === "a" && source.join() === "b,c,3"
        "#,
    );
}

#[test]
fn splice_preserves_species_and_observes_length_assignment_on_no_argument_calls() {
    check(
        r#"
        let log = "";
        const resultObject = { set length(n) { log += "d" + n; } };
        class Derived extends Array {
          static get [Symbol.species]() {
            log += "s";
            return function(n) { log += "c" + n; return resultObject; };
          }
        }
        const source = new Derived(1, 2);
        const removed = source.splice(1);
        const other = {
          get length() { log += "g"; return 1; },
          set length(n) { log += "l" + n; },
          0: "stay"
        };
        const none = Array.prototype.splice.call(other);
        const unchanged = [9, 8];
        const zero = unchanged.splice(0, undefined);
        removed === resultObject && removed[0] === 2 && source.length === 1 &&
          log === "sc1d1gl1" && none.length === 0 && other[0] === "stay" &&
          zero.length === 0 && unchanged.length === 2
        "#,
    );
}

#[test]
fn splice_keeps_successful_moves_before_rejected_index_operations() {
    check(
        r#"
        const source = [1, 2, 3];
        Object.defineProperty(source, "1", {writable: false});
        let assignment;
        try { source.splice(0, 1); } catch (error) { assignment = error instanceof TypeError; }
        const other = new Array(3);
        Object.defineProperty(other, "0", {value: 1, configurable: false});
        let deletion;
        try { other.splice(0, 1); } catch (error) { deletion = error instanceof TypeError; }
        assignment && source.join() === "2,2,3" &&
          deletion && other.length === 3 && other[0] === 1
        "#,
    );
}
