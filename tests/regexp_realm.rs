use baby_js::{Context, Value};

#[test]
fn constructor_and_legacy_accessors_follow_their_own_realm() {
    let mut context = Context::new();
    let realm = context
        .create_host_realm()
        .unwrap_or_else(|_| panic!("host realm"));
    context.set_global("realm", realm);
    let result = context.eval_ecmascript(
        r#"
        const Other = realm.global.RegExp;
        const local = /local/;
        const foreign = new Other('foreign');
        const withRootTarget = Reflect.construct(Other, ['derived'], RegExp);
        const localGetter = Object.getOwnPropertyDescriptor(RegExp, 'input').get;
        const foreignGetter = Object.getOwnPropertyDescriptor(Other, 'input').get;
        const foreignError = realm.global.TypeError;
        function throws(callback, Constructor) {
            try { callback(); } catch (error) { return error instanceof Constructor; }
            return false;
        }
        const constructorIdentity = RegExp(local) === local && Other(foreign) === foreign &&
            RegExp(foreign) !== foreign && Other(local) !== local && new Other(foreign) !== foreign;
        const newTargetIdentity = Object.getPrototypeOf(withRootTarget) === RegExp.prototype &&
            throws(() => Other.prototype.compile.call(withRootTarget), foreignError);
        local.test('local');
        foreign.test('foreign');
        const correct = constructorIdentity && newTargetIdentity && localGetter.call(RegExp) === 'local' &&
            foreignGetter.call(Other) === 'foreign' &&
            throws(() => localGetter.call(Other), TypeError) &&
            throws(() => foreignGetter.call(RegExp), foreignError) &&
            throws(() => RegExp.prototype.compile.call(foreign), TypeError) &&
            throws(() => Other.prototype.compile.call(local), foreignError) &&
            foreign.compile('updated') === foreign && foreign.test('updated') &&
            Other.input === 'updated' && RegExp.input === 'local';
        const override = /overridden/;
        override.exec = Other.prototype.exec;
        correct && override.test('overridden') &&
            Other.input === 'updated' && RegExp.input === 'local';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
