//! Batch 1 nodes: expression writes, key comparison, event leaves,
//! key-change waits, random sequences, log/constant leaves, and entry parity.

use std::sync::Arc;

use playact::expr::{ExprKeySpec, compile};
use playact::prelude::*;

static HP: Key<i32> = Key::new("test.batch1.hp");
static HP_B: Key<i32> = Key::new("test.batch1.hp_b");
static TINY: Key<u8> = Key::new("test.batch1.tiny");
static FLAG: Key<bool> = Key::new("test.batch1.flag");
static NAME: Key<String> = Key::new("test.batch1.name");
static CHANGED: Key<u32> = Key::new("test.batch1.changed");
static EVENTS: EventKey<u32> = EventKey::new("test.batch1.events");
static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch1.bus");

#[test]
fn expr_set_value_writes_typed_values_and_reports_conversion_failures() {
    let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(HP)];
    let hurt_expr = compile("test.batch1.hp - 3", &keys).expect("compile hurt expression");
    let mut tree = BehaviorTreeBuilder::<()>::new("expr_set")
        .expr_set_value("hurt", &HP, hurt_expr)
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 10);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&HP), Some(&7));

    let flag_expr = compile(
        "test.batch1.hp < 10",
        &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
    )
    .expect("compile flag");
    let mut flag_tree = BehaviorTreeBuilder::<()>::new("flag")
        .expr_set_value("low", &FLAG, flag_expr)
        .build()
        .expect("flag tree");
    flag_tree.blackboard_mut().set(&HP, 4);
    assert_eq!(flag_tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(flag_tree.blackboard().get(&FLAG), Some(&true));

    let name_expr = compile("\"ready\"", &[]).expect("compile string");
    let mut name_tree = BehaviorTreeBuilder::<()>::new("name")
        .expr_set_value("stage", &NAME, name_expr)
        .build()
        .expect("name tree");
    assert_eq!(name_tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        name_tree.blackboard().get(&NAME).map(String::as_str),
        Some("ready")
    );

    let overflow = compile("300", &[]).expect("compile overflow");
    let mut tiny_tree = BehaviorTreeBuilder::<()>::new("tiny")
        .expr_set_value("tiny", &TINY, overflow)
        .build()
        .expect("tiny tree");
    assert_eq!(tiny_tree.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(tiny_tree.blackboard().get(&TINY), None);
}

#[test]
fn builder_expr_helpers_build_condition_guard_while_and_if_then_else() {
    let condition = compile(
        "test.batch1.hp < 10",
        &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
    )
    .expect("condition");
    let mut tree = BehaviorTreeBuilder::<()>::new("expr_condition")
        .expr_condition("low_hp", condition)
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 5);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    tree.blackboard_mut().set(&HP, 15);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    let guard = compile(
        "test.batch1.hp < 10",
        &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
    )
    .expect("guard");
    let mut guarded = BehaviorTreeBuilder::<()>::new("expr_guard")
        .expr_guard(guard, |b| b.action("work", |_| Status::Success))
        .build()
        .expect("guard tree");
    guarded.blackboard_mut().set(&HP, 20);
    assert_eq!(guarded.tick(&mut world, Time::ZERO), Status::Failure);

    let branch = compile(
        "test.batch1.hp < 10",
        &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
    )
    .expect("branch");
    let mut branch_tree = BehaviorTreeBuilder::<()>::new("expr_if")
        .expr_if_then_else(
            branch,
            |b| b.action("then", |_| Status::Success),
            |b| b.action("else", |_| Status::Failure),
        )
        .build()
        .expect("branch tree");
    branch_tree.blackboard_mut().set(&HP, 1);
    assert_eq!(branch_tree.tick(&mut world, Time::ZERO), Status::Success);
    branch_tree.blackboard_mut().set(&HP, 20);
    assert_eq!(branch_tree.tick(&mut world, Time::ZERO), Status::Failure);

    let wait = compile(
        "test.batch1.hp >= 10",
        &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
    )
    .expect("wait");
    let mut wait_tree = BehaviorTreeBuilder::<()>::new("expr_wait")
        .expr_wait_until("ready", wait)
        .build()
        .expect("wait tree");
    wait_tree.blackboard_mut().set(&HP, 3);
    assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Running);
    wait_tree.blackboard_mut().set(&HP, 10);
    assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn compare_keys_compares_two_typed_values_and_missing_keys_fail() {
    let mut tree = BehaviorTreeBuilder::<()>::new("compare_keys")
        .compare_keys("hp_lt_cap", &HP, &HP_B, CompareOp::Lt)
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 4);
    tree.blackboard_mut().set(&HP_B, 10);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    tree.blackboard_mut().set(&HP, 10);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    tree.blackboard_mut().set(&HP, 3);
    tree.blackboard_mut().remove(&HP_B);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn emit_and_publish_event_leaves_produce_events() {
    let mut emitter = BehaviorTreeBuilder::<()>::new("emit")
        .emit_event("emit", EVENTS, 7_u32)
        .build()
        .expect("emitter");
    let mut world = ();
    assert_eq!(emitter.tick(&mut world, Time::ZERO), Status::Success);
    let popped = EVENTS.pop(&mut Context::new(
        &mut world,
        emitter.blackboard_mut(),
        Time::ZERO,
    ));
    assert_eq!(popped, Some(7));

    let mut subscriber = BehaviorTreeBuilder::<()>::new("subscriber")
        .wait_for_broadcast_event(BUS)
        .build()
        .expect("subscriber");
    let mut publisher = BehaviorTreeBuilder::<()>::new("publisher")
        .publish_broadcast_event("publish", BUS, 9_u32)
        .build()
        .expect("publisher");
    let shared = SharedBlackboard::new();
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
}

#[test]
fn wait_for_key_change_arms_wakes_and_rearms() {
    let signal = WakeSignal::new();
    let mut board = Blackboard::new();
    signal.install(&mut board);
    let mut world = ();
    let before = signal.generation();
    board.set(&CHANGED, 1_u32);
    assert!(
        signal.generation() > before,
        "blackboard mutations should notify the wake signal"
    );
    board.set(&CHANGED, 2_u32);
    assert!(signal.generation() > before + 1);

    let mut tree = BehaviorTreeBuilder::<()>::new("wait_change")
        .wait_for_key_change(&CHANGED)
        .build()
        .expect("tree");
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    let hint = tree.wake_hint();
    assert!(!hint.poll);
    assert!(hint.on_event);
    tree.blackboard_mut().set(&CHANGED, 3_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    // Next tick re-arms at the current version.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    tree.reset();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
}

#[test]
fn random_sequence_is_deterministic_and_visits_every_child() {
    fn build_node(seed: u64) -> RandomSequence<Vec<u32>> {
        let children: Vec<BoxedNode<Vec<u32>>> = [1_u32, 2, 3]
            .into_iter()
            .map(|id| {
                Box::new(Action::new(
                    "step",
                    move |ctx: &mut Context<'_, Vec<u32>>| {
                        ctx.world().push(id);
                        Status::Success
                    },
                )) as BoxedNode<Vec<u32>>
            })
            .collect();
        RandomSequence::new(children, seed)
    }

    let mut world = Vec::new();
    let mut board = Blackboard::new();
    let mut first = build_node(7);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(first.tick(&mut ctx), Status::Success);
    let order = world.clone();
    assert_eq!(order.len(), 3);
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![1, 2, 3]);

    world.clear();
    let mut second = build_node(7);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(second.tick(&mut ctx), Status::Success);
    assert_eq!(world, order, "same seed must produce the same order");

    let mut tree = BehaviorTreeBuilder::<Vec<u32>>::new("random_seq")
        .random_sequence(11, |b| {
            b.action("a", |ctx| {
                ctx.world().push(1);
                Status::Success
            })
            .action("b", |ctx| {
                ctx.world().push(2);
                Status::Success
            })
        })
        .build()
        .expect("tree");
    let mut loop_world = Vec::new();
    assert_eq!(tree.tick(&mut loop_world, Time::ZERO), Status::Success);
    assert_eq!(loop_world.len(), 2);
}

#[test]
fn weighted_random_sequence_respects_zero_weights_and_failure() {
    fn build_weighted(weights: [u32; 3], seed: u64) -> WeightedRandomSequence<Vec<u32>> {
        let children: Vec<WeightedChild<Vec<u32>>> = [1_u32, 2, 3]
            .into_iter()
            .zip(weights)
            .map(|(id, weight)| {
                WeightedChild::new(
                    weight,
                    Box::new(Action::new(
                        "step",
                        move |ctx: &mut Context<'_, Vec<u32>>| {
                            ctx.world().push(id);
                            Status::Success
                        },
                    )) as BoxedNode<Vec<u32>>,
                )
            })
            .collect();
        WeightedRandomSequence::new(children, seed)
    }

    let mut world = Vec::new();
    let mut board = Blackboard::new();
    let mut only_middle = build_weighted([0, 1, 0], 3);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(only_middle.tick(&mut ctx), Status::Success);
    assert_eq!(world, vec![2]);

    world.clear();
    let mut zero = build_weighted([0, 0, 0], 3);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(zero.tick(&mut ctx), Status::Failure);
    assert!(world.is_empty());

    world.clear();
    let mut a = build_weighted([1, 2, 3], 9);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(a.tick(&mut ctx), Status::Success);
    let first_order = world.clone();
    assert_eq!(first_order.len(), 3);
    world.clear();
    let mut b = build_weighted([1, 2, 3], 9);
    let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
    assert_eq!(b.tick(&mut ctx), Status::Success);
    assert_eq!(world, first_order);
}

#[test]
fn log_and_constant_leaves_return_expected_statuses() {
    let mut world = ();
    for (mut node, expected, kind) in [
        (
            Box::new(Succeed::<()>::new()) as BoxedNode<()>,
            Status::Success,
            Kind::Succeed,
        ),
        (
            Box::new(Fail::<()>::new()) as BoxedNode<()>,
            Status::Failure,
            Kind::Fail,
        ),
        (
            Box::new(AlwaysRunning::<()>::new()) as BoxedNode<()>,
            Status::Running,
            Kind::AlwaysRunning,
        ),
        (
            Box::new(Noop::<()>::new()) as BoxedNode<()>,
            Status::Success,
            Kind::Noop,
        ),
        (
            Box::new(Log::<()>::new("log", "hello")),
            Status::Success,
            Kind::Log,
        ),
    ] {
        assert_eq!(node.kind(), kind);
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), expected);
    }

    let log = Log::<()>::new("named", "heat warning").with_level(LogLevel::Warn);
    assert_eq!(log.name(), "named");
    assert!(
        log.details()
            .iter()
            .any(|(key, value)| key == "message" && value == "heat warning")
    );

    let mut builder_tree = BehaviorTreeBuilder::<()>::new("builder_consts")
        .sequence(|b| b.succeed().log("say", "ok").noop())
        .build()
        .expect("tree");
    assert_eq!(builder_tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn builder_compare_keys_and_wait_for_change_work() {
    let mut tree = BehaviorTreeBuilder::<()>::new("mixed")
        .sequence(|b| {
            b.compare_keys("cmp", &HP, &HP_B, CompareOp::Eq)
                .wait_for_key_change(&CHANGED)
        })
        .build()
        .expect("tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 1);
    tree.blackboard_mut().set(&HP_B, 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    tree.blackboard_mut().set(&CHANGED, 9_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[cfg(feature = "config")]
mod config {
    use super::*;
    use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};

    static CFG_HP: Key<i32> = Key::new("test.batch1.config.hp");
    static CFG_A: Key<i32> = Key::new("test.batch1.config.a");
    static CFG_B: Key<i32> = Key::new("test.batch1.config.b");
    static CFG_EVENT: EventKey<u32> = EventKey::new("test.batch1.config.event");
    static CFG_BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch1.config.bus");
    static CFG_CHANGED: Key<u32> = Key::new("test.batch1.config.changed");
    static CFG_FLAG: Key<bool> = Key::new("test.batch1.config.flag");

    #[test]
    fn config_expr_set_value_and_compare_keys_work() {
        let mut registry = NodeRegistry::<()>::new();
        registry.expr_key(CFG_HP).expect("expr key");
        registry.compare_key(CFG_A).expect("compare a");
        registry.compare_key(CFG_B).expect("compare b");

        let spec = TreeSpec::from_json_str(
            r#"
            {
              "root": {
                "type": "sequence",
                "children": [
                  {"type": "expr_set_value", "key": "test.batch1.config.hp", "expr": "10"},
                  {"type": "expr_set_value", "key": "test.batch1.config.hp", "expr": "test.batch1.config.hp - 4"},
                  {"type": "compare_keys", "left": "test.batch1.config.a", "right": "test.batch1.config.b", "op": "lt"}
                ]
              }
            }
            "#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        tree.blackboard_mut().set(&CFG_A, 1);
        tree.blackboard_mut().set(&CFG_B, 2);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&CFG_HP), Some(&6));

        tree.blackboard_mut().set(&CFG_A, 2);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    }

    #[test]
    fn config_expr_set_value_rejects_type_mismatch_and_unknown_key() {
        let mut registry = NodeRegistry::<()>::new();
        registry.expr_key(CFG_HP).expect("expr key");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"expr_set_value","key":"test.batch1.config.hp","expr":"true"}}"#,
        )
        .expect("parse spec");
        let error = spec.build(&registry).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidExpression { .. }
        ));

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"expr_set_value","key":"missing","expr":"1"}}"#,
        )
        .expect("parse spec");
        let error = spec.build(&registry).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownCompareKey { .. }
                | ConfigBuildErrorKind::InvalidExpression { .. }
        ));
    }

    #[test]
    fn config_compare_keys_rejects_unknown_and_mismatched_keys() {
        let mut registry = NodeRegistry::<()>::new();
        registry.compare_key(CFG_A).expect("compare a");
        registry.compare_key(CFG_FLAG).expect("compare flag");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"compare_keys","left":"test.batch1.config.a","right":"missing","op":"eq"}}"#,
        )
        .expect("parse spec");
        let error = spec.build(&registry).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownCompareKey { .. }
        ));

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"compare_keys","left":"test.batch1.config.a","right":"test.batch1.config.flag","op":"eq"}}"#,
        )
        .expect("parse spec");
        let error = spec.build(&registry).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
    }

    #[test]
    fn config_event_and_broadcast_emit_leaves_work() {
        let mut registry = NodeRegistry::<()>::new();
        registry.event_key(CFG_EVENT).expect("event key");
        registry.broadcast_event_key(CFG_BUS).expect("bus key");

        let spec = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "sequence",
                "children": [
                  {"type": "emit_event", "event": "test.batch1.config.event", "value": 7},
                  {"type": "wait_for_event", "event": "test.batch1.config.event"}
                ]
              }
            }"#,
        )
        .expect("parse spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let sub_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_broadcast_event","event":"test.batch1.config.bus"}}"#,
        )
        .expect("parse sub");
        let pub_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"publish_broadcast_event","event":"test.batch1.config.bus","value":9}}"#,
        )
        .expect("parse pub");
        let mut subscriber = sub_spec.build(&registry).expect("sub");
        let mut publisher = pub_spec.build(&registry).expect("pub");
        let shared = SharedBlackboard::new();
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
    }

    #[test]
    fn config_wait_for_key_change_random_sequences_log_and_constants() {
        let mut registry = NodeRegistry::<()>::new();
        registry.watch_key(CFG_CHANGED).expect("watch key");
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_key_change","key":"test.batch1.config.changed"}}"#,
        )
        .expect("parse wait");
        let mut waiter = spec.build(&registry).expect("wait tree");
        let mut world = ();
        assert_eq!(waiter.tick(&mut world, Time::ZERO), Status::Running);
        waiter.blackboard_mut().set(&CFG_CHANGED, 1_u32);
        assert_eq!(waiter.tick(&mut world, Time::ZERO), Status::Success);

        let registry = NodeRegistry::<()>::new();
        let random = TreeSpec::from_json_str(
            r#"{"root":{"type":"random_sequence","seed":7,"children":[{"type":"succeed"},{"type":"noop"}]}}"#,
        )
        .expect("parse random");
        let mut random_tree = random.build(&registry).expect("random");
        assert_eq!(random_tree.tick(&mut world, Time::ZERO), Status::Success);

        let zero = TreeSpec::from_json_str(
            r#"{"root":{"type":"weighted_random_sequence","seed":7,"weights":[0],"children":[{"type":"succeed"}]}}"#,
        )
        .expect("parse weighted");
        let mut zero_tree = zero.build(&registry).expect("weighted");
        assert_eq!(zero_tree.tick(&mut world, Time::ZERO), Status::Failure);

        let log_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"sequence","children":[
                {"type":"log","name":"say","level":"warn","message":"careful"},
                {"type":"succeed"},
                {"type":"noop"}
            ]}}"#,
        )
        .expect("parse log");
        let mut log_tree = log_spec.build(&registry).expect("log tree");
        assert_eq!(log_tree.tick(&mut world, Time::ZERO), Status::Success);

        let fail_spec = TreeSpec::from_json_str(r#"{"root":{"type":"fail"}}"#).expect("parse fail");
        let mut fail_tree = fail_spec.build(&registry).expect("fail tree");
        assert_eq!(fail_tree.tick(&mut world, Time::ZERO), Status::Failure);

        let running_spec = TreeSpec::from_json_str(r#"{"root":{"type":"always_running"}}"#)
            .expect("parse running");
        let mut running_tree = running_spec.build(&registry).expect("running tree");
        assert_eq!(running_tree.tick(&mut world, Time::ZERO), Status::Running);
    }
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;

    #[test]
    fn bt_macro_supports_batch1_nodes() {
        let expr = compile(
            "test.batch1.hp < 10",
            &[Arc::new(HP) as Arc<dyn ExprKeySpec>],
        )
        .expect("compile");
        let mut cond_tree = bt!((), "macro_expr", expr_condition("low", expr)).expect("tree");
        let mut world = ();
        cond_tree.blackboard_mut().set(&HP, 5);
        assert_eq!(cond_tree.tick(&mut world, Time::ZERO), Status::Success);

        let set_expr = compile("5", &[]).expect("compile set");
        let mut set_tree =
            bt!((), "macro_set", expr_set_value("set_hp", &HP, set_expr)).expect("tree");
        assert_eq!(set_tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(set_tree.blackboard().get(&HP), Some(&5));

        let mut cmp_tree = bt!(
            (),
            "macro_cmp",
            compare_keys("cmp", &HP, &HP_B, CompareOp::Lt)
        )
        .expect("tree");
        cmp_tree.blackboard_mut().set(&HP, 1);
        cmp_tree.blackboard_mut().set(&HP_B, 2);
        assert_eq!(cmp_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut emit_tree = bt!((), "macro_emit", emit_event("emit", EVENTS, 5_u32)).expect("tree");
        assert_eq!(emit_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut const_tree = bt!((), "macro_consts", sequence { succeed(), noop() }).expect("tree");
        assert_eq!(const_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut log_tree = bt!((), "macro_log", log("say", "hello")).expect("tree");
        assert_eq!(log_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut random_tree =
            bt!((), "macro_random", random_sequence(7) { succeed(), succeed() }).expect("tree");
        assert_eq!(random_tree.tick(&mut world, Time::ZERO), Status::Success);

        let mut wait_tree = bt!((), "macro_wait", wait_for_key_change(&CHANGED)).expect("tree");
        assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Running);
        wait_tree.blackboard_mut().set(&CHANGED, 1_u32);
        assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Success);
    }
}
