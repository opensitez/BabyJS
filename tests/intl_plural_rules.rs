use baby_js::{Context, Value};

#[test]
fn plural_rules_round_before_selecting_and_match_locale_ranges() {
    let result = Context::new().eval_ecmascript(
        r#"
        const en = new Intl.PluralRules("en", { maximumFractionDigits: 0 });
        const ordinal = new Intl.PluralRules("en", { type: "ordinal" });
        const ar = new Intl.PluralRules("ar");
        const ru = new Intl.PluralRules("ru");
        const padded = new Intl.PluralRules("en", { minimumFractionDigits: 1 });
        en.select(1.01) === "one" && en.selectRange(1.01, 1.04) === "one" &&
          ordinal.select(22) === "two" && ordinal.select(23) === "few" &&
          ar.selectRange(0, 1) === "zero" && padded.select(1) === "other" &&
          ru.select(100000000000000000001n) === "one" &&
          ru.select("100000000000000000001") === "one"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn plural_rules_compact_and_scientific_notation_preserve_cldr_exponents() {
    let result = Context::new().eval_ecmascript(
        r#"
        const standard = new Intl.PluralRules("fr");
        const compact = new Intl.PluralRules("fr", { notation: "compact", compactDisplay: "long" });
        const scientific = new Intl.PluralRules("fr", { notation: "scientific" });
        const result = compact.resolvedOptions();
        standard.select(1.5e6) === "other" && compact.select(1.5e6) === "many" &&
          standard.select(1e-6) === "one" && scientific.select(1e-6) === "many" &&
          scientific.select(1.5e6) === "many" &&
          result.notation === "compact" && result.compactDisplay === "long" &&
          result.pluralCategories.join(",") === "one,many,other"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
