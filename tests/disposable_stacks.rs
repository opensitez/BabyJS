use std::rc::Rc;

use baby_js::{Context, Value};

#[test]
fn disposable_stack_moves_resources_and_reuses_the_lexical_disposal_order() {
    let result = Context::new().eval_ecmascript(
        r#"
        let log = "";
        class Child extends DisposableStack {}
        const stack = new Child();
        stack.defer(() => { log += "a"; throw "older"; });
        stack.adopt(2, function(n) { "use strict"; log += this === undefined ? n : "!"; });
        const resource = {
          get [Symbol.dispose]() {
            log += "g";
            return function() { log += this === resource ? "r" : "!"; throw "newer"; };
          }
        };
        const returned = stack.use(resource);
        const moved = stack.move();
        const before = !moved.disposed && log === "g";
        let failure;
        try { moved.dispose(); } catch (error) { failure = error; }
        moved.dispose();
        before && stack.disposed && moved.disposed && returned === resource &&
          !(moved instanceof Child) && Object.getPrototypeOf(moved) === DisposableStack.prototype &&
          DisposableStack.prototype.dispose === DisposableStack.prototype[Symbol.dispose] &&
          Object.prototype.toString.call(moved) === "[object DisposableStack]" &&
          log === "gr2a" && failure instanceof SuppressedError &&
          failure.error === "older" && failure.suppressed === "newer"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn async_disposal_marks_the_stack_before_awaiting_and_continues_after_failures() {
    let mut context = Context::new();
    let result = context.eval_ecmascript(
        r#"
        let log = "", settled = false;
        const stack = new AsyncDisposableStack();
        stack.defer(() => { log += "d"; throw "older"; });
        stack.use({
          [Symbol.dispose]() {
            log += "s";
            return { get then() { log += "!"; } };
          }
        });
        stack.adopt("a", function(value) {
          "use strict";
          log += this === undefined ? value : "!";
          return Promise.resolve().then(() => { log += "p"; throw "newer"; });
        });
        const waiting = stack.disposeAsync();
        waiting.then(undefined, error => {
          settled = error instanceof SuppressedError &&
            error.error === "older" && error.suppressed === "newer";
          log += "f";
        });
        stack.disposeAsync().then(() => { log += "x"; });
        stack.disposed && waiting instanceof Promise && log === "a" &&
          AsyncDisposableStack.prototype.disposeAsync === AsyncDisposableStack.prototype[Symbol.asyncDispose]
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
    context.run_jobs(200).unwrap();
    assert!(matches!(
        context.get_global("settled"),
        Some(Value::Bool(true))
    ));
    assert!(
        matches!(context.get_global("log"), Some(Value::String(text)) if text.as_ref() == "apxsdf")
    );
}

#[test]
fn a_disposer_getter_can_move_a_stack_during_resource_registration() {
    let result = Context::new().eval_ecmascript(
        r#"
        let log = "", moved;
        const stack = new DisposableStack();
        stack.defer(() => { log += "old"; });
        const resource = {
          get [Symbol.dispose]() {
            moved = stack.move();
            return () => { log += "unexpected"; };
          }
        };
        const received = stack.use(resource);
        moved.dispose();
        log === "old" && received === resource && stack.disposed
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}

#[test]
fn registered_resources_take_part_in_cycle_collection_after_a_move() {
    let mut context = Context::new();
    let value = context
        .eval_ecmascript(
            r#"
        function makeCycle() {
          const stack = new AsyncDisposableStack();
          const resource = { [Symbol.asyncDispose]: Object.prototype.toString };
          stack.use(resource);
          const moved = stack.move();
          resource.stack = moved;
          return moved;
        }
        makeCycle()
        "#,
        )
        .unwrap();
    let Value::Object(object) = value else {
        panic!("expected a stack object");
    };
    let weak = Rc::downgrade(&object);
    assert_eq!(context.collect_cycles().reclaimed, 0);
    drop(object);
    assert!(context.collect_cycles().reclaimed >= 2);
    assert!(weak.upgrade().is_none());
}

#[test]
fn the_to_string_tag_accessor_receives_the_primitive_wrapper() {
    let result = Context::new().eval_ecmascript(
        r#"
        Object.defineProperty(Number.prototype, Symbol.toStringTag, {
          get() { "use strict"; return typeof this === "object" ? "Wrapper" : "Primitive"; }
        });
        Object.prototype.toString.call(7) === "[object Wrapper]"
        "#,
    );
    assert!(matches!(result, Ok(Value::Bool(true))), "{result:?}");
}
