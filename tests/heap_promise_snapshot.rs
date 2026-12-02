use baby_js::{Context, CycleStats, HeapNodeKind, Value};

#[test]
fn fulfilled_promise_roots_reveal_pristine_payloads_without_extra_owners() {
    let mut context = Context::new();
    context
        .eval("let child = [Object.create(null)]; Object.setPrototypeOf(child, null); let outer = [child]; Object.setPrototypeOf(outer, null); let pending = Promise.resolve(outer); let alias = pending; child = outer = null;")
        .unwrap();
    assert_eq!(context.collect_cycles(), CycleStats::default());
    assert!(context.cycle_heap().snapshot().nodes.is_empty());

    let snapshot = context.heap_snapshot();
    assert_eq!(snapshot.tracked_receivers, 0);
    assert_eq!(snapshot.nodes.len(), 3);
    let root = snapshot
        .nodes
        .iter()
        .position(|node| node.external_references == 1)
        .unwrap();
    let child = snapshot.nodes[root].outgoing[0];
    let leaf = snapshot.nodes[child].outgoing[0];
    assert_eq!(snapshot.nodes[root].kind, HeapNodeKind::Array);
    assert_eq!(snapshot.nodes[child].kind, HeapNodeKind::Array);
    assert_eq!(snapshot.nodes[leaf].kind, HeapNodeKind::Object);
    assert_eq!(snapshot.nodes[child].external_references, 0);
    assert_eq!(snapshot.nodes[leaf].external_references, 0);
    assert_eq!(snapshot.retention_path(leaf), Some(vec![root, child, leaf]));
    assert_eq!(context.heap_snapshot().nodes.len(), 3);
    context.eval("pending = null; alias = null;").unwrap();
    assert!(context.heap_snapshot().nodes.is_empty());
}

#[test]
fn explicit_rust_roots_reveal_nested_rejection_reasons() {
    let mut context = Context::new();
    let reason = context
        .eval("Promise.reject(Promise.reject(Object.setPrototypeOf([3], null)));")
        .unwrap();
    assert!(matches!(reason, Value::Promise(_)));
    assert!(context.heap_snapshot().nodes.is_empty());

    let heap = context.cycle_heap();
    let snapshot = heap.snapshot_with_roots([&reason, &reason]);
    assert_eq!(snapshot.nodes.len(), 1);
    assert_eq!(snapshot.nodes[0].kind, HeapNodeKind::Array);
    assert_eq!(snapshot.nodes[0].external_references, 1);
    assert_eq!(snapshot.retention_path(0), Some(vec![0]));
}

#[test]
fn snapshots_do_not_run_jobs_to_make_pending_payloads_visible() {
    let mut context = Context::new();
    context
        .eval("let root = Promise.resolve({ then(resolve) { resolve(Object.setPrototypeOf([1], null)); } });")
        .unwrap();
    assert_eq!(context.pending_jobs(), 1);
    assert!(context.heap_snapshot().nodes.is_empty());
    assert_eq!(context.pending_jobs(), 1);

    assert_eq!(context.run_jobs(1).unwrap(), 1);
    let snapshot = context.heap_snapshot();
    assert_eq!(snapshot.nodes.len(), 1);
    assert_eq!(snapshot.nodes[0].kind, HeapNodeKind::Array);
    assert_eq!(snapshot.nodes[0].external_references, 1);
}

#[test]
fn promises_stored_as_global_properties_expose_their_payloads() {
    let mut context = Context::new();
    context.eval("globalThis;").unwrap();
    let realm_nodes = context.heap_snapshot().nodes.len();
    context
        .eval("var promise = Promise.resolve(Object.create(null));")
        .unwrap();
    assert_eq!(context.heap_snapshot().nodes.len(), realm_nodes + 1);
}
