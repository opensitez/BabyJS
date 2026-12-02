use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn scalar_and_exact_string_keys_are_distinct_and_share_insertion_order() {
    check(
        r#"
        const sym = Symbol('key');
        const object = {before: 1, '\uD800': 2, '\uFFFD': 3, [sym]: 4, 2: 5};
        object[1] = 6;
        object['\uDC00'] = 7;
        object.after = 8;
        object['\u{D800}'] = 9;
        const keys = Reflect.ownKeys(object);
        const removed = delete object['\uD800'];
        object['\uD800'] = 10;
        const updated = Object.getOwnPropertyNames(object);
        removed && keys.length === 8 &&
          keys[0] === '1' && keys[1] === '2' &&
          keys[2] === 'before' && keys[3] === '\uD800' && keys[4] === '\uFFFD' &&
          keys[5] === '\uDC00' && keys[6] === 'after' && keys[7] === sym &&
          object['\uFFFD'] === 3 && object['\uD800'] === 10 &&
          updated[6] === '\uD800';
        "#,
    );
}

#[test]
fn exact_keys_work_with_descriptors_prototypes_and_array_named_properties() {
    check(
        r#"
        const wide = '\uD800';
        const proto = {
            get '\uD800'() { return this.state; },
            set '\uD800'(value) { this.state = value; }
        };
        const object = Object.create(proto);
        object[wide] = 8;
        const inherited = wide in object && !Object.hasOwn(object, wide);
        const descriptor = Object.getOwnPropertyDescriptor(proto, wide);
        const array = [1];
        Object.defineProperty(array, wide, {value: 5, enumerable: true});
        const keys = [];
        for (const key in array) keys.push(key);
        inherited && object[wide] === 8 && descriptor.get.name === 'get ' + wide &&
          descriptor.set.name === 'set ' + wide && array.length === 1 &&
          Reflect.get(array, wide) === 5 && keys[0] === '0' && keys[1] === wide &&
          Reflect.deleteProperty(array, wide) === false && Object.hasOwn(array, wide);
        "#,
    );
}

#[test]
fn exact_names_flow_through_spread_binding_and_assignment_patterns() {
    check(
        r#"
        const wide = '\uD800';
        const base = {'\uD800': 1, '\uFFFD': 2};
        const clone = {...base};
        const {'\uD800': first, ...rest} = clone;
        let second;
        ({'\uD800': second} = clone);
        first === 1 && second === 1 && rest['\uFFFD'] === 2 &&
          !Object.hasOwn(rest, wide) && Object.keys(rest).length === 1;
        "#,
    );
}

#[test]
fn class_and_object_methods_keep_exact_literal_keys_and_function_names() {
    check(
        r#"
        const wide = '\uD800';
        const object = {'\uD800'() { return this.answer; }, answer: 6};
        class Base {
            '\uD800'() { return 7; }
            static '\uD800' = 8;
        }
        class Derived extends Base {
            call() { return super['\uD800'](); }
        }
        object[wide]() === 6 && object[wide].name === wide &&
          Base.prototype[wide].name === wide && Base[wide] === 8 &&
          new Derived().call() === 7;
        "#,
    );
}

#[test]
fn exact_named_properties_participate_in_cycle_collection() {
    let mut context = Context::new();
    assert!(matches!(
        context.eval_ecmascript(
            r#"
            function createCycles() {
                const key = '\uD800', object = {}, array = [];
                object[key] = object;
                Object.defineProperty(array, key, {value: array});
            }
            createCycles();
            "#,
        ),
        Ok(Value::Undefined)
    ));
    assert_eq!(context.collect_cycles().reclaimed, 2);
}
