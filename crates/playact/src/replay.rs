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
use crate::tree::BehaviorTree;

/// One recorded tick input: the virtual time and the user-supplied input
/// applied to the world before ticking.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "trace-serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScenarioFrame<I> {
    /// Time passed to the tree tick.
    pub time: Time,
    /// Input applied to the world before the tick.
    pub input: I,
}

/// A deterministic input script for a behavior tree.
///
/// `Scenario` records per-tick inputs (and, when using
/// [`Scenario::record`], the resulting top-level statuses) without knowing
/// anything about the world type. Replaying applies the same inputs and times
/// to a fresh tree and world; use [`Scenario::replay_checked`] to verify the
/// recorded status sequence or [`Scenario::replay_with_trace`] to compare full
/// trace output.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "trace-serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Scenario<I> {
    frames: Vec<ScenarioFrame<I>>,
    statuses: Vec<Option<Status>>,
}

impl<I> Default for Scenario<I> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I> Scenario<I> {
    /// Creates an empty scenario.
    #[must_use]
    pub fn new() -> Self {
        Self {
            frames: Vec::new(),
            statuses: Vec::new(),
        }
    }

    /// The recorded frames in order.
    #[must_use]
    pub fn frames(&self) -> &[ScenarioFrame<I>] {
        &self.frames
    }

    /// Number of recorded frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether no frames are recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Removes all frames and recorded statuses.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.statuses.clear();
    }

    /// Appends one frame without recording a status.
    pub fn push(&mut self, time: Time, input: I) {
        self.frames.push(ScenarioFrame { time, input });
        self.statuses.push(None);
    }

    /// Applies `input`, ticks the tree, and records the frame and status.
    pub fn record<W>(
        &mut self,
        tree: &mut BehaviorTree<W>,
        world: &mut W,
        time: Time,
        input: I,
        apply: impl FnOnce(&mut W, &I),
    ) -> Status {
        apply(world, &input);
        let status = tree.tick(world, time);
        self.frames.push(ScenarioFrame { time, input });
        self.statuses.push(Some(status));
        status
    }

    /// Replays every recorded frame against `tree` and `world`.
    pub fn replay<W>(
        &self,
        tree: &mut BehaviorTree<W>,
        world: &mut W,
        mut apply: impl FnMut(&mut W, &I),
    ) -> Vec<Status> {
        let mut statuses = Vec::with_capacity(self.frames.len());
        for frame in &self.frames {
            apply(world, &frame.input);
            statuses.push(tree.tick(world, frame.time));
        }
        statuses
    }

    /// Replays the scenario and checks the top-level status sequence against
    /// the one captured by [`Scenario::record`].
    ///
    /// Returns the first divergence as a [`ReplayMismatch`]. Frames added with
    /// [`Scenario::push`] have no recorded status and are skipped; frames added
    /// with [`Scenario::record`] are compared even when the two calls are mixed.
    pub fn replay_checked<W>(
        &self,
        tree: &mut BehaviorTree<W>,
        world: &mut W,
        apply: impl FnMut(&mut W, &I),
    ) -> Result<Vec<Status>, ReplayMismatch> {
        let actual = self.replay(tree, world, apply);
        for (index, (expected, actual)) in self.statuses.iter().zip(actual.iter()).enumerate() {
            if let Some(expected) = expected
                && expected != actual
            {
                return Err(ReplayMismatch {
                    index,
                    expected: *expected,
                    actual: *actual,
                });
            }
        }
        Ok(actual)
    }

    /// Replays the scenario while capturing a fresh trace.
    ///
    /// Installs a [`TraceRecorder`] on `tree`, replacing and then removing any
    /// existing tracer, and returns both the statuses and the captured records.
    pub fn replay_with_trace<W>(
        &self,
        tree: &mut BehaviorTree<W>,
        world: &mut W,
        apply: impl FnMut(&mut W, &I),
    ) -> (Vec<Status>, Vec<TraceRecord>) {
        let recorder = TraceRecorder::new();
        tree.set_tracer(Some(Box::new(recorder.clone())));
        let statuses = self.replay(tree, world, apply);
        tree.set_tracer(None);
        (statuses, recorder.records())
    }
}

#[cfg(feature = "trace-serde")]
impl<I: serde::Serialize> Scenario<I> {
    /// Serializes the scenario as JSON.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Scenario serialization cannot fail")
    }
}

#[cfg(feature = "trace-serde")]
impl<I: serde::de::DeserializeOwned> Scenario<I> {
    /// Parses a scenario from JSON produced by [`Scenario::to_json`].
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// The first status divergence found during [`Scenario::replay_checked`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayMismatch {
    /// Zero-based frame index.
    pub index: usize,
    /// Status recorded by the original run.
    pub expected: Status,
    /// Status produced by the replay.
    pub actual: Status,
}

impl fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "replay diverged at frame {}: expected {}, got {}",
            self.index, self.expected, self.actual
        )
    }
}

impl core::error::Error for ReplayMismatch {}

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
        let max = max_records.max(1);
        {
            let mut state = self.lock();
            state.max_records = Some(max);
            while state.records.len() > max {
                state.records.pop_front();
            }
        }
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
        if let Some(max) = state.max_records {
            while state.records.len() >= max {
                state.records.pop_front();
            }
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
