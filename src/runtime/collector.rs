use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque, hash_map::Entry},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use crate::{
    Env, Scope,
    vm::{ParameterSlot, ScopeEdge},
};

use crate::runtime::{
    Array, Function, FunctionKind, Object, Promise, Symbol, Value,
    builtins::weak_collection::{WeakCollection, WeakKey},
    promise::Resolver,
};

type Registry = HashMap<NodeId, WeakNode>;

/// Weakly tracks ordinary objects and arrays mutated by a standalone context.
/// The registry can outlive the context so a host can release cycles after
/// dropping its last Rust value handle.
#[derive(Clone)]
pub struct CycleHeap {
    state: Rc<RefCell<HeapState>>,
}

struct HeapState {
    seeds: Registry,
    weak_targets: Registry,
    prune_at: usize,
    detached: bool,
    trace_internal: bool,
}

/// The result of one ordinary object and array cycle collection pass.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CycleStats {
    /// The live nodes visited from tracked mutation receivers.
    pub visited: usize,
    /// The nodes with no traced path from a root.
    pub reclaimed: usize,
}

/// A cycle collection result and its elapsed wall-clock time.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TimedCycleStats {
    pub stats: CycleStats,
    pub elapsed: Duration,
}

/// The kinds of allocation traversed by the cycle collector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapNodeKind {
    Object,
    Array,
}

/// One node in a heap snapshot. Indices refer only to the enclosing snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeapNodeSnapshot {
    pub kind: HeapNodeKind,
    /// References from outside the traced object and array graph. Rust values,
    /// scopes, functions and promises may contribute to this count.
    pub external_references: usize,
    /// Whether an external reference reaches this node through traced edges.
    pub retained: bool,
    /// Snapshot indices of referenced objects and arrays, with one entry per
    /// edge. WeakMap values appear here when the map and key are reachable.
    pub outgoing: Vec<usize>,
}

/// A read-only view of the ordinary object and array cycle graph. Nodes come
/// from live mutation receivers, supplied roots, settled Promise payloads of
/// supplied roots, and traced object and array edges. Closures, Promise
/// internals and unrelated allocations are outside this graph.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HeapSnapshot {
    pub tracked_receivers: usize,
    pub live_receivers: usize,
    pub nodes: Vec<HeapNodeSnapshot>,
}

impl HeapSnapshot {
    /// Return a shortest traced path from a node with an outside reference
    /// to the selected node, including both endpoints. Every index is local
    /// to this snapshot. The first node is an entry point into the traced
    /// graph; the snapshot cannot identify the owner of an outside reference.
    /// Returns `None` for an unretained or unknown node.
    pub fn retention_path(&self, node: usize) -> Option<Vec<usize>> {
        let target = self.nodes.get(node)?;
        if !target.retained {
            return None;
        }
        if target.external_references != 0 {
            return Some(vec![node]);
        }
        let mut parents = vec![usize::MAX; self.nodes.len()];
        let mut pending = VecDeque::new();
        for (index, entry) in self.nodes.iter().enumerate() {
            if entry.external_references != 0 {
                parents[index] = index;
                pending.push_back(index);
            }
        }
        while let Some(current) = pending.pop_front() {
            if current == node {
                let mut path = vec![node];
                let mut index = node;
                while parents[index] != index {
                    index = parents[index];
                    path.push(index);
                }
                path.reverse();
                return Some(path);
            }
            for &next in &self.nodes[current].outgoing {
                if let Some(parent) = parents.get_mut(next)
                    && *parent == usize::MAX
                {
                    *parent = current;
                    pending.push_back(next);
                }
            }
        }
        None
    }
}

impl CycleHeap {
    pub(super) fn new() -> Self {
        Self {
            state: Rc::new(RefCell::new(HeapState {
                seeds: HashMap::new(),
                weak_targets: HashMap::new(),
                prune_at: 256,
                detached: false,
                trace_internal: false,
            })),
        }
    }

    /// Collect cycles after the owning context has been dropped. Returns
    /// `None` while it is alive. Call at an idle point if other contexts share
    /// these values.
    pub fn collect_detached_cycles(&self) -> Option<CycleStats> {
        let detached = self.state.borrow().detached;
        detached.then(|| self.collect())
    }

    /// Collect a detached heap and measure the elapsed collection time.
    /// Returns `None` while the owning context is alive.
    pub fn collect_detached_cycles_timed(&self) -> Option<TimedCycleStats> {
        let detached = self.state.borrow().detached;
        detached.then(|| self.collect_timed())
    }

    /// Inspect the graph reachable from the mutation registry without collecting.
    pub fn snapshot(&self) -> HeapSnapshot {
        self.snapshot_with_roots(std::iter::empty())
    }

    /// Include host-selected values in the snapshot graph, such as persistent
    /// globals that have never been mutation receivers. Settled Promise roots
    /// expose their fulfillment value or rejection reason. Borrowing those
    /// payloads leaves their strong-reference counts unchanged.
    pub fn snapshot_with_roots<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a Value>,
    ) -> HeapSnapshot {
        self.snapshot_with_global(roots, None)
    }

    pub(super) fn snapshot_with_global<'a>(
        &self,
        roots: impl IntoIterator<Item = &'a Value>,
        global: Option<&Rc<Object>>,
    ) -> HeapSnapshot {
        let mut additional = SnapshotRoots::default();
        for value in roots {
            additional.add(value);
        }
        if let Some(global) = global {
            additional.add_edge(Edge::Object(global));
            // The object graph traces object and array edges. Follow settled
            // promises stored in the global object as additional roots.
            global.visit_data_values(|value| {
                if matches!(value, Value::Promise(_)) {
                    additional.add(value);
                }
            });
        }
        let additional = additional.finish();
        let state = self.state.borrow();
        let tracked_receivers = state.seeds.len();
        let live_receivers = state.seeds.values().filter(|seed| seed.is_alive()).count();
        let mut graph = if additional.is_empty() {
            Graph::discover(&state.seeds, false)
        } else {
            let mut seeds = state.seeds.clone();
            seeds.extend(additional);
            Graph::discover(&seeds, false)
        };
        let external = graph.external_references();
        let retained = graph.reachable_from_roots(&external);
        graph.show_active_conditional_edges(&retained);
        let nodes = graph
            .nodes
            .into_iter()
            .zip(external)
            .zip(retained)
            .map(
                |((candidate, external_references), retained)| HeapNodeSnapshot {
                    kind: candidate.node.kind(),
                    external_references,
                    retained,
                    outgoing: candidate.outgoing,
                },
            )
            .collect();
        HeapSnapshot {
            tracked_receivers,
            live_receivers,
            nodes,
        }
    }

    pub(super) fn record_mutation(&self, value: &Value) {
        let Some(node) = Edge::from_value(value).filter(Edge::ordinary) else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let Entry::Vacant(entry) = state.seeds.entry(node.id()) else {
            return;
        };
        entry.insert(node.downgrade());
        state.prune_if_needed();
    }

    pub(super) fn record_internal_mutation(&self, value: &Value) {
        self.state.borrow_mut().trace_internal = true;
        self.record_mutation(value);
    }

    pub(super) fn record_weak_target(&self, value: &Value) {
        let Some(edge) = Edge::from_value(value) else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let Entry::Vacant(entry) = state.weak_targets.entry(edge.id()) else {
            return;
        };
        entry.insert(edge.downgrade());
        state.prune_if_needed();
    }

    pub(super) fn collect(&self) -> CycleStats {
        let mut state = self.state.borrow_mut();
        let internal = state.trace_internal || !state.weak_targets.is_empty();
        let mut graph = Graph::discover(state.seeds.iter().chain(&state.weak_targets), internal);
        let live = graph.reachable_from_roots(&graph.external_references());
        graph.prune_weak_entries(&live);
        let mut stats = CycleStats {
            visited: if internal {
                graph
                    .nodes
                    .iter()
                    .filter(|candidate| candidate.node.ordinary())
                    .count()
            } else {
                graph.nodes.len()
            },
            reclaimed: 0,
        };
        for (candidate, live) in graph.nodes.iter_mut().zip(live) {
            if !live {
                candidate.node.clear_mutable_edges();
                stats.reclaimed += usize::from(candidate.node.ordinary());
            }
        }
        drop(graph);
        state.prune();
        stats
    }

    pub(super) fn collect_timed(&self) -> TimedCycleStats {
        let start = Instant::now();
        let stats = self.collect();
        TimedCycleStats {
            stats,
            elapsed: start.elapsed(),
        }
    }

    pub(super) fn detach(&self) {
        self.collect();
        self.state.borrow_mut().detached = true;
    }
}

impl HeapState {
    fn seed_count(&self) -> usize {
        self.seeds.len().saturating_add(self.weak_targets.len())
    }

    fn prune_if_needed(&mut self) {
        if self.seed_count() >= self.prune_at {
            self.prune();
        }
    }

    fn prune(&mut self) {
        self.seeds.retain(|_, seed| seed.is_alive());
        self.weak_targets.retain(|_, seed| seed.is_alive());
        self.prune_at = self.seed_count().saturating_mul(2).max(256);
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum NodeId {
    Object(*const Object),
    Array(*const Array),
    Function(*const Function),
    Promise(*const Promise),
    Symbol(*const ()),
    Environment(*const RefCell<Scope<Value>>),
    Parameter(*const RefCell<Value>),
    Resolver(*const Resolver),
}

#[derive(Default)]
struct SnapshotRoots {
    nodes: Registry,
    promises: Vec<Rc<Promise>>,
    seen_promises: HashSet<*const Promise>,
}

impl SnapshotRoots {
    fn add_edge(&mut self, node: Edge<'_>) {
        self.nodes.insert(node.id(), node.downgrade());
    }

    fn add(&mut self, value: &Value) {
        if let Some(node) = Edge::from_value(value).filter(Edge::ordinary) {
            self.add_edge(node);
        } else if let Value::Promise(promise) = value
            && self.seen_promises.insert(Rc::as_ptr(promise))
        {
            self.promises.push(promise.clone());
        }
    }

    fn finish(mut self) -> Registry {
        while let Some(promise) = self.promises.pop() {
            if let Some(backing) = promise.backing() {
                let backing = Edge::Object(backing);
                self.nodes.insert(backing.id(), backing.downgrade());
            }
            promise.with_settled_value(|value| self.add(value));
        }
        self.nodes
    }
}

pub(super) enum Edge<'a> {
    Object(&'a Rc<Object>),
    Array(&'a Rc<Array>),
    Function(&'a Rc<Function>),
    Promise(&'a Rc<Promise>),
    Symbol(&'a Symbol),
    Environment(&'a Env<Value>),
    Parameter(&'a ParameterSlot<Value>),
    Resolver(&'a Rc<Resolver>),
}

impl<'a> Edge<'a> {
    pub(super) fn from_value(value: &'a Value) -> Option<Self> {
        match value {
            Value::Object(node) => Some(Self::Object(node)),
            Value::Array(node) => Some(Self::Array(node)),
            Value::Function(node) => Some(Self::Function(node)),
            Value::Promise(node) => Some(Self::Promise(node)),
            Value::Symbol(node) => Some(Self::Symbol(node)),
            Value::Native(node) => node.resolver_edge(),
            _ => None,
        }
    }

    fn ordinary(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Array(_))
    }

    fn id(&self) -> NodeId {
        match self {
            Self::Object(node) => NodeId::Object(Rc::as_ptr(node)),
            Self::Array(node) => NodeId::Array(Rc::as_ptr(node)),
            Self::Function(node) => NodeId::Function(Rc::as_ptr(node)),
            Self::Promise(node) => NodeId::Promise(Rc::as_ptr(node)),
            Self::Symbol(node) => NodeId::Symbol(node.identity()),
            Self::Environment(node) => NodeId::Environment(Rc::as_ptr(node)),
            Self::Parameter(node) => NodeId::Parameter(Rc::as_ptr(node)),
            Self::Resolver(node) => NodeId::Resolver(Rc::as_ptr(node)),
        }
    }

    fn to_owned(&self) -> Node {
        match self {
            Self::Object(node) => Node::Object((*node).clone()),
            Self::Array(node) => Node::Array((*node).clone()),
            Self::Function(node) => Node::Function((*node).clone()),
            Self::Promise(node) => Node::Promise((*node).clone()),
            Self::Symbol(node) => Node::Symbol((*node).clone()),
            Self::Environment(node) => Node::Environment((*node).clone()),
            Self::Parameter(node) => Node::Parameter((*node).clone()),
            Self::Resolver(node) => Node::Resolver((*node).clone()),
        }
    }

    fn downgrade(&self) -> WeakNode {
        match self {
            Self::Object(node) => WeakNode::Object(Rc::downgrade(node)),
            Self::Array(node) => WeakNode::Array(Rc::downgrade(node)),
            Self::Function(node) => WeakNode::Function(Rc::downgrade(node)),
            Self::Promise(node) => WeakNode::Promise(Rc::downgrade(node)),
            Self::Symbol(node) => WeakNode::Symbol(
                node.downgrade_unregistered()
                    .expect("only unregistered Symbols are weak targets"),
            ),
            Self::Resolver(node) => WeakNode::Resolver(Rc::downgrade(node)),
            Self::Environment(_) | Self::Parameter(_) => {
                unreachable!("only JavaScript values seed the collector")
            }
        }
    }
}

#[derive(Clone)]
enum WeakNode {
    Object(Weak<Object>),
    Array(Weak<Array>),
    Function(Weak<Function>),
    Promise(Weak<Promise>),
    Symbol(crate::runtime::builtins::symbol::WeakSymbol),
    Resolver(Weak<Resolver>),
}

impl WeakNode {
    fn upgrade(&self) -> Option<Node> {
        match self {
            Self::Object(node) => node.upgrade().map(Node::Object),
            Self::Array(node) => node.upgrade().map(Node::Array),
            Self::Function(node) => node.upgrade().map(Node::Function),
            Self::Promise(node) => node.upgrade().map(Node::Promise),
            Self::Symbol(node) => node.upgrade().map(Node::Symbol),
            Self::Resolver(node) => node.upgrade().map(Node::Resolver),
        }
    }

    fn is_alive(&self) -> bool {
        match self {
            Self::Object(node) => node.strong_count() != 0,
            Self::Array(node) => node.strong_count() != 0,
            Self::Function(node) => node.strong_count() != 0,
            Self::Promise(node) => node.strong_count() != 0,
            Self::Symbol(node) => node.alive(),
            Self::Resolver(node) => node.strong_count() != 0,
        }
    }
}

enum Node {
    Object(Rc<Object>),
    Array(Rc<Array>),
    Function(Rc<Function>),
    Promise(Rc<Promise>),
    Symbol(Symbol),
    Environment(Env<Value>),
    Parameter(ParameterSlot<Value>),
    Resolver(Rc<Resolver>),
}

impl Node {
    fn ordinary(&self) -> bool {
        matches!(self, Self::Object(_) | Self::Array(_))
    }

    fn kind(&self) -> HeapNodeKind {
        match self {
            Self::Object(_) => HeapNodeKind::Object,
            Self::Array(_) => HeapNodeKind::Array,
            _ => unreachable!("public snapshots contain ordinary nodes only"),
        }
    }

    fn strong_count(&self) -> usize {
        match self {
            Self::Object(node) => Rc::strong_count(node),
            Self::Array(node) => Rc::strong_count(node),
            Self::Function(node) => Rc::strong_count(node),
            Self::Promise(node) => Rc::strong_count(node),
            Self::Symbol(node) => node.strong_count(),
            Self::Environment(node) => Rc::strong_count(node),
            Self::Parameter(node) => Rc::strong_count(node),
            Self::Resolver(node) => Rc::strong_count(node),
        }
    }

    fn borrowed_in_execution(&self) -> bool {
        match self {
            Self::Environment(node) => node.try_borrow_mut().is_err(),
            Self::Parameter(node) => node.try_borrow_mut().is_err(),
            Self::Promise(node) => node.collection_state_borrowed(),
            _ => false,
        }
    }

    fn visit(&self, internal: bool, mut visitor: impl FnMut(Edge<'_>)) {
        match self {
            Self::Object(node) => node.visit_edges(internal, visitor),
            Self::Array(node) => node.visit_edges(internal, visitor),
            Self::Function(node) => {
                visitor(Edge::Object(&node.properties));
                visitor(Edge::Environment(&node.environment));
                if let FunctionKind::Class(class) = &node.kind {
                    class.visit_heap_edges(&mut visitor);
                }
                if let FunctionKind::Bound(bound) = &node.kind {
                    for value in [&bound.target, &bound.receiver]
                        .into_iter()
                        .chain(&bound.arguments)
                    {
                        if let Some(edge) = Edge::from_value(value) {
                            visitor(edge);
                        }
                    }
                }
            }
            Self::Promise(node) => node.visit_collection_edges(visitor),
            Self::Resolver(node) => node.visit_collection_edges(visitor),
            Self::Environment(node) => {
                if let Ok(environment) = node.try_borrow() {
                    environment.visit_heap_storage(|edge| match edge {
                        ScopeEdge::Value(value) => {
                            if let Some(edge) = Edge::from_value(value) {
                                visitor(edge);
                            }
                        }
                        ScopeEdge::Environment(env) => visitor(Edge::Environment(env)),
                        ScopeEdge::Parameter(slot) => visitor(Edge::Parameter(slot)),
                    });
                }
            }
            Self::Parameter(node) => {
                if let Ok(value) = node.try_borrow()
                    && let Some(edge) = Edge::from_value(&value)
                {
                    visitor(edge);
                }
            }
            Self::Symbol(_) => {}
        }
    }

    fn weak_collection(&self) -> Option<&WeakCollection> {
        match self {
            Self::Object(node) => node.weak_collection_state(),
            _ => None,
        }
    }

    fn clear_mutable_edges(&self) {
        match self {
            Self::Object(node) => node.clear_properties(),
            Self::Array(node) => node.clear_properties(),
            Self::Promise(node) => node.clear_collection_edges(),
            Self::Environment(node) => node.borrow_mut().clear_heap_storage(),
            Self::Parameter(node) => *node.borrow_mut() = Value::Undefined,
            Self::Function(_) | Self::Symbol(_) | Self::Resolver(_) => {}
        }
    }
}

struct Candidate {
    node: Node,
    outgoing: Vec<usize>,
}

struct Graph {
    nodes: Vec<Candidate>,
    indices: HashMap<NodeId, usize>,
    conditional: Vec<ConditionalEdge>,
    internal: bool,
}

enum KeyReachability {
    Traced(usize),
    Outside(bool),
}

impl KeyReachability {
    fn is_live(&self, live: &[bool]) -> bool {
        match *self {
            Self::Traced(index) => live[index],
            Self::Outside(live) => live,
        }
    }
}

struct ConditionalEdge {
    owner: usize,
    key: KeyReachability,
    value: usize,
}

fn graph_index(
    edge: Edge<'_>,
    indices: &mut HashMap<NodeId, usize>,
    queue: &mut VecDeque<Node>,
) -> usize {
    let next = indices.len();
    match indices.entry(edge.id()) {
        Entry::Occupied(entry) => *entry.get(),
        Entry::Vacant(entry) => {
            queue.push_back(edge.to_owned());
            *entry.insert(next)
        }
    }
}

fn trace_weak_key(
    key: &WeakKey,
    indices: &mut HashMap<NodeId, usize>,
    queue: &mut VecDeque<Node>,
    internal: bool,
) -> KeyReachability {
    let index = match key {
        WeakKey::Object(key) => key
            .upgrade()
            .map(|key| graph_index(Edge::Object(&key), indices, queue)),
        WeakKey::Array(key) => key
            .upgrade()
            .map(|key| graph_index(Edge::Array(&key), indices, queue)),
        WeakKey::Function(key) if internal => key
            .upgrade()
            .map(|key| graph_index(Edge::Function(&key), indices, queue)),
        WeakKey::Promise(key) if internal => key
            .upgrade()
            .map(|key| graph_index(Edge::Promise(&key), indices, queue)),
        WeakKey::Symbol(key) if internal => key
            .upgrade()
            .map(|key| graph_index(Edge::Symbol(&key), indices, queue)),
        WeakKey::Native(native) if internal => {
            let Some(resolver) = native.weak_resolver() else {
                return KeyReachability::Outside(key.alive());
            };
            resolver
                .upgrade()
                .map(|resolver| graph_index(Edge::Resolver(&resolver), indices, queue))
        }
        _ => return KeyReachability::Outside(key.alive()),
    };
    index.map_or(KeyReachability::Outside(false), KeyReachability::Traced)
}

impl Graph {
    #[inline(always)]
    fn discover<'a>(
        seeds: impl IntoIterator<Item = (&'a NodeId, &'a WeakNode)>,
        internal: bool,
    ) -> Self {
        let mut indices = HashMap::new();
        let mut queue = VecDeque::new();
        for (id, weak) in seeds {
            if let Entry::Vacant(entry) = indices.entry(*id)
                && let Some(node) = weak.upgrade()
            {
                entry.insert(queue.len());
                queue.push_back(node);
            }
        }

        let mut nodes = Vec::new();
        let mut conditional = Vec::new();
        // Hold each traced allocation exactly once. All other strong counts
        // belong to graph edges, weak-map values, or outside owners.
        while let Some(node) = queue.pop_front() {
            let owner = nodes.len();
            let mut outgoing = Vec::new();
            node.visit(internal, |edge| {
                if internal || edge.ordinary() {
                    outgoing.push(graph_index(edge, &mut indices, &mut queue));
                }
            });
            if let Some(collection) = node.weak_collection() {
                collection.visit_entries(|key, value| {
                    let key = trace_weak_key(key, &mut indices, &mut queue, internal);
                    if let Some(edge) = value
                        .and_then(Edge::from_value)
                        .filter(|edge| internal || edge.ordinary())
                    {
                        let value = graph_index(edge, &mut indices, &mut queue);
                        conditional.push(ConditionalEdge { owner, key, value });
                    }
                });
            }
            nodes.push(Candidate { node, outgoing });
        }

        Self {
            nodes,
            indices,
            conditional,
            internal,
        }
    }

    fn external_references(&self) -> Vec<usize> {
        let mut external: Vec<_> = self
            .nodes
            .iter()
            .map(|candidate| candidate.node.strong_count() - 1)
            .collect();
        for candidate in &self.nodes {
            for &child in &candidate.outgoing {
                external[child] -= 1;
            }
        }
        for edge in &self.conditional {
            external[edge.value] -= 1;
        }
        external
    }

    #[inline(always)]
    fn reachable_from_roots(&self, external: &[usize]) -> Vec<bool> {
        let mut dependencies = Vec::new();
        if !self.conditional.is_empty() {
            dependencies.resize_with(self.nodes.len(), Vec::new);
            for edge in &self.conditional {
                dependencies[edge.owner].push(edge);
                if let KeyReachability::Traced(key) = edge.key
                    && key != edge.owner
                {
                    dependencies[key].push(edge);
                }
            }
        }
        let mut roots: Vec<usize> = external
            .iter()
            .enumerate()
            .filter_map(|(index, &count)| {
                (count != 0 || self.nodes[index].node.borrowed_in_execution()).then_some(index)
            })
            .collect();
        let mut live = vec![false; self.nodes.len()];
        while let Some(index) = roots.pop() {
            if std::mem::replace(&mut live[index], true) {
                continue;
            }
            roots.extend(self.nodes[index].outgoing.iter().copied());
            for edge in dependencies.get(index).into_iter().flatten() {
                if live[edge.owner] && edge.key.is_live(&live) {
                    roots.push(edge.value);
                }
            }
        }
        live
    }

    fn prune_weak_entries(&self, live: &[bool]) {
        for (index, candidate) in self.nodes.iter().enumerate() {
            if !live[index] {
                continue;
            }
            if let Some(collection) = candidate.node.weak_collection() {
                collection.retain(|key| {
                    let id = match key {
                        WeakKey::Object(key) => NodeId::Object(key.as_ptr()),
                        WeakKey::Array(key) => NodeId::Array(key.as_ptr()),
                        WeakKey::Function(key) if self.internal => NodeId::Function(key.as_ptr()),
                        WeakKey::Promise(key) if self.internal => NodeId::Promise(key.as_ptr()),
                        WeakKey::Symbol(key) if self.internal => NodeId::Symbol(key.identity()),
                        WeakKey::Native(native) if self.internal => {
                            let Some(resolver) = native.weak_resolver() else {
                                return key.alive();
                            };
                            NodeId::Resolver(resolver.as_ptr())
                        }
                        _ => return key.alive(),
                    };
                    self.indices.get(&id).is_some_and(|&index| live[index])
                });
            }
        }
    }

    fn show_active_conditional_edges(&mut self, live: &[bool]) {
        for edge in &self.conditional {
            if live[edge.owner] && edge.key.is_live(live) {
                self.nodes[edge.owner].outgoing.push(edge.value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_mutations_prunes_stale_weak_entries() {
        let heap = CycleHeap::new();
        for _ in 0..1_024 {
            let value = Value::Object(Object::new(None));
            heap.record_mutation(&value);
        }
        assert!(heap.state.borrow().seeds.len() < 256);
        assert_eq!(heap.collect(), CycleStats::default());
        assert!(heap.state.borrow().seeds.is_empty());
    }

    #[test]
    fn snapshot_separates_outside_references_and_traced_retention_from_collectable_cycles() {
        let heap = CycleHeap::new();
        let object = Object::new(None);
        let array = Array::from_values(vec![Value::Object(object.clone())]);
        let weak_object = Rc::downgrade(&object);
        let weak_array = Rc::downgrade(&array);
        object.define("second_array".into(), Value::Array(array.clone()), true);
        object.define("array".into(), Value::Array(array), true);
        let root = Value::Object(object);
        heap.record_mutation(&root);

        let live = heap.snapshot();
        assert_eq!(live.tracked_receivers, 1);
        assert_eq!(live.live_receivers, 1);
        assert_eq!(live.nodes.len(), 2);
        let object_index = live
            .nodes
            .iter()
            .position(|node| node.kind == HeapNodeKind::Object)
            .unwrap();
        let array_index = 1 - object_index;
        let object = &live.nodes[object_index];
        let array = &live.nodes[array_index];
        assert_eq!(object.external_references, 1);
        assert_eq!(array.external_references, 0);
        assert!(object.retained && array.retained);
        assert_eq!(object.outgoing, [array_index, array_index]);
        assert_eq!(array.outgoing, [object_index]);
        assert_eq!(live.retention_path(object_index), Some(vec![object_index]));
        assert_eq!(
            live.retention_path(array_index),
            Some(vec![object_index, array_index])
        );

        drop(root);
        let orphaned = heap.snapshot();
        assert!(
            orphaned
                .nodes
                .iter()
                .all(|node| !node.retained && node.external_references == 0)
        );
        assert_eq!(orphaned.retention_path(0), None);
        assert_eq!(orphaned.retention_path(orphaned.nodes.len()), None);
        assert!(weak_object.upgrade().is_some());
        assert!(weak_array.upgrade().is_some());
        assert_eq!(
            heap.collect_timed().stats,
            CycleStats {
                visited: 2,
                reclaimed: 2
            }
        );
        assert!(weak_object.upgrade().is_none());
        assert!(weak_array.upgrade().is_none());
        assert!(heap.snapshot().nodes.is_empty());
    }

    #[test]
    fn retention_path_chooses_the_nearest_root_across_multiple_paths() {
        let node = |external_references, outgoing| HeapNodeSnapshot {
            kind: HeapNodeKind::Object,
            external_references,
            retained: true,
            outgoing,
        };
        let snapshot = HeapSnapshot {
            tracked_receivers: 5,
            live_receivers: 5,
            nodes: vec![
                node(1, vec![1]),
                node(0, vec![0, 3, 99]),
                node(2, vec![4, 3]),
                node(0, vec![3]),
                node(0, vec![3]),
            ],
        };
        assert_eq!(snapshot.retention_path(1), Some(vec![0, 1]));
        assert_eq!(snapshot.retention_path(3), Some(vec![2, 3]));
        assert_eq!(snapshot.retention_path(4), Some(vec![2, 4]));
        assert_eq!(snapshot.retention_path(99), None);
    }

    #[test]
    fn supplementary_roots_do_not_change_the_weak_registry_or_reference_counts() {
        let heap = CycleHeap::new();
        let dead = Value::Object(Object::new(None));
        heap.record_mutation(&dead);
        drop(dead);
        let object = Object::new(None);
        object.define(
            "child".into(),
            Value::Array(Array::from_values(Vec::new())),
            true,
        );
        let root = Value::Object(object);
        let before = heap.snapshot();
        assert_eq!(before.tracked_receivers, 1);
        assert_eq!(before.live_receivers, 0);
        assert!(before.nodes.is_empty());

        let additional = heap.snapshot_with_roots([&root, &root, &Value::Null]);
        assert_eq!(additional.nodes.len(), 2);
        assert_eq!(
            additional
                .nodes
                .iter()
                .map(|node| node.external_references)
                .sum::<usize>(),
            1
        );
        assert!(additional.nodes.iter().all(|node| node.retained));
        assert_eq!(heap.snapshot(), before);
        assert!(heap.collect_detached_cycles_timed().is_none());
        heap.detach();
        assert_eq!(
            heap.collect_detached_cycles_timed().unwrap().stats,
            CycleStats::default()
        );
    }

    #[test]
    fn snapshot_treats_promise_owners_as_external_references() {
        let mut context = crate::Context::new();
        context
            .eval("let value = Object.create(null); value.self = value; let owner = Promise.resolve(value); value = null;")
            .unwrap();
        let heap = context.cycle_heap();
        let snapshot = heap.snapshot();
        assert_eq!(snapshot.nodes.len(), 1);
        assert!(snapshot.nodes[0].retained);
        assert_eq!(snapshot.nodes[0].external_references, 1);
        context.eval("owner = null").unwrap();
        let snapshot = heap.snapshot();
        assert_eq!(snapshot.nodes.len(), 1);
        assert!(!snapshot.nodes[0].retained);
        assert_eq!(snapshot.nodes[0].external_references, 0);
    }
}
