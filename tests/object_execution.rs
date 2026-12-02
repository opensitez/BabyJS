use baby_js::{Context, Value};

#[test]
fn ordinary_objects_support_computed_keys_and_reference_assignments() {
    let mut context = Context::new();
    let script = r#"
        let keyCalls = 0;
        function key() { keyCalls++; return "value"; }
        const obj = {value: 3, ["flag"]: false};
        obj[key()] += 4;
        obj.flag &&= key();
        obj.missing ??= 9;
        `${obj.value}:${keyCalls}:${obj.flag}:${obj.missing}`
    "#;
    let result = context.eval(script);
    assert!(
        matches!(result, Ok(Value::String(ref value)) if &**value == "7:1:false:9"),
        "{result:?}"
    );
}

#[test]
fn functions_have_properties_and_construct_prototype_linked_objects() {
    let mut context = Context::new();
    let script = r#"
        function Counter(start) { this.count = start; }
        Counter.kind = "counter";
        Counter.prototype.increment = function() { return ++this.count; };
        const single = new Counter(4);
        `${single.increment()}:${single instanceof Counter}:${"increment" in single}:${single.constructor === Counter}:${Counter.kind}`
    "#;
    let result = context.eval(script);
    assert!(
        matches!(result, Ok(Value::String(ref value)) if &**value == "5:true:true:true:counter"),
        "{result:?}"
    );
}

#[test]
fn ordinary_property_iteration_preserves_key_order_and_hides_constructor() {
    let mut context = Context::new();
    let script = r#"
        function Item() { this.z = 1; this[10] = 1; this[2] = 1; }
        Item.prototype.extra = 1;
        const item = new Item();
        let keys = "";
        for (const key in item) { keys += key + " "; }
        keys
    "#;
    let result = context.eval(script);
    assert!(
        matches!(result, Ok(Value::String(ref value)) if &**value == "2 10 z extra "),
        "{result:?}"
    );
}

#[test]
fn own_property_table_growth_preserves_numeric_order_and_inherited_setters() {
    let mut context = Context::new();
    let result = context.eval(
        r#"
        class Base {
            get lock() { return 99; }
            set update(value) { this.seen = value; }
        }
        const v = new Base();
        v.c = 3;
        v[10] = 10;
        v.b = 2;
        v[2] = 2;
        v.a = 1;
        v.c = 8;
        v.update = 41;
        let keys = "";
        for (const key in v) keys += key + ",";
        v.c === 8 && v.seen === 41 && v.lock === 99 && keys === "2,10,c,b,a,seen,";
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn for_in_preserves_index_order_at_each_prototype_and_hides_shadowed_keys() {
    let mut context = Context::new();
    let result = context.eval(
        r#"
        class Base {}
        Base.prototype[7] = true;
        Base.prototype[1] = true;
        Base.prototype.hidden = true;
        Base.prototype.name = "base";
        Base.prototype.base = true;
        class Child extends Base { hidden() {} }
        const object = new Child();
        object["01"] = true;
        object[10] = true;
        object[2] = true;
        object[0] = true;
        object[4294967294] = true;
        object[4294967295] = true;
        object.name = "child";
        let keys = "";
        for (const key in object) keys += key + ",";
        keys === "0,2,10,4294967294,01,4294967295,name,1,7,base,";
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
