#![cfg(feature = "hot-reload")]

//! Regression tests for hot-reload audit findings.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use playact::config::{FsIncludeResolver, NodeRegistry};
use playact::hot_reload::TreeWatcher;
use playact::prelude::*;

fn temp_dir(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "playact_audit_hot_reload_{name}_{}",
        std::process::id()
    ))
}

fn registry() -> NodeRegistry<()> {
    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("old", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register old");
    registry
        .action::<()>("new", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register new");
    registry
}

#[test]
fn failed_missing_include_does_not_retry_on_every_poll() {
    let dir = temp_dir("retry");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let root = dir.join("root.json");
    let sub = dir.join("sub.json");
    fs::write(&root, r#"{"root":{"type":"include","path":"sub.json"}}"#).expect("write root");
    fs::write(&sub, r#"{"root":{"type":"action","name":"old"}}"#).expect("write sub");

    let resolver = FsIncludeResolver::json(&dir).expect("resolver");
    let mut watcher = TreeWatcher::<()>::json_with_resolver(&root, registry(), resolver)
        .expect("watcher")
        .with_debounce(Duration::ZERO);

    fs::remove_file(&sub).expect("remove include");
    watcher
        .reload_now()
        .expect_err("a missing include must fail");

    assert!(
        !watcher
            .poll()
            .expect("poll without a new file event must not retry"),
        "a failed missing include must not look changed on every poll"
    );

    fs::write(&sub, r#"{"root":{"type":"action","name":"new"}}"#).expect("recreate include");
    assert!(
        watcher.poll().expect("recreated include should reload"),
        "recreating the watched include must trigger a reload"
    );

    drop(watcher);
    let _ = fs::remove_dir_all(&dir);
}
