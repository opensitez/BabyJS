use baby_js::{Context, Value};

#[test]
fn class_field_initializer_names_are_observable_during_class_evaluation() {
    let result = Context::new().eval_ecmascript(
        r#"
        const symbol = Symbol('public');
        const exact = '\ud800';
        class Example {
            static #secret = () => 0;
            static plain = function* () {};
            static [symbol] = class { static observed = this.name; };
            static [exact] = () => 0;
            static forceName = class { static name = 6; };
            read = async function() {};
            ignored = (0, function() {});
            retained = function explicit() {};
            nested = () => () => 0;
            static secret() { return this.#secret; }
        }
        const instance = new Example();
        const desc = Object.getOwnPropertyDescriptor(Example[symbol], 'name');
        desc.value === '[public]' && desc.configurable && !desc.writable && !desc.enumerable &&
            Example.secret().name === '#secret' && Example.plain.name === 'plain' &&
            Example[symbol].observed === '[public]' && Example[exact].name.charCodeAt(0) === 0xd800 &&
            Example.forceName.name === 6 && instance.read.name === 'read' &&
            instance.ignored.name === '' && instance.retained.name === 'explicit' &&
            instance.nested.name === 'nested' && instance.nested().name === '';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
