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

#[test]
fn newly_referenced_missing_include_triggers_reload_when_created() {
    let dir = temp_dir("new_missing");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let root = dir.join("root.json");
    fs::write(&root, r#"{"root":{"type":"action","name":"old"}}"#).expect("write root");

    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("old", |_| |_: &mut Context<'_, ()>| Status::Failure)
        .expect("register old");
    registry
        .action::<()>("new", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register new");

    let resolver = FsIncludeResolver::json(&dir).expect("resolver");
    let mut watcher = TreeWatcher::<()>::json_with_resolver(&root, registry, resolver)
        .expect("watcher")
        .with_debounce(Duration::ZERO);
    let mut world = ();
    assert_eq!(
        watcher.tick(&mut world, Time::ZERO).expect("tick"),
        Status::Failure
    );

    fs::write(
        &root,
        r#"{"root":{"type":"include","path":"missing.json"}}"#,
    )
    .expect("reference missing include");
    watcher
        .reload_now()
        .expect_err("a missing include must fail");
    loop {
        match watcher.poll() {
            Ok(false) => break,
            Ok(true) => panic!("unexpected reload before the include exists"),
            Err(_) => {}
        }
    }
    assert!(!watcher.poll().expect("missing include must not retry"));

    fs::write(
        dir.join("missing.json"),
        r#"{"root":{"type":"action","name":"new"}}"#,
    )
    .expect("create missing include");
    assert!(
        watcher.poll().expect("created include should reload"),
        "creating a newly referenced include must trigger a reload"
    );
    assert_eq!(
        watcher.tick(&mut world, Time::ZERO).expect("tick"),
        Status::Success
    );

    drop(watcher);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn newly_referenced_oversized_include_triggers_reload_when_shrunk() {
    let dir = temp_dir("new_oversized");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    let root = dir.join("root.json");
    let include = dir.join("big.json");
    fs::write(&root, r#"{"root":{"type":"action","name":"old"}}"#).expect("write root");

    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("old", |_| |_: &mut Context<'_, ()>| Status::Failure)
        .expect("register old");
    registry
        .action::<()>("new", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("register new");

    let resolver = FsIncludeResolver::json(&dir)
        .expect("resolver")
        .with_max_file_bytes(50);
    let mut watcher = TreeWatcher::<()>::json_with_resolver(&root, registry, resolver)
        .expect("watcher")
        .with_debounce(Duration::ZERO);
    let mut world = ();
    assert_eq!(
        watcher.tick(&mut world, Time::ZERO).expect("tick"),
        Status::Failure
    );

    let oversized = format!(
        r#"{{"root":{{"type":"action","name":"new"}}}}{}"#,
        " ".repeat(30)
    );
    fs::write(&include, oversized).expect("write oversized include");
    fs::write(&root, r#"{"root":{"type":"include","path":"big.json"}}"#)
        .expect("reference include");
    watcher
        .reload_now()
        .expect_err("oversized include must fail");
    loop {
        match watcher.poll() {
            Ok(false) => break,
            Ok(true) => panic!("unexpected reload before the include shrinks"),
            Err(_) => {}
        }
    }
    assert!(!watcher.poll().expect("oversized include must not retry"));

    fs::write(&include, r#"{"root":{"type":"action","name":"new"}}"#).expect("shrink include");
    assert!(
        watcher.poll().expect("shrunk include should reload"),
        "shrinking a newly referenced oversized include must trigger a reload"
    );
    assert_eq!(
        watcher.tick(&mut world, Time::ZERO).expect("tick"),
        Status::Success
    );

    drop(watcher);
    let _ = fs::remove_dir_all(&dir);
}
