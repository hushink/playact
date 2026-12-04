//! Build-budget and untrusted-configuration tests.
//!
//! These tests describe the P0 hardening contract: every build is bounded,
//! includes are confined by identity, and YAML aliases cannot amplify a small
//! document into an unbounded tree.

#![cfg(feature = "config")]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use playact::config::{
    BuildLimits, ConfigBuildErrorKind, ConfigError, FsIncludeResolver, IncludeResolver,
    NodeRegistry, TreeSpec,
};
use playact::{Context, Status};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "playact-config-limits-{}-{}-{label}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).expect("create temp dir");
    path
}

fn registry() -> NodeRegistry<()> {
    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register action");
    registry
}

fn simple_spec() -> TreeSpec {
    TreeSpec::from_json_str(
        r#"{"version":1,"root":{"type":"sequence","children":[
            {"type":"action","name":"ok"},
            {"type":"action","name":"ok"}
        ]}}"#,
    )
    .expect("valid spec")
}

/// Resolver that expands every requested path into a node with two includes,
/// producing an exponential include graph.
struct FanoutResolver {
    calls: Arc<AtomicUsize>,
}

impl IncludeResolver for FanoutResolver {
    fn resolve(&self, path: &str) -> Result<TreeSpec, ConfigError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let spec = format!(
            r#"{{"version":1,"root":{{"type":"sequence","children":[
                {{"type":"include","path":"{path}a"}},
                {{"type":"include","path":"{path}b"}}
            ]}}}}"#
        );
        TreeSpec::from_json_str(&spec)
    }
}

/// Resolver that returns one deeply nested sequence regardless of the path.
struct DeepResolver {
    depth: usize,
}

impl IncludeResolver for DeepResolver {
    fn resolve(&self, _path: &str) -> Result<TreeSpec, ConfigError> {
        let mut root = serde_json::json!({"type":"action","name":"ok"});
        for _ in 0..self.depth {
            root = serde_json::json!({"type":"sequence","children":[root]});
        }
        TreeSpec::from_json_str(&serde_json::json!({"version": 1, "root": root}).to_string())
    }
}

fn fanout_root() -> TreeSpec {
    TreeSpec::from_json_str(r#"{"version":1,"root":{"type":"include","path":"n0"}}"#)
        .expect("valid root")
}

#[test]
fn node_budget_counts_root_and_children() {
    let spec = simple_spec();
    let registry = registry();

    let error = spec
        .build_with_limits(
            &registry,
            BuildLimits {
                max_nodes: 2,
                ..BuildLimits::default()
            },
        )
        .err()
        .expect("node budget must be enforced");
    assert!(
        matches!(
            error.kind(),
            ConfigBuildErrorKind::LimitExceeded {
                limit: "max_nodes",
                ..
            }
        ),
        "unexpected error: {error}"
    );

    spec.build_with_limits(
        &registry,
        BuildLimits {
            max_nodes: 3,
            ..BuildLimits::default()
        },
    )
    .expect("three nodes fit the budget");
}

#[test]
fn include_budget_stops_exponential_fanout() {
    let calls = Arc::new(AtomicUsize::new(0));
    let resolver = FanoutResolver {
        calls: Arc::clone(&calls),
    };

    let error = fanout_root()
        .build_with_resolver_and_limits(
            &registry(),
            &resolver,
            BuildLimits {
                max_nodes: 10_000,
                max_includes: 5,
                ..BuildLimits::default()
            },
        )
        .err()
        .expect("include budget must be enforced");

    assert!(
        matches!(
            error.kind(),
            ConfigBuildErrorKind::LimitExceeded {
                limit: "max_includes",
                ..
            }
        ),
        "unexpected error: {error}"
    );
    assert!(
        calls.load(Ordering::SeqCst) <= 5,
        "resolver must not be called past the include budget"
    );
}

#[test]
fn node_budget_stops_include_fanout() {
    let calls = Arc::new(AtomicUsize::new(0));
    let resolver = FanoutResolver {
        calls: Arc::clone(&calls),
    };

    let error = fanout_root()
        .build_with_resolver_and_limits(
            &registry(),
            &resolver,
            BuildLimits {
                max_nodes: 20,
                max_includes: 10_000,
                ..BuildLimits::default()
            },
        )
        .err()
        .expect("node budget must be enforced");

    assert!(
        matches!(
            error.kind(),
            ConfigBuildErrorKind::LimitExceeded {
                limit: "max_nodes",
                ..
            }
        ),
        "unexpected error: {error}"
    );
    assert!(
        calls.load(Ordering::SeqCst) < 20,
        "the resolver must stop once the node budget is exhausted"
    );
}

#[test]
fn included_specs_are_validated_against_depth_limits() {
    let resolver = DeepResolver { depth: 8 };

    let error = fanout_root()
        .build_with_resolver_and_limits(
            &registry(),
            &resolver,
            BuildLimits {
                max_depth: 4,
                max_nodes: 1_000,
                max_includes: 10,
                ..BuildLimits::default()
            },
        )
        .err()
        .expect("included specs must be validated");

    match error.kind() {
        ConfigBuildErrorKind::Include { message, .. } => {
            assert!(message.contains("depth"), "unexpected message: {message}");
        }
        other => panic!("unexpected error kind: {other:?}"),
    }
}

#[test]
fn include_cycles_are_detected_by_canonical_identity() {
    let dir = temp_dir("cycle-identity");
    let config = dir.join("a.json");
    std::fs::write(
        &config,
        r#"{"version":1,"root":{"type":"include","path":"./a.json"}}"#,
    )
    .expect("write config");

    let resolver = FsIncludeResolver::json(&dir).expect("resolver");
    let error =
        TreeSpec::from_json_str(r#"{"version":1,"root":{"type":"include","path":"./a.json"}}"#)
            .expect("valid spec")
            .build_with_resolver(&registry(), &resolver)
            .err()
            .expect("a canonical self-include is a cycle");

    assert!(
        error.to_string().contains("cycle"),
        "unexpected error: {error}"
    );

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn fs_include_resolver_rejects_oversized_files() {
    let dir = temp_dir("size");
    std::fs::write(dir.join("big.json"), "x".repeat(64)).expect("write include");

    let resolver = FsIncludeResolver::json(&dir)
        .expect("resolver")
        .with_max_file_bytes(16);
    let error = resolver
        .resolve("big.json")
        .expect_err("oversized include must be rejected");
    assert!(
        error.to_string().contains("limit"),
        "unexpected error: {error}"
    );

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn fs_include_resolver_rejects_absolute_paths_outside_the_base() {
    let dir = temp_dir("absolute");
    let outside = if cfg!(windows) {
        r"C:\Windows\win.ini"
    } else {
        "/etc/hostname"
    };
    let path = serde_json::to_string(outside).expect("json path");
    let spec = TreeSpec::from_json_str(&format!(
        r#"{{"version":1,"root":{{"type":"include","path":{path}}}}}"#
    ))
    .expect("valid spec");

    let resolver = FsIncludeResolver::json(&dir).expect("resolver");
    let error = spec
        .build_with_resolver(&registry(), &resolver)
        .err()
        .expect("absolute path outside the base must be rejected");
    assert!(!error.to_string().is_empty(), "{error}");

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn fs_include_resolver_rejects_paths_containing_nul() {
    let dir = temp_dir("nul");
    let spec = TreeSpec::from_json_str(
        r#"{"version":1,"root":{"type":"include","path":"bad\u0000name.json"}}"#,
    )
    .expect("valid spec");

    let resolver = FsIncludeResolver::json(&dir).expect("resolver");
    let error = spec
        .build_with_resolver(&registry(), &resolver)
        .err()
        .expect("a path with a NUL byte must be rejected");
    assert!(!error.to_string().is_empty(), "{error}");

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_alias_bomb_is_rejected_before_expansion() {
    let yaml = r#"
version: 1
root:
  type: sequence
  children:
    - &big
      type: action
      name: ok
    - *big
    - *big
"#;
    let error = TreeSpec::from_yaml_str(yaml).expect_err("aliases must be rejected");
    assert!(
        error.to_string().contains("alias"),
        "unexpected error: {error}"
    );
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_strings_comments_and_block_scalars_may_contain_asterisks() {
    let yaml = r#"
version: 1
root:
  type: action
  name: "a*b"
  params:
    note: 'x*y'
    plain: a * b
    script: |
      *not an alias
    # comment *also not an alias
"#;
    TreeSpec::from_yaml_str(yaml).expect("asterisks outside aliases are valid");
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_flow_alias_is_rejected() {
    let yaml = r#"
version: 1
root: {type: sequence, children: [{type: action, name: &a ok}, *a]}
"#;
    let error = TreeSpec::from_yaml_str(yaml).expect_err("flow aliases must be rejected");
    assert!(
        error.to_string().contains("alias"),
        "unexpected error: {error}"
    );
}

#[cfg(feature = "yaml")]
#[test]
fn yaml_anchor_without_alias_is_allowed() {
    let yaml = r#"
version: 1
root:
  type: action
  name: &name ok
"#;
    let spec = TreeSpec::from_yaml_str(yaml).expect("anchors without aliases are harmless");
    assert!(matches!(
        spec.root,
        playact::config::SpecNode::Action { .. }
    ));
}
