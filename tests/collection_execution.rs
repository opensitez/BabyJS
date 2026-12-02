use std::rc::Rc;

use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn map_canonicalizes_number_keys_and_iterators_follow_mutations() {
    check(
        r#"
        const map = new Map([[-0, 'zero'], [NaN, 'first NaN'], [NaN, 'latest NaN']]);
        const zero = map.keys().next().value;
        const entries = map.entries();
        const first = entries.next().value;
        map.delete(NaN);
        map.set({}, 'object');
        const added = entries.next().value;
        map.clear();
        map.set('last', 4);
        const last = entries.next().value;
        const done = entries.next().done;
        map.set('too late', 5);
        Object.is(zero, 0) && first[0] === 0 && first[1] === 'zero' &&
          added[1] === 'object' && last[0] === 'last' && last[1] === 4 &&
          done && entries.next().done && map.size === 2;
        "#,
    );
}

#[test]
fn map_constructor_caches_the_adder_and_closes_the_source_on_entry_error() {
    check(
        r#"
        let order = '', caught;
        class Custom extends Map {
          get set() {
            order += 's';
            return function (k, v) { order += 'a'; return Map.prototype.set.call(this, k, v); };
          }
        }
        const data = {
          [Symbol.iterator]() {
            order += 'i';
            let next = 0;
            return {
              next() {
                if (next++ === 0) return {done: false, value: [1, 2]};
                return {done: false, value: {get 0() { order += 'e'; throw 'original'; }}};
              },
              return() { order += 'c'; throw 'close'; }
            };
          }
        };
        try { new Custom(data); } catch (error) { caught = error; }
        order === 'siaec' && caught === 'original' && new Custom(null).size === 0;
        "#,
    );
}

#[test]
fn collection_intrinsics_preserve_brand_aliases_and_computation_order() {
    check(
        r#"
        const map = new Map();
        const callbackValue = map.getOrInsertComputed(-0, key => {
          if (!Object.is(key, 0)) throw 'noncanonical key';
          map.set('side effect', 1).set(0, 2);
          return 3;
        });
        const groups = Map.groupBy(['a', 'b', 'c'], (item, index) => index % 2);
        const set = new Set([NaN, NaN, -0]);
        let visits = 0;
        set.forEach(function (value, key, target) {
          if (!Object.is(value, key) || target !== set || this.tag !== 1) throw 'bad callback';
          visits++;
        }, {tag: 1});
        callbackValue === 3 && map.get(0) === 3 && map.keys().next().value === 'side effect' &&
          groups.get(0).join(',') === 'a,c' && groups.get(1).join(',') === 'b' &&
          set.size === 2 && visits === 2 && Set.prototype.keys === Set.prototype.values &&
          set[Symbol.iterator] === set.values && map[Symbol.iterator] === map.entries &&
          Map[Symbol.species] === Map && Set[Symbol.species] === Set &&
          Object.prototype.toString.call(set.entries()) === '[object Set Iterator]';
        "#,
    );
}

#[test]
fn collection_entries_and_iterator_targets_participate_in_cycle_collection() {
    let mut context = Context::new();
    context
        .eval_ecmascript(
            "let map = new Map(); let iterator = map.entries(); map.set(map, iterator);",
        )
        .unwrap();
    let Some(Value::Object(map)) = context.get_global("map") else {
        panic!("expected a Map object");
    };
    let link = Rc::downgrade(&map);
    drop(map);
    context.eval_ecmascript("map = iterator = null;").unwrap();
    assert!(link.upgrade().is_some());
    assert_eq!(context.collect_cycles().reclaimed, 2);
    assert!(link.upgrade().is_none());
}
