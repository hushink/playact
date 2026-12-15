//! Batch 4: expression builtins, any-broadcast waits, dynamic command
//! emission, and configuration support for async composites.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use playact::expr::{ExprType, ExprValue, compile};
use playact::prelude::*;

static BUS_A: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch4.bus_a");
static BUS_B: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch4.bus_b");
static COMMANDS: Key<CommandBuffer<u32>> = Key::new("test.batch4.commands");

fn eval(expr: &str) -> ExprValue {
    compile(expr, &[])
        .expect("compile expression")
        .eval(&Blackboard::new())
        .expect("evaluate expression")
}

#[test]
fn expression_builtins_evaluate_numeric_functions() {
    assert_eq!(eval("abs(-5)"), ExprValue::Int(5));
    assert_eq!(eval("abs(5)"), ExprValue::Int(5));
    assert_eq!(eval("abs(-2.5)"), ExprValue::Float(2.5));

    assert_eq!(eval("min(3, 7, 5)"), ExprValue::Int(3));
    assert_eq!(eval("max(3, 7, 5)"), ExprValue::Int(7));
    assert_eq!(eval("min(3.5, 7, 5)"), ExprValue::Float(3.5));
    assert_eq!(eval("max(3, 7.25, 5)"), ExprValue::Float(7.25));

    assert_eq!(eval("clamp(15, 0, 10)"), ExprValue::Int(10));
    assert_eq!(eval("clamp(-3, 0, 10)"), ExprValue::Int(0));
    assert_eq!(eval("clamp(5, 0, 10)"), ExprValue::Int(5));
    assert_eq!(eval("clamp(5, 0.0, 10.0)"), ExprValue::Float(5.0));

    assert_eq!(eval("floor(2.7)"), ExprValue::Float(2.0));
    assert_eq!(eval("floor(-2.1)"), ExprValue::Float(-3.0));
    assert_eq!(eval("ceil(2.1)"), ExprValue::Float(3.0));
    assert_eq!(eval("ceil(-2.1)"), ExprValue::Float(-2.0));
    assert_eq!(eval("round(2.5)"), ExprValue::Float(3.0));
    assert_eq!(eval("round(-2.5)"), ExprValue::Float(-3.0));
    assert_eq!(eval("floor(3)"), ExprValue::Int(3));
    assert_eq!(eval("round(-3)"), ExprValue::Int(-3));

    let min_expr = compile("min(1, 2.0)", &[]).expect("compile min");
    assert_eq!(min_expr.result_type(), ExprType::Float);
    let int_expr = compile("min(1, 2)", &[]).expect("compile int min");
    assert_eq!(int_expr.result_type(), ExprType::Int);

    let unknown = compile("median(1, 2)", &[]).expect_err("unknown function");
    assert!(unknown.message().contains("median"));
    let arity = compile("clamp(1, 2)", &[]).expect_err("bad arity");
    assert!(arity.message().contains("clamp"));
    let non_numeric = compile("abs(true)", &[]).expect_err("bad type");
    assert!(non_numeric.message().contains("abs"));
    let min_arity = compile("min(1)", &[]).expect_err("min needs two");
    assert!(min_arity.message().contains("min"));
    let empty_args = compile("max()", &[]).expect_err("max needs args");
    assert!(empty_args.message().contains("max"));
    let bounds = compile("clamp(5, 10, 0)", &[])
        .expect("compile bounds")
        .eval(&Blackboard::new())
        .expect_err("invalid bounds");
    assert!(bounds.message().contains("clamp"));
}

#[test]
fn expression_builtins_work_in_conditions_and_writes() {
    static HP: Key<i32> = Key::new("test.batch4.hp");
    let keys: Vec<Arc<dyn playact::ExprKeySpec>> = vec![Arc::new(HP)];
    let low = compile("test.batch4.hp < 30", &keys).expect("compile condition");
    assert!(low.result_type() == ExprType::Bool);

    let clamped = compile("clamp(test.batch4.hp - 10, 0, 100)", &keys).expect("compile write");
    let mut tree = BehaviorTreeBuilder::<()>::new("clamped")
        .expr_set_value("hp", &HP, clamped)
        .build()
        .expect("tree");
    tree.blackboard_mut().set(&HP, 5);
    assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&HP), Some(&0));
    tree.blackboard_mut().set(&HP, 500);
    assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&HP), Some(&100));
}

#[test]
fn wait_for_any_broadcast_event_rearms_and_sees_all_subscribers() {
    let shared = SharedBlackboard::new();
    let mut tree = BehaviorTreeBuilder::<()>::new("wait_any_bus")
        .wait_for_any_broadcast_event(vec![BUS_A, BUS_B])
        .build()
        .expect("wait any broadcast");
    let mut second = BehaviorTreeBuilder::<()>::new("wait_any_bus2")
        .wait_for_any_broadcast_event(vec![BUS_A, BUS_B])
        .build()
        .expect("second wait any broadcast");
    let mut world = ();
    assert_eq!(
        shared.tick(&mut tree, &mut world, Time::ZERO),
        Status::Running
    );
    assert!(tree.wake_hint().on_event);
    assert_eq!(
        shared.tick(&mut second, &mut world, Time::ZERO),
        Status::Running
    );

    let mut publisher = BehaviorTreeBuilder::<()>::new("publish")
        .publish_broadcast_event("publish", BUS_B, 9_u32)
        .build()
        .expect("publisher");
    assert_eq!(
        shared.tick(&mut publisher, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.tick(&mut tree, &mut world, Time::ZERO),
        Status::Success
    );
    assert_eq!(
        shared.tick(&mut second, &mut world, Time::ZERO),
        Status::Success
    );
    // Subscription is rearmed at the current tail.
    assert_eq!(
        shared.tick(&mut tree, &mut world, Time::ZERO),
        Status::Running
    );
}

#[test]
fn emit_command_with_closure_generates_commands_from_context() {
    let mut tree = BehaviorTreeBuilder::<u32>::new("dynamic_command")
        .emit_command_with("dynamic", &COMMANDS, |ctx| {
            let value = *ctx.world() + 10;
            *ctx.world() += 1;
            value
        })
        .build()
        .expect("dynamic command tree");
    let mut world = 0;
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(
        tree.blackboard()
            .get(&COMMANDS)
            .map(CommandBuffer::as_slice),
        Some([10_u32, 11_u32].as_slice())
    );
}

struct ScriptedTask {
    remaining: u32,
    result: Status,
    cancels: Arc<AtomicU32>,
}

impl AsyncTask for ScriptedTask {
    fn poll(&mut self) -> Status {
        if self.remaining == 0 {
            self.result
        } else {
            self.remaining -= 1;
            Status::Running
        }
    }

    fn cancel(&mut self) {
        self.cancels.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(feature = "config")]
mod config {
    use super::*;
    use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};

    static CFG_A: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch4.config.bus_a");
    static CFG_B: BroadcastEventKey<u32> = BroadcastEventKey::new("test.batch4.config.bus_b");
    static CFG_TEXT: BroadcastEventKey<String> =
        BroadcastEventKey::new("test.batch4.config.bus_text");

    fn async_registry() -> NodeRegistry<()> {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .async_task::<u32>("scripted_ok", |remaining| {
                move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
                    Box::new(ScriptedTask {
                        remaining,
                        result: Status::Success,
                        cancels: Arc::new(AtomicU32::new(0)),
                    })
                }
            })
            .expect("register ok task");
        registry
            .async_task::<()>("fail_now", |_| {
                |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
                    Box::new(ScriptedTask {
                        remaining: 0,
                        result: Status::Failure,
                        cancels: Arc::new(AtomicU32::new(0)),
                    })
                }
            })
            .expect("register failing task");
        registry
    }

    #[test]
    fn config_async_sequence_fallback_and_parallel_build() {
        let registry = async_registry();
        let mut world = ();

        let sequence_spec = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "async_sequence",
                "tasks": [
                  {"task": "scripted_ok", "params": 1},
                  {"task": "scripted_ok", "params": 0}
                ]
              }
            }"#,
        )
        .expect("parse async sequence");
        let mut sequence = sequence_spec.build(&registry).expect("async sequence");
        assert_eq!(sequence.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(sequence.tick(&mut world, Time::ZERO), Status::Success);

        let fallback_spec = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "async_fallback",
                "tasks": [
                  {"task": "fail_now"},
                  {"task": "scripted_ok", "params": 0}
                ]
              }
            }"#,
        )
        .expect("parse async fallback");
        let mut fallback = fallback_spec.build(&registry).expect("async fallback");
        assert_eq!(fallback.tick(&mut world, Time::ZERO), Status::Success);

        let parallel_spec = TreeSpec::from_json_str(
            r#"{
              "root": {
                "type": "async_parallel",
                "tasks": [
                  {"task": "scripted_ok", "params": 1},
                  {"task": "scripted_ok", "params": 0}
                ]
              }
            }"#,
        )
        .expect("parse async parallel");
        let mut parallel = parallel_spec.build(&registry).expect("async parallel");
        assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Success);

        let unknown_spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"async_sequence","tasks":[{"task":"missing"}]}}"#,
        )
        .expect("parse unknown task");
        let error = unknown_spec.build(&registry).err().expect("unknown task");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownAsyncTask { .. }
        ));
        assert_eq!(error.path(), Some("root.tasks[0]"));

        let bad_params = TreeSpec::from_json_str(
            r#"{"root":{"type":"async_sequence","tasks":[{"task":"scripted_ok","params":"nope"}]}}"#,
        )
        .expect("parse bad params");
        let error = bad_params.build(&registry).err().expect("bad params");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
        assert_eq!(error.path(), Some("root.tasks[0]"));
    }

    #[test]
    fn config_wait_for_any_broadcast_event_and_type_mismatch() {
        let mut registry = NodeRegistry::<()>::new();
        registry.broadcast_event_key(CFG_A).expect("bus a");
        registry.broadcast_event_key(CFG_B).expect("bus b");
        registry.broadcast_event_key(CFG_TEXT).expect("bus text");

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_broadcast_event","events":["test.batch4.config.bus_a","test.batch4.config.bus_b"]}}"#,
        )
        .expect("parse wait any broadcast");
        let mut tree = spec.build(&registry).expect("wait any broadcast tree");
        assert_eq!(tree.tick(&mut (), Time::ZERO), Status::Running);
        let publisher = TreeSpec::from_json_str(
            r#"{"root":{"type":"publish_broadcast_event","event":"test.batch4.config.bus_a","value":4}}"#,
        )
        .expect("parse publish");
        let mut publisher = publisher.build(&registry).expect("publisher");
        let shared = SharedBlackboard::new();
        assert_eq!(
            shared.tick(&mut publisher, &mut (), Time::ZERO),
            Status::Success
        );
        assert_eq!(shared.tick(&mut tree, &mut (), Time::ZERO), Status::Success);

        let mismatch = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_broadcast_event","events":["test.batch4.config.bus_a","test.batch4.config.bus_text"]}}"#,
        )
        .expect("parse mismatch");
        let error = mismatch.build(&registry).err().expect("mismatch fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_any_broadcast_event","events":["missing"]}}"#,
        )
        .expect("parse unknown");
        let error = unknown.build(&registry).err().expect("unknown fails");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownBroadcastEventKey { .. }
        ));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn schema_injects_async_task_and_any_broadcast_names() {
        let registry = async_registry();
        let schema = registry.json_schema();
        let task_enum = schema
            .pointer("/$defs/AsyncTaskStepSpec/properties/task/enum")
            .and_then(|value| value.as_array())
            .expect("async task enum");
        assert!(task_enum.iter().any(|value| value == "scripted_ok"));
        let node_kinds: Vec<&str> = schema
            .pointer("/$defs/SpecNode/oneOf")
            .and_then(|value| value.as_array())
            .expect("SpecNode variants")
            .iter()
            .filter_map(|variant| variant.pointer("/properties/type/const")?.as_str())
            .collect();
        assert!(node_kinds.contains(&"async_sequence"));
        assert!(node_kinds.contains(&"wait_for_any_broadcast_event"));
    }
}

#[cfg(feature = "macros")]
mod macros {
    use super::*;

    #[test]
    fn bt_macro_supports_batch4_nodes() {
        let mut world = ();
        let mut wait_tree = playact::bt!(
            (),
            "macro_wait_any_bus",
            wait_for_any_broadcast_event(vec![BUS_A, BUS_B])
        )
        .expect("macro wait any bus");
        assert_eq!(wait_tree.tick(&mut world, Time::ZERO), Status::Running);

        let mut commands = playact::bt!(
            (),
            "macro_dynamic_command",
            emit_command_with("dynamic", &COMMANDS, |_ctx: &mut Context<'_, ()>| 6_u32)
        )
        .expect("macro dynamic command");
        assert_eq!(commands.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(
            commands
                .blackboard()
                .get(&COMMANDS)
                .map(CommandBuffer::as_slice),
            Some([6_u32].as_slice())
        );
    }
}
