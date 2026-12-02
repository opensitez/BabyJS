use baby_js::{Context, Value};

fn assert_script(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn exotic_conversion_receives_the_hint_and_original_receiver() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive, property = Symbol('property');
        const descriptor = Object.getOwnPropertyDescriptor(Symbol, 'toPrimitive');
        let hints = '';
        const input = {
            [key](hint) {
                hints += hint;
                if (this !== input) throw 'receiver';
                if (hint === 'number') return '42';
                return 'coerced';
            },
            valueOf() { throw 'ordinary valueOf'; },
            toString() { throw 'ordinary toString'; }
        };
        const dynamicKey = { [key](hint) { if (hint !== 'string') throw hint; return property; } };
        const object = { [dynamicKey]: 17 };
        const number = Number(input);
        const string = String(input);
        const description = Symbol(input).description;
        const error = Error(input);
        const text = `${input}`;
        number === 42 && string === 'coerced' && description === 'coerced' &&
            error.message === 'coerced' && text === 'coerced' &&
            object[property] === 17 && object[dynamicKey] === 17 &&
            Object.hasOwn(object, dynamicKey) &&
            hints === 'numberstringstringstringstring' &&
            key === Symbol.toPrimitive && Symbol.keyFor(key) === undefined &&
            !descriptor.writable && !descriptor.enumerable && !descriptor.configurable;
        "#,
    );
}

#[test]
fn ordinary_coercion_uses_ordered_methods_and_skips_object_results() {
    assert_script(
        r#"
        let order = '';
        const value = {
            get [Symbol.toPrimitive]() { order += 'p'; return null; },
            get valueOf() { order += 'v'; return function() { order += 'V'; return {}; }; },
            get toString() { order += 't'; return function() { order += 'T'; return '9'; }; }
        };
        const number = Number(value);
        const numberOrder = order;
        order = '';
        const string = String(value);
        const stringOrder = order;
        const skip = Number({ valueOf: null, toString() { return '3'; } });
        number === 9 && numberOrder === 'pvVtT' && string === '9' &&
            stringOrder === 'ptT' && skip === 3;
        "#,
    );
}

#[test]
fn exotic_conversion_errors_do_not_fall_through() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive;
        let fallback = 0, typeErrors = 0, thrown = '';
        const invalid = { [key]: 7, valueOf() { fallback++; return 1; } };
        const objectResult = {
            [key]() { return {}; },
            toString() { fallback++; return 'wrong'; }
        };
        const ordinary = {
            valueOf() { return {}; },
            toString() { return {}; }
        };
        try { Number(invalid); } catch (e) { if (e instanceof TypeError) typeErrors++; }
        try { String(objectResult); } catch (e) { if (e instanceof TypeError) typeErrors++; }
        try { BigInt(ordinary); } catch (e) { if (e instanceof TypeError) typeErrors++; }
        try { Symbol({ get [key]() { throw 'getter'; } }); } catch (e) { thrown += e; }
        try { new Error({ [key]() { throw 'call'; } }); } catch (e) { thrown += e; }
        fallback === 0 && typeErrors === 3 && thrown === 'gettercall';
        "#,
    );
}

#[test]
fn symbol_wrapper_observes_removal_and_replacement_of_its_exotic_hook() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive;
        const token = Symbol('token');
        const wrapper = Object(token);
        const descriptor = Object.getOwnPropertyDescriptor(Symbol.prototype, key);
        const object = { [token]: 1, 'Symbol(token)': 2, custom: 3 };
        const original = object[wrapper];
        const deleted = delete Symbol.prototype[key];
        const ordinary = object[wrapper];
        Object.defineProperty(Symbol.prototype, key, { value(hint) { return 'custom'; } });
        const custom = object[wrapper];
        let constructorRejected = false;
        try { new String(token); } catch (error) { constructorRejected = true; }
        original === 1 && deleted && ordinary === 2 && custom === 3 &&
            descriptor.value.call(token, 'number') === token &&
            descriptor.value.call(wrapper, 'string') === token &&
            descriptor.value.name === '[Symbol.toPrimitive]' &&
            descriptor.value.length === 1 && !descriptor.writable &&
            !descriptor.enumerable && descriptor.configurable &&
            String(token) === 'Symbol(token)' && constructorRejected &&
            (new String()).valueOf() === '';
        "#,
    );
}

#[test]
fn numeric_coercion_is_shared_by_bigint_and_array_like_iteration() {
    assert_script(
        r#"
        const key = Symbol.toPrimitive;
        let hints = '';
        const make = value => ({ [key](hint) { hints += hint; return value; } });
        const integer = BigInt(make('33'));
        const narrowed = BigInt.asIntN(make(4), make(15n));
        const printed = integer.toString(make(16));
        const iter = Array.prototype.values.call({ length: make(1), 0: 'first', 1: 'second' });
        const first = iter.next();
        const done = iter.next();
        let rejects = 0;
        try { BigInt.asIntN(make(4n), 9n); } catch (e) { rejects++; }
        try { integer.toString(make(Symbol())); } catch (e) { rejects++; }
        integer === 33n && narrowed === -1n && printed === '21' &&
            first.value === 'first' && done.done && rejects === 2 &&
            hints === 'numbernumbernumbernumbernumbernumbernumbernumber';
        "#,
    );
}
