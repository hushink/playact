//! Async composite nodes built over `AsyncTask` starters.

#![cfg(feature = "std")]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use playact::prelude::*;

struct ScriptedTask {
    remaining: u32,
    result: Status,
    cancels: Arc<AtomicU32>,
}

impl AsyncTask for ScriptedTask {
    fn poll(&mut self) -> Status {
        if self.remaining == 0 {
            self.result
        } else {
            self.remaining -= 1;
            Status::Running
        }
    }

    fn cancel(&mut self) {
        self.cancels.fetch_add(1, Ordering::Relaxed);
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(self.remaining.to_le_bytes().to_vec())
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        let Ok(bytes) = <[u8; 4]>::try_from(state) else {
            return false;
        };
        self.remaining = u32::from_le_bytes(bytes);
        true
    }
}

fn step(
    remaining: u32,
    result: Status,
    cancels: Arc<AtomicU32>,
    starts: Option<Arc<AtomicU32>>,
) -> AsyncTaskStarter<()> {
    AsyncTaskStarter::new(move |_ctx: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
        if let Some(starts) = &starts {
            starts.fetch_add(1, Ordering::Relaxed);
        }
        Box::new(ScriptedTask {
            remaining,
            result,
            cancels: Arc::clone(&cancels),
        })
    })
}

#[test]
fn async_sequence_runs_steps_in_order_and_restarts_after_failure() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts_a = Arc::new(AtomicU32::new(0));
    let starts_b = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_seq")
        .async_sequence(vec![
            step(
                0,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_a)),
            ),
            step(
                1,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_b)),
            ),
        ])
        .build()
        .expect("async sequence");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_a.load(Ordering::Relaxed), 1);
    assert_eq!(starts_b.load(Ordering::Relaxed), 1);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(starts_a.load(Ordering::Relaxed), 1);

    // Fresh activation starts both steps again.
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_a.load(Ordering::Relaxed), 2);
    assert_eq!(starts_b.load(Ordering::Relaxed), 2);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

    let fails = Arc::new(AtomicU32::new(0));
    let never_started = Arc::new(AtomicU32::new(0));
    let mut failing = BehaviorTreeBuilder::<()>::new("async_seq_fail")
        .async_sequence(vec![
            step(0, Status::Failure, Arc::clone(&fails), None),
            step(
                0,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&never_started)),
            ),
        ])
        .build()
        .expect("failing sequence");
    assert_eq!(failing.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(never_started.load(Ordering::Relaxed), 0);

    let mut empty = BehaviorTreeBuilder::<()>::new("async_seq_empty")
        .async_sequence(Vec::new())
        .build()
        .expect("empty sequence");
    assert_eq!(empty.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn async_fallback_advances_on_failure_and_fails_when_all_fail() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts_b = Arc::new(AtomicU32::new(0));
    let starts_c = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_fallback")
        .async_fallback(vec![
            step(0, Status::Failure, Arc::clone(&cancels), None),
            step(
                1,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_b)),
            ),
            step(
                0,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_c)),
            ),
        ])
        .build()
        .expect("async fallback");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_b.load(Ordering::Relaxed), 1);
    assert_eq!(starts_c.load(Ordering::Relaxed), 0);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(starts_c.load(Ordering::Relaxed), 0);

    let mut all_fail = BehaviorTreeBuilder::<()>::new("async_fallback_fail")
        .async_fallback(vec![
            step(0, Status::Failure, Arc::clone(&cancels), None),
            step(0, Status::Failure, Arc::clone(&cancels), None),
        ])
        .build()
        .expect("failing fallback");
    assert_eq!(all_fail.tick(&mut world, Time::ZERO), Status::Failure);

    let mut empty = BehaviorTreeBuilder::<()>::new("async_fallback_empty")
        .async_fallback(Vec::new())
        .build()
        .expect("empty fallback");
    assert_eq!(empty.tick(&mut world, Time::ZERO), Status::Failure);
}

#[test]
fn async_parallel_finishes_when_all_succeed_and_cancels_on_failure() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts_a = Arc::new(AtomicU32::new(0));
    let starts_b = Arc::new(AtomicU32::new(0));
    let mut tree = BehaviorTreeBuilder::<()>::new("async_parallel")
        .async_parallel(vec![
            step(
                1,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_a)),
            ),
            step(
                2,
                Status::Success,
                Arc::clone(&cancels),
                Some(Arc::clone(&starts_b)),
            ),
        ])
        .build()
        .expect("async parallel");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    assert_eq!(starts_a.load(Ordering::Relaxed), 1);
    assert_eq!(starts_b.load(Ordering::Relaxed), 1);
    assert_eq!(cancels.load(Ordering::Relaxed), 0);

    let running_cancels = Arc::new(AtomicU32::new(0));
    let starts_running = Arc::new(AtomicU32::new(0));
    let mut failing = BehaviorTreeBuilder::<()>::new("async_parallel_fail")
        .async_parallel(vec![
            step(
                5,
                Status::Success,
                Arc::clone(&running_cancels),
                Some(Arc::clone(&starts_running)),
            ),
            step(0, Status::Failure, Arc::clone(&running_cancels), None),
        ])
        .build()
        .expect("failing parallel");
    assert_eq!(failing.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(running_cancels.load(Ordering::Relaxed), 1);
    assert_eq!(failing.tick(&mut world, Time::ZERO), Status::Failure);
    assert_eq!(running_cancels.load(Ordering::Relaxed), 2);
    assert_eq!(starts_running.load(Ordering::Relaxed), 2);

    let mut empty = BehaviorTreeBuilder::<()>::new("async_parallel_empty")
        .async_parallel(Vec::new())
        .build()
        .expect("empty parallel");
    assert_eq!(empty.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn async_composites_cancel_on_abort_and_resume_from_snapshot() {
    let cancels = Arc::new(AtomicU32::new(0));
    let starts = Arc::new(AtomicU32::new(0));
    let make_sequence = |cancels: Arc<AtomicU32>, starts: Arc<AtomicU32>| {
        BehaviorTreeBuilder::<()>::new("async_snapshot")
            .async_sequence(vec![step(3, Status::Success, cancels, Some(starts))])
            .build()
            .expect("async sequence")
    };

    let mut original = make_sequence(Arc::clone(&cancels), Arc::clone(&starts));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts.load(Ordering::Relaxed), 1);
    let snapshot = original.snapshot();
    original.abort(&mut world, Time::ZERO);
    assert_eq!(cancels.load(Ordering::Relaxed), 1);
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts.load(Ordering::Relaxed), 2);

    let mut restored = make_sequence(Arc::clone(&cancels), Arc::clone(&starts));
    restored.restore(&snapshot).expect("restore");
    // Saved remaining poll count is 2: two Running ticks then Success.
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Success);

    let cancels = Arc::new(AtomicU32::new(0));
    let make_parallel = |cancels: Arc<AtomicU32>| {
        BehaviorTreeBuilder::<()>::new("async_parallel_snapshot")
            .async_parallel(vec![
                step(3, Status::Success, Arc::clone(&cancels), None),
                step(1, Status::Success, Arc::clone(&cancels), None),
            ])
            .build()
            .expect("async parallel")
    };
    let mut original = make_parallel(Arc::clone(&cancels));
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = original.snapshot();
    let mut restored = make_parallel(Arc::clone(&cancels));
    restored.restore(&snapshot).expect("restore parallel");
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Success);
}

#[cfg(feature = "macros")]
#[test]
fn bt_macro_supports_async_composites() {
    let cancels = Arc::new(AtomicU32::new(0));
    let mut tree = playact::bt!(
        (),
        "macro_async_sequence",
        async_sequence(vec![step(0, Status::Success, Arc::clone(&cancels), None)])
    )
    .expect("macro async sequence");
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

    let mut fallback = playact::bt!(
        (),
        "macro_async_fallback",
        async_fallback(vec![step(0, Status::Failure, Arc::clone(&cancels), None)])
    )
    .expect("macro async fallback");
    assert_eq!(fallback.tick(&mut world, Time::ZERO), Status::Failure);

    let mut parallel = playact::bt!(
        (),
        "macro_async_parallel",
        async_parallel(vec![step(0, Status::Success, Arc::clone(&cancels), None)])
    )
    .expect("macro async parallel");
    assert_eq!(parallel.tick(&mut world, Time::ZERO), Status::Success);
}
