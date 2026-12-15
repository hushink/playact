//! Deterministic RNG injection and per-instance seed derivation.

use std::sync::{Arc, Mutex};

use playact::prelude::*;
use playact::random::derive_seed;

#[test]
fn derive_seed_is_deterministic_and_distinct_per_index() {
    assert_eq!(derive_seed(42, 0), derive_seed(42, 0));
    assert_ne!(derive_seed(42, 0), derive_seed(42, 1));
    assert_ne!(derive_seed(42, 1), derive_seed(43, 1));
    assert_ne!(derive_seed(0, 0), 0);
}

fn probability_statuses(seed: Option<u64>, ticks: usize) -> Vec<Status> {
    let mut tree = BehaviorTreeBuilder::<()>::new("probability")
        .probability(0.5, 0, |b| b.action("ok", |_| Status::Success))
        .build()
        .expect("tree");
    if let Some(seed) = seed {
        tree.reseed(seed);
    }
    let mut world = ();
    (0..ticks).map(|_| tree.tick(&mut world, Time::ZERO)).collect()
}

#[test]
fn tree_reseed_makes_random_nodes_deterministic_per_instance() {
    let first = probability_statuses(Some(7), 64);
    let second = probability_statuses(Some(7), 64);
    assert_eq!(first, second);
    let other = probability_statuses(Some(8), 64);
    assert_ne!(first, other, "different seeds must diverge");
    assert!(first.contains(&Status::Success));
    assert!(first.contains(&Status::Failure));
}

#[test]
fn reseed_resets_an_ongoing_random_stream() {
    let before = probability_statuses(Some(11), 16);
    let mut tree = BehaviorTreeBuilder::<()>::new("probability")
        .probability(0.5, 0, |b| b.action("ok", |_| Status::Success))
        .build()
        .expect("tree");
    tree.reseed(11);
    let mut world = ();
    let mut stream = Vec::new();
    for _ in 0..24 {
        stream.push(tree.tick(&mut world, Time::ZERO));
    }
    tree.reseed(11);
    let restarted: Vec<Status> = (0..16)
        .map(|_| tree.tick(&mut world, Time::ZERO))
        .collect();
    assert_eq!(restarted, before);

    // with_seed is the builder-style equivalent.
    let tree_with_seed = BehaviorTreeBuilder::<()>::new("probability")
        .probability(0.5, 0, |b| b.action("ok", |_| Status::Success))
        .build()
        .expect("tree")
        .with_seed(11);
    let mut tree_with_seed = tree_with_seed;
    let expected: Vec<Status> = (0..16)
        .map(|_| tree_with_seed.tick(&mut world, Time::ZERO))
        .collect();
    assert_eq!(expected, before);
    let _ = stream;
}

#[derive(Clone)]
struct Trace(Arc<Mutex<Vec<&'static str>>>);

fn random_selector_tree(trace: Trace) -> BehaviorTree<()> {
    let mut children: Vec<BoxedNode<()>> = Vec::new();
    for name in ["a", "b", "c"] {
        let trace = trace.clone();
        children.push(Box::new(Action::new(name, move |_| {
            trace.0.lock().expect("lock").push(name);
            Status::Success
        })));
    }
    BehaviorTree::new(Box::new(RandomSelector::new(children, 0)))
}

fn random_selector_sequence(seed: Option<u64>, ticks: usize) -> Vec<&'static str> {
    let trace = Trace(Arc::new(Mutex::new(Vec::new())));
    let mut tree = random_selector_tree(trace.clone());
    if let Some(seed) = seed {
        tree.reseed(seed);
    }
    let mut world = ();
    for _ in 0..ticks {
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }
    let values = trace.0.lock().expect("lock").clone();
    values
}

#[test]
fn composite_random_nodes_receive_derived_instance_seeds() {
    let first = random_selector_sequence(Some(1), 40);
    let second = random_selector_sequence(Some(1), 40);
    assert_eq!(first, second);
    let other = random_selector_sequence(Some(2), 40);
    assert_ne!(first, other);
}

#[test]
fn services_are_reseeded_with_the_tree() {
    fn run(seed: u64) -> Vec<&'static str> {
        let trace = Trace(Arc::new(Mutex::new(Vec::new())));
        let mut tree = BehaviorTreeBuilder::<()>::new("service_reseed")
            .action("root", |_| Status::Success)
            .build()
            .expect("tree");
        tree.add_service(random_selector_tree(trace.clone()).into_root());
        tree.reseed(seed);
        let mut world = ();
        for _ in 0..20 {
            tree.tick(&mut world, Time::ZERO);
        }
        let values = trace.0.lock().expect("lock").clone();
        values
    }

    let first = run(5);
    assert_eq!(first, run(5));
    assert_ne!(first, run(6));
}
