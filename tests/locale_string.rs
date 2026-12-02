use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn collator_applies_locale_tailoring_and_caches_its_bound_compare() {
    check(
        r#"
        const collator = new Intl.Collator(['zz-ZZ', 'de-u-co-phonebk'], {sensitivity: 'base'});
        const compare = collator.compare;
        const descriptor = Object.getOwnPropertyDescriptor(Intl.Collator.prototype, 'compare');
        const numeric = new Intl.Collator(undefined, {numeric: true});
        const search = Intl.Collator.call(collator, 'de', {usage: 'search', sensitivity: 'base'});
        const locales = Intl.Collator.supportedLocalesOf(['EN-us', 'en-US', 'zz-ZZ']);
        compare === collator.compare && compare !== numeric.compare &&
          search !== collator && search.compare('ä', 'ae') === 0 &&
          compare.length === 2 && compare.name === '' && descriptor.get.name === 'get compare' &&
          compare('ä', 'ae') === 0 && new Intl.Collator('sv').compare('ä', 'z') > 0 &&
          numeric.compare('item2', 'item10') < 0 &&
          collator.resolvedOptions().locale === 'de-u-co-phonebk' &&
          locales.join(',') === 'en-US'
        "#,
    );
}

#[test]
fn foreign_collator_prototype_and_methods_use_the_foreign_realm() {
    let mut context = Context::new();
    let Ok(host) = context.create_host_realm() else {
        panic!("failed to create a realm for the Collator test");
    };
    context.define_host_global("foreign", host);
    let result = context.eval_ecmascript(
        r#"
        const other = foreign.global;
        const constructor = other.Intl.Collator;
        const collator = new constructor();
        constructor.prototype.constructor === constructor &&
          Object.getPrototypeOf(collator.compare) === other.Function.prototype &&
          Object.getPrototypeOf(collator.resolvedOptions()) === other.Object.prototype &&
          Object.getPrototypeOf(constructor.supportedLocalesOf('en')) === other.Array.prototype
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn locale_compare_reads_arguments_and_options_in_ecmascript_order() {
    check(
        r#"
        const seen = [];
        const receiver = {toString() { seen.push('receiver'); return 'item2'; }};
        const other = {toString() { seen.push('other'); return 'item10'; }};
        const locales = {
          get length() { seen.push('length'); return 1; },
          get 0() { seen.push('locale'); return 'en'; }
        };
        const options = new Proxy({numeric: true}, {
          get(target, name) { seen.push(name); return target[name]; }
        });
        const result = String.prototype.localeCompare.call(receiver, other, locales, options);
        let error;
        try { new Intl.Collator('en', {sensitivity: 'invalid'}); }
        catch (caught) { error = caught; }
        result < 0 && error instanceof RangeError &&
          seen.join(',') === 'receiver,other,length,locale,usage,localeMatcher,collation,numeric,caseFirst,sensitivity,ignorePunctuation'
        "#,
    );
}

#[test]
fn typed_locale_join_uses_live_element_methods_and_initial_length() {
    check(
        r#"
        const buffer = new ArrayBuffer(6, {maxByteLength: 8});
        const view = new Uint16Array(buffer, 0, 3);
        view.set([1, 2, 3]);
        const normal = view.toLocaleString() === '1,2,3' && new BigInt64Array([10n, -2n]).toLocaleString() === '10,-2';
        let log = '';
        Number.prototype.toLocaleString = function() {
          'use strict';
          log += this + ':' + arguments.length;
          buffer.resize(2);
          return {toString() { return 'first'; }};
        };
        const formatted = view.toLocaleString({get bad() { throw 'reserved argument'; }}, 'unused');
        normal && formatted === 'first,,' && log === '1:2'
        "#,
    );
}

#[test]
fn generic_locale_join_calls_to_string_and_keeps_holes_empty() {
    check(
        r#"
        const first = { toString() { return 'object'; } };
        const argument = {get value() { throw 'unused'; }};
        const generic = Array.prototype.toLocaleString.call({0: first, 2: 14, length: 3}, argument);
        const nested = [1, , [2, 3], null].toLocaleString();
        generic === 'object,,14' && nested === '1,,2,3,' &&
          Number.prototype.toLocaleString !== Number.prototype.toString &&
          BigInt.prototype.toLocaleString !== Number.prototype.toLocaleString &&
          Object.prototype.toLocaleString.call({ toString() { return first; } }) === first
        "#,
    );
}

#[test]
fn number_format_preserves_exact_values_and_localizes_parts() {
    check(
        r#"
        const formatter = new Intl.NumberFormat('en-IN', {maximumFractionDigits: 2});
        const format = formatter.format;
        const parts = formatter.formatToParts(-1234567.25);
        const arabic = new Intl.NumberFormat('en', {numberingSystem: 'arab', useGrouping: false});
        const round = new Intl.NumberFormat('en', {
          minimumFractionDigits: 2, maximumFractionDigits: 2,
          roundingIncrement: 5, roundingMode: 'halfEven'
        });
        formatter.format === format && format.name === '' && format.length === 1 &&
          format('9007199254740993.25') === '9,00,71,99,25,47,40,993.25' &&
          format(1234567890123456789012345n) === '12,34,56,78,90,12,34,56,78,90,12,345' &&
          parts.map(p => p.type).join(',') === 'minusSign,integer,group,integer,group,integer,decimal,fraction' &&
          parts.map(p => p.value).join('') === '-12,34,567.25' &&
          arabic.format(123.5) === '١٢٣٫٥' && arabic.resolvedOptions().numberingSystem === 'arab' &&
          round.format('1.225') === '1.20' && round.format('1.275') === '1.30'
        "#,
    );
}
