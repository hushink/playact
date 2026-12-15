//! Batch 2 nodes: predicate/event observers, delayed/backoff/once decorators,
//! simple parallel, and utility curves/weights.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use playact::prelude::*;

static EVENTS: EventKey<u32> = EventKey::new("test.batch2.events");
static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch2.bus");

#[test]
fn on_condition_change_aborts_running_child_when_predicate_flips() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let mut tree = BehaviorTreeBuilder::<i32>::new("observe")
        .on_condition_change(
            |ctx| *ctx.world_ref() > 0,
            move |b| {
                b.raw(Box::new(
                    Action::new("hold", |_| Status::Running).with_abort(move |_| {
                        aborts_in_child.fetch_add(1, Ordering::Relaxed);
                    }),
                ))
            },
        )
        .build()
        .expect("tree");
    let mut world = 0;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(aborts.load(Ordering::Relaxed), 0);
    world = 1;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    // Next activation records the new predicate value and runs the child again.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
}

#[test]
fn on_event_and_on_broadcast_event_interrupt_running_child() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let mut event_tree = BehaviorTreeBuilder::<()>::new("on_event")
        .on_event(EVENTS, move |b| {
            b.raw(Box::new(
                Action::new("hold", |_| Status::Running).with_abort(move |_| {
                    aborts_in_child.fetch_add(1, Ordering::Relaxed);
                }),
            ))
        })
        .build()
        .expect("on_event tree");
    let mut world = ();
    assert_eq!(event_tree.tick(&mut world, Time::ZERO), Status::Running);
    EVENTS.push(
        &mut Context::new(&mut world, event_tree.blackboard_mut(), Time::ZERO),
        3_u32,
    );
    assert_eq!(event_tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    // The event was consumed and the next tick re-arms the child.
    assert_eq!(event_tree.tick(&mut world, Time::ZERO), Status::Running);

    let aborts_a = Arc::new(AtomicU32::new(0));
    let aborts_b = Arc::new(AtomicU32::new(0));
    let a_in = Arc::clone(&aborts_a);
    let b_in = Arc::clone(&aborts_b);
    let make = |counter: Arc<AtomicU32>| {
        BehaviorTreeBuilder::<()>::new("on_broadcast")
            .on_broadcast_event(BUS, move |b| {
                b.raw(Box::new(
                    Action::new("hold", |_| Status::Running).with_abort(move |_| {
                        counter.fetch_add(1, Ordering::Relaxed);
                    }),
                ))
            })
            .build()
            .expect("on_broadcast tree")
    };
    let mut sub_a = make(a_in);
    let mut sub_b = make(b_in);
    let mut publisher = BehaviorTreeBuilder::<()>::new("publish")
        .publish_broadcast_event("publish", BUS, 7_u32)
        .build()
        .expect("publisher");
    let shared = SharedBlackboard::new();
    assert_eq!(
        shared.tick(&mut sub_a, &mut world, Time::ZERO),
        Status::Running
    );
    assert_eq!(
        shared.tick(&mut sub_b, &mut world, Time::ZERO),
        Status::Running
    );
    assert_eq!(
        shared.tick(&mut publisher, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.tick(&mut sub_a, &mut world, Time::ZERO),
        Status::Failure
    );
    assert_eq!(
        shared.tick(&mut sub_b, &mut world, Time::ZERO),
        Status::Failure
    );
    assert_eq!(aborts_a.load(Ordering::Relaxed), 1);
    assert_eq!(aborts_b.load(Ordering::Relaxed), 1);
}

#[test]
fn delay_waits_virtual_time_and_reports_deadline() {
    let mut tree = BehaviorTreeBuilder::<u32>::new("delay")
        .delay(Duration::from_millis(100), |b| {
            b.action("run", |ctx| {
                *ctx.world() += 1;
                Status::Success
            })
        })
        .build()
        .expect("tree");
    let mut world = 0;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(world, 0);
    assert_eq!(tree.wake_hint().deadline, Some(Duration::from_millis(100)));
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(50, 50)),
        Status::Running
    );
    assert_eq!(world, 0);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 50)),
        Status::Success
    );
    assert_eq!(world, 1);
    // A later tick starts a new delayed activation.
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 0)),
        Status::Running
    );
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(200, 100)),
        Status::Success
    );
    assert_eq!(world, 2);
}

#[test]
fn retry_backoff_waits_between_attempts_and_exhausts_attempts() {
    let mut tree = BehaviorTreeBuilder::<Vec<u32>>::new("retry")
        .retry_backoff(
            core::num::NonZeroUsize::new(3).expect("nonzero"),
            Duration::from_millis(100),
            Duration::from_millis(400),
            |b| {
                b.action("flaky", |ctx| {
                    ctx.world().push(1);
                    if ctx.world().len() < 3 {
                        Status::Failure
                    } else {
                        Status::Success
                    }
                })
            },
        )
        .build()
        .expect("tree");
    let mut world = Vec::new();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(world.len(), 1);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(50, 50)),
        Status::Running
    );
    assert_eq!(world.len(), 1);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 100)),
        Status::Running
    );
    assert_eq!(world.len(), 2);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(250, 150)),
        Status::Running
    );
    assert_eq!(world.len(), 2);
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(300, 200)),
        Status::Success
    );
    assert_eq!(world.len(), 3);

    let mut failing = BehaviorTreeBuilder::<u32>::new("failing")
        .retry_backoff(
            core::num::NonZeroUsize::new(2).expect("nonzero"),
            Duration::from_millis(10),
            Duration::from_millis(20),
            |b| {
                b.action("fail", |ctx| {
                    *ctx.world() += 1;
                    Status::Failure
                })
            },
        )
        .build()
        .expect("tree");
    let mut count = 0;
    assert_eq!(failing.tick(&mut count, Time::ZERO), Status::Running);
    assert_eq!(count, 1);
    assert_eq!(
        failing.tick(&mut count, Time::from_millis(10, 10)),
        Status::Failure
    );
    assert_eq!(count, 2);
}

#[test]
fn run_once_caches_terminal_status_until_reset() {
    let mut tree = BehaviorTreeBuilder::<u32>::new("once")
        .run_once(|b| {
            b.action("inc", |ctx| {
                *ctx.world() += 1;
                Status::Success
            })
        })
        .build()
        .expect("tree");
    let mut world = 0;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(world, 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(world, 1);
    tree.reset();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(world, 2);
}

#[test]
fn simple_parallel_runs_background_until_main_finishes() {
    let background_ticks = Arc::new(AtomicU32::new(0));
    let background_aborts = Arc::new(AtomicU32::new(0));
    let ticks_in = Arc::clone(&background_ticks);
    let aborts_in = Arc::clone(&background_aborts);
    let main = Box::new(Action::new("main", |ctx: &mut Context<'_, u32>| {
        *ctx.world() += 1;
        if *ctx.world() < 2 {
            Status::Running
        } else {
            Status::Success
        }
    })) as BoxedNode<u32>;
    let background = Box::new(
        Action::new("background", move |_| {
            ticks_in.fetch_add(1, Ordering::Relaxed);
            Status::Running
        })
        .with_abort(move |_| {
            aborts_in.fetch_add(1, Ordering::Relaxed);
        }),
    ) as BoxedNode<u32>;
    let mut tree = BehaviorTreeBuilder::<u32>::new("simple")
        .simple_parallel(main, Some(background))
        .build()
        .expect("tree");
    let mut world = 0;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(world, 1);
    assert_eq!(background_ticks.load(Ordering::Relaxed), 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(world, 2);
    assert_eq!(background_ticks.load(Ordering::Relaxed), 1);
    assert_eq!(background_aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn utility_curves_and_weights_affect_selection() {
    let mut tree = UtilitySelector::new(vec![
        UtilityChild::new(
            |_: &Context<'_, Vec<u32>>| 0.9,
            Box::new(Action::new("curved", |ctx: &mut Context<'_, Vec<u32>>| {
                ctx.world().push(2);
                Status::Success
            })) as BoxedNode<Vec<u32>>,
        )
        .with_curve(UtilityCurve::Quadratic)
        .with_weight(2.0),
        UtilityChild::new(
            |_: &Context<'_, Vec<u32>>| 1.0,
            Box::new(Action::new("plain", |ctx: &mut Context<'_, Vec<u32>>| {
                ctx.world().push(1);
                Status::Success
            })) as BoxedNode<Vec<u32>>,
        ),
    ]);
    let mut world = Vec::new();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(tree.tick(&mut ctx), Status::Success);
    assert_eq!(world, vec![2], "0.9^2 * 2.0 > 1.0");

    let mut zero = UtilitySelector::new(vec![
        UtilityChild::new(
            |_: &Context<'_, Vec<u32>>| 1.0,
            Box::new(Action::new("zero", |ctx: &mut Context<'_, Vec<u32>>| {
                ctx.world().push(3);
                Status::Success
            })) as BoxedNode<Vec<u32>>,
        )
        .with_weight(0.0),
        UtilityChild::new(
            |_: &Context<'_, Vec<u32>>| 0.2,
            Box::new(Action::new(
                "positive",
                |ctx: &mut Context<'_, Vec<u32>>| {
                    ctx.world().push(4);
                    Status::Success
                },
            )) as BoxedNode<Vec<u32>>,
        ),
    ]);
    world.clear();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(zero.tick(&mut ctx), Status::Success);
    assert_eq!(world, vec![4]);

    assert_eq!(UtilityCurve::Linear.evaluate(0.5), 0.5);
    assert_eq!(UtilityCurve::Quadratic.evaluate(0.5), 0.25);
    assert_eq!(UtilityCurve::InverseQuadratic.evaluate(0.5), 0.75);
    assert_eq!(UtilityCurve::SmoothStep.evaluate(0.5), 0.5);
    assert_eq!(UtilityCurve::Linear.evaluate(f32::NAN), 0.0);
    assert_eq!(UtilityCurve::Linear.evaluate(2.0), 1.0);
}

#[cfg(feature = "config")]
mod config {
    use super::*;
    use playact::config::{NodeRegistry, TreeSpec};

    static CFG_EVENT: EventKey<u32> = EventKey::new("test.batch2.config.event");
    static CFG_BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch2.config.bus");

    #[test]
    fn config_observers_delay_retry_run_once_and_simple_parallel_build() {
        let observe_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"on_condition_change","condition":"flag","child":{"type":"always_running"}}}"#,
        )
        .expect("parse observe");
        let mut registry = NodeRegistry::<bool>::new();
        registry
            .predicate::<()>("flag", |_| |ctx: &Context<'_, bool>| *ctx.world_ref())
            .expect("predicate");
        let mut observer = observe_spec.build(&registry).expect("observe tree");
        let mut flag = false;
        assert_eq!(observer.tick(&mut flag, Time::ZERO), Status::Running);
        flag = true;
        assert_eq!(observer.tick(&mut flag, Time::ZERO), Status::Failure);

        let mut registry = NodeRegistry::<()>::new();
        registry.event_key(CFG_EVENT).expect("event");
        registry.broadcast_event_key(CFG_BUS).expect("bus");
        let event_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"on_event","event":"test.batch2.config.event","child":{"type":"always_running"}}}"#,
        )
        .expect("parse event");
        let mut event_tree = event_spec.build(&registry).expect("event tree");
        let mut world = ();
        assert_eq!(event_tree.tick(&mut world, Time::ZERO), Status::Running);
        CFG_EVENT.push(
            &mut Context::new(&mut world, event_tree.blackboard_mut(), Time::ZERO),
            1_u32,
        );
        assert_eq!(event_tree.tick(&mut world, Time::ZERO), Status::Failure);

        let broadcast_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"on_broadcast_event","event":"test.batch2.config.bus","child":{"type":"always_running"}}}"#,
        )
        .expect("parse broadcast");
        let publish_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"publish_broadcast_event","event":"test.batch2.config.bus","value":1}}"#,
        )
        .expect("parse publish");
        let mut watcher = broadcast_spec.build(&registry).expect("watcher");
        let mut publisher = publish_spec.build(&registry).expect("publisher");
        let shared = SharedBlackboard::new();
        assert_eq!(
            shared.tick(&mut watcher, &mut world, Time::ZERO),
            Status::Running
        );
        assert_eq!(
            shared.tick(&mut publisher, &mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(
            shared.tick(&mut watcher, &mut world, Time::ZERO),
            Status::Failure
        );

        let registry = NodeRegistry::<()>::new();
        let delay_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"delay","duration_ms":100,"child":{"type":"succeed"}}}"#,
        )
        .expect("parse delay");
        let mut delay_tree = delay_spec.build(&registry).expect("delay tree");
        assert_eq!(delay_tree.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(
            delay_tree.tick(&mut world, Time::from_millis(100, 100)),
            Status::Success
        );

        let retry_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"retry_backoff","max_attempts":2,"initial_delay_ms":10,"child":{"type":"fail"}}}"#,
        )
        .expect("parse retry");
        let mut retry_tree = retry_spec.build(&registry).expect("retry tree");
        assert_eq!(retry_tree.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(
            retry_tree.tick(&mut world, Time::from_millis(10, 10)),
            Status::Failure
        );

        let once_spec =
            TreeSpec::from_json_str(r#"{"root":{"type":"run_once","child":{"type":"succeed"}}}"#)
                .expect("parse once");
        let mut once_tree = once_spec.build(&registry).expect("once tree");
        assert_eq!(once_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(once_tree.tick(&mut world, Time::ZERO), Status::Success);

        let simple_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"simple_parallel","main":{"type":"succeed"},"background":{"type":"always_running"}}}"#,
        )
        .expect("parse simple");
        let mut simple_tree = simple_spec.build(&registry).expect("simple tree");
        assert_eq!(simple_tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn config_utility_curve_and_weight_select_branch() {
        let mut registry = NodeRegistry::<Vec<u32>>::new();
        registry
            .score::<()>("half", |_| |_: &Context<'_, Vec<u32>>| 0.5)
            .expect("score");
        registry
            .score::<()>("low", |_| |_: &Context<'_, Vec<u32>>| 0.4)
            .expect("score");
        registry
            .action::<()>("a", |_| {
                |ctx: &mut Context<'_, Vec<u32>>| {
                    ctx.world().push(1);
                    Status::Success
                }
            })
            .expect("action a");
        registry
            .action::<()>("b", |_| {
                |ctx: &mut Context<'_, Vec<u32>>| {
                    ctx.world().push(2);
                    Status::Success
                }
            })
            .expect("action b");
        let spec = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "utility_selector",
                "branches": [
                  {"score": "half", "curve": "quadratic", "weight": 2.0, "child": {"type": "action", "name": "a"}},
                  {"score": "low", "child": {"type": "action", "name": "b"}}
                ]
              }
            }"#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("tree");
        let mut world = Vec::new();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(world, vec![1], "0.5^2 * 2.0 = 0.5 beats 0.4");
    }
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;

    #[test]
    fn bt_macro_supports_batch2_nodes() {
        let mut observer = bt!(
            (),
            "macro_observe",
            on_condition_change(|_ctx: &Context<'_, ()>| true) {
                succeed(),
            }
        )
        .expect("observer");
        let mut world = ();
        assert_eq!(observer.tick(&mut world, Time::ZERO), Status::Success);

        let mut event = bt!((), "macro_on_event", on_event(EVENTS) { succeed() }).expect("event");
        assert_eq!(event.tick(&mut world, Time::ZERO), Status::Success);

        let mut broadcast = bt!((), "macro_on_broadcast", on_broadcast_event(BUS) { succeed() })
            .expect("broadcast");
        assert_eq!(broadcast.tick(&mut world, Time::ZERO), Status::Success);

        let mut delay_tree =
            bt!((), "macro_delay", delay(Duration::from_millis(10)) { succeed() }).expect("delay");
        assert_eq!(delay_tree.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(
            delay_tree.tick(&mut world, Time::from_millis(10, 10)),
            Status::Success
        );

        let mut retry_tree = bt!(
            (),
            "macro_retry",
            retry_backoff(
                core::num::NonZeroUsize::new(2).expect("nonzero"),
                Duration::from_millis(5),
                Duration::from_millis(10)
            ) {
                succeed(),
            }
        )
        .expect("retry");
        assert_eq!(retry_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut once_tree = bt!((), "macro_once", run_once { succeed() }).expect("once");
        assert_eq!(once_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut simple_tree = bt!(
            (),
            "macro_simple",
            simple_parallel(
                Box::new(Succeed::<()>::new()) as BoxedNode<()>,
                Some(Box::new(AlwaysRunning::<()>::new()) as BoxedNode<()>)
            )
        )
        .expect("simple");
        assert_eq!(simple_tree.tick(&mut world, Time::ZERO), Status::Success);
    }
}
