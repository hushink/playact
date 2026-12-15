//! Dynamic subtree caching, snapshots, runtime replacement, and configured
//! subtree port passing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use playact::prelude::*;

static PHASE: Key<u32> = Key::new("test.dynamic.phase");

fn running_action(name: &'static str) -> BoxedNode<()> {
    Box::new(Action::new(name, |_| Status::Running))
}

#[test]
fn subtree_slot_reuses_cached_subtrees_across_switches() {
    let builds = Arc::new(AtomicUsize::new(0));
    let builds_for_factory = Arc::clone(&builds);
    let mut slot = SubtreeSlot::<(), u32>::new("slot", &PHASE, move |_key| {
        builds_for_factory.fetch_add(1, Ordering::Relaxed);
        running_action("phase")
    });

    let mut world = ();
    let mut board = playact::blackboard::Blackboard::new();
    board.set(&PHASE, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    board.set(&PHASE, 2_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    board.set(&PHASE, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    assert_eq!(builds.load(Ordering::Relaxed), 2);
}

#[test]
fn subtree_slot_cache_can_be_disabled_and_evicts() {
    let builds = Arc::new(AtomicUsize::new(0));
    let builds_for_factory = Arc::clone(&builds);
    let mut slot = SubtreeSlot::<(), u32>::new("slot", &PHASE, move |_key| {
        builds_for_factory.fetch_add(1, Ordering::Relaxed);
        running_action("phase")
    })
    .with_cache_capacity(0);

    let mut world = ();
    let mut board = playact::blackboard::Blackboard::new();
    board.set(&PHASE, 1_u32);
    for value in [1_u32, 2, 1] {
        board.set(&PHASE, value);
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    assert_eq!(builds.load(Ordering::Relaxed), 3, "cache disabled rebuilds");

    let builds = Arc::new(AtomicUsize::new(0));
    let builds_for_factory = Arc::clone(&builds);
    let mut slot = SubtreeSlot::<(), u32>::new("slot", &PHASE, move |_key| {
        builds_for_factory.fetch_add(1, Ordering::Relaxed);
        running_action("phase")
    })
    .with_cache_capacity(1);
    board.set(&PHASE, 1_u32);
    for value in [1_u32, 2, 3, 1] {
        board.set(&PHASE, value);
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    // Capacity 1 keeps only the most recently stored phase.
    assert_eq!(builds.load(Ordering::Relaxed), 4);
}

#[test]
fn reset_clears_cached_subtrees() {
    let builds = Arc::new(AtomicUsize::new(0));
    let builds_for_factory = Arc::clone(&builds);
    let mut slot = SubtreeSlot::<(), u32>::new("slot", &PHASE, move |_key| {
        builds_for_factory.fetch_add(1, Ordering::Relaxed);
        running_action("phase")
    });
    let mut world = ();
    let mut board = playact::blackboard::Blackboard::new();
    board.set(&PHASE, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    slot.reset();
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(slot.tick(&mut ctx), Status::Running);
    }
    assert_eq!(builds.load(Ordering::Relaxed), 2);
}

#[test]
fn subtree_slot_snapshot_restores_active_subtree_state() {
    let factory = || -> BoxedNode<()> { Box::new(Wait::<()>::new(Duration::from_millis(100))) };

    let mut original = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &PHASE,
        move |_| factory(),
    )));
    original.blackboard_mut().set(&PHASE, 3_u32);
    let mut world = ();
    assert_eq!(
        original.tick(&mut world, Time::from_millis(0, 0)),
        Status::Running
    );

    let snapshot = original.snapshot();

    let mut restored = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &PHASE,
        move |_| factory(),
    )));
    restored.blackboard_mut().set(&PHASE, 3_u32);
    restored.restore(&snapshot).expect("restore");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
}

#[test]
fn subtree_slot_snapshot_after_key_removal_drops_active_subtree() {
    let factory = || -> BoxedNode<()> { Box::new(Wait::<()>::new(Duration::from_millis(100))) };
    let mut original = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &PHASE,
        move |_| factory(),
    )));
    original.blackboard_mut().set(&PHASE, 3_u32);
    let mut world = ();
    original.tick(&mut world, Time::from_millis(0, 0));

    original.blackboard_mut().remove(&PHASE);
    assert_eq!(
        original.tick(&mut world, Time::from_millis(1, 1)),
        Status::Failure
    );

    let snapshot = original.snapshot();
    let mut restored = BehaviorTree::new(Box::new(SubtreeSlot::<(), u32>::new(
        "slot",
        &PHASE,
        move |_| factory(),
    )));
    restored.blackboard_mut().set(&PHASE, 3_u32);
    restored.restore(&snapshot).expect("restore");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(500, 1)),
        Status::Running
    );
}

#[derive(Clone, PartialEq, Debug)]
struct CustomPhase(u32);

#[test]
fn subtree_slot_snapshot_supports_custom_key_codec() {
    let factory = || -> BoxedNode<()> { Box::new(Wait::<()>::new(Duration::from_millis(100))) };
    static CUSTOM: Key<CustomPhase> = Key::new("test.dynamic.custom_phase");
    let make_slot = || {
        SubtreeSlot::<(), CustomPhase>::new("slot", &CUSTOM, move |_| factory()).with_key_codec(
            |key: &CustomPhase| key.0.to_le_bytes().to_vec(),
            |bytes: &[u8]| {
                let array = <[u8; 4]>::try_from(bytes).ok()?;
                Some(CustomPhase(u32::from_le_bytes(array)))
            },
        )
    };
    let mut original = BehaviorTree::new(Box::new(make_slot()));
    original.blackboard_mut().set(&CUSTOM, CustomPhase(9));
    let mut world = ();
    assert_eq!(
        original.tick(&mut world, Time::from_millis(0, 0)),
        Status::Running
    );
    let snapshot = original.snapshot();

    let mut restored = BehaviorTree::new(Box::new(make_slot()));
    restored.blackboard_mut().set(&CUSTOM, CustomPhase(9));
    restored.restore(&snapshot).expect("restore");
    assert_eq!(
        restored.tick(&mut world, Time::from_millis(100, 100)),
        Status::Success
    );
}

#[test]
fn replace_subtree_aborts_the_old_subtree_and_installs_the_new_one() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_old = Arc::clone(&aborts);
    let mut tree = BehaviorTreeBuilder::<()>::new("replace")
        .selector(|b| {
            b.raw(Box::new(
                Action::new("old", |_| Status::Running).with_abort(move |_| {
                    aborts_in_old.fetch_add(1, Ordering::Relaxed);
                }),
            ))
            .id("branch")
            .action("fallback", |_| Status::Running)
        })
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);

    let old = tree
        .replace_subtree(
            &NodeId::new("branch"),
            Box::new(Action::new("new", |_| Status::Success)),
            &mut world,
            Time::ZERO,
        )
        .expect("replacement");
    assert_eq!(old.name(), "old");
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

    assert!(
        tree.replace_subtree(
            &NodeId::new("missing"),
            Box::new(Action::new("unused", |_| Status::Success)),
            &mut world,
            Time::ZERO,
        )
        .is_none()
    );
}

#[test]
fn replace_subtree_reaches_nested_nodes_and_services() {
    let mut tree = BehaviorTreeBuilder::<()>::new("replace")
        .sequence(|b| {
            b.sequence(|b| {
                b.raw(Box::new(Action::new("inner", |_| Status::Running)))
                    .id("inner")
            })
            .action("tail", |_| Status::Success)
        })
        .build()
        .expect("tree");
    let service_hits = Arc::new(AtomicU32::new(0));
    let hits = Arc::clone(&service_hits);
    tree.add_service(Box::new(
        Action::new("svc", move |_| {
            hits.fetch_add(1, Ordering::Relaxed);
            Status::Success
        })
        .with_name("service"),
    ));
    let mut world = ();
    tree.tick(&mut world, Time::ZERO);
    assert_eq!(service_hits.load(Ordering::Relaxed), 1);

    // Services currently have no stable id unless wrapped; nested static nodes do.
    let old = tree
        .replace_subtree(
            &NodeId::new("inner"),
            Box::new(Action::new("inner_new", |_| Status::Success)),
            &mut world,
            Time::ZERO,
        )
        .expect("nested replacement");
    assert_eq!(old.name(), "inner");
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[cfg(feature = "config")]
#[test]
fn configured_subtree_supports_port_passing() {
    use playact::config::{NodeRegistry, TreeSpec};

    static CHILD_IN: Key<u32> = Key::new("test.dynamic.child_in");
    static CHILD_OUT: Key<u32> = Key::new("test.dynamic.child_out");
    static PARENT_IN: Key<u32> = Key::new("test.dynamic.parent_in");
    static PARENT_OUT: Key<u32> = Key::new("test.dynamic.parent_out");

    let mut registry = NodeRegistry::<()>::new();
    registry.scoped_key(&CHILD_IN).expect("scoped key");
    registry.scoped_key(&CHILD_OUT).expect("scoped key");
    registry.scoped_key(&PARENT_IN).expect("scoped key");
    registry.scoped_key(&PARENT_OUT).expect("scoped key");
    registry
        .subtree(
            "bump",
            SubtreeFactory::new(|| {
                Box::new(Action::new("bump", |ctx| {
                    let value = ctx.blackboard_ref().get(&CHILD_IN).copied().unwrap_or(0);
                    ctx.blackboard().set(&CHILD_OUT, value + 1);
                    Status::Success
                }))
            }),
        )
        .expect("subtree");

    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "subtree",
            "name": "bump_instance",
            "template": "bump",
            "inputs": ["test.dynamic.child_in"],
            "outputs": ["test.dynamic.child_out"]
          }
        }
        "#,
    )
    .expect("parse spec");
    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.blackboard_mut().set(&CHILD_IN, 10_u32);
    tree.blackboard_mut().set(&CHILD_OUT, 99_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&CHILD_OUT), Some(&11));
    assert_eq!(tree.blackboard().get(&CHILD_IN), Some(&10));

    let mapped = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "subtree",
            "template": "bump",
            "input_mappings": [{ "from": "test.dynamic.parent_in", "to": "test.dynamic.child_in" }],
            "output_mappings": [{ "from": "test.dynamic.child_out", "to": "test.dynamic.parent_out" }]
          }
        }
        "#,
    )
    .expect("parse spec");
    let mut tree = mapped.build(&registry).expect("build tree");
    tree.blackboard_mut().set(&PARENT_IN, 4_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&PARENT_OUT), Some(&5));
    assert_eq!(tree.blackboard().get(&CHILD_IN), None);
}
