use std::rc::{Rc, Weak};

use baby_js::{Array, Context, CycleStats, Object, Value};

#[test]
fn private_data_fields_participate_in_cycle_collection() {
    let mut context = Context::new();
    let Value::Object(instance) = context
        .eval("class SelfRef { #self = this; } new SelfRef()")
        .unwrap()
    else {
        panic!("expected class instance");
    };
    let weak = Rc::downgrade(&instance);
    drop(instance);
    assert_eq!(context.collect_cycles().reclaimed, 1);
    assert!(weak.upgrade().is_none());
}

#[test]
fn promoted_private_storage_traces_fields_before_and_after_promotion() {
    let mut context = Context::new();
    let Value::Object(instance) = context
        .eval("class SelfRef { #first = this; #second = 2; #third = this; } new SelfRef()")
        .unwrap()
    else {
        panic!("expected class instance");
    };
    let weak = Rc::downgrade(&instance);
    drop(instance);
    assert_eq!(context.collect_cycles().reclaimed, 1);
    assert!(weak.upgrade().is_none());
}

fn object(context: &Context, name: &str) -> Weak<Object> {
    let Some(Value::Object(object)) = context.get_global(name) else {
        panic!("missing object {name}");
    };
    Rc::downgrade(&object)
}

fn array(context: &Context, name: &str) -> Weak<Array> {
    let Some(Value::Array(array)) = context.get_global(name) else {
        panic!("missing array {name}");
    };
    Rc::downgrade(&array)
}

#[test]
fn live_context_reclaims_unreachable_object_and_sparse_array_cycles() {
    let mut context = Context::new();
    context
        .eval(
            "let head = {};
         let tail = [head];
         head.next = tail;
         tail.extra = head;
         let sparse = new Array(4294967295);
         sparse[4294967294] = sparse;",
        )
        .unwrap();

    let head = object(&context, "head");
    let tail = array(&context, "tail");
    let sparse = array(&context, "sparse");
    // Array.prototype and its unscopables are both reachable from the arrays.
    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 6,
            reclaimed: 0
        }
    );

    context
        .eval("head = null; tail = null; sparse = null;")
        .unwrap();
    assert!(head.upgrade().is_some());
    assert!(tail.upgrade().is_some());
    assert!(sparse.upgrade().is_some());
    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 6,
            reclaimed: 3
        }
    );
    assert!(head.upgrade().is_none());
    assert!(tail.upgrade().is_none());
    assert!(sparse.upgrade().is_none());
    assert_eq!(context.collect_cycles(), CycleStats::default());
}

#[test]
fn rooting_a_child_in_rust_preserves_its_entire_graph_even_after_context_drop() {
    let mut context = Context::new();
    context
        .eval(
            "let justAnObject = { marker: 42 };
         let external = [justAnObject];
         justAnObject.next = external;",
        )
        .unwrap();
    let later = context.cycle_heap();
    let external = context.get_global("external").unwrap();
    let object_link = object(&context, "justAnObject");
    let array_link = array(&context, "external");
    assert!(later.collect_detached_cycles().is_none());

    context
        .eval("external = null; justAnObject = null;")
        .unwrap();
    assert_eq!(context.collect_cycles().reclaimed, 0);
    drop(context);
    assert_eq!(later.collect_detached_cycles().unwrap().reclaimed, 0);
    let Value::Array(root) = &external else {
        panic!("expected an array")
    };
    let Some(Value::Object(child)) = root.get(0) else {
        panic!("expected an object")
    };
    assert!(matches!(child.get("marker"), Some(Value::Number(42.0))));
    drop(child);
    drop(external);

    assert_eq!(
        later.collect_detached_cycles(),
        Some(CycleStats {
            visited: 5,
            reclaimed: 5
        })
    );
    assert!(object_link.upgrade().is_none());
    assert!(array_link.upgrade().is_none());
}

#[test]
fn detached_arrays_keep_their_native_prototype_properties() {
    let array = {
        let mut owner = Context::new();
        owner.eval_ecmascript("[1, 2, 3]").unwrap()
    };
    let mut context = Context::new();
    context.set_global("array", array);
    let result = context.eval_ecmascript(
        "typeof array.constructor === 'function' && array.with(1, 5).join() === '1,5,3'",
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn dropping_the_context_releases_global_and_queued_roots() {
    let mut context = Context::new();
    context
        .eval(
            "const cycle = [];
         cycle.push(cycle);
         queueMicrotask(() => cycle);",
        )
        .unwrap();
    let link = array(&context, "cycle");
    assert!(link.upgrade().is_some());
    drop(context);
    assert!(link.upgrade().is_none());
}

#[test]
fn traced_edges_include_ordinary_prototypes() {
    let mut context = Context::new();
    context
        .eval(
            "function Constructor() {}
         let instance = new Constructor();
         let prototype = Constructor.prototype;
         prototype.instance = instance;
         Constructor.prototype = null;",
        )
        .unwrap();
    let instance = object(&context, "instance");
    let prototype = object(&context, "prototype");
    context.eval("instance = null; prototype = null;").unwrap();

    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 3,
            reclaimed: 2
        }
    );
    assert!(instance.upgrade().is_none());
    assert!(prototype.upgrade().is_none());
}

#[test]
fn untraced_references_from_promises_keep_targets_alive() {
    let mut context = Context::new();
    context
        .eval("let target = {}; target.self = target; let promised = Promise.resolve(target);")
        .unwrap();
    let link = object(&context, "target");
    context.eval("target = null;").unwrap();

    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 2,
            reclaimed: 0
        }
    );
    assert!(link.upgrade().is_some());
    context.eval("promised = null;").unwrap();
    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 2,
            reclaimed: 1
        }
    );
    assert!(link.upgrade().is_none());
}

#[test]
fn mixed_array_traces_migrated_dense_and_distant_sparse_cycles_once() {
    let mut context = Context::new();
    context
        .eval(
            "let mixed = Array(12);
             let moved = {};
             let distant = {};
             mixed[4] = moved;
             mixed[11] = distant;
             for (let i = 0; i < 4; i++) mixed[i] = i;
             mixed[5] = undefined;
             moved.back = mixed;
             distant.back = mixed;",
        )
        .unwrap();

    let moved = object(&context, "moved");
    let distant = object(&context, "distant");
    let mixed = array(&context, "mixed");
    let held = context.get_global("mixed").unwrap();
    context
        .eval("mixed = null; moved = null; distant = null;")
        .unwrap();
    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 6,
            reclaimed: 0,
        }
    );
    assert!(moved.upgrade().is_some());
    assert!(distant.upgrade().is_some());

    drop(held);
    assert_eq!(
        context.collect_cycles(),
        CycleStats {
            visited: 6,
            reclaimed: 3,
        }
    );
    assert!(mixed.upgrade().is_none());
    assert!(moved.upgrade().is_none());
    assert!(distant.upgrade().is_none());
}
