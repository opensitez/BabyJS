use baby_js::{Context, Value};

fn check(source: &str) {
    let result = Context::new().eval_ecmascript(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn legacy_accessors_use_descriptors_and_follow_proxy_prototypes() {
    check(
        r#"
        const key = Symbol('property');
        const log = [];
        const get = () => 42;
        const set = value => {};
        const proto = {};
        proto.__defineGetter__(key, get);
        const proxy = new Proxy(Object.create(proto), {
            getOwnPropertyDescriptor(target, key) {
                log.push('get');
                return Reflect.getOwnPropertyDescriptor(target, key);
            },
            getPrototypeOf(target) {
                log.push('proto');
                return Reflect.getPrototypeOf(target);
            },
            defineProperty(target, key, descriptor) {
                log.push('define');
                return Reflect.defineProperty(target, key, descriptor);
            },
        });
        const before = proxy.__lookupGetter__(key);
        proxy.__defineSetter__(key, set);
        const shadow = proxy.__lookupGetter__(key);
        const found = proxy.__lookupSetter__(key);
        const desc = Object.getOwnPropertyDescriptor(proxy, key);
        before === get && shadow === undefined && found === set &&
            desc.configurable && desc.enumerable && log.join(',') === 'get,proto,define,get,get,get';
        "#,
    );
}

#[test]
fn legacy_accessors_validate_receiver_and_callable_before_coercing_keys() {
    check(
        r#"
        let keys = 0;
        const key = { toString() { keys++; return 'prop'; } };
        const object = {};
        let errors = 0;
        try { object.__defineGetter__(key, 0); } catch (e) { if (e instanceof TypeError) errors++; }
        try { object.__lookupSetter__.call(null, key); } catch (e) { if (e instanceof TypeError) errors++; }
        Object.defineProperty(String.prototype, '0', { get() {} });
        errors === 2 && keys === 0 &&
            Object.prototype.__lookupGetter__.call('x', '0') === undefined &&
            typeof Object.prototype.__lookupGetter__.call('', '0') === 'function';
        "#,
    );
}
