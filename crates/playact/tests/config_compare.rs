#![cfg(feature = "config")]

//! Declarative blackboard comparison nodes and configuration integration.

use playact::compare::CompareOp;
use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};
use playact::prelude::*;

static HP: Key<i32> = Key::new("test.config_compare.hp");
static TARGET: Key<String> = Key::new("test.config_compare.target");

#[test]
fn builder_compare_checks_a_typed_blackboard_key() {
    let mut tree = BehaviorTreeBuilder::<()>::new("compare")
        .compare("hp_low", &HP, CompareOp::Lt, 30)
        .build()
        .expect("tree");

    let mut world = ();
    tree.blackboard_mut().set(&HP, 20);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

    tree.blackboard_mut().set(&HP, 30);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    tree.blackboard_mut().set(&HP, 40);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    tree.blackboard_mut().remove(&HP);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn config_compare_builds_and_runs() {
    let mut registry = NodeRegistry::<()>::new();
    registry.compare_key(HP).expect("register compare key");
    registry.compare_key(TARGET).expect("register compare key");

    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "sequence",
            "children": [
              {
                "type": "compare",
                "name": "hp_low",
                "key": "test.config_compare.hp",
                "op": "lt",
                "value": 30
              },
              {
                "type": "compare",
                "name": "is_goblin",
                "key": "test.config_compare.target",
                "op": "eq",
                "value": "goblin"
              }
            ]
          }
        }
        "#,
    )
    .expect("parse spec");

    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 10);
    tree.blackboard_mut().set(&TARGET, String::from("goblin"));
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

    tree.blackboard_mut().set(&TARGET, String::from("orc"));
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn config_compare_rejects_unknown_key_and_wrong_value_type_with_path() {
    let registry = NodeRegistry::<()>::new();
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"compare","key":"missing","op":"eq","value":1}}"#,
    )
    .expect("parse spec");
    let error = spec.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::UnknownCompareKey { key } if key == "missing"
    ));
    assert_eq!(error.path(), Some("root"));

    let mut registry = NodeRegistry::<()>::new();
    registry.compare_key(HP).expect("register compare key");
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"compare","key":"test.config_compare.hp","op":"eq","value":"high"}}"#,
    )
    .expect("parse spec");
    let error = spec.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::InvalidParams { .. }
    ));
    assert_eq!(error.path(), Some("root"));
}

#[test]
fn config_compare_errors_when_key_is_missing_on_the_blackboard() {
    let mut registry = NodeRegistry::<()>::new();
    registry.compare_key(HP).expect("register compare key");
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"compare","key":"test.config_compare.hp","op":"ge","value":5}}"#,
    )
    .expect("parse spec");
    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

    tree.blackboard_mut().set(&HP, 5);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}
