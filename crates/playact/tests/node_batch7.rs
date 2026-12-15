//! Batch 7: async thresholds/race/timeout, any-broadcast observers, and
//! filtered blackboard listeners.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use playact::blackboard::BlackboardChange;
use playact::prelude::*;

static BUS_A: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch7.bus_a");
static BUS_B: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch7.bus_b");
static WATCH: Key<u32> = Key::new("test.batch7.watch");
static OTHER: Key<u32> = Key::new("test.batch7.other");
static SAME_NAME_U64: Key<u64> = Key::new("test.batch7.watch");

struct ScriptedTask {
    remaining: u32,
    result: Status,
    cancels: Arc<AtomicU32>,
}

impl AsyncTask for ScriptedTask {
    fn poll(&mut self) -> Status {
        if self.remaining == 0 {
            self.result
        } else {
            self.remaining -= 1;
            Status::Running
        }
    }

    fn cancel(&mut self) {
        self.cancels.fetch_add(1, Ordering::Relaxed);
    }
}

struct FlagTask {
    ready: Arc<AtomicBool>,
    cancels: Arc<AtomicU32>,
}

impl AsyncTask for FlagTask {
    fn poll(&mut self) -> Status {
        if self.ready.load(Ordering::SeqCst) {
            Status::Success
        } else {
            Status::Running
        }
    }

    fn cancel(&mut self) {
        self.cancels.fetch_add(1, Ordering::Relaxed);
    }

    fn is_event_driven(&self) -> bool {
        true
    }
}

fn step(
    remaining: u32,
    result: Status,
    cancels: Arc<AtomicU32>,
    starts: Option<Arc<AtomicU32>>,
) -> AsyncTaskStarter<()> {
    AsyncTaskStarter::new(move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
        if let Some(starts) = &starts {
            starts.fetch_add(1, Ordering::Relaxed);
        }
        Box::new(ScriptedTask {
            remaining,
            result,
            cancels: Arc::clone(&cancels),
        })
    })
}

#[test]
fn async_parallel_thresholds_accumulate_and_cancel_remaining_tasks() {
    let cancels = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_parallel_thresholds")
        .async_parallel_with_thresholds(
            Threshold::AtLeast(NonZeroUsize::new(1).expect("nonzero")),
            Threshold::AtLeast(NonZeroUsize::new(2).expect("nonzero")),
            vec![
                step(1, Status::Success, Arc::clone(&cancels), None),
                step(5, Status::Success, Arc::clone(&cancels), None),
            ],
        )
        .build()
        .expect("threshold parallel");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(cancels.load(Ordering::Relaxed), 1);

    let cancels = Arc::new(AtomicU32::new(0));
    let mut failure_wins = BehaviorTreeBuilder::<()>::new("async_parallel_failure")
        .async_parallel_with_thresholds(
            Threshold::AtLeast(NonZeroUsize::new(1).expect("nonzero")),
            Threshold::AtLeast(NonZeroUsize::new(1).expect("nonzero")),
            vec![
                step(0, Status::Failure, Arc::clone(&cancels), None),
                step(0, Status::Success, Arc::clone(&cancels), None),
            ],
        )
        .build()
        .expect("failure parallel");
    assert_eq!(failure_wins.tick(&mut world, Time::ZERO), Status::Failure);

    let invalid = BehaviorTreeBuilder::<()>::new("bad_async_threshold")
        .async_parallel_with_thresholds(
            Threshold::AtLeast(NonZeroUsize::new(2).expect("nonzero")),
            Threshold::Any,
            vec![step(0, Status::Success, Arc::new(AtomicU32::new(0)), None)],
        )
        .build()
        .err()
        .expect("invalid threshold");
    assert!(matches!(
        invalid,
        BuildError::InvalidSuccessThreshold { .. }
    ));
}

#[test]
fn async_race_returns_first_terminal_task_and_cancels_others() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts_a = Arc::new(AtomicU32::new(0));
    let starts_b = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_race")
        .async_race(vec![
            step(
                3,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_a)),
            ),
            step(
                1,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_b)),
            ),
        ])
        .build()
        .expect("async race");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_a.load(Ordering::Relaxed), 1);
    assert_eq!(starts_b.load(Ordering::Relaxed), 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(cancels.load(Ordering::Relaxed), 1);
    // Fresh activation starts both tasks again.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_a.load(Ordering::Relaxed), 2);
    assert_eq!(starts_b.load(Ordering::Relaxed), 2);

    let mut empty = BehaviorTreeBuilder::<()>::new("async_race_empty")
        .async_race(Vec::new())
        .build()
        .expect("empty race");
    assert_eq!(empty.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn async_timeout_cancels_slow_tasks_and_reports_event_driven_hints() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_timeout")
        .async_timeout(
            Duration::from_millis(100),
            step(
                10,
                Status::Failure,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts)),
            ),
        )
        .build()
        .expect("async timeout");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert!(tree.wake_hint().poll);
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(50, 50)),
        Status::Running
    );
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 50)),
        Status::Failure
    );
    assert_eq!(cancels.load(Ordering::Relaxed), 1);

    let mut fast = BehaviorTreeBuilder::<()>::new("async_timeout_fast")
        .async_timeout(
            Duration::from_millis(100),
            step(0, Status::Success, Arc::clone(&cancels), None),
        )
        .build()
        .expect("fast timeout");
    assert_eq!(fast.tick(&mut world, Time::ZERO), Status::Success);

    let zero_starts = Arc::new(AtomicU32::new(0));
    let mut zero = BehaviorTreeBuilder::<()>::new("async_timeout_zero")
        .async_timeout(
            Duration::ZERO,
            step(
                0,
                Status::Success,
                Arc::clone(&cancels),
                Some(zero_starts.clone()),
            ),
        )
        .build()
        .expect("zero timeout");
    assert_eq!(zero.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(zero_starts.load(Ordering::Relaxed), 0);

    let ready = Arc::new(AtomicBool::new(false));
    let cancels = Arc::new(AtomicU32::new(0));
    let ready_in = Arc::clone(&ready);
    let cancels_in = Arc::clone(&cancels);
    let mut event_driven = BehaviorTreeBuilder::<()>::new("async_timeout_event")
        .async_timeout(
            Duration::from_millis(100),
            AsyncTaskStarter::new(move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
                Box::new(FlagTask {
                    ready: Arc::clone(&ready_in),
                    cancels: Arc::clone(&cancels_in),
                })
            }),
        )
        .build()
        .expect("event timeout");
    assert_eq!(event_driven.tick(&mut world, Time::ZERO), Status::Running);
    let hint = event_driven.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);
    assert_eq!(hint.deadline, Some(Duration::from_millis(100)));
    assert_eq!(
        event_driven.tick(&mut world, Time::from_millis(100, 100)),
        Status::Failure
    );
    assert_eq!(cancels.load(Ordering::Relaxed), 1);
    ready.store(true, Ordering::SeqCst);
    assert_eq!(event_driven.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn async_timeout_snapshot_preserves_the_start_deadline() {
    let make = || {
        let cancels = Arc::new(AtomicU32::new(0));
        BehaviorTreeBuilder::<()>::new("async_timeout_snapshot")
            .async_timeout(
                Duration::from_millis(100),
                step(5, Status::Success, cancels, None),
            )
            .build()
            .expect("timeout tree")
    };
    let mut original = make();
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();
    let mut restored = make();
    restored.restore(&snapshot).expect("restore timeout");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(50, 50)),
        Status::Running
    );
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 50)),
        Status::Failure
    );
}

#[test]
fn on_any_broadcast_event_interrupts_running_child_and_rearms() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in = Arc::clone(&aborts);
    let mut tree = BehaviorTreeBuilder::<()>::new("on_any_broadcast")
        .on_any_broadcast_event(vec![BUS_A, BUS_B], move |b| {
            b.raw(Box::new(
                Action::new("hold", |_| Status::Running).with_abort(move |_| {
                    aborts_in.fetch_add(1, Ordering::Relaxed);
                }),
            ))
        })
        .build()
        .expect("on any broadcast");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(aborts.load(Ordering::Relaxed), 0);
    BUS_B.publish(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        3_u32,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
}

#[test]
fn blackboard_listener_filters_by_key_type_and_predicate() {
    let mut board = Blackboard::new();
    let watched = Arc::new(AtomicU32::new(0));
    let watched_in = Arc::clone(&watched);
    let id = board.on_change_key(&WATCH, move |_| {
        watched_in.fetch_add(1, Ordering::Relaxed);
    });

    board.set(&OTHER, 1_u32);
    assert_eq!(watched.load(Ordering::Relaxed), 0);
    board.set(&WATCH, 1_u32);
    assert_eq!(watched.load(Ordering::Relaxed), 1);
    board.set(&SAME_NAME_U64, 1_u64);
    assert_eq!(watched.load(Ordering::Relaxed), 1);
    board.remove(&WATCH);
    assert_eq!(watched.load(Ordering::Relaxed), 2);
    board.clear();
    assert_eq!(watched.load(Ordering::Relaxed), 3);
    board.remove_listener(id);
    board.set(&WATCH, 2_u32);
    assert_eq!(watched.load(Ordering::Relaxed), 3);

    let filtered = Arc::new(AtomicU32::new(0));
    let filtered_in = Arc::clone(&filtered);
    let id = board.on_change_where(
        |change| matches!(change, BlackboardChange::Set { key, .. } if *key == OTHER.name()),
        move |_| {
            filtered_in.fetch_add(1, Ordering::Relaxed);
        },
    );
    board.set(&WATCH, 3_u32);
    assert_eq!(filtered.load(Ordering::Relaxed), 0);
    board.set(&OTHER, 2_u32);
    assert_eq!(filtered.load(Ordering::Relaxed), 1);
    board.remove(&OTHER);
    assert_eq!(filtered.load(Ordering::Relaxed), 1);
    assert!(board.remove_listener(id));
    board.set(&OTHER, 3_u32);
    assert_eq!(filtered.load(Ordering::Relaxed), 1);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_in = Arc::clone(&seen);
    board.on_change(move |change| {
        seen_in.lock().expect("seen lock").push(change.clone());
    });
    board.set(&WATCH, 4_u32);
    assert_eq!(seen.lock().expect("seen lock").len(), 1);
}

#[cfg(feature = "config")]
mod config {
    use super::*;
    use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};

    static CFG_BUS_A: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch7.config.bus_a");
    static CFG_BUS_B: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch7.config.bus_b");

    #[test]
    fn config_async_thresholds_race_timeout_and_on_any_broadcast() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .async_task::<u32>("ok_after", |remaining| {
                move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
                    Box::new(ScriptedTask {
                        remaining,
                        result: Status::Success,
                        cancels: Arc::new(AtomicU32::new(0)),
                    })
                }
            })
            .expect("ok task");
        registry
            .async_task::<()>("fail_now", |_| {
                |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
                    Box::new(ScriptedTask {
                        remaining: 0,
                        result: Status::Failure,
                        cancels: Arc::new(AtomicU32::new(0)),
                    })
                }
            })
            .expect("fail task");
        registry.broadcast_event_key(CFG_BUS_A).expect("bus a");
        registry.broadcast_event_key(CFG_BUS_B).expect("bus b");

        let mut world = ();
        let parallel = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "async_parallel",
                "success": {"at_least": 1},
                "tasks": [
                  {"task": "ok_after", "params": 1},
                  {"task": "ok_after", "params": 5}
                ]
              }
            }"#,
        )
        .expect("parse threshold parallel");
        let mut parallel = parallel.build(&registry).expect("threshold parallel");
        assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Success);

        let race = TreeSpec::from_json_str(
            r#"{"root":{"type":"async_race","tasks":[{"task":"fail_now"},{"task":"ok_after","params":0}]}}"#,
        )
        .expect("parse race");
        let mut race = race.build(&registry).expect("race");
        assert_eq!(race.tick(&mut world, Time::ZERO), Status::Failure);

        let timeout = TreeSpec::from_json_str(
            r#"{"root":{"type":"async_timeout","duration_ms":50,"task":{"task":"ok_after","params":5}}}"#,
        )
        .expect("parse timeout");
        let mut timeout = timeout.build(&registry).expect("timeout");
        assert_eq!(timeout.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(
            timeout.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );

        let on_any = TreeSpec::from_json_str(
            r#"{"root":{"type":"on_any_broadcast_event","events":["test.batch7.config.bus_a","test.batch7.config.bus_b"],"child":{"type":"always_running"}}}"#,
        )
        .expect("parse on any");
        let mut observer = on_any.build(&registry).expect("on any");
        assert_eq!(observer.tick(&mut world, Time::ZERO), Status::Running);
        let publisher = TreeSpec::from_json_str(
            r#"{"root":{"type":"publish_broadcast_event","event":"test.batch7.config.bus_b","value":1}}"#,
        )
        .expect("parse publish");
        let mut publisher = publisher.build(&registry).expect("publisher");
        let shared = SharedBlackboard::new();
        assert_eq!(
            shared.tick(&mut publisher, &mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(
            shared.tick(&mut observer, &mut world, Time::ZERO),
            Status::Failure
        );

        let bad = TreeSpec::from_json_str(
            r#"{"root":{"type":"async_parallel","success":{"at_least":2},"tasks":[{"task":"ok_after","params":0}]}}"#,
        )
        .expect("parse bad threshold");
        let error = bad.build(&registry).err().expect("bad threshold");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidThreshold(_)
        ));
    }
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;

    #[test]
    fn bt_macro_supports_batch7_nodes() {
        let mut world = ();
        let mut parallel = playact::bt!(
            (),
            "macro_async_parallel_thresholds",
            async_parallel_with_thresholds(
                Threshold::Any,
                Threshold::Any,
                vec![step(0, Status::Success, Arc::new(AtomicU32::new(0)), None)]
            )
        )
        .expect("macro threshold parallel");
        assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Success);

        let mut race = playact::bt!(
            (),
            "macro_async_race",
            async_race(vec![
                step(2, Status::Success, Arc::new(AtomicU32::new(0)), None),
                step(1, Status::Success, Arc::new(AtomicU32::new(0)), None),
            ])
        )
        .expect("macro race");
        assert_eq!(race.tick(&mut world, Time::ZERO), Status::Running);

        let mut timeout = playact::bt!(
            (),
            "macro_async_timeout",
            async_timeout(
                Duration::from_millis(10),
                step(0, Status::Success, Arc::new(AtomicU32::new(0)), None)
            )
        )
        .expect("macro timeout");
        assert_eq!(timeout.tick(&mut world, Time::ZERO), Status::Success);

        let mut observer = playact::bt!(
            (),
            "macro_on_any",
            on_any_broadcast_event(vec![BUS_A, BUS_B]) { succeed() }
        )
        .expect("macro on any");
        assert_eq!(observer.tick(&mut world, Time::ZERO), Status::Success);
    }
}
