//! Value/key-change observer decorator: abort a running child when a watched
//! blackboard key changes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use playact::blackboard::Blackboard;
use playact::prelude::*;

static WATCHED: Key<u32> = Key::new("test.on_change.watched");
static OTHER: Key<u32> = Key::new("test.on_change.other");

#[test]
fn change_aborts_a_running_child_and_returns_failure() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let mut node = OnChange::<(), u32>::new(
        "watch",
        &WATCHED,
        Box::new(
            Action::new("hold", |_| Status::Running).with_abort(move |_| {
                aborts_in_child.fetch_add(1, Ordering::Relaxed);
            }),
        ),
    );

    let mut world = ();
    let mut board = Blackboard::new();
    board.set(&WATCHED, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    board.set(&OTHER, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    assert_eq!(aborts.load(Ordering::Relaxed), 0);

    board.set(&WATCHED, 2_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Failure);
    }
    assert_eq!(aborts.load(Ordering::Relaxed), 1);

    // A new activation starts the child again and snapshots the new version.
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    board.remove(&WATCHED);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Failure);
    }
    assert_eq!(aborts.load(Ordering::Relaxed), 2);
}

#[test]
fn terminal_child_result_is_forwarded_and_rearms() {
    let mut node = OnChange::<(), u32>::new(
        "watch",
        &WATCHED,
        Box::new(Action::new("done", |_| Status::Success)),
    );
    let mut world = ();
    let mut board = Blackboard::new();
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(node.tick(&mut ctx), Status::Success);
    assert_eq!(node.tick(&mut ctx), Status::Success);
}

#[test]
fn builder_on_change_wraps_a_branch() {
    let mut tree = BehaviorTreeBuilder::<()>::new("watch")
        .on_change(&WATCHED, |b| b.action("hold", |_| Status::Running))
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&WATCHED, 10_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    tree.blackboard_mut().set(&WATCHED, 11_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn reset_clears_observer_state_and_child_running_flag() {
    let aborts = Arc::new(AtomicU32::new(0));
    let aborts_in_child = Arc::clone(&aborts);
    let mut node = OnChange::<(), u32>::new(
        "watch",
        &WATCHED,
        Box::new(
            Action::new("hold", |_| Status::Running).with_abort(move |_| {
                aborts_in_child.fetch_add(1, Ordering::Relaxed);
            }),
        ),
    );
    let mut world = ();
    let mut board = Blackboard::new();
    board.set(&WATCHED, 1_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    node.reset();
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    board.set(&WATCHED, 2_u32);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Failure);
    }
    assert_eq!(aborts.load(Ordering::Relaxed), 1);
}

#[cfg(feature = "config")]
#[test]
fn on_change_builds_from_config() {
    use playact::config::{NodeRegistry, TreeSpec};

    let mut registry = NodeRegistry::<()>::new();
    registry.watch_key(WATCHED).expect("register watch key");
    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "on_change",
            "name": "watch",
            "key": "test.on_change.watched",
            "child": { "type": "action", "name": "hold" }
          }
        }
        "#,
    )
    .expect("parse spec");
    registry
        .action::<()>("hold", |_| |_: &mut Context<'_, ()>| Status::Running)
        .expect("action");

    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.blackboard_mut().set(&WATCHED, 1_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    tree.blackboard_mut().set(&WATCHED, 2_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}
