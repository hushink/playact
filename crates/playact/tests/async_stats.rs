//! Background/asynchronous stats aggregation.

use std::time::Duration;

use playact::prelude::*;
use playact::stats::{AsyncStatsTracer, StatsTracer};

#[test]
fn async_stats_tracer_aggregates_events_on_a_worker_thread() {
    let async_tracer = AsyncStatsTracer::with_capacity(64);
    let handle = async_tracer.handle();
    let mut tree = BehaviorTreeBuilder::<()>::new("async_stats")
        .sequence(|b| {
            b.action("work", |_| Status::Success)
                .id("worker")
                .action("fail", |_| Status::Failure)
        })
        .id("root")
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(async_tracer)));
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    handle.flush();

    let stats = handle.stats();
    let worker = stats.node_by_id(&NodeId::new("worker")).expect("worker");
    assert_eq!(worker.ticks, 1);
    assert_eq!(worker.successes, 1);
    let root = stats.node_by_id(&NodeId::new("root")).expect("root");
    assert_eq!(root.ticks, 1);
    assert_eq!(root.failures, 1);
}

#[test]
fn async_stats_handle_reads_after_tree_is_dropped() {
    let async_tracer = AsyncStatsTracer::new();
    let handle = async_tracer.handle();
    {
        let mut tree = BehaviorTreeBuilder::<()>::new("dropped")
            .action("work", |_| Status::Success)
            .id("worker")
            .build()
            .expect("tree");
        tree.set_tracer(Some(Box::new(async_tracer)));
        let mut world = ();
        tree.tick(&mut world, Time::ZERO);
    }
    handle.flush();
    let stats: StatsTracer = handle.stats();
    assert_eq!(
        stats.node_by_id(&NodeId::new("worker")).map(|n| n.ticks),
        Some(1)
    );
    assert_eq!(handle.dropped_events(), 0);
}

#[test]
fn async_stats_tracer_is_send_and_can_be_installed_on_a_moved_tree() {
    let async_tracer = AsyncStatsTracer::new();
    let handle = async_tracer.handle();
    let mut tree = BehaviorTreeBuilder::<()>::new("threaded")
        .action("work", |_| Status::Success)
        .id("worker")
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(async_tracer)));
    let join = std::thread::spawn(move || {
        let mut world = ();
        tree.tick(&mut world, Time::ZERO);
        tree
    });
    let _tree = join.join().expect("thread");
    handle.flush();
    assert_eq!(
        handle
            .stats()
            .node_by_id(&NodeId::new("worker"))
            .map(|n| n.ticks),
        Some(1)
    );
    // Flush is idempotent after the worker has drained everything.
    let start = std::time::Instant::now();
    handle.flush();
    assert!(start.elapsed() < Duration::from_secs(2));
}
