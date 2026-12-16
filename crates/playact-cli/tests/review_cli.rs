//! Regression tests for CLI traversal, resource limits, symlink handling, and
//! terminal output sanitization issues found during code review.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "playact-cli-review-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create temporary directory");
        Self { path }
    }

    fn write(&self, relative: &str, contents: &str) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write temporary file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_playact"))
        .args(arguments)
        .output()
        .expect("run playact")
}

#[test]
fn lint_traverses_switch_default_and_simple_parallel_children() {
    let directory = TempDir::new();
    let root = directory.write(
        "root.json",
        r#"{
            "version": 1,
            "root": {
                "type": "sequence",
                "children": [
                    {
                        "type": "switch",
                        "key": "phase",
                        "values": [1],
                        "children": [{"type": "succeed"}],
                        "default": {"type": "include", "path": "default.json"}
                    },
                    {
                        "type": "simple_parallel",
                        "main": {"type": "include", "path": "main.json"},
                        "background": {"type": "include", "path": "background.json"}
                    }
                ]
            }
        }"#,
    );

    let output = run(&["lint", root.to_str().expect("root path")]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    for name in ["default.json", "main.json", "background.json"] {
        assert!(
            stderr.contains(name),
            "missing child include `{name}` must be traversed: {stderr}"
        );
    }
}

#[test]
fn graph_renders_switch_default_and_simple_parallel_children() {
    let directory = TempDir::new();
    let root = directory.write(
        "root.json",
        r#"{
            "version": 1,
            "root": {
                "type": "sequence",
                "children": [
                    {
                        "type": "switch",
                        "key": "phase",
                        "values": [1],
                        "children": [{"type": "succeed"}],
                        "default": {"type": "include", "path": "default.json"}
                    },
                    {
                        "type": "simple_parallel",
                        "main": {"type": "include", "path": "main.json"},
                        "background": {"type": "include", "path": "background.json"}
                    }
                ]
            }
        }"#,
    );

    let output = run(&["graph", root.to_str().expect("root path")]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    for name in ["default.json", "main.json", "background.json"] {
        assert!(
            stdout.contains(name),
            "graph must traverse child include `{name}`: {stdout}"
        );
    }
}

#[test]
fn lint_limits_total_include_graph_nodes() {
    let directory = TempDir::new();
    // `lint` counts configuration-like objects (`{"type": ...}`) in the raw
    // document. Nesting them under action params keeps each file valid while
    // their combined total exceeds the graph budget.
    let fakes = vec![r#"{"type":"fake"}"#; 5_000].join(",");
    let file = format!(
        r#"{{"version":1,"root":{{"type":"action","name":"a","params":{{"items":[{fakes}]}}}}}}"#
    );
    directory.write("child.json", &file);
    let root_file = format!(
        r#"{{"version":1,"root":{{"type":"sequence","children":[{{"type":"action","name":"a","params":{{"items":[{fakes}]}}}},{{"type":"include","path":"child.json"}}]}}}}"#
    );
    let root = directory.write("root.json", &root_file);

    let output = run(&["lint", root.to_str().expect("root path")]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("lint limit") || stderr.contains("include graph"),
        "{stderr}"
    );
}

#[test]
fn lint_limits_include_count() {
    let directory = TempDir::new();
    let mut includes = Vec::new();
    for index in 0..257 {
        let name = format!("child_{index}.json");
        directory.write(&name, r#"{"version":1,"root":{"type":"succeed"}}"#);
        includes.push(format!(r#"{{"type":"include","path":"{name}"}}"#));
    }
    let root = directory.write(
        "root.json",
        &format!(
            r#"{{"version":1,"root":{{"type":"sequence","children":[{}]}}}}"#,
            includes.join(",")
        ),
    );

    let output = run(&["lint", root.to_str().expect("root path")]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("limit") || stderr.contains("include"),
        "{stderr}"
    );
}

#[test]
fn graph_and_run_reject_oversized_inputs() {
    let directory = TempDir::new();
    let mut contents = String::from(r#"{"version":1,"root":{"type":"succeed"}}"#);
    contents.push_str(&" ".repeat(8 * 1024 * 1024));
    let path = directory.write("huge.json", &contents);

    for command in ["graph", "run"] {
        let output = run(&[command, path.to_str().expect("path")]);
        assert!(!output.status.success(), "{command}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("limit"),
            "{command} must reject oversized reads: {stderr}"
        );
    }
}

#[test]
fn lint_rejects_an_oversized_include() {
    let directory = TempDir::new();
    let mut contents = String::from(r#"{"version":1,"root":{"type":"succeed"}}"#);
    contents.push_str(&" ".repeat(8 * 1024 * 1024));
    directory.write("child.json", &contents);
    let root = directory.write(
        "root.json",
        r#"{"version":1,"root":{"type":"include","path":"child.json"}}"#,
    );

    let output = run(&["lint", root.to_str().expect("root path")]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("limit"), "{stderr}");
}

#[test]
fn catalog_sanitizes_control_characters_in_descriptions() {
    use playact::config::{NodeCategory, NodeRegistry};
    use playact::prelude::*;

    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("mark", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register action");
    registry
        .describe(
            NodeCategory::Action,
            "mark",
            "bad\u{1b}]0;title\u{7} description",
        )
        .expect("describe");
    let schema = serde_json::to_string(&registry.json_schema()).expect("schema json");
    let directory = TempDir::new();
    let path = directory.write("schema.json", &schema);

    let output = run(&["catalog", "--schema", path.to_str().expect("schema path")]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains('\u{1b}') && !stdout.contains('\u{7}'),
        "control characters must not reach the terminal: {stdout:?}"
    );
}

#[test]
fn diff_sanitizes_control_characters_in_paths() {
    let directory = TempDir::new();
    let old = directory.write(
        "old.json",
        r#"{"version":1,"root":{"type":"action","name":"anything","params":{}}}"#,
    );
    let new = directory.write(
        "new.json",
        r#"{"version":1,"root":{"type":"action","name":"anything","params":{"\u001b[31m":1}}}"#,
    );

    let output = run(&[
        "diff",
        old.to_str().expect("old path"),
        new.to_str().expect("new path"),
    ]);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !combined.contains('\u{1b}'),
        "diff output must sanitize control characters: {combined:?}"
    );
}

#[test]
fn run_rejects_excessive_step_counts() {
    let directory = TempDir::new();
    let config = directory.write("config.json", r#"{"version":1,"root":{"type":"succeed"}}"#);
    let output = run(&[
        "run",
        "--steps",
        "1000001",
        config.to_str().expect("config path"),
    ]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("steps"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn fmt_and_migrate_refuse_to_write_through_symlinked_parent_directory() {
    use std::os::unix::fs::symlink;

    let directory = TempDir::new();
    let target_dir = directory.path.join("target");
    fs::create_dir_all(&target_dir).expect("create target dir");
    let target = target_dir.join("config.json");
    fs::write(
        &target,
        r#"{"version":0,"tree":{"type":"action","name":"anything"}}"#,
    )
    .expect("write target");
    let link = directory.path.join("link");
    symlink(&target_dir, &link).expect("create directory symlink");
    let linked_config = link.join("config.json");

    let fmt = run(&["fmt", linked_config.to_str().expect("linked path")]);
    assert!(!fmt.status.success(), "{fmt:?}");
    let stderr = String::from_utf8_lossy(&fmt.stderr);
    assert!(stderr.contains("symbolic link"), "{stderr}");
    assert_eq!(
        fs::read_to_string(&target).expect("target unchanged"),
        r#"{"version":0,"tree":{"type":"action","name":"anything"}}"#
    );

    let manifest = directory.write(
        "manifest.json",
        r#"{"version":1,"migrations":[{"from":0,"operations":[{"op":"rename_field","from":"tree","to":"root"}]}]}"#,
    );
    let migrate = run(&[
        "migrate",
        "--manifest",
        manifest.to_str().expect("manifest path"),
        linked_config.to_str().expect("linked path"),
    ]);
    assert!(!migrate.status.success(), "{migrate:?}");
    assert_eq!(
        fs::read_to_string(&target).expect("target unchanged after migrate"),
        r#"{"version":0,"tree":{"type":"action","name":"anything"}}"#
    );
}
