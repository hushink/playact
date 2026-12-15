//! Parallel ticking of independent behavior trees.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use playact::parallel::ParallelRunner;
use playact::prelude::*;

fn tree(counter: Arc<AtomicUsize>) -> BehaviorTree<()> {
    BehaviorTreeBuilder::<()>::new("parallel")
        .action("count", move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
            Status::Success
        })
        .build()
        .expect("tree")
}

#[test]
fn runner_ticks_trees_and_preserves_order() {
    let counters: Vec<_> = (0..7).map(|_| Arc::new(AtomicUsize::new(0))).collect();
    let mut trees: Vec<BehaviorTree<()>> = counters
        .iter()
        .enumerate()
        .map(|(index, counter)| {
            if index % 2 == 0 {
                BehaviorTreeBuilder::<()>::new("even")
                    .action("count", {
                        let counter = Arc::clone(counter);
                        move |_| {
                            counter.fetch_add(1, Ordering::Relaxed);
                            Status::Success
                        }
                    })
                    .build()
                    .expect("tree")
            } else {
                BehaviorTreeBuilder::<()>::new("odd")
                    .action("fail", {
                        let counter = Arc::clone(counter);
                        move |_| {
                            counter.fetch_add(1, Ordering::Relaxed);
                            Status::Failure
                        }
                    })
                    .build()
                    .expect("tree")
            }
        })
        .collect();
    let mut worlds = vec![(); trees.len()];
    let mut items: Vec<(&mut BehaviorTree<()>, &mut ())> =
        trees.iter_mut().zip(worlds.iter_mut()).collect();

    let runner = ParallelRunner::new(3);
    let statuses = runner.tick_all(&mut items, Time::ZERO);
    assert_eq!(
        statuses,
        vec![
            Status::Success,
            Status::Failure,
            Status::Success,
            Status::Failure,
            Status::Success,
            Status::Failure,
            Status::Success
        ]
    );
    for counter in &counters {
        assert_eq!(counter.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn empty_and_sequential_paths_work() {
    let counter = Arc::new(AtomicUsize::new(0));
    let mut tree = tree(Arc::clone(&counter));
    let mut world = ();
    let mut items = vec![(&mut tree, &mut world)];
    let statuses = ParallelRunner::new(1).tick_all(&mut items, Time::ZERO);
    assert_eq!(statuses, vec![Status::Success]);
    assert_eq!(counter.load(Ordering::Relaxed), 1);

    let mut empty: Vec<(&mut BehaviorTree<()>, &mut ())> = Vec::new();
    assert!(
        ParallelRunner::new(4)
            .tick_all(&mut empty, Time::ZERO)
            .is_empty()
    );
}

struct Probe {
    active: AtomicUsize,
    peak: AtomicUsize,
}

fn probe_tree(_probe: Arc<Probe>) -> BehaviorTree<Arc<Probe>> {
    BehaviorTreeBuilder::<Arc<Probe>>::new("probe")
        .action("wait_peer", move |ctx| {
            let probe = ctx.world_ref();
            let now = probe.active.fetch_add(1, Ordering::SeqCst) + 1;
            probe.peak.fetch_max(now, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_millis(500);
            while probe.active.load(Ordering::SeqCst) < 2 {
                if Instant::now() >= deadline {
                    probe.active.fetch_sub(1, Ordering::SeqCst);
                    return Status::Failure;
                }
                std::thread::yield_now();
            }
            // Keep both threads active briefly so neither can miss the
            // other's overlap window.
            std::thread::sleep(Duration::from_millis(20));
            probe.active.fetch_sub(1, Ordering::SeqCst);
            Status::Success
        })
        .build()
        .expect("tree")
}

#[test]
fn runner_ticks_trees_concurrently() {
    let probe = Arc::new(Probe {
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let mut trees = [
        probe_tree(Arc::clone(&probe)),
        probe_tree(Arc::clone(&probe)),
    ];
    let mut worlds = [Arc::clone(&probe), Arc::clone(&probe)];
    let mut items: Vec<(&mut BehaviorTree<Arc<Probe>>, &mut Arc<Probe>)> =
        trees.iter_mut().zip(worlds.iter_mut()).collect();

    let statuses = ParallelRunner::new(2).tick_all(&mut items, Time::ZERO);
    assert_eq!(statuses, vec![Status::Success, Status::Success]);
    assert_eq!(probe.peak.load(Ordering::SeqCst), 2);
}
