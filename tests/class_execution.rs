use baby_js::{Context, EvalError, Value};

fn check(source: &str) {
    let result = Context::new().eval(source);
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn primitive_constructor_heritage_and_invalid_foreign_constructor_realms() {
    let mut context = Context::new();
    let realm = context
        .create_host_realm()
        .unwrap_or_else(|_| panic!("host realm"));
    context.set_global("realm", realm);
    let result = context.eval_ecmascript(
        r#"
        class SymbolSubclass extends Symbol {}
        class BigIntSubclass extends BigInt {}
        class ForeignSymbolSubclass extends realm.global.Symbol {}
        function throws(construct, expected) {
            try { construct(); }
            catch (error) { return error.constructor === expected; }
            return false;
        }
        Object.getPrototypeOf(SymbolSubclass.prototype) === Symbol.prototype &&
            Object.getPrototypeOf(BigIntSubclass.prototype) === BigInt.prototype &&
            throws(() => new SymbolSubclass(), TypeError) &&
            throws(() => new BigIntSubclass(), TypeError) &&
            throws(() => new ForeignSymbolSubclass(), realm.global.TypeError) &&
            throws(() => new realm.global.parseInt(), TypeError);
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn class_instances_use_prototype_methods_and_accessors() {
    check(
        r#"
        class Counter {
            value = 1;
            constructor(start) { this.value += start; }
            get total() { return this.value * 2; }
            set total(value) { this.value = value / 2; }
            add(amount) { this.value += amount; return this.total; }
            static get count() { return this.saved; }
            static set count(value) { this.saved = value; }
        }
        const small = new Counter(4);
        const big = new Counter(8);
        small.total = 12;
        Counter.count = 3;
        small.add(1) === 14 && big.total === 18 && Counter.count === 3 &&
        small instanceof Counter && small.constructor === Counter &&
        'total' in small && typeof small.add.prototype === 'undefined' &&
        Counter.name === 'Counter' && Counter.length === 1;
    "#,
    );
}

#[test]
fn anonymous_promise_subclass_keeps_its_constructor_through_collection() {
    let mut context = Context::new();
    context
        .eval("const p = new (class extends Promise {})(resolve => resolve(42));")
        .unwrap();
    context.collect_cycles();
    let result = context.eval(
        "const C = p.constructor; typeof C === 'function' && C !== Promise && p.then() instanceof C",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn computed_names_precede_static_and_instance_initialization() {
    check(
        r#"
        let log = '';
        function mark(letter, value) { log += letter; return value; }
        const C = class Model {
            [mark('a', 'field')] = mark('i', 40);
            method() { return 1; }
            [mark('b', 'method')]() { return 7; }
            static [mark('c', '')] = mark('s', Model === this ? 2 : 0);
            static { mark('t'); }
            [mark('d', 'second')] = mark('j', this.field + 1);
        };
        const initial = log === 'abcdst' && C[''] === 2;
        const first = new C();
        const second = new C();
        initial && log === 'abcdstijij' && first.method() === 7 &&
        first.second === 41 && second.second === 41 && typeof Model === 'undefined';
    "#,
    );
}

#[test]
fn inheritance_forwards_arguments_and_initializes_fields_after_super() {
    check(
        r#"
        let log = '';
        function mark(letter, value) { log += letter; return value; }
        class Base {
            base = mark('a', 2);
            constructor(n) { this.base += mark('b', n); }
            get value() { return this.base + this.child; }
            static read() { return this.seed; }
        }
        class Child extends Base {
            child = mark('c', this.base + 1);
            static seed = 23;
            constructor(n) { mark('x'); super(n); mark('y'); }
        }
        const child = new Child(5);
        class Grandchild extends Child { extra = mark('d', this.value + 1); }
        const grandchild = new Grandchild(11);
        log === 'xabcyxabcyd' && child.value === 15 && grandchild.extra === 28 &&
        child instanceof Child && child instanceof Base && grandchild instanceof Grandchild &&
        grandchild instanceof Base && Grandchild.read() === 23;
    "#,
    );
}

#[test]
fn constructor_replacements_and_class_call_errors_are_observable() {
    check(
        r#"
        function Parent(x) { return { x }; }
        class Child extends Parent { y = this.x + 1; }
        class Empty extends null { constructor() { return { z: 7 }; } }
        class Base { constructor() { return 42; } }
        class MissingSuper extends Base { constructor() { this.x = 1; } }
        class BadReturn extends Base { constructor() { return 1; } }
        let caught = 0;
        try { Child(); } catch (e) { caught++; }
        try { new MissingSuper(); } catch (e) { caught++; }
        try { new BadReturn(); } catch (e) { caught++; }
        const child = new Child(4);
        caught === 3 && child.x === 4 && child.y === 5 && !(child instanceof Child) &&
        new Empty().z === 7 && new Base() instanceof Base;
    "#,
    );
}

#[test]
fn class_name_is_in_tdz_while_computed_keys_are_evaluated() {
    let mut context = Context::new();
    let result = context.eval("const C = class Inner { [Inner]() {} };");
    assert!(
        matches!(result, Err(EvalError::Exception(Value::Object(ref error))) if matches!(error.get("name"), Some(Value::String(name)) if &*name == "ReferenceError"))
    );
}

#[test]
fn fields_define_own_properties_and_a_second_super_does_not_rebind_this() {
    check(
        r#"
        let constructors = 0;
        let setters = 0;
        class Base {
            constructor() { this.id = ++constructors; }
            set value(value) { setters++; }
        }
        class Child extends Base {
            value = this.id;
            constructor() {
                super();
                try { super(); } catch (error) {}
            }
        }
        const child = new Child();
        const base = new Base();
        base.value = 4;
        child.value === 1 && child.id === 1 && constructors === 3 && setters === 1;
    "#,
    );
}

#[test]
fn private_methods_fields_and_accessors_use_lexical_brands() {
    check(
        r#"
        function make() {
            return class {
                #value = this.#initial();
                #initial() { return 7; }
                get #total() { return this.#value; }
                set #total(value) { this.#value = value; }
                '#value' = 100;
                static #id = 3;
                static get id() { return this.#id; }
                static has(value) { return #value in value; }
                update(value) { this.#total = value; return this.#total; }
                read(value) { return value?.#value; }
            };
        }
        const A = make(); const B = make();
        class Child extends A {}
        const a = new A(); const b = new B(); const child = new Child();
        let wrong = 0;
        try { a.read(b); } catch (error) { wrong++; }
        try { Child.id; } catch (error) { wrong++; }
        try { A.has(null); } catch (error) { wrong++; }
        a.read(a) === 7 && wrong === 3 && a.read(null) === undefined && a.update(9) === 9 &&
        A.has(a) && A.has(child) && !A.has(b) && !A.has(A.prototype) &&
        A.id === 3 && a['#value'] === 100 && '#value' in a;
    "#,
    );
}

#[test]
fn private_initialization_observes_method_order_and_duplicate_stamps() {
    check(
        r#"
        const shared = [];
        function getShared() { return shared; }
        class Stamp extends getShared {
            #field = this.#seed();
            #seed() { return 42; }
            static get(value) { return value.#field; }
            static earlier = this.#staticSeed();
            static #staticSeed() { return 3; }
        }
        const first = new Stamp();
        let rejected = false;
        try { new Stamp(); } catch (error) { rejected = true; }
        first === shared && rejected && Stamp.get(shared) === 42 && Stamp.earlier === 3;
    "#,
    );
}

#[test]
fn super_uses_the_home_prototype_and_preserves_the_receiver() {
    check(
        r#"
        class Base {
            get value() { return this.n; }
            set value(value) { this.n = value * 2; }
            method(value) { return this.n + value; }
            static get value() { return this.staticValue; }
        }
        class Child extends Base {
            n = 5;
            field = super.method(2);
            static staticValue = 12;
            static result;
            static { this.result = super.value; }
            method(value) { return 100; }
            read() { return (() => super.value)(); }
            override(value) { super['value'] = value; return super['method'](1); }
        }
        class Grandchild extends Child {}
        const child = new Grandchild();
        child.field === 7 && child.read() === 5 && child.override(7) === 15 &&
        child.n === 14 && child.method(0) === 100 && Child.result === 12;
    "#,
    );
}

#[test]
fn super_proxy_access_preserves_the_receiver_and_descriptor_traps() {
    check(
        r#"
        const key = Symbol("method");
        const calls = [];
        const receiver = new Proxy({ offset: 40 }, {
            set() { throw new Error("super must not call the receiver's set trap"); },
            getOwnPropertyDescriptor(target, name) {
                calls.push(name === key ? "own" : "unexpected key");
                return Reflect.getOwnPropertyDescriptor(target, name);
            },
            defineProperty(target, name, descriptor) {
                calls.push(name === key ? "define" : "unexpected key");
                return Reflect.defineProperty(target, name, descriptor);
            },
        });
        const target = { [key](value) { return this.offset + value; } };
        const base = new Proxy(target, {
            get(target, name, actualReceiver) {
                calls.push(name === key && actualReceiver === receiver ? "get" : "wrong get");
                return Reflect.get(target, name, actualReceiver);
            },
            set(target, name, value, actualReceiver) {
                calls.push(name === key && actualReceiver === receiver ? "set" : "wrong set");
                return Reflect.set(target, name, value, actualReceiver);
            },
        });
        const home = {
            read() { return super[key]?.(2); },
            write(value) { return super[key] = value; },
            strictWrite(value) { "use strict"; return super[key] = value; },
        };
        Object.setPrototypeOf(home, base);
        const read = home.read.call(receiver);
        const write = home.write.call(receiver, 7);
        Object.setPrototypeOf(home, new Proxy(target, { set() { return false; } }));
        const ignored = home.write.call(receiver, 8);
        let rejected = false;
        try { home.strictWrite.call(receiver, 9); }
        catch (error) { rejected = error instanceof TypeError; }
        read === 42 && write === 7 && ignored === 8 && rejected &&
            receiver[key] === 7 && typeof target[key] === "function" &&
            calls.join(",") === "get,set,own,define";
        "#,
    );
}

#[test]
fn super_writes_use_the_base_descriptor_and_rhs_order() {
    check(
        r#"
        let log = '';
        class Base { sample() {} }
        class Child extends Base {
            set sample(value) { log += 'wrong'; }
            constructor() {
                try { super[(log += 'key', 'sample')]; } catch (error) { log += 'tdz'; }
                super();
                try { super.sample = (log += 'rhs', 1); } catch (error) { log += 'blocked'; }
            }
        }
        const child = new Child();
        log === 'tdzrhs' && child.sample === 1;
    "#,
    );
}

#[test]
fn constructors_keep_new_target_and_super_in_captured_environments() {
    let mut context = Context::new();
    context
        .eval(
            r#"
        let resume;
        class Base {
            field = new.target;
            constructor() { this.target = new.target; }
            static target = new.target;
        }
        class Child extends Base {
            arrowTarget = () => new.target;
            constructor() { resume = () => super(); return {}; }
        }
        class Grandchild extends Child {}
        const initial = new Grandchild();
        function localTarget() { return new.target; }
    "#,
        )
        .unwrap();
    let result = context.eval(
        r#"
        const instance = resume();
        instance instanceof Grandchild && instance.target === Grandchild &&
        instance.field === undefined && instance.arrowTarget() === undefined &&
        Base.target === undefined && localTarget() === undefined &&
        new localTarget() === localTarget && initial.target === undefined;
    "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    assert!(matches!(
        context.eval("new.target"),
        Err(EvalError::Syntax(_))
    ));
}

#[test]
fn computed_super_references_preserve_the_receiver_across_suspension() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        let coercions = 0;
        class Parent {
            get value() { return -1; }
            call(arg) { return this.base + arg; }
            set result(value) { this.assigned = value; }
        }
        class Child extends Parent {
            base = 20;
            *run() {
                const value = super[yield 'get'];
                const called = super[yield 'call']?.(2);
                super[yield 'set'] = yield 'rhs';
                let rejected = false;
                try { delete super[yield 'delete']; }
                catch (error) { rejected = error instanceof ReferenceError; }
                return rejected && value + called === 42 && this.assigned === 7;
            }
            async later() {
                return super[await Promise.resolve('call')](22);
            }
        }
        const other = Object.create(Parent.prototype, {
            value: { get() { return this.base; } }
        });
        const child = new Child();
        const iterator = child.run();
        const first = iterator.next();
        Object.setPrototypeOf(Child.prototype, other);
        const second = iterator.next('value');
        const third = iterator.next('call');
        const fourth = iterator.next({ toString() { coercions++; return 'result'; } });
        const beforeWrite = coercions;
        const fifth = iterator.next(7);
        const last = iterator.next('value');
        var asyncPassed = false;
        child.later().then(value => { asyncPassed = value === 42; });
        first.value === 'get' && second.value === 'call' && third.value === 'set' &&
            fourth.value === 'rhs' && fifth.value === 'delete' && last.value === true &&
            last.done && beforeWrite === 0 && coercions === 1;
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.get_global("asyncPassed"),
        Some(Value::Bool(true))
    ));
}

#[test]
fn lexical_super_call_preserves_its_constructor_and_new_target_across_await() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        const calls = [];
        let resolveArgument;
        const argument = new Promise(resolve => { resolveArgument = resolve; });
        class Parent {
            constructor(first, second) {
                calls.push('parent');
                this.sum = first + second;
                this.target = new.target;
            }
        }
        class Replacement {
            constructor() { calls.push('replacement'); }
        }
        class Child extends Parent {
            initialized = (calls.push('field'), this.sum + 1);
            constructor() {
                return (async () => super((calls.push('argument'), await argument), ...await [2]))();
            }
        }
        class Grandchild extends Child {}
        const result = new Grandchild();
        Object.setPrototypeOf(Child, Replacement);
        resolveArgument(40);

        var passed = false;
        result.then(instance => {
            passed = instance instanceof Grandchild && instance.target === Grandchild &&
                instance.sum === 42 && instance.initialized === 43 && calls.join(',') === 'argument,parent,field';
        });
        calls.join(',') === 'argument';
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    context.run_jobs(30).unwrap();
    assert!(matches!(
        context.get_global("passed"),
        Some(Value::Bool(true))
    ));
}

#[test]
fn lexical_super_selects_the_parent_before_argument_evaluation() {
    check(
        r#"
        class Parent { constructor(value) { this.value = value; } }
        class Replacement { constructor() { this.value = -1; } }
        class Child extends Parent {
            constructor() {
                super((Object.setPrototypeOf(Child, Replacement), 42));
            }
        }
        let argumentRan = false;
        class Invalid extends Parent {
            constructor() { super((argumentRan = true, 42)); }
        }
        Object.setPrototypeOf(Invalid, null);
        let rejected = false;
        try { new Invalid(); } catch (error) { rejected = error instanceof TypeError; }
        new Child().value === 42 && argumentRan && rejected;
        "#,
    );
}
