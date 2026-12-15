//! In-flight AsyncTask state in snapshots.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use playact::prelude::*;
use playact::snapshot::state::{self, Codec};

struct StatefulTask {
    remaining: u32,
}

impl StatefulTask {
    const fn new(remaining: u32) -> Self {
        Self { remaining }
    }
}

impl Codec for StatefulTask {
    fn encode(&self, out: &mut Vec<u8>) {
        self.remaining.encode(out);
    }

    fn decode(reader: &mut state::Reader<'_>) -> Option<Self> {
        Some(Self {
            remaining: u32::decode(reader)?,
        })
    }
}

impl AsyncTask for StatefulTask {
    fn poll(&mut self) -> Status {
        if self.remaining == 0 {
            Status::Success
        } else {
            self.remaining -= 1;
            Status::Running
        }
    }

    fn cancel(&mut self) {}

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&StatefulTask::new(self.remaining)))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(task) = state::decode::<StatefulTask>(bytes) else {
            return false;
        };
        self.remaining = task.remaining;
        true
    }
}

fn task_tree(starts: Arc<AtomicU32>) -> BehaviorTree<()> {
    let action = AsyncAction::<()>::new("async", move |_| {
        starts.fetch_add(1, Ordering::Relaxed);
        Box::new(StatefulTask::new(3)) as Box<dyn AsyncTask>
    });
    BehaviorTree::new(Box::new(action))
}

#[test]
fn async_action_snapshot_restores_in_flight_task_state() {
    let starts = Arc::new(AtomicU32::new(0));
    let mut original = task_tree(Arc::clone(&starts));
    let mut world = ();
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);

    let snapshot = original.snapshot();
    assert_eq!(starts.load(Ordering::Relaxed), 1);

    // Original finishes after two more ticks: remaining 1 -> 0 -> success.
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(original.tick(&mut world, Time::ZERO), Status::Success);

    let starts_restored = Arc::new(AtomicU32::new(0));
    let mut restored = task_tree(Arc::clone(&starts_restored));
    restored.restore(&snapshot).expect("restore");
    assert_eq!(starts_restored.load(Ordering::Relaxed), 0);
    // The task is recreated lazily on the next tick and resumes with remaining = 1.
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(starts_restored.load(Ordering::Relaxed), 1);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Success);
}

#[test]
fn async_action_snapshot_keeps_user_state_hooks_in_envelope() {
    let saved = Arc::new(AtomicU32::new(0));
    let loaded = Arc::new(AtomicU32::new(0));
    let save_hook = {
        let saved = Arc::clone(&saved);
        move || saved.load(Ordering::Relaxed).to_le_bytes().to_vec()
    };
    let load_hook = {
        let loaded = Arc::clone(&loaded);
        move |bytes: &[u8]| {
            let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                return false;
            };
            loaded.store(u32::from_le_bytes(array), Ordering::Relaxed);
            true
        }
    };
    saved.store(77, Ordering::Relaxed);
    let mut tree = BehaviorTree::new(Box::new(
        AsyncAction::<()>::new("async", |_| {
            Box::new(StatefulTask::new(2)) as Box<dyn AsyncTask>
        })
        .with_state(save_hook, load_hook),
    ));
    let mut world = ();
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
    let snapshot = tree.snapshot();

    let mut restored = BehaviorTree::new(Box::new(
        AsyncAction::<()>::new("async", |_| {
            Box::new(StatefulTask::new(2)) as Box<dyn AsyncTask>
        })
        .with_state(
            {
                let saved = Arc::clone(&saved);
                move || saved.load(Ordering::Relaxed).to_le_bytes().to_vec()
            },
            {
                let loaded = Arc::clone(&loaded);
                move |bytes: &[u8]| {
                    let Ok(array) = <[u8; 4]>::try_from(bytes) else {
                        return false;
                    };
                    loaded.store(u32::from_le_bytes(array), Ordering::Relaxed);
                    true
                }
            },
        ),
    ));
    restored.restore(&snapshot).expect("restore");
    assert_eq!(loaded.load(Ordering::Relaxed), 77);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Running);
    assert_eq!(restored.tick(&mut world, Time::ZERO), Status::Success);
}
