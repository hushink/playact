//! Batch 3 nodes: After, entry/exit hooks, status mapping, cooldown triggers,
//! wait-for-any events, command emission, and expression scripts.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use playact::expr::{ExprKeySpec, compile_script};
use playact::prelude::*;

static EVENTS_A: EventKey<u32> = EventKey::new("test.batch3.events_a");
static EVENTS_B: EventKey<u32> = EventKey::new("test.batch3.events_b");
static COMMANDS: Key<CommandBuffer<u32>> = Key::new("test.batch3.commands");
static HP: Key<i32> = Key::new("test.batch3.hp");
static LOW: Key<bool> = Key::new("test.batch3.low");

#[derive(Default)]
struct AfterWorld {
    first: u32,
    second: u32,
    second_done: bool,
}

#[test]
fn after_succeeds_in_order_and_fails_when_a_later_child_finishes_first() {
    let mut tree = BehaviorTreeBuilder::<AfterWorld>::new("after")
        .after(|b| {
            b.action("first", |ctx| {
                ctx.world().first += 1;
                Status::Success
            })
            .action("second", |ctx| {
                ctx.world().second += 1;
                if ctx.world().second_done {
                    Status::Success
                } else {
                    Status::Running
                }
            })
        })
        .build()
        .expect("after tree");
    let mut world = AfterWorld::default();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!((world.first, world.second), (1, 1));

    world.second_done = true;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        (world.first, world.second),
        (1, 2),
        "first already succeeded and is not reticked"
    );

    // A fresh activation runs all children again.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!((world.first, world.second), (2, 3));

    let slow_aborts = Arc::new(AtomicU32::new(0));
    let aborts_in = Arc::clone(&slow_aborts);
    let mut out_of_order = BehaviorTreeBuilder::<()>::new("after_ooo")
        .after(|b| {
            b.raw(Box::new(
                Action::new("slow", |_| Status::Running).with_abort(move |_| {
                    aborts_in.fetch_add(1, Ordering::Relaxed);
                }),
            ))
            .action("fast", |_| Status::Success)
        })
        .build()
        .expect("after out of order");
    assert_eq!(out_of_order.tick(&mut (), Time::ZERO), Status::Failure);
    assert_eq!(slow_aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn after_resumes_from_snapshot() {
    let make = || {
        BehaviorTreeBuilder::<AfterWorld>::new("after_snapshot")
            .after(|b| {
                b.action("first", |ctx| {
                    ctx.world().first += 1;
                    Status::Success
                })
                .action("second", |ctx| {
                    ctx.world().second += 1;
                    if ctx.world().second_done {
                        Status::Success
                    } else {
                        Status::Running
                    }
                })
            })
            .build()
            .expect("after tree")
    };

    let mut original = make();
    let mut world = AfterWorld::default();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!((world.first, world.second), (1, 1));
    let snapshot = original.snapshot();

    let mut restored = make();
    let mut restored_world = AfterWorld {
        first: 0,
        second: 0,
        second_done: true,
    };
    restored.restore(&snapshot).expect("restore");
    assert_eq!(
        restored.tick(&mut restored_world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        (restored_world.first, restored_world.second),
        (0, 1),
        "restored node continues after the first child"
    );
}

#[derive(Default)]
struct EntryWorld {
    entries: u32,
    child: u32,
}

#[test]
fn entry_action_runs_once_per_activation_including_running_entries() {
    let mut tree = BehaviorTreeBuilder::<EntryWorld>::new("entry")
        .entry_action(
            |ctx| {
                ctx.world().entries += 1;
                Status::Success
            },
            |b| {
                b.action("work", |ctx| {
                    ctx.world().child += 1;
                    if ctx.world().child >= 2 {
                        Status::Success
                    } else {
                        Status::Running
                    }
                })
            },
        )
        .build()
        .expect("entry tree");
    let mut world = EntryWorld::default();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!((world.entries, world.child), (1, 1));
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!((world.entries, world.child), (1, 2));
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!((world.entries, world.child), (2, 3));

    let mut failing = BehaviorTreeBuilder::<EntryWorld>::new("entry_fail")
        .entry_action(
            |ctx| {
                ctx.world().entries += 1;
                Status::Failure
            },
            |b| {
                b.action("never", |ctx| {
                    ctx.world().child += 1;
                    Status::Success
                })
            },
        )
        .build()
        .expect("entry failure tree");
    let mut world = EntryWorld::default();
    assert_eq!(failing.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!((world.entries, world.child), (1, 0));
    assert_eq!(failing.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!((world.entries, world.child), (2, 0));

    let mut pending = BehaviorTreeBuilder::<EntryWorld>::new("entry_running")
        .entry_action(
            |ctx| {
                ctx.world().entries += 1;
                if ctx.world().entries < 2 {
                    Status::Running
                } else {
                    Status::Success
                }
            },
            |b| {
                b.action("work", |ctx| {
                    ctx.world().child += 1;
                    Status::Success
                })
            },
        )
        .build()
        .expect("entry running tree");
    let mut world = EntryWorld::default();
    assert_eq!(pending.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!((world.entries, world.child), (1, 0));
    assert_eq!(pending.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!((world.entries, world.child), (2, 1));
}

#[derive(Default)]
struct ExitWorld {
    exits: u32,
    child: u32,
}

#[test]
fn exit_action_runs_on_terminal_and_abort_but_not_twice() {
    let mut tree = BehaviorTreeBuilder::<ExitWorld>::new("exit")
        .exit_action(
            |ctx| {
                ctx.world().exits += 1;
                Status::Success
            },
            |b| {
                b.action("work", |ctx| {
                    ctx.world().child += 1;
                    if ctx.world().child < 2 {
                        Status::Running
                    } else {
                        Status::Success
                    }
                })
            },
        )
        .build()
        .expect("exit tree");
    let mut world = ExitWorld::default();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!((world.exits, world.child), (0, 1));
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!((world.exits, world.child), (1, 2));

    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in = Arc::clone(&aborts);
    let mut abort_tree = BehaviorTreeBuilder::<ExitWorld>::new("exit_abort")
        .exit_action(
            |ctx| {
                ctx.world().exits += 1;
                Status::Success
            },
            |b| {
                b.raw(Box::new(
                    Action::new("hold", |_| Status::Running).with_abort(move |_| {
                        aborts_in.fetch_add(1, Ordering::Relaxed);
                    }),
                ))
            },
        )
        .build()
        .expect("exit abort tree");
    let mut world = ExitWorld::default();
    assert_eq!(abort_tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(world.exits, 0);
    abort_tree.abort(&mut world, Time::ZERO);
    assert_eq!(world.exits, 1);
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    abort_tree.abort(&mut world, Time::ZERO);
    assert_eq!(world.exits, 1, "inactive node does not rerun exit");
}

#[test]
fn status_map_remaps_each_status_and_aborts_mapped_running_children() {
    let mut success_to_failure = BehaviorTreeBuilder::<()>::new("map")
        .status_map(Status::Failure, Status::Failure, Status::Running, |b| {
            b.action("ok", |_| Status::Success)
        })
        .build()
        .expect("map tree");
    assert_eq!(
        success_to_failure.tick(&mut (), Time::ZERO),
        Status::Failure
    );

    let mut failure_to_success = BehaviorTreeBuilder::<()>::new("map")
        .status_map(Status::Success, Status::Success, Status::Running, |b| {
            b.action("fail", |_| Status::Failure)
        })
        .build()
        .expect("map tree");
    assert_eq!(
        failure_to_success.tick(&mut (), Time::ZERO),
        Status::Success
    );

    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in = Arc::clone(&aborts);
    let mut running_to_success = BehaviorTreeBuilder::<()>::new("map")
        .status_map(Status::Success, Status::Failure, Status::Success, |b| {
            b.raw(Box::new(
                Action::new("hold", |_| Status::Running).with_abort(move |_| {
                    aborts_in.fetch_add(1, Ordering::Relaxed);
                }),
            ))
        })
        .build()
        .expect("map tree");
    assert_eq!(
        running_to_success.tick(&mut (), Time::ZERO),
        Status::Success
    );
    assert_eq!(aborts.load(Ordering::Relaxed), 1);

    let mapped = StatusMap::new(Box::new(Action::<()>::new("ok", |_| Status::Success)))
        .map_success(Status::Running)
        .map_failure(Status::Failure)
        .map_running(Status::Running);
    let mut mapped = mapped;
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(mapped.tick(&mut ctx), Status::Running);
    assert_eq!(mapped.kind(), Kind::StatusMap);
}

#[test]
fn cooldown_trigger_variants_gate_on_the_configured_status() {
    let mut failure_tree = BehaviorTreeBuilder::<u32>::new("cd_fail")
        .cooldown_on_failure(Duration::from_millis(100), |b| {
            b.action("fail", |ctx| {
                *ctx.world() += 1;
                Status::Failure
            })
        })
        .build()
        .expect("failure cooldown");
    let mut world = 0;
    assert_eq!(failure_tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(world, 1);
    assert_eq!(
        failure_tree.tick(&mut world, Time::from_millis(50, 50)),
        Status::Failure
    );
    assert_eq!(world, 1);
    assert_eq!(
        failure_tree.tick(&mut world, Time::from_millis(100, 50)),
        Status::Failure
    );
    assert_eq!(world, 2);

    struct AnyWorld {
        calls: u32,
        succeed: bool,
    }
    let mut any_tree = BehaviorTreeBuilder::<AnyWorld>::new("cd_any")
        .cooldown_on_any(Duration::from_millis(100), |b| {
            b.action("work", |ctx| {
                ctx.world().calls += 1;
                if ctx.world().succeed {
                    Status::Success
                } else {
                    Status::Running
                }
            })
        })
        .build()
        .expect("any cooldown");
    let mut any_world = AnyWorld {
        calls: 0,
        succeed: false,
    };
    assert_eq!(any_tree.tick(&mut any_world, Time::ZERO), Status::Running);
    assert_eq!(any_tree.tick(&mut any_world, Time::ZERO), Status::Running);
    assert_eq!(any_world.calls, 2, "running does not start cooldown");
    any_world.succeed = true;
    assert_eq!(
        any_tree.tick(&mut any_world, Time::from_millis(10, 10)),
        Status::Success
    );
    assert_eq!(any_world.calls, 3);
    assert_eq!(
        any_tree.tick(&mut any_world, Time::from_millis(50, 40)),
        Status::Failure
    );
    assert_eq!(any_world.calls, 3);
    assert_eq!(
        any_tree.tick(&mut any_world, Time::from_millis(110, 60)),
        Status::Success
    );
    assert_eq!(any_world.calls, 4);
}

#[test]
fn wait_for_any_event_consumes_the_first_available_queue() {
    let mut tree = BehaviorTreeBuilder::<()>::new("wait_any")
        .wait_for_any_event(vec![EVENTS_A, EVENTS_B])
        .build()
        .expect("wait any");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert!(tree.wake_hint().on_event);

    EVENTS_B.push(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        2_u32,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);

    EVENTS_A.push(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        1_u32,
    );
    EVENTS_B.push(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        3_u32,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
}

#[test]
fn emit_command_pushes_cloned_commands_to_a_blackboard_buffer() {
    let mut tree = BehaviorTreeBuilder::<()>::new("emit_command")
        .emit_command("command", &COMMANDS, 7_u32)
        .build()
        .expect("emit command tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        tree.blackboard()
            .get(&COMMANDS)
            .map(CommandBuffer::as_slice),
        Some([7_u32].as_slice())
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        tree.blackboard()
            .get(&COMMANDS)
            .map(CommandBuffer::as_slice),
        Some([7_u32, 7_u32].as_slice())
    );
}

#[test]
fn expr_script_executes_statements_in_order_in_one_transaction() {
    let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(HP), Arc::new(LOW)];
    let script = compile_script(
        "test.batch3.hp = test.batch3.hp - 3; test.batch3.low = test.batch3.hp < 10;",
        &keys,
    )
    .expect("compile script");
    assert_eq!(script.statement_count(), 2);
    assert!(script.source().contains("test.batch3.low"));

    let mut tree = BehaviorTreeBuilder::<()>::new("expr_script")
        .expr_script("script", script)
        .build()
        .expect("script tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 10);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&HP), Some(&7));
    assert_eq!(tree.blackboard().get(&LOW), Some(&true));

    let failing = compile_script(
        "test.batch3.low = test.batch3.hp < 20; test.batch3.hp = \"nope\";",
        &keys,
    );
    assert!(failing.is_err(), "type mismatch must fail compilation");

    let unknown = compile_script("missing = 1;", &keys);
    assert!(unknown.is_err());

    let malformed = compile_script("test.batch3.hp = 1", &keys);
    assert!(malformed.is_ok(), "trailing semicolon is optional");
    let empty = compile_script("   ", &keys);
    assert!(empty.is_err());

    // Runtime conversion failure stops later statements and returns Failure.
    let runtime_keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(TINY), Arc::new(HP)];
    let fallible = compile_script(
        "test.batch3.tiny = test.batch3.hp; test.batch3.hp = 1;",
        &runtime_keys,
    )
    .expect("compile fallible script");
    let mut fallible_tree = BehaviorTreeBuilder::<()>::new("expr_script")
        .expr_script("script", fallible)
        .build()
        .expect("fallible script tree");
    fallible_tree.blackboard_mut().set(&HP, -1);
    assert_eq!(fallible_tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(
        fallible_tree.blackboard().get(&HP),
        Some(&-1),
        "later statements must not run after an error"
    );
    assert_eq!(fallible_tree.blackboard().get(&TINY), None);
    fallible_tree.blackboard_mut().set(&HP, 5);
    assert_eq!(fallible_tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(fallible_tree.blackboard().get(&TINY), Some(&5));
    assert_eq!(fallible_tree.blackboard().get(&HP), Some(&1));
}

static TINY: Key<u8> = Key::new("test.batch3.tiny");

#[cfg(feature = "config")]
mod config {
    use super::*;
    use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};

    static CFG_EVENT_A: EventKey<u32> = EventKey::new("test.batch3.config.event_a");
    static CFG_EVENT_B: EventKey<u32> = EventKey::new("test.batch3.config.event_b");
    static CFG_EVENT_TEXT: EventKey<String> = EventKey::new("test.batch3.config.event_text");
    static CFG_COMMANDS: Key<CommandBuffer<u32>> = Key::new("test.batch3.config.commands");
    static CFG_HP: Key<i64> = Key::new("test.batch3.config.hp");

    #[test]
    fn config_after_entry_exit_and_status_map_build() {
        let registry = NodeRegistry::<()>::new();
        let after = TreeSpec::from_json_str(
            r#"{"root":{"type":"after","children":[{"type":"succeed"},{"type":"succeed"}]}}"#,
        )
        .expect("parse after");
        let mut after_tree = after.build(&registry).expect("after tree");
        assert_eq!(after_tree.tick(&mut (), Time::ZERO), Status::Success);

        let mut registry = NodeRegistry::<u32>::new();
        registry
            .action::<()>("enter", |_| {
                |ctx: &mut Context<'_, u32>| {
                    *ctx.world() += 1;
                    Status::Success
                }
            })
            .expect("enter action");
        registry
            .action::<()>("leave", |_| {
                |ctx: &mut Context<'_, u32>| {
                    *ctx.world() += 10;
                    Status::Success
                }
            })
            .expect("leave action");
        let entry = TreeSpec::from_json_str(
            r#"{"root":{"type":"entry_action","action":"enter","child":{"type":"succeed"}}}"#,
        )
        .expect("parse entry");
        let mut entry_tree = entry.build(&registry).expect("entry tree");
        let mut world = 0_u32;
        assert_eq!(entry_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(world, 1);

        let exit = TreeSpec::from_json_str(
            r#"{"root":{"type":"exit_action","action":"leave","child":{"type":"succeed"}}}"#,
        )
        .expect("parse exit");
        let mut exit_tree = exit.build(&registry).expect("exit tree");
        world = 0;
        assert_eq!(exit_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(world, 10);

        let registry = NodeRegistry::<()>::new();
        let mapped = TreeSpec::from_json_str(
            r#"{"root":{"type":"status_map","success":"failure","child":{"type":"succeed"}}}"#,
        )
        .expect("parse status map");
        let mut mapped_tree = mapped.build(&registry).expect("status map tree");
        assert_eq!(mapped_tree.tick(&mut (), Time::ZERO), Status::Failure);
    }

    #[test]
    fn config_cooldown_trigger_variants() {
        let registry = NodeRegistry::<u32>::new();
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"cooldown","duration_ms":100,"trigger":"failure","child":{"type":"action","name":"work"}}}"#,
        )
        .expect("parse cooldown");
        let mut registry = registry;
        registry
            .action::<()>("work", |_| {
                |ctx: &mut Context<'_, u32>| {
                    *ctx.world() += 1;
                    Status::Failure
                }
            })
            .expect("work action");
        let mut tree = spec.build(&registry).expect("cooldown tree");
        let mut world = 0;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );
        assert_eq!(world, 1);
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(100, 50)),
            Status::Failure
        );
        assert_eq!(world, 2);
    }

    #[test]
    fn config_wait_for_any_event_and_type_mismatch() {
        let mut registry = NodeRegistry::<()>::new();
        registry.event_key(CFG_EVENT_A).expect("event a");
        registry.event_key(CFG_EVENT_B).expect("event b");
        registry.event_key(CFG_EVENT_TEXT).expect("event text");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_event","events":["test.batch3.config.event_a","test.batch3.config.event_b"]}}"#,
        )
        .expect("parse wait any");
        let mut tree = spec.build(&registry).expect("wait any tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
        CFG_EVENT_B.push(
            &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
            5_u32,
        );
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let mismatch = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_event","events":["test.batch3.config.event_a","test.batch3.config.event_text"]}}"#,
        )
        .expect("parse mismatch");
        let error = mismatch.build(&registry).err().expect("mismatch fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_event","events":["missing"]}}"#,
        )
        .expect("parse unknown");
        let error = unknown.build(&registry).err().expect("unknown fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownEventKey { .. }
        ));
    }

    #[test]
    fn config_emit_command_pushes_to_registered_buffer() {
        let mut registry = NodeRegistry::<()>::new();
        registry.command_key(CFG_COMMANDS).expect("command key");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"emit_command","key":"test.batch3.config.commands","value":11}}"#,
        )
        .expect("parse emit command");
        let mut tree = spec.build(&registry).expect("emit command tree");
        assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Success);
        assert_eq!(
            tree.blackboard()
                .get(&CFG_COMMANDS)
                .map(CommandBuffer::as_slice),
            Some([11_u32].as_slice())
        );

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"emit_command","key":"missing","value":1}}"#,
        )
        .expect("parse unknown command");
        let error = unknown.build(&registry).err().expect("unknown fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownCommandKey { .. }
        ));
    }

    #[test]
    fn config_expr_script_executes_statements() {
        let mut registry = NodeRegistry::<()>::new();
        registry.expr_key(CFG_HP).expect("expr key");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"expr_script","script":"test.batch3.config.hp = test.batch3.config.hp - 2; test.batch3.config.hp = test.batch3.config.hp * 2;"}}"#,
        )
        .expect("parse script");
        let mut tree = spec.build(&registry).expect("script tree");
        tree.blackboard_mut().set(&CFG_HP, 5_i64);
        assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&CFG_HP), Some(&6));

        let bad = TreeSpec::from_json_str(
            r#"{"root":{"type":"expr_script","script":"test.batch3.config.hp = 1; broken"}}"#,
        )
        .expect("parse bad script");
        let error = bad.build(&registry).err().expect("bad script fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidExpression { .. }
        ));
        assert_eq!(error.path(), Some("root"));
    }
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;

    #[test]
    fn bt_macro_supports_batch3_nodes() {
        let mut world = ();

        let mut after_tree =
            bt!((), "macro_after", after { succeed(), succeed() }).expect("macro after");
        assert_eq!(after_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut entry_tree = bt!(
            (),
            "macro_entry",
            entry_action(|_ctx: &mut Context<'_, ()>| Status::Success) { succeed() }
        )
        .expect("macro entry");
        assert_eq!(entry_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut exit_tree = bt!(
            (),
            "macro_exit",
            exit_action(|_ctx: &mut Context<'_, ()>| Status::Success) { succeed() }
        )
        .expect("macro exit");
        assert_eq!(exit_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut mapped_tree = bt!(
            (),
            "macro_map",
            status_map(Status::Failure, Status::Failure, Status::Running) { succeed() }
        )
        .expect("macro status map");
        assert_eq!(mapped_tree.tick(&mut world, Time::ZERO), Status::Failure);

        let mut cooldown_tree = bt!(
            (),
            "macro_cooldown_failure",
            cooldown_on_failure(Duration::from_millis(10)) { fail() }
        )
        .expect("macro cooldown");
        assert_eq!(cooldown_tree.tick(&mut world, Time::ZERO), Status::Failure);
        assert_eq!(cooldown_tree.tick(&mut world, Time::ZERO), Status::Failure);

        let mut wait_tree = bt!(
            (),
            "macro_wait_any",
            wait_for_any_event(vec![EVENTS_A, EVENTS_B])
        )
        .expect("macro wait any");
        assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Running);

        let mut command_tree = bt!(
            (),
            "macro_emit_command",
            emit_command("emit", &COMMANDS, 3_u32)
        )
        .expect("macro emit command");
        assert_eq!(command_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(
            command_tree
                .blackboard()
                .get(&COMMANDS)
                .map(CommandBuffer::as_slice),
            Some([3_u32].as_slice())
        );

        let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(HP)];
        let script = compile_script("test.batch3.hp = 4;", &keys).expect("compile script");
        let mut script_tree =
            bt!((), "macro_script", expr_script("script", script)).expect("macro script");
        assert_eq!(script_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(script_tree.blackboard().get(&HP), Some(&4));
    }
}
