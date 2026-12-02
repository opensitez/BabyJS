use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn typed_arrays_share_buffer_bytes_and_distinguish_fixed_and_tracking_views() {
    check(
        r#"
        const buffer = new ArrayBuffer(6, {maxByteLength: 10});
        const tracking = new Uint16Array(buffer, 2);
        const fixed = new Int16Array(buffer, 2, 2);
        const view = new DataView(buffer);
        tracking[0] = 65535;
        view.setInt16(4, -2, true);
        const aliases = fixed[0] === -1 && fixed[1] === -2 && tracking[1] === 65534;
        buffer.resize(5);
        const truncated = tracking.length === 1 && tracking.byteLength === 2 &&
          fixed.length === 0 && fixed.byteOffset === 0 && !(0 in fixed);
        buffer.resize(10);
        const restored = fixed.length === 2 && fixed.byteOffset === 2 && fixed[1] === 254 && tracking.length === 4;
        buffer.transfer();
        aliases && truncated && restored && tracking.buffer === buffer && ArrayBuffer.isView(tracking) &&
          tracking[0] === undefined && tracking.length === 0 && tracking.byteOffset === 0
        "#,
    );
}

#[test]
fn integer_indices_respect_descriptors_and_stop_prototype_lookup() {
    check(
        r#"
        'use strict';
        const data = new Uint8Array([2, 3]);
        const parent = Object.create(Uint8Array.prototype, {3: { value: 27 }, NaN: { value: 18 }});
        Object.setPrototypeOf(data, parent);
        data['01'] = 'ordinary';
        const symbols = Symbol();
        data[symbols] = true;
        const receiver = {};
        let coerced = 0;
        data['-0'] = {valueOf() { coerced++; return 7; }};
        const invalidReceiver = Reflect.set(data, 4, {valueOf() { throw 'do not coerce'; }}, receiver);
        const validReceiver = Reflect.set(data, 0, 49, receiver);
        const descriptor = Object.getOwnPropertyDescriptor(data, 0);
        const rejected = !Reflect.defineProperty(data, 0, {writable: false});
        const changed = Reflect.defineProperty(data, 0, {value: 258});
        const keys = Reflect.ownKeys(data);
        invalidReceiver && validReceiver && receiver[0] === 49 && !Object.hasOwn(receiver, 4) &&
          coerced === 1 && data[3] === undefined && !('NaN' in data) &&
          descriptor.value === 2 && descriptor.writable && descriptor.enumerable && descriptor.configurable &&
          rejected && changed && data[0] === 2 && !Reflect.deleteProperty(data, 0) &&
          Reflect.deleteProperty(data, 3) && keys.length === 4 &&
          keys[0] === '0' && keys[1] === '1' && keys[2] === '01' && keys[3] === symbols
        "#,
    );
}

#[test]
fn typed_array_numeric_keys_stop_at_the_exotic_object_before_a_proxy_prototype() {
    check(
        r#"
        'use strict';
        const log = [];
        const prototype = new Proxy(Uint8Array.prototype, {
            get(target, key) { log.push('get:' + key); return 9; },
            has(target, key) { log.push('has:' + key); return true; },
            set(target, key) { log.push('set:' + key); return false; }
        });
        const buffer = new ArrayBuffer(2, {maxByteLength: 4});
        const view = new Uint8Array(buffer);
        Object.setPrototypeOf(view, prototype);
        const child = Object.create(view);
        const value = { valueOf() { log.push('coerce'); return 3; } };

        const before = view[0] === 0 && view[2] === undefined &&
            Reflect.get(child, '-0') === undefined &&
            !Reflect.has(view, 'NaN') && !(Infinity in child) &&
            Reflect.set(child, '2', value) && !Object.hasOwn(child, '2') &&
            Reflect.set(view, '-0', value);
        view[2] = value;
        buffer.resize(0);
        const resized = Reflect.get(view, '0') === undefined && !Reflect.has(view, '0');

        const ordinary = Reflect.get(view, '01') === 9 &&
            Reflect.has(view, '01') && !Reflect.set(view, '01', value);
        const wrapped = new Proxy(view, {
            get(target, key, receiver) { log.push('outer:' + key); return 7; }
        });
        before && resized && ordinary && wrapped[0] === 7 &&
            log.join(',') === 'coerce,coerce,get:01,has:01,set:01,outer:0'
        "#,
    );
}

#[test]
fn native_constructors_copy_convert_and_expose_their_common_intrinsic() {
    check(
        r#"
        const TypedArray = Object.getPrototypeOf(Uint8Array);
        class Sub extends Float16Array {}
        const source = new Sub([1.5, -2.5]);
        const target = new Uint8ClampedArray(source);
        const big = new BigUint64Array([-1n]);
        const int = new BigInt64Array(big);
        let invalid = false;
        try { new Uint8Array(big); } catch (error) { invalid = error instanceof TypeError; }
        const iterated = [...source];
        invalid && target[0] === 2 && target[1] === 0 && big[0] === 18446744073709551615n && int[0] === -1n &&
          source instanceof Float16Array && source instanceof TypedArray && source instanceof Sub &&
          Sub[Symbol.species] === Sub && Float16Array.BYTES_PER_ELEMENT === 2 &&
          Float16Array.prototype.BYTES_PER_ELEMENT === 2 && iterated[0] === 1.5 && iterated[1] === -2.5
        "#,
    );
}

#[test]
fn indexed_reflection_and_exact_string_keys_coexist() {
    check(
        r#"
        const sample = new Int16Array(2);
        const child = Object.create(sample);
        let calls = 0;
        const value = { valueOf() { calls++; return 5; } };
        const ignored = Reflect.set(child, 100, value, {});
        const coerced = Reflect.set(child, 100, value, sample);
        sample['\ud800'] = 'surrogate';
        sample.extra = true;
        const keys = Reflect.ownKeys(sample);
        const order = keys.length === 4 && keys[0] === '0' && keys[1] === '1' &&
          keys[2] === '\ud800' && keys[3] === 'extra';
        ignored && coerced && calls === 1 && order && sample['\ud800'] === 'surrogate' &&
          delete sample['\ud800'] && !( '\ud800' in sample) && sample[100] === undefined
        "#,
    );
}

#[test]
fn subarray_shares_storage_and_preserves_tracking_only_when_end_is_absent() {
    check(
        r#"
        class View extends Uint16Array {}
        const original = new View(new ArrayBuffer(8, {maxByteLength: 12}), 2);
        const tracking = original.subarray(1);
        const fixed = original.subarray(1, -1);
        tracking[0] = 23;
        const alias = original[1] === 23 && fixed[0] === 23;
        original.buffer.resize(12);
        tracking instanceof View && fixed instanceof View && alias && tracking.length === 4 &&
          fixed.length === 1 && tracking.byteOffset === 4 && fixed.buffer === original.buffer
        "#,
    );
}

#[test]
fn subarray_reads_species_after_coercion_and_allows_custom_views_after_detachment() {
    check(
        r#"
        const buffer = new ArrayBuffer(8);
        const original = new Int16Array(buffer, 2, 3);
        const replacement = new Int8Array(1);
        let log = '';
        original.constructor = {
          get [Symbol.species]() {
            log += 's';
            return function(actualBuffer, offset, length) {
              log += arguments.length + ':' + offset + ':' + length;
              if (actualBuffer === buffer) return replacement;
            };
          }
        };
        const result = original.subarray({valueOf() { log += 'a'; buffer.transfer(); return 1; }},
                                         {valueOf() { log += 'b'; return 3; }});
        result === replacement && log === 'abs3:4:2' && original.length === 0
        "#,
    );
}

#[test]
fn typed_array_set_snapshots_overlapping_views_and_preserves_equal_type_bytes() {
    check(
        r#"
        const buffer = new ArrayBuffer(12);
        const source = new Uint16Array(buffer, 0, 3);
        source.set([257, 258, 259]);
        const narrow = new Uint8Array(buffer, 2, 3);
        narrow.set(source);
        const converted = narrow[0] === 1 && narrow[1] === 2 && narrow[2] === 3;
        const data = new DataView(buffer);
        data.setUint32(0, 0x7fc00020, true);
        const floats = new Float32Array(buffer);
        floats.set(floats.subarray(0, 1), 1);
        converted && data.getUint32(4, true) === 0x7fc00020 &&
          new DataView(floats.slice(1, 2).buffer).getUint32(0, true) === 0x7fc00020
        "#,
    );
}

#[test]
fn typed_array_slice_revalidates_bounds_after_species_and_copies_forward_for_aliases() {
    check(
        r#"
        const growing = new Uint8Array(new ArrayBuffer(4, {maxByteLength: 4}));
        growing.set([3, 4, 5, 6]);
        growing.constructor = { [Symbol.species]: function(n) {
          growing.buffer.resize(2);
          return new Uint8Array(n);
        } };
        const truncated = growing.slice(1);
        const alias = new Uint8Array([1, 2, 3, 4]);
        alias.constructor = { [Symbol.species]: function(n) {
          return new Uint8Array(alias.buffer, 1, n);
        } };
        const overlapping = alias.slice(0, 3);
        truncated.length === 3 && truncated[0] === 4 && truncated[1] === 0 && truncated[2] === 0 &&
          overlapping.length === 3 && overlapping[0] === 1 && overlapping[1] === 1 && overlapping[2] === 1
        "#,
    );
}

#[test]
fn typed_array_set_reads_array_like_length_before_rejecting_infinite_offset() {
    check(
        r#"
        const target = new Uint8Array(2);
        let log = '';
        const source = {
          get length() { log += 'l'; return 1; },
          get 0() { log += 'bad'; return 1; }
        };
        try { target.set(source, { valueOf() { log += 'o'; return Infinity; } }); }
        catch (error) { log += error instanceof RangeError ? 'R' : '?'; }
        log === 'olR' && target[0] === 0
        "#,
    );
}

#[test]
fn typed_array_fill_coerces_before_revalidating_and_clamps_after_resize() {
    check(
        r#"
        const buffer = new ArrayBuffer(5, {maxByteLength: 8});
        const view = new Uint8ClampedArray(buffer);
        let log = '';
        const filled = view.fill(
          {valueOf() { log += 'v'; return 2.5; }},
          {valueOf() { log += 's'; return 1; }},
          {valueOf() { log += 'e'; buffer.resize(3); return 5; }}
        );
        const initial = filled === view && log === 'vse' && view.length === 3 && view[0] === 0 && view[1] === 2 && view[2] === 2;
        let error = false;
        try { view.fill({valueOf() { buffer.transfer(); return 7; }}, 3, 3); }
        catch (err) { error = err instanceof TypeError; }
        initial && error
        "#,
    );
}

#[test]
fn typed_array_join_keeps_the_initial_length_and_exact_separator_units() {
    check(
        r#"
        const buffer = new ArrayBuffer(4, {maxByteLength: 8});
        const view = new Uint8Array(buffer);
        view.set([1, 2, 3, 4]);
        const partial = view.join({toString() { buffer.resize(2); return '\ud800'; }});
        const detached = view.join({toString() { buffer.transfer(); return ';'; }});
        partial.length === 5 && partial[0] === '1' && partial[2] === '2' &&
          partial.charCodeAt(1) === 0xd800 && partial.charCodeAt(3) === 0xd800 &&
          partial.charCodeAt(4) === 0xd800 && detached === ';'
        "#,
    );
}

#[test]
fn typed_array_from_observes_array_like_then_constructor_then_mapping_and_coercion() {
    check(
        r#"
        let log = '';
        function Target(length) {
          log += 'c' + length;
          return new Uint16Array(length + 1);
        }
        const source = {
          get length() { log += 'l'; return 2; },
          get 0() { log += 'a'; return 8; },
          get 1() { log += 'b'; return 9; }
        };
        const result = Uint8Array.from.call(Target, source, function(value, index) {
          log += this.key + index;
          return { valueOf() { log += 'v'; return value + index; } };
        }, {key: 'm'});
        result instanceof Uint16Array && result.length === 3 && result[0] === 8 &&
          result[1] === 10 && result[2] === 0 && log === 'lc2am0vbm1v'
        "#,
    );
}

#[test]
fn typed_array_factories_validate_before_mapping_and_ignore_species() {
    check(
        r#"
        class Result extends BigInt64Array {
          static get [Symbol.species]() { throw 'species must not run'; }
        }
        const result = Result.of(7n, 8n);
        let log = '';
        function Short(length) { log += 'c'; return new Uint8Array(length - 1); }
        function* items() { log += 'a'; yield 1; log += 'b'; yield 2; log += 'd'; }
        let rejected = false;
        try { Uint8Array.from.call(Short, items(), () => { log += 'bad'; }); }
        catch (error) { rejected = error instanceof TypeError; }
        result instanceof Result && result[0] === 7n && result[1] === 8n && rejected && log === 'abdc'
        "#,
    );
}

#[test]
fn typed_array_copy_within_shrinks_to_the_live_prefix_and_at_retains_initial_bounds() {
    check(
        r#"
        const buffer = new ArrayBuffer(5, {maxByteLength: 7});
        const view = new Uint8Array(buffer);
        view.set([1, 2, 3, 4, 5]);
        const returned = view.copyWithin(1, {valueOf() { buffer.resize(4); return 0; }}, 5);
        const copied = returned === view && view.join() === '1,1,2,3';
        const pastEnd = view.at({valueOf() { buffer.resize(7); return 5; }});
        copied && pastEnd === undefined && view.at(-0.5) === 1 && view.at(-1) === 0 &&
          view.at({valueOf() { buffer.resize(0); return -1; }}) === undefined
        "#,
    );
}

#[test]
fn typed_array_reverse_respects_the_view_and_preserves_raw_elements() {
    check(
        r#"
        const buffer = new ArrayBuffer(16);
        const data = new DataView(buffer);
        data.setUint32(0, 11, true);
        data.setUint32(4, 0x7fc00020, true);
        data.setUint32(8, 0x80000000, true);
        data.setUint32(12, 12, true);
        const floats = new Float32Array(buffer, 4, 2);
        floats.reverse() === floats && Object.is(floats.at(0), -0) &&
          data.getUint32(0, true) === 11 && data.getUint32(8, true) === 0x7fc00020 &&
          data.getUint32(12, true) === 12
        "#,
    );
}

#[test]
fn typed_array_map_resolves_species_first_and_visits_missing_elements_after_shrink() {
    check(
        r#"
        const base = new Uint8Array(new ArrayBuffer(3, {maxByteLength: 5}));
        base.set([4, 5, 6]);
        let log = '';
        base.constructor = {get [Symbol.species]() {
          log += 's';
          return function(length) { log += 'c' + length; return new Float32Array(length); };
        }};
        const mapped = base.map(function(value, index, view) {
          log += this.tag + index;
          if (index === 0) view.buffer.resize(1);
          return value === undefined ? 8 : value + 1;
        }, {tag: 'm'});
        mapped instanceof Float32Array && mapped.join() === '5,8,8' && log === 'sc3m0m1m2'
        "#,
    );
}

#[test]
fn typed_array_filter_captures_values_before_species_and_reducers_preserve_argument_presence() {
    check(
        r#"
        const base = new Uint8Array([4, 5, 6]);
        let log = '';
        base.constructor = {get [Symbol.species]() {
          log += 's';
          return function(length) { log += length; return new Uint16Array(length); };
        }};
        const result = base.filter((value, index) => {
          if (index === 0) base[0] = 99;
          log += index;
          return index !== 1;
        });
        const last = result.findLastIndex((value, index) => { log += 'f' + index; return value === 6; });
        const folded = result.reduceRight((a, b, i) => a === undefined ? b + i : a + b + i, undefined);
        let empty = false;
        try { new Uint8Array().reduce((a, b) => a + b); }
        catch (error) { empty = error instanceof TypeError; }
        result instanceof Uint16Array && result.join() === '4,6' && last === 1 &&
          folded === 11 && log === '012s2f1' && empty
        "#,
    );
}

#[test]
fn typed_sort_is_numeric_and_stable_for_signed_zero_and_nan_payloads() {
    check(
        r#"
        const data = new DataView(new ArrayBuffer(24));
        const source = new Float32Array(data.buffer);
        source.set([10, 2, 0, -0, NaN, NaN]);
        data.setUint32(16, 0xffc00010, true);
        data.setUint32(20, 0x7fc00020, true);
        source.sort() === source && Object.is(source[0], -0) && Object.is(source[1], 0) &&
          source[2] === 2 && source[3] === 10 && Number.isNaN(source[4]) && Number.isNaN(source[5]) &&
          data.getUint32(16, true) === 0xffc00010 && data.getUint32(20, true) === 0x7fc00020 &&
          new BigInt64Array([10n, -1n, 2n]).sort().join() === '-1,2,10'
        "#,
    );
}

#[test]
fn typed_to_sorted_ignores_species_and_sort_reads_elements_before_comparator_runs() {
    check(
        r#"
        class Custom extends Int16Array { static get [Symbol.species]() { throw 'unexpected species'; } }
        const source = new Custom([3, 2, 1]);
        const sorted = source.toSorted((a, b) => { source[0] = 9; return a - b; });
        const snapshot = sorted instanceof Int16Array && !(sorted instanceof Custom) &&
          sorted.join() === '1,2,3' && source.join() === '9,2,1';
        let threw = false;
        try { source.sort(() => { throw 'stop'; }); } catch (error) { threw = error === 'stop'; }
        const noWrites = source.join() === '9,2,1';
        const detached = source.sort((a, b) => {
          if (!source.buffer.detached) source.buffer.transfer();
          return a - b;
        });
        snapshot && threw && noWrites && detached === source && source.length === 0
        "#,
    );
}

#[test]
fn typed_array_callbacks_accept_callable_proxies() {
    check(
        r#"
        const double = new Proxy(x => x * 2, {});
        const ascending = new Proxy((x, y) => x - y, {});
        const values = Uint8Array.from([4, 1, 2], double);
        values.map(double).join() === '16,4,8' &&
          values.toSorted(ascending).join() === '2,4,8' &&
          values.sort(ascending).join() === '2,4,8'
        "#,
    );
}

#[test]
fn typed_with_rechecks_current_index_but_copies_the_original_length() {
    check(
        r#"
        const buffer = new ArrayBuffer(12, {maxByteLength: 20});
        const view = new Float32Array(buffer);
        view.set([1, 2, 3]);
        const shrunk = view.with(0, {valueOf() { buffer.resize(8); return 9; }});
        const grew = view.with({valueOf() { buffer.resize(16); return 3; }}, 7);
        let invalid = 0;
        try { view.with(9, {valueOf() { invalid = 1; return 6; }}); }
        catch (error) { if (error instanceof RangeError) invalid++; }
        shrunk.length === 3 && shrunk[0] === 9 && shrunk[1] === 2 && Number.isNaN(shrunk[2]) &&
          grew.length === 2 && grew[0] === 1 && grew[1] === 2 && invalid === 2
        "#,
    );
}

#[test]
fn typed_copy_by_change_uses_the_intrinsic_type_and_keeps_bigint_coercion() {
    check(
        r#"
        class Custom extends BigInt64Array { static get [Symbol.species]() { throw 'unexpected species'; } }
        const buffer = new ArrayBuffer(16, {maxByteLength: 24});
        const sample = new Custom(buffer);
        sample.set([1n, 2n]);
        const reversed = sample.toReversed();
        const replaced = sample.with(-1, 7n);
        let missing = false;
        try { sample.with(0, {valueOf() { buffer.resize(8); return 8n; }}); }
        catch (error) { missing = error instanceof TypeError; }
        reversed instanceof BigInt64Array && !(reversed instanceof Custom) && reversed.join() === '2,1' &&
          replaced instanceof BigInt64Array && !(replaced instanceof Custom) && replaced.join() === '1,7' &&
          sample[0] === 1n && missing
        "#,
    );
}
