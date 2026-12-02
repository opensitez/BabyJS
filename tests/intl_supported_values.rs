use baby_js::{Context, Value};

#[test]
fn supported_values_lists_report_the_available_formatter_data() {
    let result = Context::new().eval_ecmascript(
        r#"
        const supported = Intl.supportedValuesOf;
        const examples = {
          calendar: "hebrew", collation: "phonebk", currency: "JPY",
          numberingSystem: "arab", timeZone: "Etc/GMT+7", unit: "kilometer",
        };
        const lists = Object.entries(examples).every(([key, sample]) => {
          const list = supported(key);
          return Object.getPrototypeOf(list) === Array.prototype
            && list.includes(sample) && list !== supported(key)
            && list.length === new Set(list).size
            && list.every((item, index) => index === 0 || list[index - 1] < item);
        });
        let coerced = 0;
        let rangeError = false;
        let typeError = false;
        try { supported("Calendar"); } catch (error) { rangeError = error instanceof RangeError; }
        try { supported(Symbol("calendar")); } catch (error) { typeError = error instanceof TypeError; }
        const descriptor = Object.getOwnPropertyDescriptor(Intl, "supportedValuesOf");
        const zones = supported("timeZone");
        lists && supported.name === "supportedValuesOf" && supported.length === 1
          && descriptor.writable && descriptor.configurable && !descriptor.enumerable
          && supported({ toString() { coerced++; return "calendar"; } }).includes("gregory")
          && coerced === 1 && rangeError && typeError
          && zones.includes("UTC") && zones.includes("America/Chicago")
          && ["Etc/UTC", "CST6CDT", "EST5EDT", "MST7MDT", "PST8PDT"].every(zone => !zones.includes(zone))
          && !supported("calendar").includes("islamicc")
          && !supported("collation").includes("search")
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
