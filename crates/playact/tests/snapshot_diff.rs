//! Snapshot comparison helpers.

use std::collections::BTreeMap;

use playact::prelude::*;

#[test]
fn tree_snapshot_diff_reports_root_and_service_changes() {
    let first = TreeSnapshot {
        version: 1,
        root: Some(vec![1]),
        services: vec![Some(vec![10])],
    };
    let second = TreeSnapshot {
        version: 2,
        root: Some(vec![2]),
        services: vec![Some(vec![10]), Some(vec![20])],
    };
    let diff = first.diff(&second);
    assert!(diff.version_changed);
    assert!(diff.root_changed);
    assert_eq!(diff.services_added, vec![1]);
    assert!(diff.services_removed.is_empty());
    assert!(diff.services_changed.is_empty());
    assert!(!diff.is_empty());

    let reverse = second.diff(&first);
    assert_eq!(reverse.services_removed, vec![1]);
    assert!(reverse.services_added.is_empty());

    let changed = TreeSnapshot {
        version: 2,
        root: Some(vec![2]),
        services: vec![Some(vec![99]), Some(vec![20])],
    };
    let diff = second.diff(&changed);
    assert_eq!(diff.services_changed, vec![0]);
    assert!(!diff.root_changed);

    assert!(first.diff(&first).is_empty());
}

#[test]
fn node_id_snapshot_diff_reports_added_removed_and_changed_ids() {
    let mut first_nodes = BTreeMap::new();
    first_nodes.insert(NodeId::new("root"), vec![1]);
    first_nodes.insert(NodeId::new("attack"), vec![2, 3]);
    first_nodes.insert(NodeId::new("old"), vec![9]);
    let first = NodeIdSnapshot {
        version: 1,
        nodes: first_nodes,
    };

    let mut second_nodes = BTreeMap::new();
    second_nodes.insert(NodeId::new("root"), vec![1]);
    second_nodes.insert(NodeId::new("attack"), vec![2, 4]);
    second_nodes.insert(NodeId::new("idle"), vec![5]);
    let second = NodeIdSnapshot {
        version: 1,
        nodes: second_nodes,
    };

    let diff = first.diff(&second);
    assert!(!diff.version_changed);
    assert_eq!(diff.added, vec![NodeId::new("idle")]);
    assert_eq!(diff.removed, vec![NodeId::new("old")]);
    assert_eq!(diff.changed, vec![NodeId::new("attack")]);
    assert!(!diff.is_empty());

    let reverse = second.diff(&first);
    assert_eq!(reverse.removed, vec![NodeId::new("idle")]);
    assert_eq!(reverse.added, vec![NodeId::new("old")]);

    let mut third_nodes = BTreeMap::new();
    third_nodes.insert(NodeId::new("root"), vec![1]);
    third_nodes.insert(NodeId::new("attack"), vec![2, 3]);
    third_nodes.insert(NodeId::new("old"), vec![9]);
    let third = NodeIdSnapshot {
        version: 1,
        nodes: third_nodes,
    };
    assert!(first.diff(&third).is_empty());
}
