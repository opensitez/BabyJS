use baby_js::{Context, Value};

fn check(source: &str) {
    let value = Context::new().eval(source).unwrap();
    assert!(matches!(value, Value::Bool(true)), "{value:?}");
}

#[test]
fn reflection_and_legacy_accessors_change_prototypes_and_reject_cycles() {
    check(
        r#"
        const base = { get value() { return this.local + 1; } };
        const receiver = { local: 41 };
        Object.setPrototypeOf(receiver, base) === receiver &&
          Reflect.getPrototypeOf(receiver) === base &&
          receiver.__proto__ === base && receiver.value === 42 &&
          !Reflect.setPrototypeOf(base, receiver) &&
          !Reflect.setPrototypeOf(Object.prototype, {}) &&
          Reflect.setPrototypeOf(Object.prototype, null) &&
          (() => {
              receiver.__proto__ = 3;
              if (receiver.__proto__ !== base) return false;
              receiver.__proto__ = null;
              return Object.getPrototypeOf(receiver) === null &&
                  receiver.__proto__ === undefined && receiver.value === undefined;
          })()
        "#,
    );
}

#[test]
fn literal_prototype_setters_preserve_order_and_computed_own_keys() {
    check(
        r#"
        let order = "";
        const parent = { get inherited() { return this.local + 1; } };
        const object = {
            ['__proto__']: "own",
            ...{ local: (order += "a", 41) },
            __proto__: (order += "b", parent),
            get derived() { return super.inherited; },
            method() { return super.inherited; },
        };
        const method = object.method;
        const next = { get inherited() { return this.local + 2; } };
        const before = object.derived === 42 && method.call(object) === 42;
        Object.setPrototypeOf(object, next);
        before && order === "ab" && object.derived === 43 && method.call(object) === 43 &&
          method.name === "method" && !Object.hasOwn(method, "prototype") &&
          Object.hasOwn(object, "__proto__") && object.__proto__ === "own" &&
          Object.getPrototypeOf({ __proto__: 1 }) === Object.prototype &&
          Object.getPrototypeOf({ __proto__: null }) === null
        "#,
    );
}

#[test]
fn function_and_class_inheritance_uses_the_current_links() {
    check(
        r#"
        class First { constructor() { this.n = 41; } static x() { return 1; } }
        class Second { constructor() { this.n = 42; } static x() { return 2; } }
        class Derived extends First {
            constructor() { super(); }
            static x() { return super.x(); }
            read() { return super.n; }
        }
        function regular(a) { return this.n + a; }
        const initial = Object.getPrototypeOf(Derived) === First &&
          Object.getPrototypeOf(First) === Function.prototype &&
          Object.getPrototypeOf(regular) === Function.prototype &&
          Object.getPrototypeOf(Function.prototype) === Object.prototype &&
          Function.prototype.constructor === Function &&
          Object.getPrototypeOf(Object) === Function.prototype &&
          typeof Function.prototype === "function" &&
          Function.prototype() === undefined &&
          regular.apply({ n: 40 }, { 0: 2, length: 1 }) === 42;
        Object.setPrototypeOf(Derived, Second);
        Object.setPrototypeOf(Derived.prototype, { n: 17 });
        const instance = new Derived();
        initial && instance.n === 42 && instance.read() === 17 && Derived.x() === 2 &&
          instance instanceof Derived && instance instanceof Object &&
          regular instanceof Function && Object.create(regular).__proto__ === regular
        "#,
    );
}

#[test]
fn array_prototypes_supply_methods_and_indexed_accessors() {
    check(
        r#"
        const array = [, 2];
        const proto = { get 0() { return this[1] + 40; }, set 0(value) { this.result = value; } };
        const before = Array.isArray(Array.prototype) &&
          Object.getPrototypeOf(array) === Array.prototype &&
          Object.getPrototypeOf(Array.prototype) === Object.prototype &&
          Object.getPrototypeOf(Array(1)) === Array.prototype &&
          Object.getPrototypeOf((function (...args) { return args; })()) === Array.prototype &&
          Object.getPrototypeOf(Object.keys({})) === Array.prototype &&
          Object.hasOwn(Array.prototype, "join") && !Object.hasOwn(array, "join") &&
          array instanceof Array && array instanceof Object;
        Object.setPrototypeOf(array, proto);
        array[0] = 7;
        const inherited = array[0] === 42 && array["0"] === 42 && (0 in array) &&
          array.result === 7 && !Object.hasOwn(array, "0");
        const linked = { __proto__: array };
        before && inherited && linked[1] === 2 &&
          Object.getPrototypeOf(linked) === array &&
          !Reflect.setPrototypeOf(proto, linked) && !(array instanceof Array)
        "#,
    );
}

#[test]
fn primitives_and_wrappers_use_their_real_realm_prototypes() {
    check(
        r#"
        const value = new Number(42);
        const text = Object("ab");
        const flag = new Boolean(1);
        Number.prototype.answer = function() { return this.valueOf(); };
        Object.getPrototypeOf(42) === Number.prototype &&
          Object.getPrototypeOf("ab") === String.prototype &&
          Object.getPrototypeOf(true) === Boolean.prototype &&
          Object.getPrototypeOf(Boolean.prototype) === Object.prototype &&
          value instanceof Number && value.answer() === 42 && (42).answer() === 42 &&
          text instanceof String && text.valueOf() === "ab" &&
          text.length === 2 && text[1] === "b" &&
          !Object.getOwnPropertyDescriptor(text, "1").writable &&
          flag instanceof Boolean && flag.valueOf() && Boolean.prototype.valueOf() === false &&
          Object.prototype.toString.call(value) === "[object Number]" &&
          Object.setPrototypeOf(42, null) === 42
        "#,
    );
}

#[test]
fn object_create_descriptors_are_defined_without_inherited_setters() {
    check(
        r#"
        const proto = { set own(value) { throw "must not run"; } };
        const object = Object.create(proto, { own: { value: 42 }, get extra() {
            return { get() { return this.own + 1; }, enumerable: true };
        } });
        Object.getPrototypeOf(object) === proto &&
          object.own === 42 && object.extra === 43 &&
          Object.keys(object).join(",") === "extra" &&
          !Object.getOwnPropertyDescriptor(object, "own").configurable
        "#,
    );
}

#[test]
fn inherited_array_entries_are_visible_to_iteration_and_destructuring() {
    check(
        r#"
        const proto = { get 0() { return this[1] + 40; }, inherited: true };
        Object.setPrototypeOf(proto, Array.prototype);
        const items = [, 2];
        Object.setPrototypeOf(items, proto);
        const [first] = items;
        const copied = [...items];
        let seen = "";
        for (const key in items) seen += key + ",";
        let sum = 0;
        for (const value of items) sum += value;
        first === 42 && copied[0] === 42 && sum === 44 && seen === "1,0,inherited,"
        "#,
    );
}

#[test]
fn non_extensible_objects_only_allow_the_existing_prototype() {
    check(
        r#"
        const parent = { set write(v) { sideEffect = v; } };
        const child = Object.create(parent, {own: {value: 1, writable: true}});
        let sideEffect = 0;
        const stopped = Object.preventExtensions(child) === child;
        child.write = 42;
        child.own = 2;
        child.extra = 1;
        let failed = false;
        try { Object.setPrototypeOf(child, null); } catch (e) { failed = true; }
        stopped && failed && sideEffect === 42 && child.own === 2 &&
          !Object.hasOwn(child, "extra") && !Reflect.isExtensible(child) &&
          Reflect.setPrototypeOf(child, parent) && !Reflect.setPrototypeOf(child, {}) &&
          Object.getPrototypeOf(child) === parent
        "#,
    );
}

#[test]
fn non_extensible_arrays_keep_their_prototype_and_existing_slots() {
    check(
        r#"
        const array = [1];
        const stopped = Reflect.preventExtensions(array);
        array[0] = 42;
        array[1] = 1;
        array.extra = 1;
        let pushFailed = false;
        try { array.push(2); } catch (e) { pushFailed = true; }
        array.length = 3;
        stopped && pushFailed && !Object.isExtensible(array) &&
          Reflect.setPrototypeOf(array, Array.prototype) &&
          !Reflect.setPrototypeOf(array, null) && array.length === 3 &&
          array[0] === 42 && !(1 in array) && !Object.hasOwn(array, "extra")
        "#,
    );
}

#[test]
fn classes_extend_native_objects_arrays_and_primitive_wrappers() {
    check(
        r#"
        class Record extends Object { field = 42; }
        class List extends Array {
            sum() { return this[0] + this[1]; }
        }
        class Score extends Number { read() { return super.valueOf(); } }
        const record = new Record({});
        const list = new List(40, 2);
        const score = new Score(42);
        Object.getPrototypeOf(Record) === Object &&
          Object.getPrototypeOf(List) === Array &&
          Object.getPrototypeOf(Score) === Number &&
          Object.getPrototypeOf(List.prototype) === Array.prototype &&
          record instanceof Record && record instanceof Object && record.field === 42 &&
          List.isArray(list) && list instanceof List && list instanceof Array && list.sum() === 42 &&
          score instanceof Score && score instanceof Number && score.read() === 42
        "#,
    );
}

#[test]
fn async_and_generator_functions_have_distinct_prototype_families() {
    check(
        r#"
        const asyncFn = async () => {};
        const generator = function*() {};
        const asyncGenerator = async function*() {};
        const asyncMethod = ({ async method() {} }).method;
        const generatorMethod = ({ *method() {} }).method;
        const a = Object.getPrototypeOf(asyncFn);
        const g = Object.getPrototypeOf(generator);
        const ag = Object.getPrototypeOf(asyncGenerator);
        a !== g && g !== ag && a !== ag &&
          Object.getPrototypeOf(a) === Function.prototype &&
          Object.getPrototypeOf(g) === Function.prototype &&
          Object.getPrototypeOf(ag) === Function.prototype &&
          asyncFn.constructor.name === "AsyncFunction" &&
          generator.constructor.name === "GeneratorFunction" &&
          asyncGenerator.constructor.name === "AsyncGeneratorFunction" &&
          asyncFn.constructor.prototype === a &&
          Object.getPrototypeOf(generator.constructor) === Function &&
          Object.getPrototypeOf(asyncMethod) === a &&
          Object.getPrototypeOf(generatorMethod) === g &&
          Object.getPrototypeOf(generator.prototype) === g.prototype &&
          Object.getPrototypeOf(asyncGenerator.prototype) === ag.prototype &&
          g.prototype.constructor === g && ag.prototype.constructor === ag &&
          !Object.hasOwn(asyncFn, "prototype") && !Object.hasOwn(asyncMethod, "prototype")
        "#,
    );
}

#[test]
fn native_functions_can_be_instance_prototypes() {
    check(
        r#"
        function F() {}
        F.prototype = Array.isArray;
        const object = new F();
        Object.preventExtensions(object);
        Object.getPrototypeOf(object) === Array.isArray &&
          Reflect.setPrototypeOf(object, Array.isArray) && object instanceof F
        "#,
    );
}

#[test]
fn promise_subclasses_keep_their_prototype_and_resolve_on_the_job_queue() {
    let mut context = Context::new();
    let value = context
        .eval(
            r#"
            class Deferred extends Promise {
                offset = 2;
                add(value) { return value + this.offset; }
            }
            const pending = new Deferred(resolve => resolve(40));
            const before = pending instanceof Deferred && pending instanceof Promise &&
                Object.getPrototypeOf(Deferred) === Promise &&
                Object.getPrototypeOf(pending) === Deferred.prototype;
            pending.then(value => before && pending.add(value) === 42)
            "#,
        )
        .unwrap();
    let Value::Promise(result) = value else {
        panic!("expected a Promise");
    };
    context.run_jobs(10).unwrap();
    assert!(matches!(result.result(), Some(Ok(Value::Bool(true)))));
}
