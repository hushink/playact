//! `Status::Skipped` protocol semantics across composites and decorators.

use core::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use playact::prelude::*;

fn tick(tree: &mut BehaviorTree<()>, time: Time) -> Status {
    let mut world = ();
    tree.tick(&mut world, time)
}

#[test]
fn skipped_predicates_and_display() {
    assert!(Status::Skipped.is_skipped());
    assert!(!Status::Skipped.is_success());
    assert!(!Status::Skipped.is_failure());
    assert!(!Status::Skipped.is_running());
    assert!(!Status::Skipped.is_completed());
    assert!(Status::Skipped.is_terminal());
    assert!(Status::Success.is_completed());
    assert!(Status::Failure.is_completed());
    assert!(!Status::Running.is_completed());
    assert_eq!(Status::Skipped.to_string(), "Skipped");
}

#[test]
fn sequence_skips_children_and_succeeds_when_any_succeeds() {
    let mut tree = BehaviorTreeBuilder::<()>::new("seq")
        .sequence(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);
}

#[test]
fn sequence_all_skipped_returns_skipped() {
    let mut tree = BehaviorTreeBuilder::<()>::new("seq")
        .sequence(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
}

#[test]
fn sequence_still_fails_and_stops_on_failure() {
    let mut tree = BehaviorTreeBuilder::<()>::new("seq")
        .sequence(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("fail", |_| Status::Failure)
                .action("unreachable", |_| panic!("must not tick after failure"))
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Failure);
}

#[test]
fn reactive_sequence_handles_skipped() {
    let mut all_skipped = BehaviorTreeBuilder::<()>::new("reactive")
        .reactive_sequence(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);

    let mut mixed = BehaviorTreeBuilder::<()>::new("reactive")
        .reactive_sequence(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut mixed, Time::ZERO), Status::Success);
}

#[test]
fn selector_skips_and_tries_next_branch() {
    let mut tree = BehaviorTreeBuilder::<()>::new("selector")
        .selector(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);

    let mut all_skipped = BehaviorTreeBuilder::<()>::new("selector")
        .selector(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);

    let mut mixed_failure = BehaviorTreeBuilder::<()>::new("selector")
        .selector(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("fail", |_| Status::Failure)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut mixed_failure, Time::ZERO), Status::Failure);
}

#[test]
fn reactive_selector_skips_and_tries_next_branch() {
    let mut tree = BehaviorTreeBuilder::<()>::new("reactive")
        .reactive_selector(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);

    let mut all_skipped = BehaviorTreeBuilder::<()>::new("reactive")
        .reactive_selector(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);
}

#[test]
fn inverter_propagates_skipped() {
    let mut tree = BehaviorTreeBuilder::<()>::new("inverter")
        .inverter(|b| b.action("skip", |_| Status::Skipped))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
}

#[test]
fn always_decorators_ignore_skipped() {
    let mut succeed = BehaviorTreeBuilder::<()>::new("succeed")
        .always_succeed(|b| b.action("skip", |_| Status::Skipped))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut succeed, Time::ZERO), Status::Success);

    let mut fail = BehaviorTreeBuilder::<()>::new("fail")
        .always_fail(|b| b.action("skip", |_| Status::Skipped))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut fail, Time::ZERO), Status::Failure);
}

#[test]
fn repeat_and_retry_propagate_skipped_without_counting() {
    let mut repeat = BehaviorTreeBuilder::<()>::new("repeat")
        .repeat(NonZeroUsize::new(3).expect("nonzero"), |b| {
            b.action("skip", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(
        tick(&mut repeat, Time::from_millis(16, 16)),
        Status::Skipped
    );

    let mut retry = BehaviorTreeBuilder::<()>::new("retry")
        .retry(NonZeroUsize::new(3).expect("nonzero"), |b| {
            b.action("skip", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut retry, Time::from_millis(16, 16)), Status::Skipped);
}

#[test]
fn status_map_remaps_skipped_and_other_statuses() {
    let mut tree = BehaviorTreeBuilder::<()>::new("map")
        .status_map_with_skipped(
            Status::Success,
            Status::Failure,
            Status::Running,
            Status::Success,
            |b| b.action("skip", |_| Status::Skipped),
        )
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);
}

#[test]
fn parallel_handles_skipped_without_counting_as_failure() {
    let mut tree = BehaviorTreeBuilder::<()>::new("parallel")
        .parallel(Threshold::Any, Threshold::Any, |b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);

    let mut all_skipped = BehaviorTreeBuilder::<()>::new("parallel")
        .parallel(Threshold::Any, Threshold::Any, |b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);
}

#[test]
fn race_handles_skipped_without_winning() {
    let mut tree = BehaviorTreeBuilder::<()>::new("race")
        .race(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);

    let mut all_skipped = BehaviorTreeBuilder::<()>::new("race")
        .race(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);
}

#[test]
fn random_and_weighted_selectors_propagate_a_selected_skip() {
    let skipped = || Box::new(Action::<()>::new("skip", |_| Status::Skipped)) as BoxedNode<()>;
    let mut selector = BehaviorTreeBuilder::<()>::new("random")
        .raw(Box::new(RandomSelector::<()>::new(vec![skipped()], 42)))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut selector, Time::ZERO), Status::Skipped);

    let mut weighted = BehaviorTreeBuilder::<()>::new("weighted")
        .raw(Box::new(WeightedRandomSelector::<()>::new(
            vec![WeightedChild::new(1, skipped())],
            42,
        )))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut weighted, Time::ZERO), Status::Skipped);
}

#[test]
fn random_sequences_skip_children_and_all_skipped_is_skipped() {
    let skipped = || Box::new(Action::<()>::new("skip", |_| Status::Skipped)) as BoxedNode<()>;
    let success = || Box::new(Action::<()>::new("ok", |_| Status::Success)) as BoxedNode<()>;

    let mut mixed = BehaviorTreeBuilder::<()>::new("random_seq")
        .raw(Box::new(RandomSequence::<()>::new(
            vec![skipped(), success()],
            42,
        )))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut mixed, Time::ZERO), Status::Success);

    let mut all_skipped = BehaviorTreeBuilder::<()>::new("random_seq")
        .raw(Box::new(RandomSequence::<()>::new(
            vec![skipped(), skipped()],
            42,
        )))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut all_skipped, Time::ZERO), Status::Skipped);

    let mut weighted = BehaviorTreeBuilder::<()>::new("weighted_seq")
        .raw(Box::new(WeightedRandomSequence::<()>::new(
            vec![
                WeightedChild::new(1, skipped()),
                WeightedChild::new(1, skipped()),
            ],
            42,
        )))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut weighted, Time::ZERO), Status::Skipped);

    let mut weighted_mixed = BehaviorTreeBuilder::<()>::new("weighted_seq")
        .raw(Box::new(WeightedRandomSequence::<()>::new(
            vec![
                WeightedChild::new(1, skipped()),
                WeightedChild::new(1, success()),
            ],
            42,
        )))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut weighted_mixed, Time::ZERO), Status::Success);
}

#[test]
fn after_and_mem_parallel_handle_skipped() {
    let mut after = BehaviorTreeBuilder::<()>::new("after")
        .after(|b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut after, Time::ZERO), Status::Success);

    let mut after_all = BehaviorTreeBuilder::<()>::new("after")
        .after(|b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut after_all, Time::ZERO), Status::Skipped);

    let mut mem = BehaviorTreeBuilder::<()>::new("mem")
        .mem_parallel(Threshold::All, Threshold::Any, |b| {
            b.action("skip", |_| Status::Skipped)
                .action("ok", |_| Status::Success)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut mem, Time::ZERO), Status::Success);

    let mut mem_all = BehaviorTreeBuilder::<()>::new("mem")
        .mem_parallel(Threshold::All, Threshold::Any, |b| {
            b.action("skip1", |_| Status::Skipped)
                .action("skip2", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut mem_all, Time::ZERO), Status::Skipped);
}

#[test]
fn simple_parallel_propagates_main_skipped() {
    let main = Box::new(Action::<()>::new("main", |_| Status::Skipped)) as BoxedNode<()>;
    let mut tree = BehaviorTreeBuilder::<()>::new("simple")
        .raw(Box::new(SimpleParallel::<()>::new(main, None)))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
}

#[test]
fn run_once_does_not_cache_skipped() {
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_child = Arc::clone(&calls);
    let mut tree = BehaviorTreeBuilder::<()>::new("run_once")
        .run_once(|b| {
            b.action("step", move |_| {
                if calls_in_child.fetch_add(1, Ordering::Relaxed) == 0 {
                    Status::Skipped
                } else {
                    Status::Success
                }
            })
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
    assert_eq!(tick(&mut tree, Time::from_millis(16, 16)), Status::Success);
    assert_eq!(tick(&mut tree, Time::from_millis(32, 16)), Status::Success);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[test]
fn limiter_throttle_and_cooldown_ignore_skipped_quota_and_triggers() {
    let mut limiter = BehaviorTreeBuilder::<()>::new("limiter")
        .limiter(NonZeroUsize::new(1).expect("nonzero"), |b| {
            b.action("skip", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut limiter, Time::ZERO), Status::Skipped);
    assert_eq!(
        tick(&mut limiter, Time::from_millis(16, 16)),
        Status::Skipped
    );

    let mut throttle = BehaviorTreeBuilder::<()>::new("throttle")
        .throttle(
            core::time::Duration::from_millis(100),
            NonZeroUsize::new(1).expect("nonzero"),
            |b| b.action("skip", |_| Status::Skipped),
        )
        .build()
        .expect("tree");
    assert_eq!(tick(&mut throttle, Time::ZERO), Status::Skipped);
    assert_eq!(
        tick(&mut throttle, Time::from_millis(16, 16)),
        Status::Skipped
    );

    let mut cooldown = BehaviorTreeBuilder::<()>::new("cooldown")
        .cooldown_on_any(core::time::Duration::from_millis(100), |b| {
            b.action("skip", |_| Status::Skipped)
        })
        .build()
        .expect("tree");
    assert_eq!(tick(&mut cooldown, Time::ZERO), Status::Skipped);
    assert_eq!(
        tick(&mut cooldown, Time::from_millis(16, 16)),
        Status::Skipped
    );
}

#[test]
fn stats_record_skipped_status() {
    let stats = StatsTracer::new();
    let mut tree = BehaviorTreeBuilder::<()>::new("stats")
        .action("skip", |_| Status::Skipped)
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(stats.clone())));
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
    let node = &stats.nodes()[0].1;
    assert_eq!(node.skipped, 1);
    assert_eq!(node.last_status, Some(Status::Skipped));
    let metrics = stats.render_prometheus();
    assert!(metrics.contains("playact_node_skipped_total"));
    assert!(metrics.contains("status=\"skipped\""));
}

#[cfg(feature = "std")]
mod async_skipped {
    use super::*;

    struct FixedTask(Status);
    impl AsyncTask for FixedTask {
        fn poll(&mut self) -> Status {
            self.0
        }
        fn cancel(&mut self) {}
    }

    fn step(status: Status) -> AsyncTaskStarter<()> {
        AsyncTaskStarter::new(move |_: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
            Box::new(FixedTask(status))
        })
    }

    #[test]
    fn async_action_and_timeout_propagate_skipped() {
        let mut action = BehaviorTreeBuilder::<()>::new("action")
            .async_action("skip", |_| Box::new(FixedTask(Status::Skipped)))
            .build()
            .expect("tree");
        assert_eq!(tick(&mut action, Time::ZERO), Status::Skipped);

        let mut timeout = BehaviorTreeBuilder::<()>::new("timeout")
            .async_timeout(
                core::time::Duration::from_millis(100),
                step(Status::Skipped),
            )
            .build()
            .expect("tree");
        assert_eq!(tick(&mut timeout, Time::ZERO), Status::Skipped);
    }

    #[test]
    fn async_sequence_and_fallback_skip_steps() {
        let mut seq = BehaviorTreeBuilder::<()>::new("seq")
            .async_sequence(vec![step(Status::Skipped), step(Status::Success)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut seq, Time::ZERO), Status::Success);

        let mut seq_all = BehaviorTreeBuilder::<()>::new("seq_all")
            .async_sequence(vec![step(Status::Skipped), step(Status::Skipped)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut seq_all, Time::ZERO), Status::Skipped);

        let mut fb = BehaviorTreeBuilder::<()>::new("fb")
            .async_fallback(vec![step(Status::Skipped), step(Status::Success)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut fb, Time::ZERO), Status::Success);

        let mut fb_all = BehaviorTreeBuilder::<()>::new("fb_all")
            .async_fallback(vec![step(Status::Skipped), step(Status::Skipped)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut fb_all, Time::ZERO), Status::Skipped);

        let mut fb_mixed = BehaviorTreeBuilder::<()>::new("fb_mixed")
            .async_fallback(vec![step(Status::Failure), step(Status::Skipped)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut fb_mixed, Time::ZERO), Status::Failure);
    }

    #[test]
    fn async_parallel_and_race_handle_skipped() {
        let mut parallel = BehaviorTreeBuilder::<()>::new("parallel")
            .async_parallel_with_thresholds(
                Threshold::Any,
                Threshold::Any,
                vec![step(Status::Skipped), step(Status::Success)],
            )
            .build()
            .expect("tree");
        assert_eq!(tick(&mut parallel, Time::ZERO), Status::Success);

        let mut parallel_all = BehaviorTreeBuilder::<()>::new("parallel_all")
            .async_parallel(vec![step(Status::Skipped), step(Status::Skipped)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut parallel_all, Time::ZERO), Status::Skipped);

        let mut race = BehaviorTreeBuilder::<()>::new("race")
            .async_race(vec![step(Status::Skipped), step(Status::Success)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut race, Time::ZERO), Status::Success);

        let mut race_all = BehaviorTreeBuilder::<()>::new("race_all")
            .async_race(vec![step(Status::Skipped), step(Status::Skipped)])
            .build()
            .expect("tree");
        assert_eq!(tick(&mut race_all, Time::ZERO), Status::Skipped);
    }
}

#[cfg(feature = "config")]
#[test]
fn config_status_map_remaps_skipped() {
    use playact::config::{NodeRegistry, TreeSpec};

    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("skip_action", |_| |_: &mut Context<'_, ()>| Status::Skipped)
        .expect("action");
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"status_map","skipped":"success","child":{"type":"action","name":"skip_action"}}}"#,
    )
    .expect("parse");
    let mut tree = spec.build(&registry).expect("build");
    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);
}
