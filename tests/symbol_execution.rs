use baby_js::{Context, Value};

fn assert_script(source: &str) {
    assert!(matches!(Context::new().eval(source), Ok(Value::Bool(true))));
}

#[test]
fn symbol_registry_preserves_identity_across_contexts() {
    let mut first = Context::new();
    let mut second = Context::new();
    let registered = first.eval("Symbol.for('shared')").unwrap();
    second.set_global("foreign", registered);
    let value = second.eval(
        r#"
        const other = Symbol('shared');
        typeof foreign === 'symbol' &&
          Symbol.for('shared') === foreign &&
          Symbol.keyFor(foreign) === 'shared' &&
          Symbol.keyFor(other) === undefined &&
          other.description === 'shared' &&
          Symbol('shared') !== other &&
          Symbol().description === undefined &&
          Symbol('').description === '' &&
          Symbol.for({ toString() { return 'shared'; } }) === foreign;
        "#,
    );
    assert!(matches!(value, Ok(Value::Bool(true))), "{value:?}");
}

#[test]
fn symbol_conversion_is_explicit() {
    assert_script(
        r#"
        const key = Symbol('key');
        let count = 0;
        try { Symbol(key); } catch (e) { count++; }
        try { Symbol.for(key); } catch (e) { count++; }
        try { Symbol.keyFor(Object(key)); } catch (e) { count++; }
        try { new Symbol(); } catch (e) { count++; }
        try { Number(key); } catch (e) { count++; }
        try { '' + key; } catch (e) { count++; }
        try { [key].join(','); } catch (e) { count++; }
        count === 7 && String(key) === 'Symbol(key)' &&
          key.toString() === 'Symbol(key)' && Object(key).valueOf() === key;
        "#,
    );
}

#[test]
fn symbol_keys_are_independent_and_follow_own_key_order() {
    assert_script(
        r#"
        const a = Symbol('x'), b = Symbol('x'), c = Symbol('x');
        const source = {
          [a]: 1, first: 2, 4: 4, [b]: 3, 'Symbol(x)': 5, 0: 6,
          [c](amount) { return this[a] + amount; }
        };
        source[a] += 10;
        const keys = Reflect.ownKeys(source);
        const strings = Object.getOwnPropertyNames(source);
        const symbols = Object.getOwnPropertySymbols(source);
        const boxed = Object(a);
        const coerced = { toString() { return b; } };
        source[boxed] === 11 && source[coerced] === 3 &&
          source[c](5) === 16 && source?.[c](6) === 17 &&
          a in source && !(Symbol('x') in source) &&
          keys.length === 7 && keys[0] === '0' && keys[1] === '4' &&
          keys[2] === 'first' && keys[3] === 'Symbol(x)' &&
          keys[4] === a && keys[5] === b && keys[6] === c &&
          strings.length === 4 && symbols.length === 3 &&
          source['Symbol(x)'] === 5 && source[c].name === '[x]';
        "#,
    );
}

#[test]
fn inherited_symbol_properties_use_the_receiver() {
    assert_script(
        r#"
        const key = Symbol();
        const proto = {
          get [key]() { return this.value; },
          set [key](value) { this.value = value; }
        };
        const object = Object.create(proto);
        object[key] = 21;
        class Parent { [key]() { return this.value; } }
        class Child extends Parent {
          value = 42;
          [key]() { return super[key](); }
        }
        [object[key], (new Child())[key]()][0] === 21 &&
          object[key] === object.value && (new Child())[key]() === 42 &&
          !Object.hasOwn(object, key) && key in object;
        "#,
    );
}

#[test]
fn symbol_descriptors_and_rest_preserve_keys() {
    assert_script(
        r#"
        const a = Symbol(), b = Symbol(), hidden = Symbol();
        const source = { [a]: 1, [b]: 2, text: 3 };
        Object.defineProperty(source, hidden, { value: 4 });
        const { [a]: first, ...rest } = source;
        let second, tail;
        ({ [b]: second, ...tail } = source);
        const copied = { ...source };
        const array = [];
        Object.defineProperty(array, a, { value: 5, enumerable: true });
        const made = Object.create(null, { [a]: { value: 6 } });
        Object.preventExtensions(source);
        let threw = false;
        try { Object.defineProperty(source, Symbol(), { value: 7 }); } catch (e) { threw = true; }
        threw && first === 1 && second === 2 &&
          rest[b] === 2 && !Object.hasOwn(rest, a) &&
          tail[a] === 1 && !Object.hasOwn(tail, b) &&
          copied[a] === 1 && copied[b] === 2 && !Object.hasOwn(copied, hidden) &&
          !source.propertyIsEnumerable(hidden) && Object.hasOwn(source, hidden) &&
          Object.getOwnPropertyDescriptor(source, hidden).value === 4 &&
          array[a] === 5 && Object.keys(array).length === 0 &&
          Object.getOwnPropertySymbols(array)[0] === a && made[a] === 6;
        "#,
    );
}

#[test]
fn symbol_data_properties_participate_in_cycle_collection() {
    let mut context = Context::new();
    assert!(matches!(
        context.eval(
            r#"
            function createCycles() {
                const key = Symbol(), object = {}, array = [];
                object[key] = object;
                Object.defineProperty(array, key, { value: array });
            }
            createCycles();
            "#,
        ),
        Ok(Value::Undefined),
    ));
    assert_eq!(context.collect_cycles().reclaimed, 2);
}
