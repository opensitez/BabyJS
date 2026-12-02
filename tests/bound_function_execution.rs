use baby_js::{Context, EvalError, Value};

fn check(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn bind_fixes_receiver_and_prepends_arguments_through_rebinding() {
    check(
        r#"
      function add(a, b, c) { return this.offset + a + b + c; }
      const first = add.bind({offset: 10}, 1);
      const second = first.bind({offset: 20}, 2);
      const metadata = Object.getOwnPropertyDescriptor(first, 'name');
      first.call({offset: 100}, 2, 3) === 16 && second(3) === 16 &&
        first.length === 2 && second.length === 1 &&
        first.name === 'bound add' && second.name === 'bound bound add' &&
        !metadata.writable && !metadata.enumerable && metadata.configurable &&
        !Object.hasOwn(first, 'prototype')
    "#,
    );
}

#[test]
fn bind_observes_own_length_and_name_with_the_target_as_receiver() {
    check(
        r#"
      let order = '';
      function f() {}
      Object.defineProperty(f, 'length', {
        get() { if (this === f) order += 'l'; return Infinity; }
      });
      Object.defineProperty(f, 'name', {
        get() { if (this === f) order += 'n'; return 'label'; }
      });
      const result = f.bind(null, 1, 2);
      const parent = {length: 80};
      function noLength() {}
      delete noLength.length;
      Object.setPrototypeOf(noLength, parent);
      const wrapped = Function.prototype.bind.call(noLength, null);
      order === 'ln' && result.length === Infinity &&
        result.name === 'bound label' && wrapped.length === 0 &&
        Object.getPrototypeOf(wrapped) === parent
    "#,
    );
}

#[test]
fn bound_construction_and_instanceof_delegate_to_the_target() {
    check(
        r#"
      function Record(a, b) {
        this.sum = a + b;
        this.target = new.target;
      }
      const Bound = Record.bind({sum: -1}, 40);
      const record = new Bound(2);
      Bound.prototype = Record.prototype;
      class Derived extends Bound {}
      const derived = new Derived(2);
      const List = Array.bind(null, 20);
      const list = new List(22);
      record.sum === 42 && record.target === Record &&
        record instanceof Record && record instanceof Bound &&
        derived.target === Derived && derived.sum === 42 &&
        derived instanceof Derived && derived instanceof Bound &&
        list instanceof List && Array.isArray(list) && list[0] + list[1] === 42
    "#,
    );

    assert!(matches!(
        Context::new().eval("new ((() => 0).bind(null))()"),
        Err(EvalError::Exception(Value::Object(ref message))) if matches!(message.get("name"), Some(Value::String(name)) if &*name == "TypeError")
    ));
}

#[test]
fn bound_intrinsics_support_the_upstream_property_harness() {
    check(
        r#"
      const join = Function.prototype.call.bind(Array.prototype.join);
      const push = Function.prototype.call.bind(Array.prototype.push);
      const hasOwn = Function.prototype.call.bind(Object.prototype.hasOwnProperty);
      const values = [40];
      push(values, 2) === 2 && join(values, '+') === '40+2' &&
        hasOwn(values, 'length') && Math.pow(2, 32) === 4294967296 &&
        Math.pow({valueOf() {return 2}}, 3) === 8 && Object.is(Math.pow(-0, 3), -0)
    "#,
    );
}
