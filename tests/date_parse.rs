use baby_js::{Context, Value};

#[test]
fn api_and_database_timestamps_preserve_milliseconds_and_offsets() {
    let result = Context::new().eval_ecmascript(
        r#"
        const epoch = Date.UTC(2025, 8, 16, 12, 30, 45);
        const cases = [
            ["2025-09-16T12:30:45.1Z", 100],
            ["2025-09-16T12:30:45.01Z", 10],
            ["2025-09-16t12:30:45.123456789z", 123],
            ["2025-09-16T18:15:45.000999+05:45", 0],
            ["2025-09-16 12:30:45", 0],
            ["2025-9-16 5:30:45.987654-07", 987],
        ];
        cases.every(([text, ms]) =>
            Date.parse(text) === epoch + ms && new Date(text).getTime() === epoch + ms
        ) &&
        Date.parse("2025-09-16T24:00:00.000000Z") === Date.UTC(2025, 8, 17) &&
        ["2025-09-16T24:00:00.000001Z", "2025-09-16T12:30:45.Z",
         "2025-09-16T12:30:45.123x", "2025-9-16T5:30:45Z",
         "2025-09-16T12:30:45-07", "2025-09-16 25:00"]
            .every(text => Number.isNaN(Date.parse(text)));
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
