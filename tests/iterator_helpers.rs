use std::rc::Rc;

use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn zip_helpers_compose_with_existing_helpers_and_keep_keyed_padding() {
    check(
        r#"
        const symbol = Symbol("series");
        const padding = {};
        let reads = 0;
        const zipped = Iterator.zipKeyed({ first: [], [symbol]: [2, 3] }, {
            mode: "longest",
            padding: { get first() { reads++; return padding; } }
        });
        const rows = zipped.map(row => row).toArray();
        const shortest = Iterator.zip([[1, 2], [3]]).map(([a, b]) => a + b).toArray();
        reads === 1 && rows.length === 2 && rows[0] !== rows[1]
            && Object.getPrototypeOf(rows[0]) === null
            && rows[0].first === padding && rows[1].first === padding
            && rows[0][symbol] === 2 && rows[1][symbol] === 3
            && shortest.length === 1 && shortest[0] === 4
        "#,
    );
}

#[test]
fn zip_helpers_distinguish_closing_before_and_after_the_first_row() {
    check(
        r#"
        let helper;
        let log = "";
        function input(key) {
            return {
                next() { return {value: key}; },
                return() {
                    log += key;
                    try { log += helper.next().done ? "d" : "!"; }
                    catch (error) { log += error instanceof TypeError ? "t" : "!"; }
                    return {};
                }
            };
        }
        helper = Iterator.zip([input("a"), input("b")]);
        const first = helper.return();
        helper = Iterator.zip([input("c"), input("e")]);
        const row = helper.next();
        const second = helper.return();
        first.done && !row.done && second.done && log === "bdadetct"
        "#,
    );
}

#[test]
fn iterator_from_uses_cached_next_and_live_return_and_keeps_branded_iterators() {
    check(
        r#"
        const builtin = [1].values();
        let log = "";
        const raw = {
          get next() {
            log += "g";
            return function() {
              log += this === raw && arguments.length === 0 ? "n" : "!";
              return {value: 4, done: false};
            };
          },
          return() { log += "r"; return 7; }
        };
        const wrapped = Iterator.from(raw);
        const result = wrapped.next("ignored");
        const closed = wrapped.return("ignored");
        Iterator.from(builtin) === builtin && wrapped instanceof Iterator &&
          result.value === 4 && result.done === false && closed === 7 && log === "gnr"
        "#,
    );
}

#[test]
fn iterator_constructor_is_abstract_and_subclasses_inherit_helpers() {
    check(
        r#"
        class Range extends Iterator {
          constructor() { super(); this.value = 0; }
          next() { return {value: ++this.value, done: this.value > 3}; }
        }
        const range = new Range();
        let abstract;
        try { new Iterator(); } catch (error) { abstract = error instanceof TypeError; }
        range[Symbol.toStringTag] = "Range";
        abstract && range instanceof Iterator && Iterator.from(range) === range &&
          Object.prototype.toString.call(range) === "[object Range]" &&
          range.reduce((total, value, index) => total + value + index, 0) === 9
        "#,
    );
}

#[test]
fn iterator_helpers_close_on_callback_errors_and_predicate_shortcuts() {
    check(
        r#"
        let log = "";
        const raw = {
          next() { log += "n"; return {value: 3, done: false}; },
          return() { log += "r"; throw "close"; }
        };
        let shortcut, caught, invalid;
        try { Iterator.prototype.find.call(raw, value => value > 0); }
        catch (error) { shortcut = error; }
        try { Iterator.prototype.forEach.call(raw, () => { throw "callback"; }); }
        catch (error) { caught = error; }
        try { Iterator.prototype.some.call(raw, null); }
        catch (error) { invalid = error instanceof TypeError; }
        shortcut === "close" && caught === "callback" && invalid && log === "nrnrr"
        "#,
    );
}

#[test]
fn iterator_wrapper_edges_participate_in_cycle_collection() {
    let mut context = Context::new();
    let value = context
        .eval_ecmascript(
            r#"
        function makeCycle() {
          const raw = {next: Object.prototype.valueOf};
          const wrapped = Iterator.from(raw);
          raw.wrapped = wrapped;
          return wrapped;
        }
        makeCycle()
        "#,
        )
        .unwrap();
    let Value::Object(object) = value else {
        panic!("expected iterator wrapper");
    };
    let weak = Rc::downgrade(&object);
    assert_eq!(context.collect_cycles().reclaimed, 0);
    drop(object);
    assert!(context.collect_cycles().reclaimed >= 2);
    assert!(weak.upgrade().is_none());
}

#[test]
fn lazy_helpers_are_lazy_and_keep_separate_callback_indices() {
    check(
        r#"
        const log = [];
        const result = Iterator.from([1, 2, 3, 4, 5])
          .map((value, index) => { log.push("m" + index); return value * 2; })
          .filter((value, index) => { log.push("f" + index); return value > 2; })
          .drop(1).take(2);
        const untouched = log.length === 0;
        untouched && Object.prototype.toString.call(result) === "[object Iterator Helper]" &&
          result.toArray().join() === "6,8" && log.join() === "m0,f0,m1,f1,m2,f2,m3,f3"
        "#,
    );
}

#[test]
fn flat_map_closes_inner_before_outer_and_preserves_the_first_error() {
    check(
        r#"
        let log = "";
        const outer = {
          next() { return {value: 1}; },
          return() { log += "o"; throw "outer"; }
        };
        const inner = {
          next() { return {value: 4}; },
          return() { log += "i"; throw "inner"; }
        };
        const helper = Iterator.prototype.flatMap.call(outer, () => inner);
        const first = helper.next();
        let caught;
        try { helper.return(); } catch (error) { caught = error; }
        first.value === 4 && !first.done && caught === "inner" && log === "io" && helper.next().done
        "#,
    );
}

#[test]
fn lazy_helpers_reject_reentry_without_losing_the_running_state() {
    check(
        r#"
        let helper, caught = false;
        helper = Iterator.from([1, 2]).map(value => {
          try { helper.next(); } catch (error) { caught = error instanceof TypeError; }
          return value * 2;
        });
        const result = helper.next();
        caught && !result.done && result.value === 2 &&
          helper.return().done && helper.next().done
        "#,
    );
}

#[test]
fn invalid_limits_close_before_reading_next_and_zero_take_does_not_step() {
    check(
        r#"
        let log = "";
        const source = {
          get next() { log += "g"; return () => { log += "n"; return {value: 1}; }; },
          return() { log += "r"; return {}; }
        };
        let invalid;
        try { Iterator.prototype.drop.call(source, -1); }
        catch (error) { invalid = error instanceof RangeError; }
        const helper = Iterator.prototype.take.call(source, 0);
        invalid && helper.next().done && helper.return().done && log === "rgr"
        "#,
    );
}

#[test]
fn iterator_concat_captures_all_methods_but_opens_only_the_active_iterable() {
    check(
        r#"
        let log = "";
        function source(name, opened, value) {
          return {
            get [Symbol.iterator]() {
              log += name;
              return function() {
                log += opened;
                let done = false;
                return {
                  next() {
                    if (done) return {done: true};
                    done = true;
                    return {value};
                  },
                  return() { log += "r" + name; return {}; }
                };
              };
            }
          };
        }
        const first = source("a", "A", 1);
        const second = source("b", "B", 2);
        const result = Iterator.concat(first, second);
        const captured = log === "ab";
        Object.defineProperty(second, Symbol.iterator, {value() { throw "changed"; }});
        const one = result.next();
        const two = result.next();
        const closed = result.return();
        captured && one.value === 1 && two.value === 2 && closed.done &&
          log === "abABrb"
        "#,
    );
}

#[test]
fn iterator_concat_return_before_next_never_opens_a_source() {
    check(
        r#"
        let log = "";
        const source = {
          get [Symbol.iterator]() {
            log += "g";
            return () => { throw "should not open"; };
          }
        };
        const result = Iterator.concat(source);
        result.return().done && result.next().done &&
          Iterator.concat().next().done && log === "g"
        "#,
    );
}

#[test]
fn pending_concat_inputs_are_traced_for_cycle_collection() {
    let mut context = Context::new();
    let value = context
        .eval_ecmascript(
            r#"
        function cycle() {
          const source = [];
          const helper = Iterator.concat(source);
          source.helper = helper;
          return helper;
        }
        cycle()
        "#,
        )
        .unwrap();
    let Value::Object(object) = value else {
        panic!("expected iterator helper");
    };
    let weak = Rc::downgrade(&object);
    assert_eq!(context.collect_cycles().reclaimed, 0);
    drop(object);
    assert!(context.collect_cycles().reclaimed >= 2);
    assert!(weak.upgrade().is_none());
}
