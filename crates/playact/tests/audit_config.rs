#![cfg(feature = "config")]

//! Regression tests for configuration build limits.

use playact::config::{BuildLimits, NodeRegistry, TreeSpec};
use playact::prelude::*;

fn registry() -> NodeRegistry<()> {
    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("noop", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register noop");
    registry
        .action::<()>("tick", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register tick");
    registry
}

fn two_node_limit() -> BuildLimits {
    BuildLimits {
        max_nodes: 2,
        ..BuildLimits::default()
    }
}

#[test]
fn build_limit_counts_entry_and_exit_action_nodes() {
    let registry = registry();
    let entry = TreeSpec::from_json_str(
        r#"{"root":{"type":"entry_action","action":"noop","child":{"type":"action","name":"tick"}}}"#,
    )
    .expect("parse entry action");
    assert!(
        entry
            .build_with_limits(&registry, two_node_limit())
            .is_err(),
        "entry_action builds a wrapper, an action node, and the child"
    );

    let exit = TreeSpec::from_json_str(
        r#"{"root":{"type":"exit_action","action":"noop","child":{"type":"action","name":"tick"}}}"#,
    )
    .expect("parse exit action");
    assert!(
        exit.build_with_limits(&registry, two_node_limit()).is_err(),
        "exit_action builds a wrapper, an action node, and the child"
    );
}
