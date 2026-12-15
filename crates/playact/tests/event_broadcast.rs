//! Broadcast event bus: multiple independent subscribers over one channel.

use playact::event::BroadcastEventKey;
use playact::prelude::*;

static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.broadcast.bus");
static OTHER: BroadcastEventKey<u32> = BroadcastEventKey::new("test.broadcast.other");

fn with_ctx<R>(world: &mut (), board: &mut Blackboard, f: impl FnOnce(&mut Context<'_, ()>) -> R) -> R {
    let mut ctx = Context::new(world, board, Time::ZERO);
    f(&mut ctx)
}

#[test]
fn subscriptions_receive_future_events_independently() {
    let mut world = ();
    let mut board = Blackboard::new();

    let mut early = with_ctx(&mut world, &mut board, |ctx| BUS.subscribe(ctx));
    BUS.publish(
        &mut Context::new(&mut world, &mut board, Time::ZERO),
        1,
    );

    let mut late = with_ctx(&mut world, &mut board, |ctx| BUS.subscribe(ctx));
    BUS.publish(
        &mut Context::new(&mut world, &mut board, Time::ZERO),
        2,
    );

    let ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(early.next(&ctx), Some(1));
    assert_eq!(early.next(&ctx), Some(2));
    assert_eq!(early.next(&ctx), None);
    assert_eq!(late.next(&ctx), Some(2));
    assert_eq!(late.next(&ctx), None);
    assert!(OTHER.subscribe(&ctx).next(&ctx).is_none());
}

#[test]
fn bounded_channel_drops_oldest_events_for_slow_subscribers() {
    let mut world = ();
    let mut board = Blackboard::new();
    let mut sub = {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        BUS.init_bounded(&mut ctx, 2);
        BUS.subscribe(&ctx)
    };
    for value in [1, 2, 3] {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        BUS.publish(&mut ctx, value);
    }
    let ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(sub.next(&ctx), Some(2));
    assert_eq!(sub.next(&ctx), Some(3));
    assert_eq!(sub.next(&ctx), None);

    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    BUS.publish(&mut ctx, 4);
    assert_eq!(sub.next(&ctx), Some(4));
    assert_eq!(sub.next(&ctx), None);
}

#[test]
fn wait_node_works_with_multiple_waiters_in_parallel() {
    let tree_result = BehaviorTreeBuilder::<()>::new("waiters").parallel(
        Threshold::All,
        Threshold::Any,
        |b| {
            b.wait_for_broadcast_event(BUS)
                .wait_for_broadcast_event(BUS)
        },
    );
    let mut tree = tree_result.build().expect("tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    BUS.publish(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        7,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn wait_node_rearms_after_a_successful_activation() {
    let mut node = WaitForBroadcastEvent::<(), u32>::new(BUS);
    let mut world = ();
    let mut board = Blackboard::new();
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    BUS.publish(&mut Context::new(&mut world, &mut board, Time::ZERO), 1);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Success);
    }
    // A new activation subscribes from the current tail; the old event is not replayed.
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
    }
    BUS.publish(&mut Context::new(&mut world, &mut board, Time::ZERO), 2);
    {
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Success);
    }
}

#[cfg(feature = "config")]
#[test]
fn broadcast_wait_builds_from_config() {
    use playact::config::{NodeRegistry, TreeSpec};

    let mut registry = NodeRegistry::<()>::new();
    registry.broadcast_event_key(BUS).expect("register bus");

    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"wait_for_broadcast_event","name":"wait","event":"test.broadcast.bus"}}"#,
    )
    .expect("parse spec");
    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    BUS.publish(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        11,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}
