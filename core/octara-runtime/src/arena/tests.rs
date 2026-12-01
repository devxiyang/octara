use std::panic::{AssertUnwindSafe, catch_unwind};

use octara_model::diagnostics::{Code, codes};

use super::namespace::NamespacePool;
use super::{MAX_GENERATION, NodeKind, ReactiveId, ReactiveWorld, Revision, Source};

#[test]
fn packed_id_preserves_namespace_index_and_generation() {
    let id = ReactiveId::new(u8::MAX, u32::MAX, MAX_GENERATION);
    assert_eq!(id.0, u64::MAX);
    assert_eq!(id.runtime(), u8::MAX);
    assert_eq!(id.node(), u32::MAX);
    assert_eq!(id.generation(), MAX_GENERATION);
    assert!(ReactiveId::new(254, u32::MAX, MAX_GENERATION) < ReactiveId::new(255, 0, 0));
    assert!(ReactiveId::new(255, u32::MAX - 1, MAX_GENERATION) < ReactiveId::new(255, u32::MAX, 0));
}

#[test]
fn recycled_runtime_namespace_rejects_handles_from_its_old_owner() {
    static POOL: NamespacePool = NamespacePool::new();
    let mut first = ReactiveWorld::with_namespace(POOL.acquire().unwrap());
    let scope = first.root_scope();
    let state = first.alloc_scoped_state(scope, 11);
    let retired = first.alloc_value(NodeKind::ValueSource, scope, None, 1);
    first.retire_node(retired);
    let old = first.alloc_value(NodeKind::ValueSource, scope, None, 2);
    let other_namespaces: Vec<_> = (1..=u8::MAX).map(|_| POOL.acquire().unwrap()).collect();
    assert!(POOL.acquire().is_none());
    drop(first);

    let mut second = ReactiveWorld::with_namespace(POOL.acquire().unwrap());
    let next = second.alloc_value(NodeKind::ValueSource, second.root_scope(), None, 3);
    let new_state = second.alloc_scoped_state(second.root_scope(), 13);
    assert_eq!(next.runtime(), old.runtime());
    assert_eq!(next.node(), old.node());
    assert_eq!(next.generation(), old.generation() + 1);
    assert!(!second.is_alive(old) && !second.is_scope_alive(scope));
    assert_eq!(*second.value::<i32>(next), 3);
    assert!(second.scoped_state(state).is_none());
    assert_eq!(second.scoped_state(new_state), Some(&13));
    drop(other_namespaces);
}

#[test]
fn exhausted_runtime_namespaces_are_retired() {
    let pool = NamespacePool::new();
    let mut last = pool.acquire().unwrap();
    let other_namespaces: Vec<_> = (1..=u8::MAX).map(|_| pool.acquire().unwrap()).collect();
    last.issued(MAX_GENERATION);
    drop(last);
    assert!(pool.acquire().is_none());
    drop(other_namespaces);
}

#[test]
fn reused_slots_and_matching_slots_in_other_worlds_are_isolated() {
    static POOL: NamespacePool = NamespacePool::new();

    fn rejects(code: &Code, operation: impl FnOnce()) {
        let panic = catch_unwind(AssertUnwindSafe(operation)).unwrap_err();
        let message = panic.downcast_ref::<String>().unwrap();
        assert!(message.contains(&code.to_string()), "expected {code} in {message}");
    }

    let mut first = ReactiveWorld::with_namespace(POOL.acquire().unwrap());
    let first_scope = first.root_scope();
    let stale = first.alloc_value(NodeKind::ValueSource, first_scope, None, 1);
    first.retire_node(stale);
    let live = first.alloc_value(NodeKind::ValueSource, first_scope, None, 2);

    let mut second = ReactiveWorld::with_namespace(POOL.acquire().unwrap());
    let second_scope = second.root_scope();
    let foreign_stale = second.alloc_value(NodeKind::ValueSource, second_scope, None, 3);
    second.retire_node(foreign_stale);
    let foreign = second.alloc_value(NodeKind::ValueSource, second_scope, None, 4);

    assert_eq!(stale.node(), live.node());
    assert_eq!(foreign.node(), live.node());
    assert_eq!(foreign.generation(), live.generation());
    assert_ne!(foreign, live);
    assert!(!first.is_alive(stale) && !first.is_alive(foreign) && !second.is_alive(live));
    rejects(&codes::READ_DISPOSED, || {
        first.value::<i32>(stale);
    });
    rejects(&codes::WRITE_DISPOSED, || *first.value_mut::<i32>(stale) = 5);
    rejects(&codes::WRONG_RUNTIME, || {
        first.value::<i32>(foreign);
    });
    rejects(&codes::WRONG_RUNTIME, || *first.value_mut::<i32>(foreign_stale) = 5);
    first.retire_node(foreign);
    assert_eq!(*first.value::<i32>(live), 2);
    assert_eq!(*second.value::<i32>(foreign), 4);
    assert!(first.validate_integrity() && second.validate_integrity());
}

#[test]
fn exhausted_node_slots_never_alias_old_handles() {
    static POOL: NamespacePool = NamespacePool::new();
    let mut world = ReactiveWorld::with_namespace(POOL.acquire().unwrap());
    let scope = world.root_scope();
    let first = world.alloc_node(NodeKind::ValueSource, scope, None);
    world.retire_node(first);
    world.hot[first.node() as usize].generation = MAX_GENERATION - 1;
    let last = world.alloc_value(NodeKind::ValueSource, scope, None, 7);
    assert_eq!(last.node(), first.node());
    assert_eq!(last.generation(), MAX_GENERATION);
    assert_eq!(*world.value::<i32>(last), 7);
    world.retire_node(last);
    let next = world.alloc_value(NodeKind::ValueSource, scope, None, 9);
    assert_ne!(next.node(), first.node());
    assert_eq!(next.generation(), first.generation());
    assert!(!world.is_alive(first));
    assert!(world.is_alive(next) && world.validate_integrity());
}

#[test]
fn source_preserves_the_fixed_flag_at_maximum_revision() {
    let id = ReactiveId::new(1, 0, 0);
    let revision = Revision(Revision::MAX - 1).next();
    let mut source = Source::new(id, revision, false);
    assert_eq!(source.revision(), revision);
    assert!(!source.fixed());
    source.set_fixed();
    assert!(source.fixed());
    assert_eq!(source.revision(), revision);
    assert!(catch_unwind(|| revision.next()).is_err());
}

#[test]
fn trigger_owns_only_a_graph_node() {
    let mut world = ReactiveWorld::new();
    let scope = world.new_scope(world.root_scope());
    let trigger = world.build(scope, None).trigger();
    assert_eq!(world.hot(trigger.id()).value_bucket(), None);
    assert_eq!(world.live_nodes(), 1);
    world.dispose(scope);
    assert_eq!(world.live_nodes(), 0);
}
