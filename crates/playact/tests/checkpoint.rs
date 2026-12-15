#![cfg(feature = "blackboard-serde")]

//! Combined tree + blackboard checkpoints and rollback behaviour.

use std::num::NonZeroUsize;
use std::time::Duration;

use playact::Checkpoint;
use playact::prelude::*;

static HP: Key<u32> = Key::new("test.checkpoint.hp");

fn codec() -> BlackboardCodec {
    let mut codec = BlackboardCodec::new();
    codec.register(&HP).expect("register key");
    codec
}

#[test]
fn checkpoint_restores_tree_state_and_blackboard() {
    let codec = codec();
    let mut tree = BehaviorTreeBuilder::<()>::new("checkpoint")
        .sequence(|b| {
            b.wait(Duration::from_millis(100))
                .action("hit", |_| Status::Success)
        })
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&HP, 10_u32);
    let mut world = ();
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(0, 0)),
        Status::Running
    );
    let checkpoint = tree.save_checkpoint(&codec).expect("save checkpoint");

    // Advance the tree and change the blackboard.
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
    tree.blackboard_mut().set(&HP, 1_u32);

    tree.restore_checkpoint(&codec, &checkpoint)
        .expect("restore checkpoint");
    assert_eq!(tree.blackboard().get(&HP), Some(&10));
    // The restored Wait is still in progress at t=100 because it was saved at t=0.
    assert_eq!(
        tree.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
}

#[test]
fn failed_checkpoint_restore_leaves_tree_and_blackboard_untouched() {
    let codec = codec();
    let mut tree = BehaviorTreeBuilder::<()>::new("checkpoint")
        .limiter(NonZeroUsize::new(2).expect("non-zero"), |b| {
            b.action("work", |_| Status::Success)
        })
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&HP, 10_u32);
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    let mut checkpoint = tree.save_checkpoint(&codec).expect("save checkpoint");

    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    tree.blackboard_mut().set(&HP, 77_u32);

    checkpoint.blackboard = b"not-json".to_vec();
    assert!(tree.restore_checkpoint(&codec, &checkpoint).is_err());
    assert_eq!(tree.blackboard().get(&HP), Some(&77));
    // The limiter was not reset by the failed restore: it is still exhausted.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}

#[cfg(feature = "snapshot-serde")]
#[test]
fn checkpoint_json_roundtrips() {
    let codec = codec();
    let mut tree = BehaviorTreeBuilder::<()>::new("checkpoint")
        .wait(Duration::from_millis(50))
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&HP, 3_u32);
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(0, 0));
    let checkpoint = tree.save_checkpoint(&codec).expect("save checkpoint");
    let json = serde_json::to_string(&checkpoint).expect("serialize");
    let parsed: Checkpoint = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed, checkpoint);
}

#[test]
fn restore_checkpoint_at_normalizes_absolute_time() {
    let codec = codec();
    let mut tree = BehaviorTreeBuilder::<()>::new("checkpoint")
        .wait(Duration::from_millis(100))
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&HP, 3_u32);
    let mut world = ();
    tree.tick(&mut world, Time::from_millis(500, 0));
    let checkpoint = tree.save_checkpoint(&codec).expect("save checkpoint");

    let mut restored = BehaviorTreeBuilder::<()>::new("checkpoint")
        .wait(Duration::from_millis(100))
        .build()
        .expect("tree");
    restored
        .restore_checkpoint_at(&codec, &checkpoint, Time::from_millis(0, 0))
        .expect("restore checkpoint");
    // Without normalization the saved start (500ms) would keep Wait running.
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
    assert_eq!(restored.blackboard().get(&HP), Some(&3));
}
