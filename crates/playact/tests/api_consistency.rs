//! Builder and macro capability parity.

use playact::prelude::*;

static MODE: Key<u32> = Key::new("test.api.mode");
static REQUIRED: Key<u32> = Key::new("test.api.required");
static PROVIDED: Key<u32> = Key::new("test.api.provided");

fn boxed_ok(name: &'static str) -> BoxedNode<()> {
    Box::new(Action::new(name, |_| Status::Success))
}

#[test]
fn builder_switch_selects_by_key_and_reports_duplicates() {
    let mut tree = BehaviorTreeBuilder::<()>::new("switch")
        .switch(
            "mode",
            &MODE,
            vec![
                (1, boxed_ok("one")),
                (
                    2,
                    Box::new(Action::new("two", |_| Status::Running)) as BoxedNode<()>,
                ),
            ],
        )
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&MODE, 1_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    tree.blackboard_mut().set(&MODE, 2_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    tree.blackboard_mut().remove(&MODE);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    let mut with_default = BehaviorTreeBuilder::<()>::new("switch")
        .switch_with_default(
            "mode",
            &MODE,
            vec![(1, boxed_ok("one"))],
            boxed_ok("default"),
        )
        .build()
        .expect("tree");
    assert_eq!(with_default.tick(&mut world, Time::ZERO), Status::Success);
    with_default.blackboard_mut().set(&MODE, 1_u32);
    assert_eq!(with_default.tick(&mut world, Time::ZERO), Status::Success);

    let error = BehaviorTreeBuilder::<()>::new("switch")
        .switch("mode", &MODE, vec![(1, boxed_ok("a")), (1, boxed_ok("b"))])
        .build()
        .err()
        .expect("duplicate branch");
    assert!(matches!(error, BuildError::DuplicateSwitchKey { .. }));
}

#[test]
fn builder_contract_checks_required_and_clears_provided_keys() {
    let mut tree = BehaviorTreeBuilder::<()>::new("contract")
        .contract(
            "guard",
            [&REQUIRED as &'static dyn KeySpec],
            [&PROVIDED as &'static dyn KeySpec],
            |b| b.action("ok", |_| Status::Success),
        )
        .build()
        .expect("tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    tree.blackboard_mut().set(&REQUIRED, 1_u32);
    tree.blackboard_mut().set(&PROVIDED, 99_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&PROVIDED), None);
}

#[test]
fn builder_identified_wraps_a_branch_with_an_id() {
    let tree = BehaviorTreeBuilder::<()>::new("ids")
        .identified("branch", |b| b.action("ok", |_| Status::Success))
        .build()
        .expect("tree");
    assert_eq!(
        tree.describe().id.as_ref().map(NodeId::as_str),
        Some("branch")
    );
}

#[cfg(feature = "macros")]
mod macros {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use playact::prelude::*;

    static MODE: Key<u32> = Key::new("test.api.macro.mode");
    static EVENTS: EventKey<u32> = EventKey::new("test.api.macro.events");
    static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.api.macro.bus");
    static INPUT: Key<u32> = Key::new("test.api.macro.input");
    static OUTPUT: Key<u32> = Key::new("test.api.macro.output");
    static REQUIRED: Key<u32> = Key::new("test.api.macro.required");

    #[test]
    fn macro_supports_identified_if_then_else_and_new_leaves() {
        let mut tree = bt!((), "macro_tree", identified("root_id") {
            if_then_else(|_ctx: &Context<'_, ()>| true) {
                action("then", |_| Status::Success),
                action("else", |_| Status::Running),
            }
        })
        .expect("tree");
        assert_eq!(
            tree.describe().id.as_ref().map(NodeId::as_str),
            Some("root_id")
        );
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut waited = bt!((), "waits", wait_until("ready", |_| true)).expect("tree");
        assert_eq!(waited.tick(&mut world, Time::ZERO), Status::Success);

        let mut events = bt!((), "events", wait_for_event(EVENTS)).expect("tree");
        assert_eq!(events.tick(&mut world, Time::ZERO), Status::Running);
        EVENTS.push(
            &mut Context::new(&mut world, events.blackboard_mut(), Time::ZERO),
            1,
        );
        assert_eq!(events.tick(&mut world, Time::ZERO), Status::Success);

        let mut broadcast = bt!((), "bus", wait_for_broadcast_event(BUS)).expect("tree");
        assert_eq!(broadcast.tick(&mut world, Time::ZERO), Status::Running);
        BUS.publish(
            &mut Context::new(&mut world, broadcast.blackboard_mut(), Time::ZERO),
            2,
        );
        assert_eq!(broadcast.tick(&mut world, Time::ZERO), Status::Success);

        let mut fallible = bt!(
            (),
            "try",
            try_action("try", |_| { Ok::<Status, &'static str>(Status::Success) })
        )
        .expect("tree");
        assert_eq!(fallible.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn macro_supports_probability_while_and_on_change() {
        let mut tree = bt!((), "decorators", probability(1.0, 7) {
            while_do(|_ctx: &Context<'_, ()>| false) {
                action("never", |_| Status::Running),
            }
        })
        .expect("tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_child = Arc::clone(&aborts);
        let mut watched = bt!((), "watch", on_change(&MODE) {
            raw(Box::new(Action::new("hold", |_| Status::Running).with_abort(
                move |_| {
                    aborts_in_child.fetch_add(1, Ordering::Relaxed);
                },
            )) as BoxedNode<()>),
        })
        .expect("tree");
        watched.blackboard_mut().set(&MODE, 1_u32);
        assert_eq!(watched.tick(&mut world, Time::ZERO), Status::Running);
        watched.blackboard_mut().set(&MODE, 2_u32);
        assert_eq!(watched.tick(&mut world, Time::ZERO), Status::Failure);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn macro_supports_scoped_contract_and_selector_like_leaves() {
        let mut scoped = bt!((), "scoped", scoped("scope", [&INPUT], [&OUTPUT]) {
            action("copy", |ctx| {
                let value = ctx.blackboard_ref().get(&INPUT).copied().unwrap_or(0);
                ctx.blackboard().set(&OUTPUT, value + 1);
                Status::Success
            }),
        })
        .expect("tree");
        let mut world = ();
        scoped.blackboard_mut().set(&INPUT, 4_u32);
        assert_eq!(scoped.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(scoped.blackboard().get(&OUTPUT), Some(&5));

        let mut contract = bt!((), "contract", contract("c", [&REQUIRED], []) {
            action("ok", |_| Status::Success),
        })
        .expect("tree");
        assert_eq!(contract.tick(&mut world, Time::ZERO), Status::Failure);
        contract.blackboard_mut().set(&REQUIRED, 1_u32);
        assert_eq!(contract.tick(&mut world, Time::ZERO), Status::Success);

        let mut weighted = bt!(
            (),
            "weighted",
            weighted_random_selector(
                vec![WeightedChild::new(
                    1,
                    Box::new(Action::new("ok", |_| Status::Success)) as BoxedNode<()>
                )],
                7
            )
        )
        .expect("tree");
        assert_eq!(weighted.tick(&mut world, Time::ZERO), Status::Success);

        let mut utility = bt!(
            (),
            "utility",
            utility_selector(vec![UtilityChild::new(
                |_: &Context<'_, ()>| 1.0,
                Box::new(Action::new("ok", |_| Status::Success)) as BoxedNode<()>
            )])
        )
        .expect("tree");
        assert_eq!(utility.tick(&mut world, Time::ZERO), Status::Success);

        let mut switch = bt!(
            (),
            "switch",
            switch(
                "mode",
                &MODE,
                vec![(
                    1,
                    Box::new(Action::new("ok", |_| Status::Success)) as BoxedNode<()>
                )]
            )
        )
        .expect("tree");
        switch.blackboard_mut().set(&MODE, 1_u32);
        assert_eq!(switch.tick(&mut world, Time::ZERO), Status::Success);

        let template = SubtreeFactory::new(|| Box::new(Action::new("tpl", |_| Status::Success)));
        let mut subtree = bt!((), "subtree", subtree(&template)).expect("tree");
        assert_eq!(subtree.tick(&mut world, Time::ZERO), Status::Success);
    }
}
