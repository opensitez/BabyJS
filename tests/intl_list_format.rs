use baby_js::{Context, Value};

#[test]
fn list_format_uses_contextual_separators_and_preserves_string_elements() {
    let result = Context::new().eval_ecmascript(
        r#"
        const spanish = new Intl.ListFormat("es-ES-u-nu-arab");
        const english = new Intl.ListFormat("en-US", {type: "disjunction", style: "short"});
        const item = "\uD800";
        const parts = english.formatToParts([item, "cat"]);
        const resolved = spanish.resolvedOptions();
        spanish.format(["flores", "iglesias"]) === "flores e iglesias"
            && resolved.locale === "es-ES" && resolved.type === "conjunction"
            && resolved.style === "long"
            && parts[0].type === "element" && parts[0].value === item
            && parts[1].type === "literal" && parts[1].value === " or "
            && parts[2].type === "element" && parts[2].value === "cat"
            && english.format([item, "cat"]) === item + " or cat"
            && english.formatToParts().length === 0
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn list_format_closes_on_non_string_values_and_keeps_the_original_error() {
    let result = Context::new().eval_ecmascript(
        r#"
        const formatter = new Intl.ListFormat();
        let closed = false;
        let typeError = false;
        const iterable = {
            [Symbol.iterator]() { return this; },
            next() { return {value: new String("a"), done: false}; },
            return() { closed = true; throw new RangeError("closing"); }
        };
        try { formatter.formatToParts(iterable); }
        catch (error) { typeError = error instanceof TypeError; }
        closed && typeError && formatter.format(new Set(["a", "b"])) === "a and b"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
