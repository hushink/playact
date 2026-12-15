//! Concurrent shared-blackboard behavior.

#![cfg(feature = "std")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use playact::prelude::*;

static HP: Key<u32> = Key::new("test.shared_blackboard.hp");

type Rendezvous = Arc<(Mutex<usize>, Condvar)>;

fn wait_for_two(state: &Rendezvous, timed_out: &AtomicBool) -> bool {
    let (lock, condvar) = &**state;
    let mut arrived = lock.lock().expect("lock");
    *arrived += 1;
    condvar.notify_all();
    let deadline = Instant::now() + Duration::from_millis(1500);
    while *arrived < 2 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            timed_out.store(true, Ordering::SeqCst);
            return false;
        };
        let (guard, wait) = condvar.wait_timeout(arrived, remaining).expect("wait");
        arrived = guard;
        if wait.timed_out() && *arrived < 2 {
            timed_out.store(true, Ordering::SeqCst);
            return false;
        }
    }
    true
}

#[test]
fn shared_blackboard_ticks_run_concurrently() {
    let shared = SharedBlackboard::new();
    let state: Rendezvous = Arc::new((Mutex::new(0), Condvar::new()));
    let timed_out = Arc::new(AtomicBool::new(false));

    let make_tree = |state: Rendezvous, timed_out: Arc<AtomicBool>| {
        BehaviorTree::<()>::new(Box::new(Action::new("rendezvous", move |_ctx| {
            if wait_for_two(&state, &timed_out) {
                Status::Success
            } else {
                Status::Failure
            }
        })))
    };

    let mut tree_a = make_tree(Arc::clone(&state), Arc::clone(&timed_out));
    let mut tree_b = make_tree(Arc::clone(&state), Arc::clone(&timed_out));
    let shared_a = shared.clone();
    let shared_b = shared.clone();

    let thread_a = std::thread::spawn(move || {
        let mut world = ();
        shared_a.tick(&mut tree_a, &mut world, Time::ZERO)
    });
    let thread_b = std::thread::spawn(move || {
        let mut world = ();
        shared_b.tick(&mut tree_b, &mut world, Time::ZERO)
    });

    assert_eq!(thread_a.join().expect("thread a"), Status::Success);
    assert_eq!(thread_b.join().expect("thread b"), Status::Success);
    assert!(!timed_out.load(Ordering::SeqCst));
}

#[test]
fn shared_blackboard_read_closures_run_concurrently() {
    let shared = SharedBlackboard::new();
    let state: Rendezvous = Arc::new((Mutex::new(0), Condvar::new()));
    let timed_out = Arc::new(AtomicBool::new(false));

    let spawn_reader = |shared: SharedBlackboard, state: Rendezvous, timed_out: Arc<AtomicBool>| {
        std::thread::spawn(move || shared.with(|_board| wait_for_two(&state, &timed_out)))
    };

    let reader_a = spawn_reader(shared.clone(), Arc::clone(&state), Arc::clone(&timed_out));
    let reader_b = spawn_reader(shared, state, Arc::clone(&timed_out));

    assert!(reader_a.join().expect("reader a"));
    assert!(reader_b.join().expect("reader b"));
    assert!(!timed_out.load(Ordering::SeqCst));
}

#[test]
fn context_board_access_reads_and_writes_shared_state() {
    let shared = SharedBlackboard::new();
    let mut writer = BehaviorTree::<()>::new(Box::new(Action::new("write", |ctx| {
        ctx.with_blackboard_mut(|board| {
            board.set(&HP, 42);
        });
        Status::Success
    })));
    let mut reader = BehaviorTree::<()>::new(Box::new(Condition::new("read", |ctx| {
        ctx.with_blackboard(|board| board.get(&HP).copied() == Some(42))
    })));

    let mut world = ();
    assert_eq!(
        shared.tick(&mut writer, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.tick(&mut reader, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(shared.with(|board| board.get(&HP).copied()), Some(42));
    assert!(writer.blackboard().is_empty());
    assert!(reader.blackboard().is_empty());
}

#[test]
fn legacy_blackboard_access_panics_in_shared_mode() {
    let shared = SharedBlackboard::new();
    let mut tree = BehaviorTree::<()>::new(Box::new(Action::new("legacy", |ctx| {
        let _ = ctx.blackboard();
        Status::Success
    })));
    let mut world = ();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        shared.tick(&mut tree, &mut world, Time::ZERO)
    }));
    assert!(
        result.is_err(),
        "raw blackboard access must not silently bypass the shared lock"
    );
}

#[test]
fn blackboard_types_are_sync_for_concurrent_reads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Blackboard>();
    assert_send_sync::<SharedBlackboard>();
}

#[test]
fn builtin_blackboard_nodes_work_in_shared_mode() {
    static SWITCH_KEY: Key<u32> = Key::new("test.shared.builtin.switch");
    static EVENT: EventKey<u32> = EventKey::new("test.shared.builtin.event");

    let tree = BehaviorTreeBuilder::<()>::new("shared_builtins")
        .sequence(|b| {
            b.set_value("set", &SWITCH_KEY, 2_u32)
                .compare("is_two", &SWITCH_KEY, CompareOp::Eq, 2_u32)
                .switch(
                    "pick",
                    &SWITCH_KEY,
                    vec![(
                        2,
                        Box::new(Action::new("branch", |ctx| {
                            EVENT.push(ctx, 9);
                            Status::Success
                        })) as BoxedNode<()>,
                    )],
                )
                .wait_for_event(EVENT)
        })
        .build()
        .expect("tree");
    let shared = SharedBlackboard::new();
    let mut tree = tree;
    let mut world = ();
    assert_eq!(
        shared.tick(&mut tree, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.with(|board| board.get(&SWITCH_KEY).copied()),
        Some(2)
    );
}

#[test]
fn scoped_subtree_and_contract_work_in_shared_mode() {
    static INPUT: Key<u32> = Key::new("test.shared.scope.input");
    static OUTPUT: Key<u32> = Key::new("test.shared.scope.output");

    let shared = SharedBlackboard::new();
    shared.with_mut(|board| {
        board.set(&INPUT, 4_u32);
        board.set(&OUTPUT, 99_u32);
    });

    let child = Box::new(Action::new("child", |ctx| {
        // Scoped subtrees run on a local board, so raw access is valid here.
        let value = ctx.blackboard_ref().get(&INPUT).copied().unwrap_or(0);
        ctx.blackboard().set(&OUTPUT, value + 1);
        Status::Success
    }));
    let mut scoped = BehaviorTree::new(Box::new(
        ScopedSubtree::new("scope", child)
            .input(&INPUT)
            .output(&OUTPUT),
    ));
    let mut world = ();
    assert_eq!(
        shared.tick(&mut scoped, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.with(|board| board.get(&OUTPUT).copied()),
        Some(5),
        "scoped outputs must be copied back through the shared board"
    );

    shared.with_mut(|board| {
        board.set(&OUTPUT, 77_u32);
    });
    let mut contract = BehaviorTree::new(Box::new(
        SubtreeContract::new("contract", Box::new(Action::new("ok", |_| Status::Success)))
            .require(&INPUT)
            .provide(&OUTPUT),
    ));
    assert_eq!(
        shared.tick(&mut contract, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.with(|board| board.get(&OUTPUT).copied()),
        None,
        "contract activation must clear provided outputs"
    );

    shared.with_mut(|board| board.remove(&INPUT));
    shared.with_mut(|board| board.set(&OUTPUT, 77_u32));
    assert_eq!(
        shared.tick(&mut contract, &mut world, Time::ZERO),
        Status::Failure
    );
    assert_eq!(
        shared.with(|board| board.get(&OUTPUT).copied()),
        None,
        "contract activation clears provided outputs even when required keys are missing"
    );
}

#[test]
fn on_change_and_abort_use_shared_context_access() {
    static WATCHED: Key<u32> = Key::new("test.shared.on_change.watched");
    static ABORT_MARKER: Key<bool> = Key::new("test.shared.abort.marker");

    let shared = SharedBlackboard::new();
    shared.with_mut(|board| board.set(&WATCHED, 1_u32));

    let aborts = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let mut watched = BehaviorTree::new(Box::new(OnChange::new(
        "watch",
        &WATCHED,
        Box::new(
            Action::new("hold", |_| Status::Running).with_abort(move |ctx| {
                aborts_in_child.fetch_add(1, Ordering::Relaxed);
                ctx.with_blackboard_mut(|board| {
                    board.set(&ABORT_MARKER, true);
                });
            }),
        ),
    )));
    let mut world = ();
    assert_eq!(
        shared.tick(&mut watched, &mut world, Time::ZERO),
        Status::Running
    );
    shared.with_mut(|board| board.set(&WATCHED, 2_u32));
    assert_eq!(
        shared.tick(&mut watched, &mut world, Time::ZERO),
        Status::Failure
    );
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    assert_eq!(
        shared.with(|board| board.get(&ABORT_MARKER).copied()),
        Some(true)
    );

    shared.with_mut(|board| board.set(&ABORT_MARKER, false));
    let mut running = BehaviorTree::new(Box::new(
        Action::new("hold", |_| Status::Running).with_abort(|ctx| {
            ctx.with_blackboard_mut(|board| {
                board.set(&ABORT_MARKER, true);
            });
        }),
    ));
    assert_eq!(
        shared.tick(&mut running, &mut world, Time::ZERO),
        Status::Running
    );
    shared.abort(&mut running, &mut world, Time::ZERO);
    assert_eq!(
        shared.with(|board| board.get(&ABORT_MARKER).copied()),
        Some(true)
    );
}

#[test]
fn services_and_nested_trees_use_shared_context() {
    static SERVICE_KEY: Key<u32> = Key::new("test.shared.service");
    static NESTED_KEY: Key<u32> = Key::new("test.shared.nested");

    let shared = SharedBlackboard::new();
    let mut tree = BehaviorTree::<()>::new(Box::new(Action::new("check", |ctx| {
        if ctx.with_blackboard(|board| board.get(&SERVICE_KEY).copied()) == Some(3) {
            Status::Success
        } else {
            Status::Failure
        }
    })));
    tree.add_service(Box::new(SetValue::new("service", &SERVICE_KEY, 3_u32)));

    let nested = BehaviorTree::<()>::new(Box::new(SetValue::new("nested", &NESTED_KEY, 9_u32)));
    let mut outer = BehaviorTree::<()>::new(Box::new(nested));

    let mut world = ();
    assert_eq!(
        shared.tick(&mut tree, &mut world, Time::ZERO),
        Status::Success,
        "service context must inherit shared board access"
    );
    assert_eq!(
        shared.tick(&mut outer, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.with(|board| board.get(&NESTED_KEY).copied()),
        Some(9),
        "nested tree nodes must inherit shared board access"
    );
}

#[test]
fn poisoned_shared_lock_is_recovered() {
    static VALUE: Key<u32> = Key::new("test.shared.poison");

    let shared = SharedBlackboard::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        shared.with_mut(|_| panic!("poison the shared board"));
    }));
    assert!(result.is_err());
    shared.with_mut(|board| board.set(&VALUE, 1_u32));
    assert_eq!(shared.with(|board| board.get(&VALUE).copied()), Some(1));
}

#[test]
fn broadcast_events_and_subtree_slots_work_in_shared_mode() {
    static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.shared.bus");
    static PHASE: Key<u32> = Key::new("test.shared.phase");

    let shared = SharedBlackboard::new();
    let mut world = ();
    let mut subscriber = BehaviorTree::new(Box::new(WaitForBroadcastEvent::new(BUS)));
    let mut publisher = BehaviorTree::new(Box::new(Action::new("publish", |ctx| {
        BUS.publish(ctx, 5);
        Status::Success
    })));
    assert_eq!(
        shared.tick(&mut subscriber, &mut world, Time::ZERO),
        Status::Running
    );
    assert_eq!(
        shared.tick(&mut publisher, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.tick(&mut subscriber, &mut world, Time::ZERO),
        Status::Success
    );

    let slot = SubtreeSlot::new("slot", &PHASE, |phase: &u32| -> BoxedNode<()> {
        let phase = *phase;
        Box::new(Action::new("phase_action", move |_| {
            if phase == 1 {
                Status::Success
            } else {
                Status::Running
            }
        }))
    });
    let mut slot_tree = BehaviorTree::new(Box::new(slot));
    shared.with_mut(|board| board.set(&PHASE, 1_u32));
    assert_eq!(
        shared.tick(&mut slot_tree, &mut world, Time::ZERO),
        Status::Success
    );
}
