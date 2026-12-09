//! Deterministic trace recording and replay verification.
//!
//! A [`TraceRecorder`] stores owned copies of [`TraceEvent`]s so a test or
//! production run can be compared with a later run. This records the tree's
//! observable behavior, not the world state; replay the same world scenario and
//! use node snapshots / typed blackboard data for stateful inputs.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::node::{Kind, NodeId};
use crate::status::Status;
use crate::time::Time;
use crate::trace::{AbortReason, TraceEvent, Tracer};

/// An owned trace event.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "trace-serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[non_exhaustive]
pub enum TraceRecord {
    /// The node started ticking.
    Enter {
        /// Stable node identity, when assigned.
        id: Option<NodeId>,
        /// Node name.
        name: String,
        /// Node type.
        kind: Kind,
        /// Child-index path.
        path: Vec<usize>,
        /// Current time.
        time: Time,
    },
    /// The node finished ticking.
    Exit {
        /// Stable node identity, when assigned.
        id: Option<NodeId>,
        /// Node name.
        name: String,
        /// Node type.
        kind: Kind,
        /// Child-index path.
        path: Vec<usize>,
        /// Returned status.
        status: Status,
        /// Current time.
        time: Time,
    },
    /// A Running subtree was abandoned.
    Abort {
        /// Stable node identity, when assigned.
        id: Option<NodeId>,
        /// Node name.
        name: String,
        /// Node type.
        kind: Kind,
        /// Child-index path.
        path: Vec<usize>,
        /// Abort reason.
        reason: AbortReason,
        /// Current time.
        time: Time,
    },
    /// A node reported an error.
    Error {
        /// Stable node identity, when assigned.
        id: Option<NodeId>,
        /// Node name.
        name: String,
        /// Node type.
        kind: Kind,
        /// Child-index path.
        path: Vec<usize>,
        /// Error message.
        message: String,
        /// Current time.
        time: Time,
    },
}

impl TraceRecord {
    fn from_event(event: TraceEvent<'_>) -> Self {
        match event {
            TraceEvent::Enter {
                id,
                name,
                kind,
                path,
                time,
            } => Self::Enter {
                id: id.cloned(),
                name: String::from(name),
                kind,
                path: path.to_vec(),
                time,
            },
            TraceEvent::Exit {
                id,
                name,
                kind,
                path,
                status,
                time,
            } => Self::Exit {
                id: id.cloned(),
                name: String::from(name),
                kind,
                path: path.to_vec(),
                status,
                time,
            },
            TraceEvent::Abort {
                id,
                name,
                kind,
                path,
                reason,
                time,
            } => Self::Abort {
                id: id.cloned(),
                name: String::from(name),
                kind,
                path: path.to_vec(),
                reason,
                time,
            },
            TraceEvent::Error {
                id,
                name,
                kind,
                path,
                message,
                time,
            } => Self::Error {
                id: id.cloned(),
                name: String::from(name),
                kind,
                path: path.to_vec(),
                message: String::from(message),
                time,
            },
        }
    }
}

/// A cloneable recorder that stores owned trace events.
#[derive(Clone, Default)]
pub struct TraceRecorder {
    inner: Arc<Mutex<RecorderState>>,
}

#[derive(Default)]
struct RecorderState {
    records: VecDeque<TraceRecord>,
    max_records: Option<usize>,
}

impl TraceRecorder {
    /// Creates an empty recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a recorder that keeps only the newest `max_records` events.
    ///
    /// Long-running trees should use a bounded recorder: the default keeps every
    /// event until [`clear`](TraceRecorder::clear) is called.
    #[must_use]
    pub fn bounded(max_records: usize) -> Self {
        Self::default().with_max_records(max_records)
    }

    /// Sets the maximum number of retained events, dropping the oldest when
    /// full.
    #[must_use]
    pub fn with_max_records(self, max_records: usize) -> Self {
        self.lock().max_records = Some(max_records.max(1));
        self
    }

    /// Returns a snapshot of recorded events.
    #[must_use]
    pub fn records(&self) -> Vec<TraceRecord> {
        self.lock().records.iter().cloned().collect()
    }

    /// Number of recorded events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().records.len()
    }

    /// Whether no events have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().records.is_empty()
    }

    /// Clears all recorded events.
    pub fn clear(&self) {
        self.lock().records.clear();
    }

    /// Serializes recorded events as compact JSON.
    ///
    /// Requires the `trace-serde` feature.
    #[cfg(feature = "trace-serde")]
    #[must_use]
    pub fn to_json(&self) -> String {
        let state = self.lock();
        serde_json::to_string(&state.records).expect("TraceRecorder serialization cannot fail")
    }

    /// Creates a recorder from JSON produced by [`TraceRecorder::to_json`].
    ///
    /// Requires the `trace-serde` feature. Custom node kinds cannot be
    /// deserialized because [`crate::Kind::Custom`] borrows a static name.
    #[cfg(feature = "trace-serde")]
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let records: Vec<TraceRecord> = serde_json::from_str(json)?;
        let recorder = Self::new();
        recorder.lock().records.extend(records);
        Ok(recorder)
    }

    /// Compares recorded events with an expected trace.
    ///
    /// Returns the first differing event, including length mismatches, or
    /// `None` when the traces are identical.
    #[must_use]
    pub fn diff(&self, expected: &[TraceRecord]) -> Option<TraceDiff> {
        let state = self.lock();
        let actual = &state.records;
        for (index, actual) in actual.iter().enumerate() {
            match expected.get(index) {
                Some(expected) if expected == actual => {}
                Some(expected) => {
                    return Some(TraceDiff {
                        index,
                        expected: Some(expected.clone()),
                        actual: Some(actual.clone()),
                    });
                }
                None => {
                    return Some(TraceDiff {
                        index,
                        expected: None,
                        actual: Some(actual.clone()),
                    });
                }
            }
        }

        expected.get(actual.len()).map(|expected| TraceDiff {
            index: actual.len(),
            expected: Some(expected.clone()),
            actual: None,
        })
    }

    fn lock(&self) -> MutexGuard<'_, RecorderState> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

impl fmt::Debug for TraceRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TraceRecorder")
            .field("records", &self.len())
            .finish()
    }
}

impl Tracer for TraceRecorder {
    fn event(&mut self, event: TraceEvent<'_>) {
        let mut state = self.lock();
        if let Some(max) = state.max_records
            && state.records.len() >= max
        {
            state.records.pop_front();
        }
        state.records.push_back(TraceRecord::from_event(event));
    }
}

/// The first difference between two traces.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "trace-serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TraceDiff {
    /// Zero-based event index.
    pub index: usize,
    /// Expected event, or `None` when the actual trace is longer.
    pub expected: Option<TraceRecord>,
    /// Actual event, or `None` when the expected trace is longer.
    pub actual: Option<TraceRecord>,
}

#[cfg(test)]
mod tests {
    use crate::builder::BehaviorTreeBuilder;
    use crate::status::Status;
    use crate::time::Time;

    use super::*;

    fn action_tree(name: &str) -> crate::BehaviorTree<()> {
        BehaviorTreeBuilder::<()>::new("record")
            .action(name, |_| Status::Success)
            .build()
            .expect("tree")
    }

    #[test]
    fn bounded_recorder_keeps_the_newest_events() {
        let mut recorder = TraceRecorder::bounded(2);
        for name in ["a", "b", "c"] {
            recorder.event(TraceEvent::Enter {
                id: None,
                name,
                kind: crate::node::Kind::Action,
                path: &[],
                time: Time::ZERO,
            });
        }

        assert_eq!(recorder.len(), 2);
        let records = recorder.records();
        match &records[0] {
            TraceRecord::Enter { name, .. } => assert_eq!(name, "b"),
            other => panic!("unexpected first record: {other:?}"),
        }
        match &records[1] {
            TraceRecord::Enter { name, .. } => assert_eq!(name, "c"),
            other => panic!("unexpected second record: {other:?}"),
        }
    }

    #[test]
    fn records_and_compares_identical_runs() {
        let expected = {
            let mut tree = action_tree("work");
            let recorder = TraceRecorder::new();
            tree.set_tracer(Some(Box::new(recorder.clone())));
            let mut world = ();
            assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
            recorder.records()
        };

        let mut tree = action_tree("work");
        let recorder = TraceRecorder::new();
        tree.set_tracer(Some(Box::new(recorder.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(recorder.diff(&expected), None);
    }

    #[test]
    fn reports_first_divergence() {
        let mut tree = action_tree("work");
        let recorder = TraceRecorder::new();
        tree.set_tracer(Some(Box::new(recorder.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let expected = recorder.records();
        let mut different = action_tree("other");
        different.set_tracer(Some(Box::new(recorder.clone())));
        recorder.clear();
        assert_eq!(different.tick(&mut world, Time::ZERO), Status::Success);

        let diff = recorder.diff(&expected).expect("divergence");
        assert_eq!(diff.index, 0);
        assert!(diff.expected.is_some());
        assert!(diff.actual.is_some());
    }

    #[cfg(feature = "trace-serde")]
    #[test]
    fn trace_json_roundtrip() {
        let mut tree = action_tree("work");
        let recorder = TraceRecorder::new();
        tree.set_tracer(Some(Box::new(recorder.clone())));
        let mut world = ();
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(250, 250)),
            Status::Success
        );

        let json = recorder.to_json();
        assert!(json.contains("\"enter\""));
        assert!(json.contains("\"success\""));
        let parsed = TraceRecorder::from_json(&json).expect("parse trace");
        assert_eq!(parsed.records(), recorder.records());
        assert!(parsed.diff(&recorder.records()).is_none());
    }

    #[test]
    fn detects_length_mismatches() {
        let mut tree = action_tree("work");
        let recorder = TraceRecorder::new();
        tree.set_tracer(Some(Box::new(recorder.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        let expected = recorder.records();

        recorder.clear();
        assert!(matches!(
            recorder.diff(&expected),
            Some(TraceDiff {
                index: 0,
                expected: Some(_),
                actual: None
            })
        ));
    }
}
