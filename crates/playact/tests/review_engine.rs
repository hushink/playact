//! Regression tests for engine state, snapshots, normalization, and cleanup
//! issues found during code review.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use playact::prelude::*;
use playact::snapshot::state;

#[test]
fn duplicate_node_id_path_skips_subtree_slot_children() {
    let key = Key::<u32>::new("review.duplicate_slot.key");
    let factory = |_: &u32| {
        Box::new(IdentifiedNode::new(
            "dup",
            Box::new(Action::<()>::new("slot_ok", |_| Status::Success)),
        )) as BoxedNode<()>
    };
    let mut tree = BehaviorTree::new(Box::new(Sequence::new(vec![
        Box::new(IdentifiedNode::new(
            "dup",
            Box::new(Action::<()>::new("root_ok", |_| Status::Success)),
        )),
        Box::new(SubtreeSlot::<(), u32>::new("slot", &key, factory)),
    ])));
    tree.blackboard_mut().set(&key, 1u32);
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        tree.duplicate_node_id_path(),
        None,
        "dynamic SubtreeSlot children are excluded from ID traversal like ID snapshots"
    );
    assert!(tree.snapshot_by_id().is_ok());
}

#[test]
fn subtree_slot_rejects_inconsistent_state_and_preserves_previous_state() {
    let key = Key::<u32>::new("review.subtree_invalid.key");
    let mut slot = SubtreeSlot::<(), u32>::new("slot", &key, |_: &u32| {
        Box::new(Action::<()>::new("ok", |_| Status::Success)) as BoxedNode<()>
    });
    let mut world = ();
    let mut board = Blackboard::new();
    board.set(&key, 1u32);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(slot.tick(&mut ctx), Status::Success);
    let before = slot.save_state().expect("active slot snapshot");

    let running_without_key = state::encode(&(1u8, None::<Vec<u8>>, true, None::<Vec<u8>>));
    assert!(
        !slot.load_state(&running_without_key),
        "keyless slot state must not be running"
    );
    assert_eq!(slot.save_state().as_deref(), Some(before.as_slice()));

    let child_state_without_key = state::encode(&(1u8, None::<Vec<u8>>, false, Some(vec![1u8])));
    assert!(
        !slot.load_state(&child_state_without_key),
        "keyless slot state must not carry child state"
    );
    assert_eq!(slot.save_state().as_deref(), Some(before.as_slice()));
}

#[test]
fn subtree_slot_normalizes_active_child_time_after_restore() {
    let key = Key::<u32>::new("review.subtree_normalize.key");
    let mut tree = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &key,
        |_: &u32| {
            Box::new(Delay::new(
                Duration::from_millis(100),
                Box::new(Action::<()>::new("ok", |_| Status::Success)),
            )) as BoxedNode<()>
        },
    )));
    tree.blackboard_mut().set(&key, 1u32);
    let mut world = ();
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(5_000, 5_000)),
        Status::Running
    );
    let snapshot = tree.snapshot();
    tree.restore_at(&snapshot, Time::ZERO)
        .expect("restore snapshot");
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success,
        "subtree slot child timestamp must be clamped to now"
    );
}

#[test]
fn subtree_slot_abort_terminal_releases_active_child_services() {
    let key = Key::<u32>::new("review.subtree_abort_terminal.key");
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_factory = Arc::clone(&aborts);
    let mut tree = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &key,
        move |_: &u32| {
            let aborts = Arc::clone(&aborts_in_factory);
            let service = Action::<()>::new("svc", |_: &mut Context<'_, ()>| Status::Running)
                .with_abort(move |_: &mut Context<'_, ()>| {
                    aborts.fetch_add(1, Ordering::Relaxed);
                });
            let inner = BehaviorTree::new(Box::new(Action::<()>::new(
                "ok",
                |_: &mut Context<'_, ()>| Status::Success,
            )))
            .with_service(Box::new(service));
            Box::new(inner) as BoxedNode<()>
        },
    )));
    tree.blackboard_mut().set(&key, 1u32);
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(aborts.load(Ordering::Relaxed), 0);
    tree.abort(&mut world, Time::ZERO);
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
}

#[test]
fn nested_tree_normalizes_service_timestamps_after_restore() {
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in_action = Arc::clone(&calls);
    let inner = BehaviorTree::new(Box::new(Action::<()>::new(
        "ok",
        |_: &mut Context<'_, ()>| Status::Success,
    )))
    .with_service(Box::new(Delay::new(
        Duration::from_millis(100),
        Box::new(Action::<()>::new(
            "svc_action",
            move |_: &mut Context<'_, ()>| {
                calls_in_action.fetch_add(1, Ordering::Relaxed);
                Status::Success
            },
        )),
    )));
    let mut outer = BehaviorTree::new(Box::new(Action::<()>::new(
        "outer_ok",
        |_: &mut Context<'_, ()>| Status::Success,
    )))
    .with_service(Box::new(inner));
    let mut world = ();
    assert_eq!(
        outer.tick(&mut world, Time::from_millis(5_000, 5_000)),
        Status::Success
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let snapshot = outer.snapshot();
    outer.restore_at(&snapshot, Time::ZERO).expect("restore");
    assert_eq!(
        outer.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "nested tree service timestamp must be clamped to now"
    );
}

#[test]
fn abort_releases_services_of_terminal_nested_tree_service() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_service = Arc::clone(&aborts);
    let inner_service =
        Action::<()>::new("running_service", |_: &mut Context<'_, ()>| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_in_service.fetch_add(1, Ordering::Relaxed);
            },
        );
    let inner = BehaviorTree::new(Box::new(Action::<()>::new(
        "inner_ok",
        |_: &mut Context<'_, ()>| Status::Success,
    )))
    .with_service(Box::new(inner_service));
    let mut outer = BehaviorTree::new(Box::new(Action::<()>::new(
        "outer_ok",
        |_: &mut Context<'_, ()>| Status::Success,
    )))
    .with_service(Box::new(inner));
    let mut world = ();
    assert_eq!(outer.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(aborts.load(Ordering::Relaxed), 0);
    outer.abort(&mut world, Time::ZERO);
    assert_eq!(
        aborts.load(Ordering::Relaxed),
        1,
        "terminal service containing running nested services must be released"
    );
}

static ON_EVENT_KEY: EventKey<u32> = EventKey::new("review.on_event.state");
static ON_BROADCAST_KEY: BroadcastEventKey<u32> =
    BroadcastEventKey::new("review.on_broadcast.state");
static ON_ANY_BROADCAST_KEY: BroadcastEventKey<u32> =
    BroadcastEventKey::new("review.on_any_broadcast.state");

#[test]
fn on_event_saves_and_restores_child_state_structure() {
    let mut node = OnEvent::new(
        ON_EVENT_KEY,
        Box::new(Action::<()>::new("hold", |_| Status::Running)),
    );
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(node.tick(&mut ctx), Status::Running);
    let own = node.save_own_state().expect("own state");
    let saved = node.save_state().expect("OnEvent save_state");
    let mut restored = OnEvent::new(
        ON_EVENT_KEY,
        Box::new(Action::<()>::new("hold", |_| Status::Running)),
    );
    assert!(restored.load_state(&saved));
    assert_eq!(restored.save_own_state().as_deref(), Some(own.as_slice()));
    ON_EVENT_KEY.push(&mut ctx, 1);
    assert_eq!(restored.tick(&mut ctx), Status::Failure);
}

#[test]
fn on_broadcast_event_saves_and_restores_child_state_structure() {
    let mut node = OnBroadcastEvent::new(
        ON_BROADCAST_KEY,
        Box::new(Delay::new(
            Duration::from_millis(100),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        )),
    );
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(node.tick(&mut ctx), Status::Running);
    let own = node.save_own_state().expect("own state");
    let saved = node.save_state().expect("OnBroadcastEvent save_state");
    let mut restored = OnBroadcastEvent::new(
        ON_BROADCAST_KEY,
        Box::new(Delay::new(
            Duration::from_millis(100),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        )),
    );
    assert!(restored.load_state(&saved));
    assert_eq!(restored.save_own_state().as_deref(), Some(own.as_slice()));
    let mut later = Context::new(&mut world, &mut board, Time::from_millis(100, 100));
    assert_eq!(restored.tick(&mut later), Status::Success);
}

#[test]
fn on_any_broadcast_event_saves_and_restores_child_state_structure() {
    let mut node = OnAnyBroadcastEvent::new(
        vec![ON_ANY_BROADCAST_KEY],
        Box::new(Delay::new(
            Duration::from_millis(100),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        )),
    );
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(node.tick(&mut ctx), Status::Running);
    let own = node.save_own_state().expect("own state");
    let saved = node.save_state().expect("OnAnyBroadcastEvent save_state");
    let mut restored = OnAnyBroadcastEvent::new(
        vec![ON_ANY_BROADCAST_KEY],
        Box::new(Delay::new(
            Duration::from_millis(100),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        )),
    );
    assert!(restored.load_state(&saved));
    assert_eq!(restored.save_own_state().as_deref(), Some(own.as_slice()));
    let mut later = Context::new(&mut world, &mut board, Time::from_millis(100, 100));
    assert_eq!(restored.tick(&mut later), Status::Success);
}

#[test]
fn run_once_rejects_non_terminal_or_inconsistent_snapshot_state() {
    let mut node = RunOnce::new(Box::new(Action::<()>::new("hold", |_| Status::Running)));
    let running_cached = state::encode(&(Some(2u8), false));
    assert!(
        !node.load_own_state(&running_cached),
        "RunOnce must only cache Success or Failure"
    );
    let cached_and_running = state::encode(&(Some(0u8), true));
    assert!(
        !node.load_own_state(&cached_and_running),
        "cached RunOnce status conflicts with running child"
    );
    let running_cached_full = state::encode(&(Some(2u8), false, None::<Vec<u8>>));
    assert!(!node.load_state(&running_cached_full));
    let cached_and_running_full = state::encode(&(Some(0u8), true, None::<Vec<u8>>));
    assert!(!node.load_state(&cached_and_running_full));
    let valid = state::encode(&(Some(0u8), false));
    assert!(node.load_own_state(&valid));
}

struct StatefulRunningTask;

impl AsyncTask for StatefulRunningTask {
    fn poll(&mut self) -> Status {
        Status::Running
    }

    fn cancel(&mut self) {}

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(vec![7])
    }

    fn load_state(&mut self, _state: &[u8]) -> bool {
        true
    }
}

#[test]
fn async_sequence_and_fallback_state_formats_are_distinct() {
    let mut sequence = AsyncSequence::<()>::new(vec![AsyncTaskStarter::new(|_| {
        Box::new(StatefulRunningTask) as Box<dyn AsyncTask>
    })]);
    let mut fallback = AsyncFallback::<()>::new(vec![AsyncTaskStarter::new(|_| {
        Box::new(StatefulRunningTask) as Box<dyn AsyncTask>
    })]);
    let old_version = state::encode(&(2u8, 0usize, false, None::<Vec<u8>>));
    assert!(
        !sequence.load_state(&old_version),
        "sequence must reject the old shared format version"
    );
    assert!(
        !fallback.load_state(&old_version),
        "fallback must reject the old shared format version"
    );
    let sequence_state = sequence.save_state().expect("sequence state");
    assert!(
        !fallback.load_state(&sequence_state),
        "fallback must reject sequence state"
    );
    let fallback_state = fallback.save_state().expect("fallback state");
    assert!(
        !sequence.load_state(&fallback_state),
        "sequence must reject fallback state"
    );
}

#[test]
fn async_race_invalid_state_does_not_clear_runtime_state() {
    let mut race = AsyncRace::<()>::new(vec![AsyncTaskStarter::new(|_| {
        Box::new(StatefulRunningTask) as Box<dyn AsyncTask>
    })]);
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(race.tick(&mut ctx), Status::Running);
    let before = race.save_state().expect("race state");
    let invalid = state::encode(&(2u8, vec![(Some(vec![1u8]), true)]));
    assert!(!race.load_state(&invalid));
    assert_eq!(
        race.save_state().as_deref(),
        Some(before.as_slice()),
        "rejected race state must not clear existing task state"
    );
}

#[cfg(feature = "blackboard-serde")]
#[test]
fn checkpoint_restore_does_not_bump_unchanged_key_version() {
    let key = Key::<i32>::new("review.checkpoint.watch");
    let mut tree = BehaviorTree::new(Box::new(OnChange::new(
        "watch",
        &key,
        Box::new(Action::<()>::new("hold", |_| Status::Running)),
    )));
    tree.blackboard_mut().set(&key, 5);
    let mut codec = BlackboardCodec::new();
    codec.register(&key).expect("register key");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    let checkpoint = tree.save_checkpoint(&codec).expect("checkpoint");
    tree.restore_checkpoint(&codec, &checkpoint)
        .expect("restore checkpoint");
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(1, 1)),
        Status::Running,
        "restoring an unchanged value must not look like a key change"
    );
}
