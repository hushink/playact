//! Node precondition semantics aligned with BehaviorTree.CPP 4.x.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use playact::prelude::*;

fn tick(tree: &mut BehaviorTree<()>, world: &mut (), time: Time) -> Status {
    tree.tick(world, time)
}

#[test]
fn skip_if_and_only_if_skip_the_child_without_ticking_it() {
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_child = Arc::clone(&calls);
    let mut tree = BehaviorTreeBuilder::<()>::new("skip_if")
        .skip_if(
            |_| true,
            |b| {
                b.action("child", move |_| {
                    calls_in_child.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })
            },
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Skipped);
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let mut tree = BehaviorTreeBuilder::<()>::new("only_if")
        .only_if(|_| false, |b| b.action("child", |_| Status::Success))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Skipped);

    let mut tree = BehaviorTreeBuilder::<()>::new("only_if_true")
        .only_if(|_| true, |b| b.action("child", |_| Status::Success))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Success);
}

#[test]
fn failure_if_and_success_if_short_circuit_in_bt_cpp_order() {
    let mut tree = BehaviorTreeBuilder::<()>::new("failure_if")
        .failure_if(|_| true, |b| b.action("child", |_| Status::Success))
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Failure);

    // failure_if is evaluated before skip_if / success_if.
    let mut ordered = BehaviorTreeBuilder::<()>::new("ordered")
        .failure_if(|_| true, |b| b.action("child", |_| Status::Success))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut ordered, &mut world, Time::ZERO), Status::Failure);

    let mut tree = BehaviorTreeBuilder::<()>::new("success_if")
        .success_if(|_| true, |b| b.action("child", |_| Status::Skipped))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Success);

    // Within one Preconditions value: failure_if runs before success_if/skip_if.
    let pre = Preconditions::<()>::new()
        .skip_if(|_| true)
        .success_if(|_| true)
        .failure_if(|_| true);
    let mut tree = BehaviorTreeBuilder::<()>::new("order")
        .precondition(pre, |b| b.action("child", |_| Status::Success))
        .build()
        .expect("tree");
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Failure);
}

#[test]
fn while_true_aborts_a_running_child_when_it_turns_false() {
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in_predicate = Arc::clone(&alive);
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_child = Arc::clone(&calls);
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let hold = playact::Action::<()>::new("hold", move |_| {
        calls_in_child.fetch_add(1, Ordering::Relaxed);
        Status::Running
    })
    .with_abort(move |_| {
        aborts_in_child.fetch_add(1, Ordering::Relaxed);
    });
    let mut tree = BehaviorTreeBuilder::<()>::new("while_true")
        .while_true(
            move |_| alive_in_predicate.load(Ordering::Relaxed),
            |b| b.raw(Box::new(hold)),
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Running);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    alive.store(false, Ordering::Relaxed);
    assert_eq!(
        tick(&mut tree, &mut world, Time::from_millis(16, 16)),
        Status::Skipped
    );
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn on_start_runs_once_before_the_first_child_tick_per_activation() {
    let starts = Arc::new(AtomicU32::new(0));
    let starts_in_hook = Arc::clone(&starts);
    let mut tree = BehaviorTreeBuilder::<()>::new("on_start")
        .precondition(
            Preconditions::<()>::new().on_start(move |_| {
                starts_in_hook.fetch_add(1, Ordering::Relaxed);
                Status::Success
            }),
            |b| b.action("run", |_| Status::Running),
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Running);
    assert_eq!(
        tick(&mut tree, &mut world, Time::from_millis(16, 16)),
        Status::Running
    );
    assert_eq!(starts.load(Ordering::Relaxed), 1);
}

#[test]
fn skipping_prevents_child_side_effects_but_running_precondition_uses_real_false() {
    let called = Arc::new(AtomicBool::new(false));
    let called_inside = Arc::clone(&called);
    let mut tree = BehaviorTreeBuilder::<()>::new("complex")
        .sequence(|b| {
            b.precondition(
                Preconditions::<()>::new()
                    .failure_if(|_| false)
                    .skip_if(|_| false)
                    .only_if(|_| true)
                    .while_true(|_| true),
                |b| {
                    b.action("child", move |_| {
                        called_inside.store(true, Ordering::Relaxed);
                        Status::Success
                    })
                },
            )
        })
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Success);
    assert!(called.load(Ordering::Relaxed));
}

#[test]
fn precondition_wrapper_is_transparent_in_describe() {
    let tree = BehaviorTreeBuilder::<()>::new("transparent")
        .skip_if(|_| false, |b| b.action("inner", |_| Status::Success))
        .build()
        .expect("tree");
    let description = tree.describe();
    assert_eq!(description.name, "inner");
    assert_eq!(description.kind, Kind::Action);
}

#[test]
fn preconditioned_snapshot_restores_running_state() {
    let mut original = BehaviorTreeBuilder::<()>::new("snapshot")
        .while_true(|_| true, |b| b.action("hold", |_| Status::Running))
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut original, &mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();
    let mut restored = BehaviorTreeBuilder::<()>::new("snapshot")
        .while_true(|_| true, |b| b.action("hold", |_| Status::Running))
        .build()
        .expect("tree");
    restored.restore(&snapshot).expect("restore");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(16, 16)),
        Status::Running
    );
}

#[test]
fn while_true_false_at_start_skips_the_child() {
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_child = Arc::clone(&calls);
    let mut tree = BehaviorTreeBuilder::<()>::new("while_true")
        .while_true(
            |_| false,
            |b| {
                b.action("child", move |_| {
                    calls_in_child.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })
            },
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Skipped);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn on_start_failure_or_skip_prevents_the_child_tick() {
    let calls = Arc::new(AtomicU32::new(0));
    for hook_status in [Status::Failure, Status::Skipped] {
        let calls_in_child = Arc::clone(&calls);
        let mut tree = BehaviorTreeBuilder::<()>::new("on_start")
            .precondition(
                Preconditions::<()>::new().on_start(move |_| hook_status),
                |b| {
                    b.action("child", move |_| {
                        calls_in_child.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    })
                },
            )
            .build()
            .expect("tree");
        let mut world = ();
        assert_eq!(tick(&mut tree, &mut world, Time::ZERO), hook_status);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn abort_and_reset_clear_precondition_running_state() {
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in_predicate = Arc::clone(&alive);
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_child = Arc::clone(&calls);
    let mut tree = BehaviorTreeBuilder::<()>::new("abort")
        .while_true(
            move |_| alive_in_predicate.load(Ordering::Relaxed),
            |b| {
                b.action("hold", move |_| {
                    calls_in_child.fetch_add(1, Ordering::Relaxed);
                    Status::Running
                })
            },
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Running);
    tree.abort(&mut world, Time::from_millis(16, 16));
    alive.store(false, Ordering::Relaxed);
    assert_eq!(
        tick(&mut tree, &mut world, Time::from_millis(32, 16)),
        Status::Skipped
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[cfg(feature = "trace-record")]
#[test]
fn precondition_is_transparent_in_traces_and_while_abort_has_reason() {
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in_predicate = Arc::clone(&alive);
    let mut tree = BehaviorTreeBuilder::<()>::new("trace")
        .sequence(|b| {
            b.action("first", |_| Status::Success).while_true(
                move |_| alive_in_predicate.load(Ordering::Relaxed),
                |b| b.action("second", |_| Status::Running),
            )
        })
        .build()
        .expect("tree");
    let recorder = TraceRecorder::new();
    tree.set_tracer(Some(Box::new(recorder.clone())));
    let mut world = ();
    assert_eq!(tick(&mut tree, &mut world, Time::ZERO), Status::Running);
    alive.store(false, Ordering::Relaxed);
    assert_eq!(
        tick(&mut tree, &mut world, Time::from_millis(16, 16)),
        Status::Success
    );
    let records = recorder.records();
    let second_enter = records
        .iter()
        .find_map(|record| match record {
            TraceRecord::Enter { name, path, .. } if name == "second" => Some(path.clone()),
            _ => None,
        })
        .expect("second enter");
    assert_eq!(second_enter, vec![1]);
    assert!(records.iter().any(|record| matches!(
        record,
        TraceRecord::Exit {
            name,
            status: Status::Skipped,
            ..
        } if name == "second"
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        TraceRecord::Abort {
            reason: AbortReason::Precondition,
            ..
        }
    )));
}

#[cfg(feature = "macros")]
#[test]
fn macro_supports_precondition_keywords() {
    let mut tree = playact::bt!((), "macro_precondition", skip_if(|_| true) {
        action("child", |_| Status::Success)
    })
    .expect("tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Skipped);

    let mut tree = playact::bt!((), "macro_precondition_value", precondition(
        Preconditions::new().only_if(|_| false)
    ) {
        action("child", |_| Status::Success)
    })
    .expect("tree");
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Skipped);
}

#[cfg(feature = "config")]
mod config_preconditions {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use playact::config::{NodeRegistry, TreeSpec};
    use playact::prelude::*;

    static HP: Key<i32> = Key::new("test.precondition.hp");
    static MARK: Key<u32> = Key::new("test.precondition.mark");

    fn registry(calls: Arc<AtomicU32>) -> NodeRegistry<()> {
        let mut registry = NodeRegistry::<()>::new();
        registry.expr_key(HP).expect("expr key");
        registry
            .action::<()>("act", move |_| {
                let calls = Arc::clone(&calls);
                move |_: &mut Context<'_, ()>| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                }
            })
            .expect("action");
        registry
            .action::<()>("mark", |_| {
                |ctx: &mut Context<'_, ()>| {
                    ctx.blackboard().set(&MARK, 7_u32);
                    Status::Success
                }
            })
            .expect("mark action");
        registry
            .predicate::<()>("always_skip", |_| |_: &Context<'_, ()>| true)
            .expect("predicate");
        registry
    }

    fn tick(tree: &mut BehaviorTree<()>, world: &mut ()) -> Status {
        tree.tick(world, Time::ZERO)
    }

    #[test]
    fn config_precondition_expression_and_registered_predicate() {
        let calls = Arc::new(AtomicU32::new(0));
        let registry = registry(Arc::clone(&calls));
        let spec = TreeSpec::from_json_str(
            r#"
            {
              "root": {
                "type": "preconditioned",
                "skip_if": "test.precondition.hp < 30",
                "child": {"type": "action", "name": "act"}
              }
            }
            "#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        tree.blackboard_mut().set(&HP, 10);
        assert_eq!(tick(&mut tree, &mut world), Status::Skipped);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        tree.blackboard_mut().set(&HP, 50);
        assert_eq!(tick(&mut tree, &mut world), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let registered = TreeSpec::from_json_str(
            r#"
            {
              "root": {
                "type": "preconditioned",
                "skip_if": {"condition": "always_skip"},
                "child": {"type": "action", "name": "act"}
              }
            }
            "#,
        )
        .expect("parse registered spec");
        let mut tree = registered.build(&registry).expect("build registered");
        assert_eq!(tick(&mut tree, &mut world), Status::Skipped);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn config_precondition_on_start_runs_script_or_registered_action() {
        let calls = Arc::new(AtomicU32::new(0));
        let registry = registry(Arc::clone(&calls));
        let spec = TreeSpec::from_json_str(
            r#"
            {
              "root": {
                "type": "preconditioned",
                "on_start": {"action": "mark"},
                "child": {"type": "action", "name": "act"}
              }
            }
            "#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        assert_eq!(tick(&mut tree, &mut world), Status::Success);
        assert_eq!(tree.blackboard().get(&MARK), Some(&7));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn config_precondition_reports_build_errors_with_paths() {
        let calls = Arc::new(AtomicU32::new(0));
        let registry = registry(calls);
        let wrong_type = TreeSpec::from_json_str(
            r#"{"root":{"type":"preconditioned","only_if":"1 + 2","child":{"type":"succeed"}}}"#,
        )
        .expect("parse spec");
        let error = wrong_type.build(&registry).err().expect("wrong type error");
        assert!(
            error.to_string().contains("only_if"),
            "expected path, got {error}"
        );

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"preconditioned","skip_if":{"condition":"missing"},"child":{"type":"succeed"}}}"#,
        )
        .expect("parse spec");
        let error = unknown
            .build(&registry)
            .err()
            .expect("unknown predicate error");
        assert!(
            error.to_string().contains("skip_if"),
            "expected path, got {error}"
        );
    }

    #[test]
    fn config_precondition_eval_error_fails_closed_and_reports_the_error() {
        let calls = Arc::new(AtomicU32::new(0));
        let registry = registry(calls);
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"preconditioned","skip_if":"test.precondition.hp < 30","child":{"type":"action","name":"act"}}}"#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let stats = StatsTracer::new();
        tree.set_tracer(Some(Box::new(stats.clone())));
        let mut world = ();
        assert_eq!(tick(&mut tree, &mut world), Status::Failure);
        assert!(
            stats.nodes().iter().any(|(_, node)| node.errors > 0),
            "evaluation error must be reported"
        );
    }
}
