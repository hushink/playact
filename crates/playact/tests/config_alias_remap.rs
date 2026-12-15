#![cfg(feature = "config")]

//! Key aliases and scoped-subtree port remapping.

use playact::config::{ConfigBuildErrorKind, NodeRegistry, TreeSpec};
use playact::prelude::*;

static HP: Key<i64> = Key::new("test.alias_remap.hp");
static PHASE: Key<u32> = Key::new("test.alias_remap.phase");
static FLAG: Key<bool> = Key::new("test.alias_remap.flag");
static PULSE: EventKey<u32> = EventKey::new("test.alias_remap.pulse");

static PARENT_IN: Key<u32> = Key::new("test.alias_remap.parent_in");
static CHILD_IN: Key<u32> = Key::new("test.alias_remap.child_in");
static CHILD_OUT: Key<u32> = Key::new("test.alias_remap.child_out");
static PARENT_OUT: Key<u32> = Key::new("test.alias_remap.parent_out");
static WRONG_TYPE: Key<String> = Key::new("test.alias_remap.wrong_type");

#[test]
fn key_alias_resolves_across_config_nodes_and_expressions() {
    let mut registry = NodeRegistry::<()>::new();
    registry.compare_key(HP).expect("compare key");
    registry.switch_key(PHASE).expect("switch key");
    registry.set_value_key(FLAG).expect("set value key");
    registry.event_key(PULSE).expect("event key");
    registry.expr_key(HP).expect("expr key");
    registry.expr_key(FLAG).expect("expr key");
    registry
        .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("action");
    registry
        .condition::<()>("never", |_| |_: &Context<'_, ()>| false)
        .expect("condition");

    registry.key_alias("hp", HP.name()).expect("alias");
    registry.key_alias("phase", PHASE.name()).expect("alias");
    registry.key_alias("flag", FLAG.name()).expect("alias");
    registry.key_alias("pulse", PULSE.name()).expect("alias");
    // Chained aliases resolve to the canonical key.
    registry.key_alias("health", "hp").expect("alias chain");

    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "sequence",
            "children": [
              { "type": "compare", "key": "health", "op": "lt", "value": 30 },
              { "type": "expr_condition", "expr": "hp > 0 && flag" },
              { "type": "set_value", "key": "flag", "value": true },
              { "type": "switch", "key": "phase", "values": [1], "children": [{ "type": "action", "name": "ok" }] },
              { "type": "wait_for_event", "event": "pulse" }
            ]
          }
        }
        "#,
    )
    .expect("parse spec");

    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.blackboard_mut().set(&HP, 20_i64);
    tree.blackboard_mut().set(&PHASE, 1_u32);
    tree.blackboard_mut().set(&FLAG, true);

    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    PULSE.push(
        &mut Context::new(&mut world, tree.blackboard_mut(), Time::ZERO),
        7,
    );
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn key_alias_rejects_empty_duplicates_and_shadowing() {
    let mut registry = NodeRegistry::<()>::new();
    registry.compare_key(HP).expect("compare key");
    assert!(registry.key_alias("", HP.name()).is_err());
    assert!(registry.key_alias("alias", " ").is_err());
    registry.key_alias("alias", HP.name()).expect("alias");
    assert!(registry.key_alias("alias", HP.name()).is_err());
    // An alias cannot shadow a canonical key name.
    assert!(registry.key_alias(HP.name(), HP.name()).is_err());
}

#[test]
fn unknown_alias_target_reports_the_key_used_in_config() {
    let mut registry = NodeRegistry::<()>::new();
    registry
        .key_alias("ghost", "not_registered")
        .expect("alias");
    let spec =
        TreeSpec::from_json_str(r#"{"root":{"type":"compare","key":"ghost","op":"eq","value":1}}"#)
            .expect("parse spec");
    let error = spec.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::UnknownCompareKey { key } if key == "ghost"
    ));
}

fn scoped_registry() -> NodeRegistry<()> {
    let mut registry = NodeRegistry::<()>::new();
    registry.scoped_key(&PARENT_IN).expect("scoped key");
    registry.scoped_key(&CHILD_IN).expect("scoped key");
    registry.scoped_key(&CHILD_OUT).expect("scoped key");
    registry.scoped_key(&PARENT_OUT).expect("scoped key");
    registry.scoped_key(&WRONG_TYPE).expect("scoped key");
    registry
        .action::<()>("bump", |_| {
            |ctx: &mut Context<'_, ()>| {
                let value = ctx.blackboard_ref().get(&CHILD_IN).copied().unwrap_or(0);
                ctx.blackboard().set(&CHILD_OUT, value + 1);
                Status::Success
            }
        })
        .expect("action");
    registry.key_alias("pin", PARENT_IN.name()).expect("alias");
    registry
        .key_alias("pout", PARENT_OUT.name())
        .expect("alias");
    registry
}

#[test]
fn scoped_subtree_remaps_inputs_and_outputs() {
    let registry = scoped_registry();
    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "scoped",
            "name": "skill",
            "input_mappings": [
              { "from": "pin", "to": "test.alias_remap.child_in" }
            ],
            "output_mappings": [
              { "from": "test.alias_remap.child_out", "to": "pout" }
            ],
            "child": { "type": "action", "name": "bump" }
          }
        }
        "#,
    )
    .expect("parse spec");

    let mut tree = spec.build(&registry).expect("build tree");
    let mut world = ();
    tree.blackboard_mut().set(&PARENT_IN, 41_u32);
    tree.blackboard_mut().set(&PARENT_OUT, 99_u32);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(tree.blackboard().get(&PARENT_IN), Some(&41));
    assert_eq!(tree.blackboard().get(&PARENT_OUT), Some(&42));
    assert_eq!(tree.blackboard().get(&CHILD_IN), None);
    assert_eq!(tree.blackboard().get(&CHILD_OUT), None);
}

#[test]
fn scoped_remap_rejects_mismatched_key_types() {
    let registry = scoped_registry();
    let spec = TreeSpec::from_json_str(
        r#"
        {
          "root": {
            "type": "scoped",
            "input_mappings": [
              { "from": "test.alias_remap.parent_in", "to": "test.alias_remap.wrong_type" }
            ],
            "child": { "type": "action", "name": "bump" }
          }
        }
        "#,
    )
    .expect("parse spec");
    let error = spec.build(&registry).err().expect("must fail");
    assert!(matches!(
        error.kind(),
        ConfigBuildErrorKind::KeyTypeMismatch { .. }
    ));
    assert_eq!(error.path(), Some("root.input_mappings[0]"));
}

#[test]
fn builder_scoped_remap_rejects_mismatched_key_types() {
    let error =
        ScopedSubtree::<()>::new("scoped", Box::new(Action::new("ok", |_| Status::Success)))
            .input_mapped(&PARENT_IN, &WRONG_TYPE)
            .err()
            .expect("type mismatch");
    assert!(matches!(error, BuildError::KeyTypeMismatch { .. }));
}
