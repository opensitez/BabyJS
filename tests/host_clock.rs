use baby_js::{Context, Value};

fn random(context: &mut Context) -> f64 {
    match context.eval_ecmascript("Math.random()").unwrap() {
        Value::Number(value) => value,
        value => panic!("expected a number, got {value:?}"),
    }
}

#[test]
fn browser_hosts_can_repeat_random_sequences() {
    let mut first = Context::new();
    let mut second = Context::new();
    first.set_math_random_seed(0x5eed_0f_7e57);
    second.set_math_random_seed(0x5eed_0f_7e57);
    let initial = random(&mut first);
    assert_eq!(initial, random(&mut second));
    assert_eq!(random(&mut first), random(&mut second));
    first.set_math_random_seed(0x5eed_0f_7e57);
    assert_eq!(initial, random(&mut first));
}

#[test]
fn date_reads_the_current_host_clock_each_time() {
    let mut context = Context::new();
    context.set_wall_time_millis(Some(-2_000));
    let result = context
        .eval_ecmascript(
            "Date.now() === -2000 && new Date().getTime() === -2000 && Date() === new Date().toString()",
        )
        .unwrap();
    assert!(matches!(result, Value::Bool(true)));
    context.set_wall_time_millis(Some(12));
    assert!(matches!(
        context.eval_ecmascript("Date.now()").unwrap(),
        Value::Number(12.0)
    ));
}

#[test]
fn temporal_now_shares_the_host_clock_and_projects_into_the_requested_zone() {
    let mut context = Context::new();
    context.set_wall_time_millis(Some(-2_000));
    let source = r#"
        const now = Temporal.Now;
        now.timeZoneId() === "UTC" &&
            now.instant().epochNanoseconds === BigInt(Date.now()) * 1_000_000n &&
            now.plainDateTimeISO().toString() === "1969-12-31T23:59:58" &&
            now.zonedDateTimeISO("Asia/Kathmandu").offset === "+05:30" &&
            now.plainDateISO("+01:00").toString() === "1970-01-01" &&
            now.plainTimeISO("+01:00").toString() === "00:59:58"
    "#;
    assert!(matches!(
        context.eval_ecmascript(source),
        Ok(Value::Bool(true))
    ));
    context.set_wall_time_millis(Some(12));
    assert!(matches!(
        context.eval_ecmascript("Temporal.Now.instant().epochNanoseconds === 12_000_000n"),
        Ok(Value::Bool(true))
    ));
    context.set_wall_time_millis(Some(i64::MAX));
    assert!(matches!(
        context.eval_ecmascript(
            "Temporal.Now.instant().epochNanoseconds === 8_640_000_000_000_000_000_000n"
        ),
        Ok(Value::Bool(true))
    ));
}
