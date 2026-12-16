#![cfg(feature = "blackboard-serde")]

//! Regression tests for checkpoint restore into a fresh tree.

use playact::prelude::*;

static WATCHED: Key<u32> = Key::new("audit.checkpoint.watched");

fn codec() -> BlackboardCodec {
    let mut codec = BlackboardCodec::new();
    codec.register(&WATCHED).expect("register watched key");
    codec
}

#[test]
fn fresh_tree_checkpoint_restore_keeps_on_change_watch_version() {
    let codec = codec();
    let mut original = BehaviorTree::new(Box::new(OnChange::new(
        "watch",
        &WATCHED,
        Box::new(Action::<()>::new("hold", |_| Status::Running)),
    )));
    original.blackboard_mut().set(&WATCHED, 1_u32);
    original.blackboard_mut().set(&WATCHED, 2_u32);
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let checkpoint = original.save_checkpoint(&codec).expect("save checkpoint");

    let mut restored = BehaviorTree::new(Box::new(OnChange::new(
        "watch",
        &WATCHED,
        Box::new(Action::<()>::new("hold", |_| Status::Running)),
    )));
    restored
        .restore_checkpoint(&codec, &checkpoint)
        .expect("restore checkpoint");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(1, 1)),
        Status::Running,
        "restoring an unchanged key must not look like a change in a fresh tree"
    );
}

#[test]
fn fresh_tree_checkpoint_restore_keeps_wait_for_key_change_waiting() {
    let codec = codec();
    let mut original = BehaviorTree::new(Box::new(WaitForKeyChange::<(), u32>::new(&WATCHED)));
    original.blackboard_mut().set(&WATCHED, 1_u32);
    original.blackboard_mut().set(&WATCHED, 2_u32);
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let checkpoint = original.save_checkpoint(&codec).expect("save checkpoint");

    let mut restored = BehaviorTree::new(Box::new(WaitForKeyChange::<(), u32>::new(&WATCHED)));
    restored
        .restore_checkpoint(&codec, &checkpoint)
        .expect("restore checkpoint");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(1, 1)),
        Status::Running,
        "restored wait must not complete without a key change"
    );
    restored.blackboard_mut().set(&WATCHED, 3_u32);
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(2, 1)),
        Status::Success
    );
}
