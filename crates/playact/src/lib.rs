//! playact: a type-safe behavior tree engine for game automation.
//!
//! The engine knows only four things:
//!
//! - [`Status`]: `Success` / `Failure` / `Running` / `Skipped`, the only
//!   control-flow protocol between nodes (`Idle` is a lifecycle state, not a
//!   tick return value);
//! - [`Node`]: every node implements `tick(&mut Context<W>) -> Status`;
//! - [`Context`]: a borrowed world, a type-safe [`Blackboard`], and [`Time`];
//! - [`Preconditions`]: optional BehaviorTree.CPP-style preconditions that can
//!   skip a node or short-circuit it before ticking.
//!
//! # Quick start
//!
//! ```
//! use playact::{BehaviorTreeBuilder, Status, Time};
//!
//! let mut tree = BehaviorTreeBuilder::<()>::new("demo")
//!     .sequence(|b| {
//!         b.condition("ready", |_| true)
//!             .action("work", |_| Status::Success)
//!     })
//!     .build()
//!     .expect("valid tree");
//!
//! let mut world = ();
//! assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
//! ```
//!
//! # Design boundaries
//!
//! playact defines no `WorldState`, business `Action`, or concrete command type.
//! The world type `W`, command type `C`, and configuration parameters `P` are all
//! supplied by the user; the combat types in the examples exist only in the
//! examples.
//!
//! By default the core crate uses the standard library through the `std` feature
//! and keeps zero third-party dependencies; with that feature off it builds on
//! `alloc`. The config layer, file formats, and `tracing` integration are all
//! optional features.
//!
//! # no_std
//!
//! With the default `std` feature disabled, the core engine builds on `alloc`:
//!
//! ```toml
//! playact = { version = "0.5", default-features = false }
//! ```
//!
//! Trees, builders, blackboards, composites/decorators/leaves, command buffers,
//! and `SubtreeFactory` are all available. `SharedBlackboard`, `AsyncAction`,
//! config/hot-reload/remote-config, and tracing integration require `std`.
//! `SubtreeFactory` uses `alloc::sync::Arc`, so the target must support atomic
//! pointers.
//!
//! # Compile-time guarantees
//!
//! A root with multiple children, a decorator with the wrong number of children,
//! or a blackboard key type mismatch all fail to compile outright:
//!
//! ```compile_fail
//! use playact::prelude::*;
//!
//! let _ = BehaviorTreeBuilder::<()>::new("bad")
//!     .action("first", |_| Status::Success)
//!     .action("second", |_| Status::Success)
//!     .build();
//! ```
//!
//! ```compile_fail
//! use std::time::Duration;
//! use playact::prelude::*;
//!
//! let _ = BehaviorTreeBuilder::<()>::new("bad")
//!     .cooldown(Duration::from_secs(1), |b| {
//!         b.action("first", |_| Status::Success)
//!             .action("second", |_| Status::Success)
//!     })
//!     .build();
//! ```
//!
//! ```compile_fail
//! use playact::prelude::*;
//!
//! static A: Key<u32> = Key::new("a");
//! let mut board = Blackboard::new();
//! board.set(&A, 1_u32);
//! let _: Option<&u64> = board.get(&A);
//! ```

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![warn(rust_2018_idioms)]

extern crate alloc;

#[doc(hidden)]
pub mod __private {
    pub use alloc::vec::Vec;

    /// Helper trait that makes missing inherent `BtNode` methods a compile
    /// error instead of an infinite recursion.
    ///
    /// Generated `Node` delegations import this trait anonymously; an inherent
    /// method always wins over trait methods, while a missing inherent method
    /// becomes ambiguous with the trait method and fails to compile.
    pub trait RequireInherentNodeMethods<W> {
        /// Placeholder tick.
        fn tick(&mut self, _ctx: &mut crate::Context<'_, W>) -> crate::Status {
            crate::Status::Failure
        }

        /// Placeholder abort.
        fn abort(&mut self, _ctx: &mut crate::Context<'_, W>) {}

        /// Placeholder reset.
        fn reset(&mut self) {}

        /// Placeholder own-state save.
        fn save_own_state(&self) -> Option<Vec<u8>> {
            None
        }

        /// Placeholder own-state load.
        fn load_own_state(&mut self, _state: &[u8]) -> bool {
            false
        }

        /// Placeholder state save.
        fn save_state(&self) -> Option<Vec<u8>> {
            None
        }

        /// Placeholder state load.
        fn load_state(&mut self, _state: &[u8]) -> bool {
            false
        }
    }

    impl<W, T: ?Sized> RequireInherentNodeMethods<W> for T {}
}

#[cfg(feature = "std")]
pub mod async_action;
pub mod blackboard;
pub mod builder;
pub mod command;
pub mod compare;
pub mod composite;
#[cfg(feature = "config")]
pub mod config;
pub mod context;
pub mod contract;
pub mod decorator;
pub mod diff;
pub mod error;
pub mod event;
pub mod expr;
#[cfg(feature = "hot-reload")]
pub mod hot_reload;
#[cfg(feature = "inspector")]
pub mod inspector;
pub mod leaf;
pub mod node;
#[cfg(feature = "std")]
pub mod parallel;
#[cfg(feature = "blackboard-serde")]
pub mod persistence;
pub mod precondition;
pub mod random;
pub mod reload;
#[cfg(feature = "remote-config")]
pub mod remote_config;
#[cfg(feature = "trace-record")]
pub mod replay;
pub mod schedule;
pub mod scope;
#[cfg(feature = "std")]
pub mod shared;
pub mod snapshot;
#[cfg(feature = "std")]
pub mod stats;
pub mod status;
pub mod subtree;
#[cfg(feature = "test-util")]
pub mod testing;
pub mod time;
pub mod trace;
pub mod tree;
#[cfg(feature = "std")]
pub mod wake;

#[cfg(feature = "tokio")]
pub use async_action::TokioTask;
#[cfg(feature = "std")]
pub use async_action::{
    AsyncAction, AsyncFallback, AsyncParallel, AsyncRace, AsyncSequence, AsyncTask,
    AsyncTaskStarter, AsyncTimeout, CancellationToken, ThreadTask,
};
pub use blackboard::{Blackboard, Key};
pub use builder::{BehaviorTreeBuilder, BranchBuilder};
pub use command::CommandBuffer;
pub use compare::{Compare, CompareKeys, CompareOp};
pub use composite::{
    After, IfThenElse, MemParallel, Parallel, Race, RandomSelector, RandomSequence,
    ReactiveSelector, ReactiveSequence, Selector, Sequence, SimpleParallel, Switch, Threshold,
    UtilityChild, UtilityCurve, UtilitySelector, WeightedChild, WeightedRandomSelector,
    WeightedRandomSequence,
};
#[cfg(feature = "config")]
pub use config::{BuildLimits, ConfigFormat, ConfigMigrator, TreeParser, ValidationLimits};
pub use context::{Context, DEFAULT_STEP_BUDGET, WakeHint};
pub use contract::{KeySpec, SubtreeContract};
pub use decorator::{
    AlwaysFail, AlwaysSucceed, Cooldown, CooldownTrigger, Delay, EntryAction, ExitAction, Guard,
    Inverter, Limiter, MAX_REPEAT_STEPS_PER_TICK, OnAnyBroadcastEvent, OnBroadcastEvent, OnChange,
    OnConditionChange, OnEvent, Probability, Repeat, Retry, RetryBackoff, RunOnce, StatusMap,
    Throttle, Timeout, UntilFailure, UntilSuccess, While,
};
pub use diff::{DiffEntry, DiffHistory, DiffNode, MovedNode, RenamedNode, TreeDiff};
pub use error::BuildError;
pub use event::{BroadcastEventKey, EventKey, EventQueue, EventSubscription};
pub use expr::{
    CompiledExpr, CompiledScript, ExprConvert, ExprError, ExprKeySpec, ExprScript, ExprSetValue,
    ExprType, ExprValue, compile, compile_script,
};
#[cfg(feature = "hot-reload")]
pub use hot_reload::{HotReloadError, TreeWatcher};
#[cfg(feature = "inspector")]
pub use inspector::{Inspector, InspectorServer};
pub use leaf::{
    Action, AlwaysRunning, Condition, EmitCommand, EmitCommandWith, EmitEvent, Fail, Log, LogLevel,
    Noop, PublishBroadcastEvent, SetValue, Succeed, TryAction, Wait, WaitForAnyBroadcastEvent,
    WaitForAnyEvent, WaitForBroadcastEvent, WaitForEvent, WaitForKeyChange, WaitUntil,
};
pub use node::{BoxedNode, IdentifiedNode, Kind, Node, NodeId};
#[cfg(feature = "std")]
pub use parallel::{ParallelRunner, tick_many};
#[cfg(feature = "blackboard-serde")]
pub use persistence::{
    BLACKBOARD_SNAPSHOT_VERSION, BlackboardCodec, BlackboardCodecError, Checkpoint, CheckpointError,
};
pub use precondition::{PreconditionedNode, Preconditions};
pub use random::derive_seed;
pub use reload::ReloadReport;
#[cfg(feature = "remote-config")]
pub use remote_config::{
    DEFAULT_BODY_TIMEOUT, MAX_REMOTE_CONFIG_BYTES, RemoteConfigError, RemoteTreeLoader,
    ResponseVerifier,
};
#[cfg(feature = "trace-record")]
pub use replay::{ReplayMismatch, Scenario, ScenarioFrame, TraceDiff, TraceRecord, TraceRecorder};
pub use schedule::{TickSchedule, TickScheduler};
/// Re-exported for deriving parameter schemas with
/// [`config::NodeRegistry::describe_params`].
#[cfg(feature = "schema")]
pub use schemars;
pub use scope::{ScopedKeySpec, ScopedSubtree};
#[cfg(feature = "std")]
pub use shared::{SharedBlackboard, SharedReadGuard, SharedWriteGuard};
pub use snapshot::{
    NODE_ID_SNAPSHOT_VERSION, NodeIdSnapshot, NodeIdSnapshotDiff, NodeIdSnapshotError,
    RestoreError, SNAPSHOT_VERSION, TreeSnapshot, TreeSnapshotDiff,
};
#[cfg(feature = "snapshot-serde")]
pub use snapshot::{SIGNED_SNAPSHOT_VERSION, SignedSnapshot, SignedSnapshotError, SnapshotSigner};
#[cfg(feature = "std")]
pub use stats::{AsyncStatsHandle, AsyncStatsTracer, NodeStats, StatsTracer};
pub use status::Status;
pub use subtree::{SubtreeFactory, SubtreeSlot};
#[cfg(feature = "test-util")]
pub use testing::TestDriver;
pub use time::Time;
pub use trace::{AbortReason, MultiTracer, SampledTracer, TraceEvent, Tracer};
pub use tree::{BehaviorTree, NodePath, TreeDescription};
#[cfg(feature = "std")]
pub use wake::{WakeDriver, WakeOutcome, WakeSignal};

#[cfg(feature = "tracing")]
pub use trace::TracingTracer;

#[cfg(feature = "macros")]
pub use playact_macros::{BlackboardState, BtNode, bt};

/// Compile-fail regression test: a `#[derive(BtNode)]` struct without an
/// inherent `tick` method must fail to compile rather than recurse at runtime.
///
/// ```compile_fail
/// use playact::BtNode;
///
/// #[derive(BtNode)]
/// #[bt(world = ())]
/// struct MissingTick;
/// ```
#[cfg(feature = "macros")]
#[doc(hidden)]
pub struct _DeriveCompileFailTest;

/// Centralized imports of common types and macros.
pub mod prelude {
    #[cfg(feature = "test-util")]
    pub use crate::TestDriver;
    #[cfg(feature = "tokio")]
    pub use crate::TokioTask;
    pub use crate::event_key;
    pub use crate::key;
    pub use crate::{
        AbortReason, Action, After, AlwaysFail, AlwaysRunning, AlwaysSucceed, BehaviorTree,
        BehaviorTreeBuilder, Blackboard, BoxedNode, BranchBuilder, BroadcastEventKey, BuildError,
        CommandBuffer, Compare, CompareKeys, CompareOp, CompiledExpr, CompiledScript, Condition,
        Context, Cooldown, CooldownTrigger, DEFAULT_STEP_BUDGET, Delay, DiffEntry, DiffHistory,
        DiffNode, EmitCommand, EmitCommandWith, EmitEvent, EntryAction, EventKey, EventQueue,
        EventSubscription, ExitAction, ExprConvert, ExprError, ExprKeySpec, ExprScript,
        ExprSetValue, ExprType, ExprValue, Fail, Guard, IdentifiedNode, IfThenElse, Inverter, Key,
        KeySpec, Kind, Limiter, Log, LogLevel, MAX_REPEAT_STEPS_PER_TICK, MemParallel, MovedNode,
        MultiTracer, NODE_ID_SNAPSHOT_VERSION, Node, NodeId, NodeIdSnapshot, NodeIdSnapshotDiff,
        NodeIdSnapshotError, NodePath, Noop, OnAnyBroadcastEvent, OnBroadcastEvent, OnChange,
        OnConditionChange, OnEvent, Parallel, PreconditionedNode, Preconditions, Probability,
        PublishBroadcastEvent, Race, RandomSelector, RandomSequence, ReactiveSelector,
        ReactiveSequence, ReloadReport, RenamedNode, Repeat, RestoreError, Retry, RetryBackoff,
        RunOnce, SNAPSHOT_VERSION, SampledTracer, ScopedKeySpec, ScopedSubtree, Selector, Sequence,
        SetValue, SimpleParallel, Status, StatusMap, SubtreeContract, SubtreeFactory, SubtreeSlot,
        Succeed, Switch, Threshold, Throttle, TickSchedule, TickScheduler, Time, Timeout,
        TraceEvent, Tracer, TreeDescription, TreeDiff, TreeSnapshot, TreeSnapshotDiff, TryAction,
        UntilFailure, UntilSuccess, UtilityChild, UtilityCurve, UtilitySelector, Wait,
        WaitForAnyBroadcastEvent, WaitForAnyEvent, WaitForBroadcastEvent, WaitForEvent,
        WaitForKeyChange, WaitUntil, WakeHint, WeightedChild, WeightedRandomSelector,
        WeightedRandomSequence, While, compile, compile_script,
    };
    #[cfg(feature = "std")]
    pub use crate::{
        AsyncAction, AsyncFallback, AsyncParallel, AsyncRace, AsyncSequence, AsyncStatsHandle,
        AsyncStatsTracer, AsyncTask, AsyncTaskStarter, AsyncTimeout, CancellationToken, NodeStats,
        ParallelRunner, SharedBlackboard, SharedReadGuard, SharedWriteGuard, StatsTracer,
        ThreadTask, WakeDriver, WakeOutcome, WakeSignal, tick_many,
    };
    #[cfg(feature = "blackboard-serde")]
    pub use crate::{
        BLACKBOARD_SNAPSHOT_VERSION, BlackboardCodec, BlackboardCodecError, Checkpoint,
        CheckpointError,
    };
    #[cfg(feature = "macros")]
    pub use crate::{BlackboardState, BtNode, bt};
    #[cfg(feature = "config")]
    pub use crate::{BuildLimits, ConfigFormat, ConfigMigrator, TreeParser, ValidationLimits};
    #[cfg(feature = "remote-config")]
    pub use crate::{
        DEFAULT_BODY_TIMEOUT, MAX_REMOTE_CONFIG_BYTES, RemoteConfigError, RemoteTreeLoader,
        ResponseVerifier,
    };
    #[cfg(feature = "hot-reload")]
    pub use crate::{HotReloadError, TreeWatcher};
    #[cfg(feature = "trace-record")]
    pub use crate::{
        ReplayMismatch, Scenario, ScenarioFrame, TraceDiff, TraceRecord, TraceRecorder,
    };
    #[cfg(feature = "snapshot-serde")]
    pub use crate::{SIGNED_SNAPSHOT_VERSION, SignedSnapshot, SignedSnapshotError, SnapshotSigner};
}
