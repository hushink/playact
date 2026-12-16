//! Regression tests for the second repository audit round.

use playact::prelude::*;
use playact::snapshot::state;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

fn weighted_sequence_tree() -> BehaviorTree<()> {
    BehaviorTree::new(Box::new(WeightedRandomSequence::<()>::new(
        vec![
            WeightedChild::new(0, Box::new(Action::new("zero", |_| Status::Success))),
            WeightedChild::new(1, Box::new(Action::new("hold", |_| Status::Running))),
            WeightedChild::new(0, Box::new(Action::new("zero2", |_| Status::Success))),
        ],
        7,
    )))
}

#[test]
fn weighted_random_sequence_restores_running_state_with_zero_weight_children() {
    let mut original = weighted_sequence_tree();
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();

    let mut restored = weighted_sequence_tree();
    restored
        .restore(&snapshot)
        .expect("a valid zero-weight snapshot must restore");
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
}

#[test]
fn weighted_random_selector_rejects_partial_or_zero_weight_order() {
    let mut selector = WeightedRandomSelector::<()>::new(
        vec![
            WeightedChild::new(1, Box::new(Action::new("a", |_| Status::Running))),
            WeightedChild::new(1, Box::new(Action::new("b", |_| Status::Running))),
            WeightedChild::new(1, Box::new(Action::new("c", |_| Status::Running))),
        ],
        7,
    );
    let before = selector.save_own_state().expect("own state");
    let partial_order = state::encode(&(7_u64, vec![1_usize], 1_usize, None::<usize>));
    assert!(
        !selector.load_own_state(&partial_order),
        "partial selector order must be rejected"
    );
    assert_eq!(
        selector.save_own_state().as_deref(),
        Some(before.as_slice())
    );

    let mut with_zero = WeightedRandomSelector::<()>::new(
        vec![
            WeightedChild::new(0, Box::new(Action::new("zero", |_| Status::Running))),
            WeightedChild::new(1, Box::new(Action::new("b", |_| Status::Running))),
            WeightedChild::new(1, Box::new(Action::new("c", |_| Status::Running))),
        ],
        7,
    );
    let before_zero = with_zero.save_own_state().expect("own state");
    let zero_in_order = state::encode(&(7_u64, vec![0_usize, 1_usize], 1_usize, Some(0_usize)));
    assert!(
        !with_zero.load_own_state(&zero_in_order),
        "zero-weight branches must not appear in a selector order"
    );
    assert_eq!(
        with_zero.save_own_state().as_deref(),
        Some(before_zero.as_slice())
    );
}

#[cfg(feature = "std")]
#[test]
fn wake_signal_and_token_wait_timeout_accept_max_duration() {
    let signal = WakeSignal::new();
    let wake = signal.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        wake.notify();
    });
    assert!(signal.wait_timeout(Duration::MAX));
    handle.join().expect("join notifier");

    let token = CancellationToken::new();
    let canceller = token.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        canceller.cancel();
    });
    assert!(token.wait_timeout(Duration::MAX));
    handle.join().expect("join canceller");
}

#[cfg(feature = "std")]
#[test]
fn wake_driver_handles_max_wait_deadline_without_overflow() {
    let driver = WakeDriver::new();
    let signal = driver.signal();
    let generation = driver.generation();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        signal.notify();
    });
    let outcome = driver.wait(
        WakeHint {
            poll: false,
            deadline: Some(Duration::MAX),
            on_event: false,
        },
        Duration::ZERO,
        generation,
    );
    assert_eq!(outcome, WakeOutcome::Notified);
    handle.join().expect("join notifier");
}

#[cfg(feature = "std")]
#[test]
fn wait_node_with_max_duration_does_not_panic_in_wake_driver() {
    let mut tree = BehaviorTree::new(Box::new(Wait::<()>::new(Duration::MAX)));
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    let hint = tree.wake_hint();
    let driver = WakeDriver::new();
    let signal = driver.signal();
    let generation = driver.generation();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        signal.notify();
    });
    assert_eq!(
        driver.wait(hint, Duration::ZERO, generation),
        WakeOutcome::Notified
    );
    handle.join().expect("join notifier");
}

fn holding_action(name: &'static str, aborts: Arc<AtomicU32>) -> BoxedNode<()> {
    Box::new(Action::new(name, |_| Status::Running).with_abort(move |_| {
        aborts.fetch_add(1, Ordering::Relaxed);
    }))
}

#[test]
fn abort_after_restore_reaches_repeat_child() {
    let repeat_tree = |aborts: Arc<AtomicU32>| {
        BehaviorTree::new(Box::new(Repeat::new(
            core::num::NonZeroUsize::new(2).expect("non-zero"),
            holding_action("hold", aborts),
        )))
    };
    let mut original = repeat_tree(Arc::new(AtomicU32::new(0)));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = repeat_tree(Arc::clone(&restored_aborts));
    restored.restore(&snapshot).expect("restore repeat");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(restored_aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn abort_after_restore_reaches_scoped_subtree_child() {
    let scoped_tree = |aborts: Arc<AtomicU32>| {
        BehaviorTree::new(Box::new(ScopedSubtree::new(
            "scope",
            holding_action("hold", aborts),
        )))
    };
    let mut original = scoped_tree(Arc::new(AtomicU32::new(0)));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = scoped_tree(Arc::clone(&restored_aborts));
    restored.restore(&snapshot).expect("restore scoped subtree");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(restored_aborts.load(Ordering::Relaxed), 1);
}

fn aborting_action(name: &'static str, aborts: Arc<AtomicU32>) -> BoxedNode<()> {
    Box::new(Action::new(name, |_| Status::Success).with_abort(move |_| {
        aborts.fetch_add(1, Ordering::Relaxed);
    }))
}

#[test]
fn abort_after_terminal_restore_does_not_call_root_abort() {
    let build = |aborts: Arc<AtomicU32>| BehaviorTree::new(aborting_action("done", aborts));
    let mut original = build(Arc::new(AtomicU32::new(0)));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);
    let snapshot = original.snapshot();

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = build(Arc::clone(&restored_aborts));
    restored.restore(&snapshot).expect("restore terminal tree");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(
        restored_aborts.load(Ordering::Relaxed),
        0,
        "a terminal tree has no Running subtree to abort"
    );
}

#[test]
fn abort_after_terminal_restore_does_not_abort_child_of_wrapper() {
    let build = |aborts: Arc<AtomicU32>| {
        BehaviorTree::new(Box::new(Cooldown::new(
            Duration::from_secs(5),
            aborting_action("done", aborts),
        )))
    };
    let mut original = build(Arc::new(AtomicU32::new(0)));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);
    let snapshot = original.snapshot();

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = build(Arc::clone(&restored_aborts));
    restored
        .restore(&snapshot)
        .expect("restore terminal cooldown");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(restored_aborts.load(Ordering::Relaxed), 0);
}

#[test]
fn restore_by_id_terminal_tree_does_not_call_abort() {
    let build = |aborts: Arc<AtomicU32>| {
        BehaviorTree::new(Box::new(IdentifiedNode::new(
            "cooldown",
            Box::new(Cooldown::new(
                Duration::from_secs(5),
                aborting_action("done", aborts),
            )),
        )))
    };
    let mut original = build(Arc::new(AtomicU32::new(0)));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);
    let snapshot = original.snapshot_by_id().expect("snapshot by id");

    let restored_aborts = Arc::new(AtomicU32::new(0));
    let mut restored = build(Arc::clone(&restored_aborts));
    restored
        .restore_by_id(&snapshot)
        .expect("restore terminal tree by id");
    restored.abort(&mut world, Time::ZERO);
    assert_eq!(restored_aborts.load(Ordering::Relaxed), 0);
}

#[test]
fn entry_action_hook_normalizes_time_after_restore_at() {
    let build = || {
        BehaviorTree::new(Box::new(EntryAction::from_node(
            "entry",
            Box::new(Wait::<()>::new(Duration::from_millis(100))),
            Box::new(Action::new("child", |_| Status::Success)),
        )))
    };
    let mut original = build();
    let mut world = ();
    assert_eq!(
        original.tick(&mut world, Time::from_millis(5_000, 5_000)),
        Status::Running
    );
    let snapshot = original.snapshot();

    let mut restored = build();
    restored
        .restore_at(&snapshot, Time::ZERO)
        .expect("restore entry action");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success,
        "hidden entry hook timestamps must be normalized by restore_at"
    );
}

#[test]
fn entry_action_hook_snapshot_restores_composite_child_state() {
    let build = || {
        let hook = BehaviorTreeBuilder::<()>::new("hook")
            .sequence(|b| {
                b.action("first", |_| Status::Success)
                    .wait(Duration::from_millis(100))
            })
            .build()
            .expect("hook tree")
            .into_root();
        BehaviorTree::new(Box::new(EntryAction::from_node(
            "entry",
            hook,
            Box::new(Action::new("child", |_| Status::Success)),
        )))
    };
    let mut original = build();
    let mut world = ();
    assert_eq!(
        original.tick(&mut world, Time::from_millis(5_000, 5_000)),
        Status::Running
    );
    let snapshot = original.snapshot();

    let mut restored = build();
    restored.restore(&snapshot).expect("restore entry action");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(5_100, 100)),
        Status::Success,
        "hidden hook composite child state must be part of the snapshot"
    );
}

#[test]
fn entry_action_hook_receives_reseed() {
    let build = |seed: u64| {
        let hook = RandomSelector::<()>::new(
            vec![
                Box::new(Action::new("a", |_| Status::Success)),
                Box::new(Action::new("b", |_| Status::Success)),
            ],
            seed,
        );
        BehaviorTree::new(Box::new(EntryAction::from_node(
            "entry",
            Box::new(hook),
            Box::new(Action::new("child", |_| Status::Success)),
        )))
    };
    let mut first = build(1);
    let mut second = build(2);
    first.reseed(42);
    second.reseed(42);
    assert_eq!(
        first.snapshot(),
        second.snapshot(),
        "reseed must reach the hidden entry hook"
    );
}

struct TerminalProbe(Arc<AtomicU32>);

impl Node<()> for TerminalProbe {
    fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
        Status::Success
    }

    fn abort_terminal(&mut self, _ctx: &mut Context<'_, ()>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn entry_action_abort_terminal_reaches_hidden_hook() {
    let terminal_aborts = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTree::new(Box::new(EntryAction::from_node(
        "entry",
        Box::new(TerminalProbe(Arc::clone(&terminal_aborts))),
        Box::new(Action::new("child", |_| Status::Success)),
    )));
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    tree.abort(&mut world, Time::ZERO);
    assert_eq!(terminal_aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn exit_action_abort_terminal_reaches_hidden_hook() {
    let terminal_aborts = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTree::new(Box::new(ExitAction::from_node(
        "exit",
        Box::new(TerminalProbe(Arc::clone(&terminal_aborts))),
        Box::new(Action::new("child", |_| Status::Success)),
    )));
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    tree.abort(&mut world, Time::ZERO);
    assert_eq!(terminal_aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn retry_backoff_rejects_inconsistent_restored_attempts() {
    let max_attempts = core::num::NonZeroUsize::new(usize::MAX).expect("non-zero");
    let mut node = RetryBackoff::<()>::new(
        max_attempts,
        Duration::ZERO,
        Duration::from_millis(10),
        Box::new(Action::new("fail", |_| Status::Failure)),
    );
    let forged = state::encode(&(usize::MAX - 1, None::<Duration>, false, None::<Vec<u8>>));
    assert!(
        !node.load_state(&forged),
        "attempts without a pending wait or running child must be rejected"
    );
}

#[test]
fn retry_backoff_zero_initial_delay_does_not_scan_attempts() {
    let max_attempts = core::num::NonZeroUsize::new(usize::MAX).expect("non-zero");
    let mut node = RetryBackoff::<()>::new(
        max_attempts,
        Duration::ZERO,
        Duration::from_millis(10),
        Box::new(Action::new("fail", |_| Status::Failure)),
    );
    let restored = state::encode(&(
        1_000_000_000_usize,
        Some(Duration::ZERO),
        false,
        None::<Vec<u8>>,
    ));
    assert!(node.load_state(&restored), "consistent restored state");

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut world = ();
        let mut board = Blackboard::new();
        let status = {
            let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
            node.tick(&mut ctx)
        };
        let _ = sender.send(status);
    });
    let status = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("zero initial delay must return without scanning every attempt");
    assert_eq!(status, Status::Running);
}

#[cfg(feature = "trace-record")]
#[test]
fn trace_recorder_with_max_records_trims_existing_and_stays_bounded() {
    let recorder = TraceRecorder::new();
    let mut tree = BehaviorTreeBuilder::<()>::new("trace")
        .sequence(|b| {
            b.action("a", |_| Status::Success)
                .action("b", |_| Status::Success)
        })
        .build()
        .expect("tree");
    tree.set_tracer(Some(Box::new(recorder.clone())));
    let mut world = ();
    for _ in 0..3 {
        tree.tick(&mut world, Time::ZERO);
    }
    assert!(recorder.len() > 2);

    let bounded = recorder.clone().with_max_records(2);
    assert_eq!(
        recorder.len(),
        2,
        "lowering max_records must trim existing records"
    );
    assert_eq!(bounded.len(), 2);

    let mut single = BehaviorTreeBuilder::<()>::new("trace")
        .action("a", |_| Status::Success)
        .build()
        .expect("single");
    single.set_tracer(Some(Box::new(recorder.clone())));
    single.tick(&mut world, Time::ZERO);
    assert_eq!(recorder.len(), 2);
}
