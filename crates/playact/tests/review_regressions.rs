//! Regression tests for issues found during code review of the Skipped /
//! precondition refactor.

use core::num::NonZeroUsize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use playact::prelude::*;

fn tick(tree: &mut BehaviorTree<()>, time: Time) -> Status {
    let mut world = ();
    tree.tick(&mut world, time)
}

#[test]
fn repeat_resets_progress_when_child_skips_mid_activation() {
    let calls = Arc::new(AtomicU32::new(0));
    let calls_in = Arc::clone(&calls);
    let mut tree = BehaviorTreeBuilder::<()>::new("repeat_skip")
        .repeat(NonZeroUsize::new(2).expect("nonzero"), |b| {
            b.action("child", move |_| {
                let call = calls_in.fetch_add(1, Ordering::Relaxed) + 1;
                if call == 2 {
                    Status::Skipped
                } else {
                    Status::Success
                }
            })
        })
        .build()
        .expect("tree");

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Skipped);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    // A new activation must require two fresh successes instead of reusing
    // the success from the interrupted activation.
    assert_eq!(tick(&mut tree, Time::from_millis(16, 16)), Status::Success);
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[test]
fn retry_resets_attempts_when_child_skips_mid_attempts() {
    let mut call = 0u8;
    let mut tree = BehaviorTreeBuilder::<()>::new("retry_skip")
        .retry(NonZeroUsize::new(2).expect("nonzero"), |b| {
            b.action("child", move |_| {
                call += 1;
                match call {
                    1 => Status::Failure,
                    2 => Status::Skipped,
                    3 => Status::Failure,
                    _ => Status::Success,
                }
            })
        })
        .build()
        .expect("tree");

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Running);
    assert_eq!(tick(&mut tree, Time::from_millis(16, 16)), Status::Skipped);
    // The skipped activation ended; the next failure starts a fresh attempt
    // budget instead of exhausting the previous activation's remaining attempts.
    assert_eq!(tick(&mut tree, Time::from_millis(32, 16)), Status::Running);
    assert_eq!(tick(&mut tree, Time::from_millis(48, 16)), Status::Success);
}

#[test]
fn retry_backoff_resets_attempts_when_child_skips_mid_attempts() {
    let mut call = 0u8;
    let mut tree = BehaviorTreeBuilder::<()>::new("retry_backoff_skip")
        .retry_backoff(
            NonZeroUsize::new(3).expect("nonzero"),
            core::time::Duration::from_millis(10),
            core::time::Duration::from_millis(100),
            |b| {
                b.action("child", move |_| {
                    call += 1;
                    match call {
                        1 => Status::Failure,
                        2 => Status::Skipped,
                        3 => Status::Failure,
                        _ => Status::Success,
                    }
                })
            },
        )
        .build()
        .expect("tree");

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Running);
    assert_eq!(tick(&mut tree, Time::from_millis(20, 16)), Status::Skipped);
    assert_eq!(tick(&mut tree, Time::from_millis(40, 16)), Status::Running);
    // The fresh activation's first failure uses the initial delay (10ms), not
    // the doubled delay leaked from the interrupted activation.
    assert_eq!(tick(&mut tree, Time::from_millis(50, 16)), Status::Success);
}

#[test]
fn on_start_retry_rechecks_while_true_before_child_tick() {
    let alive = Arc::new(AtomicBool::new(true));
    let alive_in_predicate = Arc::clone(&alive);
    let hook_calls = Arc::new(AtomicU32::new(0));
    let hook_calls_in = Arc::clone(&hook_calls);
    let child_calls = Arc::new(AtomicU32::new(0));
    let child_calls_in = Arc::clone(&child_calls);

    let mut tree = BehaviorTreeBuilder::<()>::new("on_start_while_true")
        .precondition(
            Preconditions::<()>::new()
                .while_true(move |_| alive_in_predicate.load(Ordering::Relaxed))
                .on_start(move |_| {
                    let call = hook_calls_in.fetch_add(1, Ordering::Relaxed);
                    if call == 0 {
                        Status::Running
                    } else {
                        Status::Success
                    }
                }),
            |b| {
                b.action("child", move |_| {
                    child_calls_in.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })
            },
        )
        .build()
        .expect("tree");

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Running);
    alive.store(false, Ordering::Relaxed);
    assert_eq!(tick(&mut tree, Time::from_millis(16, 16)), Status::Skipped);
    assert_eq!(child_calls.load(Ordering::Relaxed), 0);
    assert_eq!(hook_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn precondition_snapshot_roundtrips_matching_wrapper_and_rejects_cross_shape() {
    let duration = core::time::Duration::from_millis(100);
    let build_wrapped = || {
        BehaviorTreeBuilder::<()>::new("preconditioned")
            .while_true(|_| true, |b| b.wait(duration))
            .build()
            .expect("wrapped tree")
    };
    let build_plain = || {
        BehaviorTreeBuilder::<()>::new("plain")
            .wait(duration)
            .build()
            .expect("plain tree")
    };

    let mut original = build_wrapped();
    assert_eq!(tick(&mut original, Time::ZERO), Status::Running);
    let wrapped_snapshot = original.snapshot();
    assert_eq!(wrapped_snapshot.version, SNAPSHOT_VERSION);

    let mut restored = build_wrapped();
    restored
        .restore(&wrapped_snapshot)
        .expect("same wrapper structure restores");
    assert_eq!(
        tick(&mut restored, Time::from_millis(50, 50)),
        Status::Running
    );
    assert_eq!(
        tick(&mut restored, Time::from_millis(100, 50)),
        Status::Success
    );

    let mut plain = build_plain();
    let error = plain
        .restore(&wrapped_snapshot)
        .expect_err("wrapped snapshot must not restore into an unwrapped tree");
    assert!(
        matches!(error, RestoreError::InvalidState { .. }),
        "{error}"
    );

    let mut plain_source = build_plain();
    assert_eq!(tick(&mut plain_source, Time::ZERO), Status::Running);
    let plain_snapshot = plain_source.snapshot();
    let mut wrapped = build_wrapped();
    let error = wrapped
        .restore(&plain_snapshot)
        .expect_err("unwrapped snapshot must not restore into a wrapped tree");
    assert!(
        matches!(error, RestoreError::InvalidState { .. }),
        "{error}"
    );
}

#[test]
fn old_snapshot_versions_are_rejected() {
    let mut tree = BehaviorTreeBuilder::<()>::new("plain")
        .action("ok", |_| Status::Success)
        .build()
        .expect("tree");

    let old_tree = TreeSnapshot {
        version: 1,
        root: None,
        services: Vec::new(),
    };
    let error = tree
        .restore(&old_tree)
        .expect_err("snapshot version 1 must be rejected after the format bump");
    assert!(
        matches!(
            error,
            RestoreError::UnsupportedVersion {
                found: 1,
                supported: SNAPSHOT_VERSION
            }
        ),
        "{error}"
    );

    let old_ids = NodeIdSnapshot {
        version: 1,
        nodes: BTreeMap::new(),
    };
    let error = tree
        .restore_by_id(&old_ids)
        .expect_err("ID snapshot version 1 must be rejected after the format bump");
    assert!(
        matches!(
            error,
            NodeIdSnapshotError::UnsupportedVersion {
                found: 1,
                supported: NODE_ID_SNAPSHOT_VERSION
            }
        ),
        "{error}"
    );
}

#[cfg(all(feature = "config", feature = "trace-record"))]
#[test]
fn configured_on_start_hook_is_traced_on_its_own_path() {
    use playact::config::{NodeRegistry, TreeSpec};

    let mut registry = NodeRegistry::<()>::new();
    registry
        .action::<()>("mark", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("mark action");
    registry
        .action::<()>("work", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("work action");
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"preconditioned","on_start":{"action":"mark"},"child":{"type":"action","name":"work"}}}"#,
    )
    .expect("spec");
    let mut tree = spec.build(&registry).expect("tree");
    let recorder = TraceRecorder::new();
    tree.set_tracer(Some(Box::new(recorder.clone())));

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Success);
    let records = recorder.records();
    assert!(
        records.iter().any(|record| matches!(
            record,
            TraceRecord::Enter { name, path, .. }
                if name == "mark"
                    && path.last() == Some(&playact::trace::PRECONDITION_HOOK_PATH_INDEX)
        )),
        "missing on_start Enter trace: {records:?}"
    );
    assert!(
        records.iter().any(|record| matches!(
            record,
            TraceRecord::Exit {
                name,
                status: Status::Success,
                path,
                ..
            } if name == "mark"
                && path.last() == Some(&playact::trace::PRECONDITION_HOOK_PATH_INDEX)
        )),
        "missing on_start Exit trace: {records:?}"
    );
}

#[cfg(all(feature = "config", feature = "trace-record"))]
#[test]
fn configured_on_start_hook_abort_is_traced_when_while_true_turns_false() {
    use playact::config::{NodeRegistry, TreeSpec};

    let alive = Arc::new(AtomicBool::new(true));
    let alive_for_predicate = Arc::clone(&alive);
    let mut registry = NodeRegistry::<()>::new();
    registry
        .predicate::<()>("alive", move |_| {
            let alive = Arc::clone(&alive_for_predicate);
            move |_: &Context<'_, ()>| alive.load(Ordering::Relaxed)
        })
        .expect("alive predicate");
    registry
        .action::<()>("hold", |_| |_: &mut Context<'_, ()>| Status::Running)
        .expect("hold action");
    registry
        .action::<()>("work", |_| |_: &mut Context<'_, ()>| Status::Success)
        .expect("work action");
    let spec = TreeSpec::from_json_str(
        r#"{"root":{"type":"preconditioned","while_true":{"condition":"alive"},"on_start":{"action":"hold"},"child":{"type":"action","name":"work"}}}"#,
    )
    .expect("spec");
    let mut tree = spec.build(&registry).expect("tree");
    let recorder = TraceRecorder::new();
    tree.set_tracer(Some(Box::new(recorder.clone())));

    assert_eq!(tick(&mut tree, Time::ZERO), Status::Running);
    alive.store(false, Ordering::Relaxed);
    assert_eq!(tick(&mut tree, Time::from_millis(16, 16)), Status::Skipped);
    let records = recorder.records();
    assert!(
        records.iter().any(|record| matches!(
            record,
            TraceRecord::Abort {
                name,
                reason: AbortReason::Precondition,
                path,
                ..
            } if name == "hold"
                && path.last() == Some(&playact::trace::PRECONDITION_HOOK_PATH_INDEX)
        )),
        "missing on_start Abort trace: {records:?}"
    );
}
