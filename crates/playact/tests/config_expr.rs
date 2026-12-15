#![cfg(feature = "config")]

//! Inline expression conditions in configuration files.

use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};
use playact::prelude::*;

static HP: Key<i64> = Key::new("test.config_expr.hp");
static READY: Key<bool> = Key::new("test.config_expr.ready");

fn registry() -> NodeRegistry<()> {
    let mut registry = NodeRegistry::<()>::new();
    registry.expr_key(HP).expect("register expr key");
    registry.expr_key(READY).expect("register expr key");
    registry
        .action::<()>("hit", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register action");
    registry
}

fn tick(tree: &mut BehaviorTree<()>, hp: i64, ready: bool) -> Status {
    let mut world = ();
    tree.blackboard_mut().set(&HP, hp);
    tree.blackboard_mut().set(&READY, ready);
    tree.tick(&mut world, Time::ZERO)
}

#[test]
fn expr_condition_and_guard_run_from_config() {
    let registry = registry();
    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "expr_guard",
            "name": "low_hp_guard",
            "expr": "test.config_expr.hp < 30 && test.config_expr.ready",
            "child": { "type": "expr_condition", "name": "still_ready", "expr": "test.config_expr.ready" }
          }
        }
        "#,
    )
    .expect("parse spec");

    let mut tree = spec.build(&registry).expect("build tree");
    assert_eq!(tick(&mut tree, 20, true), Status::Success);
    assert_eq!(tick(&mut tree, 40, true), Status::Failure);
    assert_eq!(tick(&mut tree, 20, false), Status::Failure);
}

#[test]
fn expr_if_then_else_selects_a_branch() {
    let registry = registry();
    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "expr_if_then_else",
            "name": "choose",
            "expr": "test.config_expr.hp > 50",
            "then": { "type": "action", "name": "hit" },
            "else": { "type": "expr_condition", "expr": "test.config_expr.hp < 50" }
          }
        }
        "#,
    )
    .expect("parse spec");

    let mut tree = spec.build(&registry).expect("build tree");
    assert_eq!(tick(&mut tree, 80, false), Status::Success);
    assert_eq!(tick(&mut tree, 20, false), Status::Success);
    assert_eq!(tick(&mut tree, 50, false), Status::Failure);
}

#[test]
fn expr_while_and_wait_until_use_blackboard_values() {
    let registry = registry();
    let wait_spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"expr_wait_until","name":"wait","expr":"test.config_expr.hp <= 0"}}"#,
    )
    .expect("parse spec");
    let mut tree = wait_spec.build(&registry).expect("build tree");
    assert_eq!(tick(&mut tree, 10, false), Status::Running);
    assert_eq!(tick(&mut tree, 0, false), Status::Success);

    let while_spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "expr_while",
            "name": "loop",
            "expr": "test.config_expr.hp > 0",
            "child": { "type": "action", "name": "hit" }
          }
        }
        "#,
    )
    .expect("parse spec");
    let mut tree = while_spec.build(&registry).expect("build tree");
    assert_eq!(tick(&mut tree, 1, false), Status::Running);
    assert_eq!(tick(&mut tree, 0, false), Status::Success);
}

#[test]
fn expression_build_errors_report_the_config_path() {
    let registry = registry();
    let unknown = TreeSpec::from_json_str(
        r#"{"root":{"type":"expr_condition","expr":"missing < 1"}}"#,
    )
    .expect("parse spec");
    let error = unknown.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::InvalidExpression { .. }
    ));
    assert_eq!(error.path(), Some("root"));

    let non_bool = TreeSpec::from_json_str(
        r#"{"root":{"type":"expr_condition","expr":"test.config_expr.hp + 1"}}"#,
    )
    .expect("parse spec");
    let error = non_bool.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::InvalidExpression { .. }
    ));

    let malformed = TreeSpec::from_json_str(
        r#"{"root":{"type":"expr_condition","expr":"1 +"}}"#,
    )
    .expect("parse spec");
    assert!(malformed.build(&registry).is_err());
}
