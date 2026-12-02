use baby_js::{Context, Value};

#[test]
fn object_initializer_names_follow_public_keys_and_definition_forms() {
    let result = Context::new().eval_ecmascript(
        r#"
        const named = Symbol('test');
        const anonymous = Symbol();
        const exact = '\ud800';
        const obj = {
            literal: function() {},
            [named]: function* () {},
            [anonymous]: async function() {},
            [exact]: () => 0,
            assignedClass: class { static before = this.name; },
            customName: class { static name = 42; },
            specified: function specifiedFunction() {},
            sequence: (0, function() {}),
            __proto__: function() {},
        };
        const desc = Object.getOwnPropertyDescriptor(obj.literal, 'name');
        desc.value === 'literal' && !desc.enumerable && !desc.writable && desc.configurable &&
            obj[named].name === '[test]' && obj[anonymous].name === '' &&
            obj[exact].name.charCodeAt(0) === 0xd800 &&
            obj.assignedClass.name === 'assignedClass' &&
            obj.assignedClass.before === 'assignedClass' && obj.customName.name === 42 &&
            obj.specified.name === 'specifiedFunction' && obj.sequence.name === '' &&
            Object.getPrototypeOf(obj).name === '';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn named_initializer_runs_before_a_suspended_object_is_completed() {
    let mut context = Context::new();
    let result = context
        .eval_ecmascript(
            r#"
            async function run() {
                const key = Symbol('class');
                const object = {
                    namedFunction: () => 0,
                    [await Promise.resolve(key)]: class extends (await Promise.resolve(class {})) {
                        static savedName = this.name;
                    },
                    namedClass: class { static savedName = this.name; },
                };
                return object.namedFunction.name === 'namedFunction' &&
                    object[key].name === '[class]' && object[key].savedName === '[class]' &&
                    object.namedClass.savedName === 'namedClass';
            }
            run();
            "#,
        )
        .unwrap();
    let Value::Promise(promise) = result else {
        panic!("expected a promise");
    };
    context.run_jobs(20).unwrap();
    let result = promise.result();
    assert!(matches!(result, Some(Ok(Value::Bool(true)))), "{result:?}");
}
