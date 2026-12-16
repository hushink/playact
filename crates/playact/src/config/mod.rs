//! Optional configuration layer: a pure-data `TreeSpec` plus a build-time `NodeRegistry`.
//!
//! The configuration only describes tree structure and leaf parameters; business
//! actions (including fallible and async actions), conditions, predicates,
//! utility scores, and typed key references are registered by name at build time
//! by the caller. Parameters are deserialized into concrete types at build time,
//! so ticks no longer involve `serde_json::Value` or `Any`.
//!
//! [`ConfigMigrator`] upgrades application-defined legacy document versions in
//! raw form before the current [`TreeSpec`] is deserialized. The same pipeline
//! can be attached to filesystem includes, hot reload, and remote loading.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::composite::Threshold;

mod build;
#[cfg(feature = "schema")]
mod catalog;
pub mod error;
mod include;
mod migrate;
pub mod registry;
#[cfg(feature = "yaml")]
mod yaml;

pub use error::{ConfigBuildError, ConfigBuildErrorKind, ConfigError, RegistryError};
pub use include::{DEFAULT_INCLUDE_FILE_BYTES, FsIncludeResolver, IncludeResolver, WatchedFile};
pub use migrate::{ConfigFormat, ConfigMigrator};
#[cfg(feature = "schema")]
pub use registry::NodeCategory;
pub use registry::NodeRegistry;
#[cfg(feature = "yaml")]
pub use yaml::check_yaml_aliases;

/// Configuration text parser. Automatically provided by the JSON/TOML/YAML/RON constructors.
pub type TreeParser = fn(&str) -> Result<TreeSpec, ConfigError>;

/// The currently supported spec version.
pub const CURRENT_VERSION: u32 = 1;

/// Maximum include nesting depth, a fallback guard against resolvers returning
/// cyclic configurations.
pub const MAX_INCLUDE_DEPTH: usize = 32;

/// Structural limits applied by [`TreeSpec::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidationLimits {
    /// Maximum root-to-leaf depth. The root is depth 1.
    pub max_depth: usize,
    /// Maximum number of nodes in the specification. Includes are counted as
    /// one node and are not expanded.
    pub max_nodes: usize,
}

impl Default for ValidationLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_nodes: 10_000,
        }
    }
}

/// Limits applied while building a tree, including include expansion.
///
/// [`ValidationLimits`] bounds each specification in isolation. `BuildLimits`
/// additionally bounds the total work: every node built from the root,
/// services, and recursively expanded includes counts toward [`max_nodes`],
/// and every include resolution counts toward [`max_includes`]. This prevents
/// a small include graph from amplifying into an unbounded build.
///
/// [`max_nodes`]: BuildLimits::max_nodes
/// [`max_includes`]: BuildLimits::max_includes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildLimits {
    /// Maximum structural depth of each specification (root or included).
    pub max_depth: usize,
    /// Maximum total number of nodes built, including expanded includes.
    pub max_nodes: usize,
    /// Maximum number of include resolutions in one build.
    pub max_includes: usize,
    /// Maximum include nesting depth.
    pub max_include_depth: usize,
}

impl Default for BuildLimits {
    fn default() -> Self {
        let validation = ValidationLimits::default();
        Self {
            max_depth: validation.max_depth,
            max_nodes: validation.max_nodes,
            max_includes: 256,
            max_include_depth: MAX_INCLUDE_DEPTH,
        }
    }
}

impl BuildLimits {
    pub(crate) fn validation(self) -> ValidationLimits {
        ValidationLimits {
            max_depth: self.max_depth,
            // Total node counts are enforced by the build itself, across the
            // root, services, and expanded includes; per-spec validation only
            // checks structural depth here.
            max_nodes: usize::MAX,
        }
    }
}

fn default_version() -> u32 {
    CURRENT_VERSION
}

fn default_success_threshold() -> ThresholdSpec {
    ThresholdSpec::All
}

fn default_failure_threshold() -> ThresholdSpec {
    ThresholdSpec::Any
}

/// Pure-data description of a complete behavior tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TreeSpec {
    /// Schema version; defaults to 1.
    #[serde(default = "default_version")]
    pub version: u32,
    /// Optional tree name.
    #[serde(default)]
    pub name: Option<String>,
    /// Root node.
    pub root: SpecNode,
    /// Service nodes run before the root on every tick; defaults to empty.
    #[serde(default)]
    pub services: Vec<SpecNode>,
    /// Optional per-service schedules; when non-empty its length must match
    /// `services`. Entries default to running every tick.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_timings: Vec<ServiceTimingSpec>,
}

/// Optional schedule for one configured service.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ServiceTimingSpec {
    /// Minimum interval between runs in milliseconds; when omitted the service
    /// runs every tick.
    #[serde(default)]
    pub interval_ms: Option<u64>,
    /// Delay after the first tick before the first run, in milliseconds.
    #[serde(default)]
    pub initial_delay_ms: u64,
}

/// A precondition predicate in configuration.
///
/// A string is parsed as an inline expression; an object references a
/// registered predicate by `condition` with optional typed `params`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged))]
#[serde(untagged)]
#[non_exhaustive]
pub enum PreconditionExprSpec {
    /// Inline boolean expression.
    Expr(String),
    /// Registered predicate reference.
    Registered {
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[cfg_attr(feature = "schema", schemars(default))]
        params: Value,
    },
}

impl<'de> Deserialize<'de> for PreconditionExprSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Expr(String),
            Registered(RegisteredExpr),
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RegisteredExpr {
            condition: String,
            #[serde(default)]
            params: Value,
        }
        match Helper::deserialize(deserializer)? {
            Helper::Expr(expr) => Ok(Self::Expr(expr)),
            Helper::Registered(registered) => Ok(Self::Registered {
                condition: registered.condition,
                params: registered.params,
            }),
        }
    }
}

/// An `on_start` precondition action in configuration.
///
/// A string is parsed as an inline expression script; an object references a
/// registered action by `action` with optional typed `params`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(untagged))]
#[serde(untagged)]
#[non_exhaustive]
pub enum PreconditionActionSpec {
    /// Inline expression script.
    Script(String),
    /// Registered action reference.
    Registered {
        /// Registered action name.
        action: String,
        /// Action parameters.
        #[cfg_attr(feature = "schema", schemars(default))]
        params: Value,
    },
}

impl<'de> Deserialize<'de> for PreconditionActionSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Script(String),
            Registered(RegisteredAction),
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RegisteredAction {
            action: String,
            #[serde(default)]
            params: Value,
        }
        match Helper::deserialize(deserializer)? {
            Helper::Script(script) => Ok(Self::Script(script)),
            Helper::Registered(registered) => Ok(Self::Registered {
                action: registered.action,
                params: registered.params,
            }),
        }
    }
}

/// Node description within a configuration.
///
/// The outer tag is `type`, for example `{"type":"sequence","children":[...]}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum SpecNode {
    /// Memory sequence.
    Sequence {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Reactive sequence.
    ReactiveSequence {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Memory selector.
    Selector {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Reactive selector.
    ReactiveSelector {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Random selector with memory.
    RandomSelector {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Deterministic seed.
        seed: u64,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Weighted random selector.
    WeightedRandomSelector {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Deterministic seed.
        seed: u64,
        /// Weights corresponding one-to-one with `children`; when omitted all default to 1,
        /// and 0 means never selected.
        #[serde(default)]
        weights: Vec<u32>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Parallel.
    Parallel {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Success threshold; defaults to `all`.
        #[serde(default = "default_success_threshold")]
        success: ThresholdSpec,
        /// Failure threshold; defaults to `any`.
        #[serde(default = "default_failure_threshold")]
        failure: ThresholdSpec,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Race node: the first terminal state wins.
    Race {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Parallel node whose children must succeed in child order.
    After {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Parallel that accumulates terminal states across ticks.
    MemParallel {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Success threshold; defaults to `all`.
        #[serde(default = "default_success_threshold")]
        success: ThresholdSpec,
        /// Failure threshold; defaults to `any`.
        #[serde(default = "default_failure_threshold")]
        failure: ThresholdSpec,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Random sequence with a deterministic seed.
    RandomSequence {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Deterministic seed.
        seed: u64,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Weighted random sequence.
    WeightedRandomSequence {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Deterministic seed.
        seed: u64,
        /// Weights corresponding one-to-one with `children`.
        #[serde(default)]
        weights: Vec<u32>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Compares a registered typed blackboard key with a fixed value.
    Compare {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered compare key name.
        key: String,
        /// Comparison operator.
        op: crate::compare::CompareOp,
        /// Expected right-hand value, deserialized into the key's value type.
        value: Value,
    },
    /// Compares two registered typed blackboard keys.
    CompareKeys {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered left-hand switch/compare key name.
        left: String,
        /// Registered right-hand switch/compare key name.
        right: String,
        /// Comparison operator.
        op: crate::compare::CompareOp,
    },
    /// Writes an inline expression result to a registered expression key.
    ExprSetValue {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered expression destination key name.
        key: String,
        /// Expression whose result type must match the key type.
        expr: String,
    },
    /// Condition leaf driven by an inline expression.
    ExprCondition {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Expression that must evaluate to a boolean.
        expr: String,
    },
    /// Guard driven by an inline expression.
    ExprGuard {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Expression that must evaluate to a boolean.
        expr: String,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Repeats the child while an inline expression holds.
    ExprWhile {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Expression that must evaluate to a boolean.
        expr: String,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Waits until an inline expression becomes true.
    ExprWaitUntil {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Expression that must evaluate to a boolean.
        expr: String,
    },
    /// Conditional branch selected by an inline expression.
    ExprIfThenElse {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Expression that must evaluate to a boolean.
        expr: String,
        /// Branch taken when the expression is true.
        #[serde(rename = "then")]
        then_branch: Box<SpecNode>,
        /// Branch taken when the expression is false.
        #[serde(rename = "else")]
        else_branch: Box<SpecNode>,
    },
    /// Switches branches by a registered typed blackboard key.
    Switch {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered switch key name.
        key: String,
        /// Branch values paired one-to-one with `children`; values must be unique.
        #[serde(default)]
        values: Vec<Value>,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
        /// Optional default branch used when the key is missing or unmatched.
        #[serde(default)]
        default: Option<Box<SpecNode>>,
    },
    /// Utility selector driven by registered score functions.
    UtilitySelector {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Score advantage required to switch branches; defaults to 0.
        #[serde(default)]
        hysteresis: f32,
        /// Branches with a score name and child.
        #[serde(default)]
        branches: Vec<UtilityBranchSpec>,
    },
    /// Conditional branch selected by a registered predicate.
    IfThenElse {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[serde(default)]
        params: Value,
        /// Branch taken when the predicate is true.
        #[serde(rename = "then")]
        then_branch: Box<SpecNode>,
        /// Branch taken when the predicate is false.
        #[serde(rename = "else")]
        else_branch: Box<SpecNode>,
    },
    /// Inverts the result.
    Inverter {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Terminal result is always success.
    AlwaysSucceed {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Terminal result is always failure.
    AlwaysFail {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Repeats execution.
    Repeat {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Number of repetitions.
        times: core::num::NonZeroUsize,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Retries on failure.
    Retry {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Maximum number of attempts.
        max_attempts: core::num::NonZeroUsize,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Until success.
    UntilSuccess {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Until failure.
    UntilFailure {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Probability-gated child execution.
    Probability {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Probability in `[0, 1]`.
        chance: f64,
        /// Deterministic seed.
        seed: u64,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Repeats the child while a registered predicate holds.
    While {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[serde(default)]
        params: Value,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Runs the child only while a registered predicate holds.
    Guard {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[serde(default)]
        params: Value,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Wraps the child with BehaviorTree.CPP-style preconditions.
    Preconditioned {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Short-circuit with `Failure` when this predicate holds.
        #[serde(default)]
        failure_if: Option<Box<PreconditionExprSpec>>,
        /// Short-circuit with `Success` when this predicate holds.
        #[serde(default)]
        success_if: Option<Box<PreconditionExprSpec>>,
        /// Skip when this predicate holds.
        #[serde(default)]
        skip_if: Option<Box<PreconditionExprSpec>>,
        /// Skip when false; also aborts a running child when it turns false.
        #[serde(default)]
        while_true: Option<Box<PreconditionExprSpec>>,
        /// Skip when this predicate is false.
        #[serde(default)]
        only_if: Option<Box<PreconditionExprSpec>>,
        /// Action or expression script executed before the first child tick of
        /// each activation.
        #[serde(default)]
        on_start: Option<Box<PreconditionActionSpec>>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Cooldown after a trigger status (success by default).
    Cooldown {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Cooldown duration (milliseconds).
        duration_ms: u64,
        /// Which child outcome starts the cooldown; defaults to `success`.
        #[serde(default)]
        trigger: crate::decorator::CooldownTrigger,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Execution timeout.
    Timeout {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Timeout duration (milliseconds).
        duration_ms: u64,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Count limit.
    Limiter {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Maximum count.
        max: core::num::NonZeroUsize,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Time-window rate limiting.
    Throttle {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Window length (milliseconds).
        window_ms: u64,
        /// Maximum number of terminal states within the window.
        max: core::num::NonZeroUsize,
        /// Child nodes.
        child: Box<SpecNode>,
    },
    /// Wait.
    Wait {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Wait duration (milliseconds).
        duration_ms: u64,
    },
    /// Waits until a registered predicate becomes true.
    WaitUntil {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[serde(default)]
        params: Value,
    },
    /// Waits for the next event from a registered event key.
    WaitForEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered event key name.
        event: String,
    },
    /// Waits for the next event from any of several registered event keys.
    WaitForAnyEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered event key names.
        events: Vec<String>,
    },
    /// Waits for the next event from a registered broadcast event key.
    WaitForBroadcastEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered broadcast event key name.
        event: String,
    },
    /// Waits for the next event from any of several registered broadcast keys.
    WaitForAnyBroadcastEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered broadcast event key names.
        events: Vec<String>,
    },
    /// Waits until a registered watched key changes.
    WaitForKeyChange {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered watch key name.
        key: String,
    },
    /// Appends a value to a registered event queue.
    EmitEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered event key name.
        event: String,
        /// Event value deserialized into the key's event type.
        value: Value,
    },
    /// Appends a value to a registered command buffer.
    EmitCommand {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered command buffer key name.
        key: String,
        /// Command value deserialized into the buffer's command type.
        value: Value,
    },
    /// Publishes a value to a registered broadcast event channel.
    PublishBroadcastEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered broadcast event key name.
        event: String,
        /// Event value deserialized into the key's event type.
        value: Value,
    },
    /// Log leaf with a message and optional level.
    Log {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Severity level; defaults to `info`.
        #[serde(default)]
        level: crate::leaf::LogLevel,
        /// Message text.
        message: String,
    },
    /// Constant success leaf.
    Succeed {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
    },
    /// Constant failure leaf.
    Fail {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
    },
    /// Leaf that always returns Running.
    AlwaysRunning {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
    },
    /// No-op success leaf.
    Noop {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
    },
    /// Aborts the child when a registered watched key changes.
    OnChange {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered watch key name.
        key: String,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Aborts the child when a registered predicate value changes.
    OnConditionChange {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered predicate name.
        condition: String,
        /// Predicate parameters.
        #[serde(default)]
        params: Value,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Aborts the child when a registered event queue receives an event.
    OnEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered event key name.
        event: String,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Aborts the child when a registered broadcast event arrives.
    OnBroadcastEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered broadcast event key name.
        event: String,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Aborts the child when any listed registered broadcast event arrives.
    OnAnyBroadcastEvent {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered broadcast event key names.
        events: Vec<String>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Delays the first tick of the child by virtual time.
    Delay {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Delay duration in milliseconds.
        duration_ms: u64,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Retries failures with exponential virtual-time backoff.
    RetryBackoff {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Maximum number of attempts.
        max_attempts: core::num::NonZeroUsize,
        /// Initial delay between attempts in milliseconds.
        initial_delay_ms: u64,
        /// Maximum delay between attempts in milliseconds; defaults to the
        /// initial delay.
        #[serde(default)]
        max_delay_ms: Option<u64>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Runs the child once and caches its terminal status.
    RunOnce {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Runs a registered action before the child's first tick per activation.
    EntryAction {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered action name.
        action: String,
        /// Action parameters.
        #[serde(default)]
        params: Value,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Runs a registered action when the child terminates or is aborted.
    ExitAction {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered action name.
        action: String,
        /// Action parameters.
        #[serde(default)]
        params: Value,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Remaps child statuses to configured statuses.
    StatusMap {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Replacement status for child success.
        #[serde(default)]
        success: Option<StatusSpec>,
        /// Replacement status for child failure.
        #[serde(default)]
        failure: Option<StatusSpec>,
        /// Replacement status for a running child.
        #[serde(default)]
        running: Option<StatusSpec>,
        /// Replacement status for a skipped child.
        #[serde(default)]
        skipped: Option<StatusSpec>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Main child plus optional background child running in parallel.
    SimpleParallel {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Main child whose status is returned.
        main: Box<SpecNode>,
        /// Optional background child aborted when the main child finishes.
        #[serde(default)]
        background: Option<Box<SpecNode>>,
    },
    /// Async sequence of registered task starters.
    AsyncSequence {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered task steps.
        #[serde(default)]
        tasks: Vec<AsyncTaskStepSpec>,
    },
    /// Async fallback of registered task starters.
    AsyncFallback {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered task steps.
        #[serde(default)]
        tasks: Vec<AsyncTaskStepSpec>,
    },
    /// Async parallel of registered task starters.
    AsyncParallel {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Success threshold; defaults to `all`.
        #[serde(default = "default_success_threshold")]
        success: ThresholdSpec,
        /// Failure threshold; defaults to `any`.
        #[serde(default = "default_failure_threshold")]
        failure: ThresholdSpec,
        /// Registered task steps.
        #[serde(default)]
        tasks: Vec<AsyncTaskStepSpec>,
    },
    /// Async race returning the first terminal task result.
    AsyncRace {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered task steps.
        #[serde(default)]
        tasks: Vec<AsyncTaskStepSpec>,
    },
    /// Runs one registered async task with a virtual-time timeout.
    AsyncTimeout {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Timeout duration in milliseconds.
        duration_ms: u64,
        /// Registered task step.
        task: AsyncTaskStepSpec,
    },
    /// Writes a fixed value to a registered typed key.
    SetValue {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered set-value key name.
        key: String,
        /// Value deserialized into the key's value type.
        value: Value,
    },
    /// Executes a compiled expression script against registered expression keys.
    ExprScript {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Script source of `key = expression;` statements.
        script: String,
    },
    /// A registered action.
    Action {
        /// Action name in the registry, also used as the display name.
        name: String,
        /// Parameters.
        #[serde(default)]
        params: Value,
    },
    /// A registered condition.
    Condition {
        /// Condition name in the registry, also used as the display name.
        name: String,
        /// Parameters.
        #[serde(default)]
        params: Value,
    },
    /// A registered fallible action.
    TryAction {
        /// Action name in the registry, also used as the display name.
        name: String,
        /// Parameters.
        #[serde(default)]
        params: Value,
    },
    /// A registered async/remote action.
    AsyncAction {
        /// Action name in the registry, also used as the display name.
        name: String,
        /// Parameters.
        #[serde(default)]
        params: Value,
    },
    /// A subtree with a private blackboard.
    ///
    /// Inputs are copied from the parent on activation; outputs are copied back
    /// on terminal status. Key names must be registered with
    /// [`NodeRegistry::scoped_key`]. `input_mappings` and `output_mappings`
    /// copy between differently named keys of the same value type.
    Scoped {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Keys copied from the parent blackboard.
        #[serde(default)]
        inputs: Vec<String>,
        /// Keys copied back to the parent blackboard.
        #[serde(default)]
        outputs: Vec<String>,
        /// Parent-to-child key name mappings for inputs.
        #[serde(default)]
        input_mappings: Vec<KeyMappingSpec>,
        /// Child-to-parent key name mappings for outputs.
        #[serde(default)]
        output_mappings: Vec<KeyMappingSpec>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// A subtree contract with required and provided keys.
    ///
    /// Required keys must exist on activation; provided keys are cleared on
    /// activation and abort. Key names must be registered with
    /// [`NodeRegistry::contract_key`].
    Contract {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Keys that must exist before the child runs.
        #[serde(default)]
        required: Vec<String>,
        /// Keys cleared on activation and abort.
        #[serde(default)]
        provided: Vec<String>,
        /// Child node.
        child: Box<SpecNode>,
    },
    /// Includes another configuration; requires [`TreeSpec::build_with_resolver`].
    Include {
        /// Path interpreted by the resolver.
        path: String,
        /// Display name; defaults to `path`.
        #[serde(default)]
        name: Option<String>,
    },
    /// Instantiates a registered code-built subtree template.
    ///
    /// The template must be registered with [`NodeRegistry::subtree`].
    /// Declaring any of `inputs`/`outputs`/`input_mappings`/`output_mappings`
    /// wraps the instantiated subtree in a scoped blackboard boundary, passing
    /// runtime blackboard values through ports.
    Subtree {
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Registered template name.
        template: String,
        /// Template parameters.
        #[serde(default)]
        params: Value,
        /// Keys copied from the parent blackboard into the subtree scope.
        #[serde(default)]
        inputs: Vec<String>,
        /// Keys copied from the subtree scope back to the parent blackboard.
        #[serde(default)]
        outputs: Vec<String>,
        /// Parent-to-child key name mappings for inputs.
        #[serde(default)]
        input_mappings: Vec<KeyMappingSpec>,
        /// Child-to-parent key name mappings for outputs.
        #[serde(default)]
        output_mappings: Vec<KeyMappingSpec>,
    },
    /// Custom node.
    Custom {
        /// Custom kind in the registry.
        kind: String,
        /// Display name.
        #[serde(default)]
        name: Option<String>,
        /// Parameters.
        #[serde(default)]
        params: Value,
        /// Child nodes.
        #[serde(default)]
        children: Vec<SpecNode>,
    },
    /// Assigns a stable identity to a child node.
    Identified {
        /// Stable node identity.
        id: String,
        /// Child node.
        child: Box<SpecNode>,
    },
}

/// One async task step in an async composite configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct AsyncTaskStepSpec {
    /// Registered async task name.
    pub task: String,
    /// Task parameters.
    #[serde(default)]
    pub params: Value,
}

/// One parent/child key name mapping for a scoped subtree.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeyMappingSpec {
    /// Source key name (parent for inputs, child for outputs).
    pub from: String,
    /// Target key name (child for inputs, parent for outputs).
    pub to: String,
}

/// One branch of a configured `utility_selector`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct UtilityBranchSpec {
    /// Registered score name.
    pub score: String,
    /// Score parameters.
    #[serde(default)]
    pub params: Value,
    /// Optional normalization curve applied to the score.
    #[serde(default)]
    pub curve: Option<crate::composite::UtilityCurve>,
    /// Score weight; defaults to 1.0.
    #[serde(default = "default_weight")]
    pub weight: f32,
    /// Child node.
    pub child: Box<SpecNode>,
}

fn default_weight() -> f32 {
    1.0
}

/// The node statuses as named in configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum StatusSpec {
    /// Success status.
    Success,
    /// Failure status.
    Failure,
    /// Running status.
    Running,
    /// Skipped status.
    Skipped,
}

impl From<StatusSpec> for crate::status::Status {
    fn from(value: StatusSpec) -> Self {
        match value {
            StatusSpec::Success => Self::Success,
            StatusSpec::Failure => Self::Failure,
            StatusSpec::Running => Self::Running,
            StatusSpec::Skipped => Self::Skipped,
        }
    }
}

/// Parallel threshold in a configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ThresholdSpec {
    /// All must be satisfied.
    All,
    /// Any one must be satisfied.
    Any,
    /// At least `n` must be satisfied.
    AtLeast(core::num::NonZeroUsize),
}

impl From<ThresholdSpec> for Threshold {
    fn from(value: ThresholdSpec) -> Self {
        match value {
            ThresholdSpec::All => Self::All,
            ThresholdSpec::Any => Self::Any,
            ThresholdSpec::AtLeast(n) => Self::AtLeast(n),
        }
    }
}

impl SpecNode {
    fn child_entries(&self) -> Vec<(String, &SpecNode)> {
        match self {
            Self::Sequence { children, .. }
            | Self::ReactiveSequence { children, .. }
            | Self::Selector { children, .. }
            | Self::ReactiveSelector { children, .. }
            | Self::RandomSelector { children, .. }
            | Self::WeightedRandomSelector { children, .. }
            | Self::RandomSequence { children, .. }
            | Self::WeightedRandomSequence { children, .. }
            | Self::Parallel { children, .. }
            | Self::Race { children, .. }
            | Self::After { children, .. }
            | Self::MemParallel { children, .. }
            | Self::Custom { children, .. } => children
                .iter()
                .enumerate()
                .map(|(index, child)| (format!("children[{index}]"), child))
                .collect(),
            Self::Switch {
                children, default, ..
            } => {
                let mut entries: Vec<(String, &SpecNode)> = children
                    .iter()
                    .enumerate()
                    .map(|(index, child)| (format!("children[{index}]"), child))
                    .collect();
                if let Some(default) = default {
                    entries.push((String::from("default"), default.as_ref()));
                }
                entries
            }
            Self::SimpleParallel {
                main, background, ..
            } => {
                let mut entries = vec![(String::from("main"), main.as_ref())];
                if let Some(background) = background {
                    entries.push((String::from("background"), background.as_ref()));
                }
                entries
            }
            Self::AsyncSequence { .. }
            | Self::AsyncFallback { .. }
            | Self::AsyncParallel { .. }
            | Self::AsyncRace { .. }
            | Self::AsyncTimeout { .. } => Vec::new(),
            Self::UtilitySelector { branches, .. } => branches
                .iter()
                .enumerate()
                .map(|(index, branch)| (format!("branches[{index}].child"), branch.child.as_ref()))
                .collect(),
            Self::IfThenElse {
                then_branch,
                else_branch,
                ..
            }
            | Self::ExprIfThenElse {
                then_branch,
                else_branch,
                ..
            } => vec![
                (String::from("then"), then_branch.as_ref()),
                (String::from("else"), else_branch.as_ref()),
            ],
            Self::Inverter { child, .. }
            | Self::AlwaysSucceed { child, .. }
            | Self::AlwaysFail { child, .. }
            | Self::Repeat { child, .. }
            | Self::Retry { child, .. }
            | Self::UntilSuccess { child, .. }
            | Self::UntilFailure { child, .. }
            | Self::While { child, .. }
            | Self::Guard { child, .. }
            | Self::Preconditioned { child, .. }
            | Self::Cooldown { child, .. }
            | Self::Timeout { child, .. }
            | Self::Limiter { child, .. }
            | Self::Throttle { child, .. }
            | Self::Probability { child, .. }
            | Self::Identified { child, .. }
            | Self::Scoped { child, .. }
            | Self::Contract { child, .. }
            | Self::ExprGuard { child, .. }
            | Self::ExprWhile { child, .. }
            | Self::OnChange { child, .. }
            | Self::OnConditionChange { child, .. }
            | Self::OnEvent { child, .. }
            | Self::OnBroadcastEvent { child, .. }
            | Self::OnAnyBroadcastEvent { child, .. }
            | Self::Delay { child, .. }
            | Self::RetryBackoff { child, .. }
            | Self::RunOnce { child, .. }
            | Self::EntryAction { child, .. }
            | Self::ExitAction { child, .. }
            | Self::StatusMap { child, .. } => vec![(String::from("child"), child.as_ref())],
            Self::Wait { .. }
            | Self::WaitUntil { .. }
            | Self::WaitForEvent { .. }
            | Self::WaitForAnyEvent { .. }
            | Self::WaitForBroadcastEvent { .. }
            | Self::WaitForAnyBroadcastEvent { .. }
            | Self::WaitForKeyChange { .. }
            | Self::EmitEvent { .. }
            | Self::EmitCommand { .. }
            | Self::PublishBroadcastEvent { .. }
            | Self::SetValue { .. }
            | Self::Compare { .. }
            | Self::CompareKeys { .. }
            | Self::ExprSetValue { .. }
            | Self::ExprScript { .. }
            | Self::Log { .. }
            | Self::Succeed { .. }
            | Self::Fail { .. }
            | Self::AlwaysRunning { .. }
            | Self::Noop { .. }
            | Self::ExprCondition { .. }
            | Self::ExprWaitUntil { .. }
            | Self::Action { .. }
            | Self::Condition { .. }
            | Self::TryAction { .. }
            | Self::AsyncAction { .. }
            | Self::Subtree { .. }
            | Self::Include { .. } => Vec::new(),
        }
    }
}

impl TreeSpec {
    /// Parses from a JSON string; errors carry a `serde_path_to_error` path.
    pub fn from_json_str(input: &str) -> Result<Self, ConfigError> {
        let mut deserializer = serde_json::Deserializer::from_str(input);
        let spec = parse_with_path(&mut deserializer)?;
        deserializer
            .end()
            .map_err(|error| ConfigError::new(error.to_string()))?;
        Ok(spec)
    }

    /// Parses from JSON bytes.
    pub fn from_json_slice(input: &[u8]) -> Result<Self, ConfigError> {
        let mut deserializer = serde_json::Deserializer::from_slice(input);
        let spec = parse_with_path(&mut deserializer)?;
        deserializer
            .end()
            .map_err(|error| ConfigError::new(error.to_string()))?;
        Ok(spec)
    }

    /// Parses from a TOML string.
    #[cfg(feature = "toml")]
    pub fn from_toml_str(input: &str) -> Result<Self, ConfigError> {
        toml::from_str(input).map_err(|error| ConfigError::new(error.to_string()))
    }

    /// Parses from a YAML string.
    ///
    /// Aliases (`*name`) are rejected before deserialization. `serde_yaml_ng`
    /// expands every alias while deserializing, and its repetition limit bounds
    /// alias jumps rather than the size of the materialized value; a small
    /// document could otherwise expand into an unbounded tree. Use `include`
    /// for configuration reuse, or quote values that start with `*`.
    #[cfg(feature = "yaml")]
    pub fn from_yaml_str(input: &str) -> Result<Self, ConfigError> {
        check_yaml_aliases(input)?;
        serde_yaml_ng::from_str(input).map_err(|error| ConfigError::new(error.to_string()))
    }

    /// Parses from a RON string.
    #[cfg(feature = "ron")]
    pub fn from_ron_str(input: &str) -> Result<Self, ConfigError> {
        ron::from_str(input).map_err(|error| ConfigError::new(error.to_string()))
    }

    /// Returns the JSON Schema for the configuration format.
    ///
    /// The schema describes the structural `TreeSpec` shape and built-in node
    /// parameters. Registered action/condition/predicate/score/key/custom names
    /// and their parameter schemas are application-specific and are not included.
    #[cfg(feature = "schema")]
    #[must_use]
    pub fn json_schema() -> Value {
        serde_json::to_value(schemars::schema_for!(TreeSpec))
            .expect("TreeSpec schema serialization cannot fail")
    }

    /// Validates version, depth, and node-count limits without building a tree.
    ///
    /// The root and every service are validated; the node count is cumulative.
    /// This is useful before accepting remote configuration or before handing a
    /// spec to a registry that may be expensive to invoke. Include nodes are
    /// counted as one node and are not expanded; the resolver must validate the
    /// included specs separately.
    pub fn validate(&self, limits: &ValidationLimits) -> Result<(), ConfigError> {
        if self.version != CURRENT_VERSION {
            return Err(ConfigError::with_path(
                "version",
                format!(
                    "unsupported version {}; supported is {CURRENT_VERSION}",
                    self.version
                ),
            ));
        }

        let mut nodes = 0_usize;
        validate_node(&self.root, "root", 1, limits, &mut nodes)?;
        for (index, service) in self.services.iter().enumerate() {
            validate_node(
                service,
                &format!("services[{index}]"),
                1,
                limits,
                &mut nodes,
            )?;
        }
        if !self.service_timings.is_empty() && self.service_timings.len() != self.services.len() {
            return Err(ConfigError::with_path(
                "service_timings",
                format!(
                    "service_timings length {} does not match services length {}",
                    self.service_timings.len(),
                    self.services.len()
                ),
            ));
        }
        Ok(())
    }
}

fn validate_node(
    node: &SpecNode,
    path: &str,
    depth: usize,
    limits: &ValidationLimits,
    nodes: &mut usize,
) -> Result<(), ConfigError> {
    if depth > limits.max_depth {
        return Err(ConfigError::with_path(
            path,
            format!("tree depth exceeds limit {}", limits.max_depth),
        ));
    }

    *nodes += 1;
    if *nodes > limits.max_nodes {
        return Err(ConfigError::with_path(
            path,
            format!("node count exceeds limit {}", limits.max_nodes),
        ));
    }

    for (segment, child) in node.child_entries() {
        let child_path = format!("{path}.{segment}");
        validate_node(child, &child_path, depth + 1, limits, nodes)?;
    }

    Ok(())
}

fn parse_with_path<'de, D>(deserializer: D) -> Result<TreeSpec, ConfigError>
where
    D: serde::Deserializer<'de>,
{
    serde_path_to_error::deserialize(deserializer).map_err(|error| {
        let path = error.path().to_string();
        let message = error.into_inner().to_string();
        if path.is_empty() {
            ConfigError::new(message)
        } else {
            ConfigError::with_path(path, message)
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::blackboard::Key;
    use crate::builder::BehaviorTreeBuilder;
    #[cfg(feature = "schema")]
    use crate::composite::Selector;
    use crate::context::Context;
    use crate::event::EventKey;
    use crate::node::{BoxedNode, Kind, Node};
    use crate::status::Status;
    use crate::subtree::SubtreeFactory;
    use crate::time::Time;

    use super::*;

    #[cfg(feature = "schema")]
    #[allow(dead_code)]
    #[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
    struct PatrolParams {
        /// Number of waypoints to visit.
        waypoints: u32,
        /// Movement speed multiplier.
        speed: f32,
    }

    #[cfg(feature = "schema")]
    #[allow(dead_code)]
    #[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
    struct RecursiveParams {
        /// Remaining depth.
        depth: u32,
        /// Nested children.
        children: Vec<RecursiveParams>,
    }

    #[cfg(feature = "schema")]
    fn schema_variant<'a>(schema: &'a serde_json::Value, kind: &str) -> &'a serde_json::Value {
        schema
            .pointer("/$defs/SpecNode/oneOf")
            .and_then(serde_json::Value::as_array)
            .expect("SpecNode oneOf")
            .iter()
            .find(|variant| {
                variant
                    .pointer("/properties/type/const")
                    .and_then(serde_json::Value::as_str)
                    == Some(kind)
            })
            .unwrap_or_else(|| panic!("missing schema variant `{kind}`"))
    }

    #[cfg(feature = "schema")]
    fn schema_enum(variant: &serde_json::Value, pointer: &str) -> Vec<String> {
        variant
            .pointer(pointer)
            .and_then(serde_json::Value::as_array)
            .unwrap_or_else(|| panic!("missing enum at `{pointer}`"))
            .iter()
            .map(|value| value.as_str().expect("enum string").to_string())
            .collect()
    }

    #[cfg(feature = "schema")]
    fn one_of_at<'a>(
        value: &'a serde_json::Value,
        pointer: &str,
        name: &str,
    ) -> &'a serde_json::Value {
        value
            .pointer(pointer)
            .and_then(serde_json::Value::as_array)
            .expect("oneOf entries")
            .iter()
            .find(|entry| entry.pointer("/const").and_then(serde_json::Value::as_str) == Some(name))
            .unwrap_or_else(|| panic!("missing oneOf entry `{name}`"))
    }

    #[cfg(feature = "schema")]
    fn one_of_entry<'a>(
        variant: &'a serde_json::Value,
        field: &str,
        name: &str,
    ) -> &'a serde_json::Value {
        one_of_at(variant, &format!("/properties/{field}/oneOf"), name)
    }

    #[cfg(feature = "schema")]
    fn clause_for<'a>(
        node: &'a serde_json::Value,
        field: &str,
        name: &str,
    ) -> &'a serde_json::Value {
        node.pointer("/allOf")
            .and_then(serde_json::Value::as_array)
            .expect("allOf clauses")
            .iter()
            .find(|clause| {
                clause
                    .pointer(&format!("/if/properties/{field}/const"))
                    .and_then(serde_json::Value::as_str)
                    == Some(name)
            })
            .unwrap_or_else(|| panic!("missing schema clause `{name}`"))
    }

    #[cfg(feature = "schema")]
    fn catalog_section<'a>(catalog: &'a str, title: &str) -> &'a str {
        let heading = format!("## {title}\n");
        let start = catalog
            .find(&heading)
            .unwrap_or_else(|| panic!("missing catalog section `{title}`"))
            + heading.len();
        let rest = &catalog[start..];
        let end = rest.find("\n## ").unwrap_or(rest.len());
        &rest[..end]
    }

    #[cfg(feature = "schema")]
    fn resolve_ref<'a>(
        root: &'a serde_json::Value,
        value: &'a serde_json::Value,
    ) -> &'a serde_json::Value {
        value
            .pointer("/$ref")
            .and_then(serde_json::Value::as_str)
            .and_then(|reference| root.pointer(reference.strip_prefix('#').unwrap_or(reference)))
            .unwrap_or(value)
    }

    fn ok_subtree() -> SubtreeFactory<()> {
        SubtreeFactory::new(|| {
            BehaviorTreeBuilder::<()>::new("template")
                .action("ok", |_| Status::Success)
                .build()
                .expect("template")
                .into_root()
        })
    }

    fn action_registry() -> NodeRegistry<()> {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .condition::<()>("always", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
    }

    #[test]
    fn json_roundtrip_and_run() {
        let json = r#"
        {
          "version": 1,
          "name": "demo",
          "root": {
            "type": "sequence",
            "children": [
              { "type": "condition", "name": "always" },
              { "type": "action", "name": "ok" }
            ]
          }
        }
        "#;

        let registry = action_registry();
        let spec = TreeSpec::from_json_str(json).expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = ();
        assert_eq!(tree.name(), "demo");
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_race_from_json() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"race","children":[{"type":"action","name":"ok"},{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&action_registry()).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_mem_parallel_from_json() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"mem_parallel","children":[{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&action_registry()).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_random_selector_from_json() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"random_selector","seed":7,"children":[{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&action_registry()).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_weighted_random_selector_from_json() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"weighted_random_selector","seed":7,"weights":[0,1],"children":[{"type":"action","name":"ok"},{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&action_registry()).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn weighted_selector_rejects_weight_length_mismatch() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"weighted_random_selector","seed":7,"weights":[1],"children":[{"type":"action","name":"ok"},{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let error = spec
            .build(&action_registry())
            .err()
            .expect("weight mismatch");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidTree { .. }
        ));
    }

    #[test]
    fn builds_probability_from_json_and_rejects_invalid_chance() {
        let registry = action_registry();
        let spec = TreeSpec::from_json_str(
            r#"{
                "root": {
                    "type": "probability",
                    "chance": 1.0,
                    "seed": 7,
                    "child": {"type": "action", "name": "ok"}
                }
            }"#,
        )
        .unwrap();
        let mut tree = spec.build(&registry).expect("tree");
        let mut world = ();
        assert_eq!(
            tree.tick(&mut world, crate::time::Time::ZERO),
            Status::Success
        );

        let invalid = TreeSpec::from_json_str(
            r#"{
                "root": {
                    "type": "probability",
                    "chance": 2.0,
                    "seed": 7,
                    "child": {"type": "action", "name": "ok"}
                }
            }"#,
        )
        .unwrap();
        assert!(invalid.build(&registry).is_err());
    }

    #[test]
    fn builds_services_from_json_and_runs_them_first() {
        static SENSED: crate::blackboard::Key<bool> =
            crate::blackboard::Key::new("test.config.sensed");

        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("sense", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    ctx.blackboard().set(&SENSED, true);
                    Status::Success
                }
            })
            .unwrap();
        registry
            .action::<()>("use_sense", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    if ctx.blackboard_ref().get(&SENSED) == Some(&true) {
                        Status::Success
                    } else {
                        Status::Failure
                    }
                }
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{
                "root": {"type":"action","name":"use_sense"},
                "services": [{"type":"action","name":"sense"}]
            }"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        assert_eq!(tree.service_count(), 1);
        assert_eq!(tree.describe_services()[0].kind, Kind::Action);
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn config_rejects_duplicate_node_ids() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{
                "root": {"type":"sequence","children":[
                    {"type":"identified","id":"dup","child":{"type":"action","name":"ok"}},
                    {"type":"identified","id":"dup","child":{"type":"action","name":"ok"}}
                ]}
            }"#,
        )
        .expect("valid spec");
        let error = spec.build(&registry).err().expect("duplicate id");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::DuplicateNodeId { id, .. } if id == "dup"
        ));
        assert_eq!(error.path(), Some("root.children[1]"));
    }

    #[test]
    fn config_detects_duplicate_ids_from_custom_nodes() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .custom::<()>("dupe", |_params: (), _children: Vec<BoxedNode<()>>| {
                Ok(Box::new(crate::composite::Selector::new(vec![
                    Box::new(crate::node::IdentifiedNode::new(
                        "same",
                        Box::new(crate::leaf::Action::<()>::new("first", |_| Status::Success)),
                    )),
                    Box::new(crate::node::IdentifiedNode::new(
                        "same",
                        Box::new(crate::leaf::Action::<()>::new("second", |_| {
                            Status::Success
                        })),
                    )),
                ])))
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"custom","kind":"dupe"}}"#)
            .expect("valid spec");
        let error = spec.build(&registry).err().expect("duplicate id");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::DuplicateNodeId { id, path }
                if id == "same" && path.as_str() == "root.children[1]"
        ));
        assert_eq!(error.path(), Some("root.children[1]"));
    }

    #[test]
    fn validate_counts_services() {
        let spec = TreeSpec::from_json_str(
            r#"{
                "root": {"type":"wait","duration_ms":1},
                "services": [
                    {"type":"wait","duration_ms":1},
                    {"type":"wait","duration_ms":1}
                ]
            }"#,
        )
        .expect("valid spec");

        let error = spec
            .validate(&ValidationLimits {
                max_depth: 2,
                max_nodes: 2,
            })
            .expect_err("node limit");
        assert_eq!(error.path(), Some("services[1]"));
    }

    #[test]
    fn builds_if_then_else_from_json() {
        let mut registry = NodeRegistry::<bool>::new();
        registry
            .condition::<()>("flag", |_| |ctx: &Context<'_, bool>| *ctx.world_ref())
            .unwrap();
        registry
            .action::<()>("then", |_| |_: &mut Context<'_, bool>| Status::Success)
            .unwrap();
        registry
            .action::<()>("else", |_| |_: &mut Context<'_, bool>| Status::Failure)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"if_then_else","condition":"flag","then":{"type":"action","name":"then"},"else":{"type":"action","name":"else"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::IfThenElse);

        let mut world = true;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        world = false;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    }

    #[test]
    fn builds_guard_from_json() {
        let mut registry = NodeRegistry::<bool>::new();
        registry
            .condition::<()>("flag", |_| |ctx: &Context<'_, bool>| *ctx.world_ref())
            .unwrap();
        registry
            .action::<()>("hit", |_| |_: &mut Context<'_, bool>| Status::Success)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"guard","condition":"flag","child":{"type":"action","name":"hit"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = false;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        world = true;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_contract_from_json() {
        static REQUIRED: Key<u32> = Key::new("test.config.contract.required");
        static OUTPUT: Key<u32> = Key::new("test.config.contract.output");

        let mut registry = NodeRegistry::<()>::new();
        registry.contract_key(&REQUIRED).expect("register required");
        registry.contract_key(&OUTPUT).expect("register output");
        registry
            .action::<()>("fill", |_| {
                |ctx: &mut Context<'_, ()>| {
                    ctx.blackboard().set(&OUTPUT, 7);
                    Status::Success
                }
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"contract","name":"guarded",
                "required":["test.config.contract.required"],
                "provided":["test.config.contract.output"],
                "child":{"type":"action","name":"fill"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::Contract);

        let mut world = ();
        // A missing required key fails without ticking the child.
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        assert!(tree.blackboard().get(&OUTPUT).is_none());

        tree.blackboard_mut().set(&REQUIRED, 1);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&OUTPUT), Some(&7));
    }

    #[test]
    fn builds_scoped_from_json() {
        static INPUT: Key<u32> = Key::new("test.config.scope.input");
        static OUTPUT: Key<u32> = Key::new("test.config.scope.output");
        static PRIVATE: Key<u32> = Key::new("test.config.scope.private");

        let mut registry = NodeRegistry::<()>::new();
        registry.scoped_key(&INPUT).expect("register input");
        registry.scoped_key(&OUTPUT).expect("register output");
        registry
            .action::<()>("work", |_| {
                |ctx: &mut Context<'_, ()>| {
                    let seen = ctx.blackboard_ref().get(&INPUT).copied().unwrap_or(0);
                    ctx.blackboard().set(&PRIVATE, seen + 1);
                    ctx.blackboard().set(&OUTPUT, seen + 10);
                    Status::Success
                }
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"scoped","name":"sandbox",
                "inputs":["test.config.scope.input"],
                "outputs":["test.config.scope.output"],
                "child":{"type":"action","name":"work"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::ScopedSubtree);

        let mut world = ();
        tree.blackboard_mut().set(&INPUT, 5);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&INPUT), Some(&5));
        assert_eq!(tree.blackboard().get(&OUTPUT), Some(&15));
        assert!(tree.blackboard().get(&PRIVATE).is_none());
    }

    #[test]
    fn unknown_boundary_keys_report_paths() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"contract","required":["missing"],
                "child":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");
        let error = spec
            .build(&action_registry())
            .err()
            .expect("unknown contract key");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownContractKey { key } if key == "missing"
        ));
        assert_eq!(error.path(), Some("root.required[0]"));

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"scoped","outputs":["missing"],
                "child":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");
        let error = spec
            .build(&action_registry())
            .err()
            .expect("unknown scoped key");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownScopedKey { key } if key == "missing"
        ));
        assert_eq!(error.path(), Some("root.outputs[0]"));
    }

    #[test]
    fn registry_rejects_duplicate_boundary_keys() {
        static SHARED: Key<u32> = Key::new("test.config.boundary.shared");

        let mut registry = NodeRegistry::<()>::new();
        registry.contract_key(&SHARED).expect("register contract");
        assert!(matches!(
            registry.contract_key(&SHARED),
            Err(RegistryError::Duplicate { category, .. }) if category == "contract key"
        ));

        registry.scoped_key(&SHARED).expect("register scoped");
        assert!(matches!(
            registry.scoped_key(&SHARED),
            Err(RegistryError::Duplicate { category, .. }) if category == "scoped key"
        ));
    }

    #[test]
    fn builds_registered_subtree_template() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .subtree(
                "ok_tree",
                SubtreeFactory::new(|| {
                    BehaviorTreeBuilder::<()>::new("template")
                        .action("ok", |_| Status::Success)
                        .build()
                        .expect("template")
                        .into_root()
                }),
            )
            .expect("register subtree");

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"subtree","template":"ok_tree","name":"included"}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().name, "included");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_parameterized_subtree_template() {
        static SCALE: Key<u32> = Key::new("test.config.subtree.scale");

        let mut registry = NodeRegistry::<()>::new();
        registry
            .subtree_with_params::<u32>("scaled", |scale| {
                SubtreeFactory::new(move || {
                    BehaviorTreeBuilder::<()>::new("scaled")
                        .action("apply", move |ctx: &mut Context<'_, ()>| {
                            ctx.blackboard().set(&SCALE, scale);
                            Status::Success
                        })
                        .build()
                        .expect("scaled")
                        .into_root()
                })
            })
            .expect("register subtree");

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"subtree","template":"scaled","params":9}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&SCALE), Some(&9));
    }

    #[test]
    fn invalid_subtree_params_report_path() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .subtree_with_params::<u32>("scaled", |_| ok_subtree())
            .expect("register subtree");

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"subtree","template":"scaled","params":"bad"}}"#,
        )
        .expect("valid spec");
        let error = spec.build(&registry).err().expect("invalid subtree params");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn unknown_subtree_template_reports_path() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"subtree","template":"missing"}}"#)
            .expect("valid spec");
        let error = spec
            .build(&action_registry())
            .err()
            .expect("unknown template");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownSubtreeTemplate { template } if template == "missing"
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn registry_rejects_duplicate_subtree_names() {
        let factory = SubtreeFactory::new(|| {
            BehaviorTreeBuilder::<()>::new("template")
                .action("ok", |_| Status::Success)
                .build()
                .expect("template")
                .into_root()
        });

        let mut registry = NodeRegistry::<()>::new();
        registry
            .subtree("template", factory.clone())
            .expect("register subtree");
        assert!(matches!(
            registry.subtree("template", factory),
            Err(RegistryError::Duplicate { category, .. }) if category == "subtree"
        ));
    }

    #[test]
    fn builds_while_from_json() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};

        let calls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&calls);
        let mut registry = NodeRegistry::<bool>::new();
        registry
            .condition::<()>("flag", |_| |ctx: &Context<'_, bool>| *ctx.world_ref())
            .unwrap();
        registry
            .action::<()>("hit", move |_| {
                let counter = Arc::clone(&counter);
                move |_: &mut Context<'_, bool>| {
                    counter.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                }
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"while","condition":"flag","child":{"type":"action","name":"hit"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = true;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        world = false;
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(16, 16)),
            Status::Success
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn builds_switch_from_registered_key() {
        static PHASE: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.config.phase");

        let mut registry = NodeRegistry::<()>::new();
        registry.switch_key(PHASE).expect("register switch key");
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .action::<()>("fail", |_| |_: &mut Context<'_, ()>| Status::Failure)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"test.config.phase","values":[1,2],"children":[{"type":"action","name":"ok"},{"type":"action","name":"fail"}]}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::Switch);

        let mut world = ();
        tree.blackboard_mut().set(&PHASE, 1_u32);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        tree.blackboard_mut().set(&PHASE, 2_u32);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        tree.blackboard_mut().clear_key(&PHASE);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    }

    #[test]
    fn switch_config_rejects_unknown_key_and_bad_values() {
        static PHASE: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.config.phase.bad");

        let mut registry = NodeRegistry::<()>::new();
        registry.switch_key(PHASE).expect("register switch key");
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"missing","values":[],"children":[]}}"#,
        )
        .expect("valid spec");
        let error = unknown.build(&registry).err().expect("unknown key");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownSwitchKey { key } if key == "missing"
        ));
        assert_eq!(error.path(), Some("root"));

        let mismatch = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"test.config.phase.bad","values":[1],"children":[{"type":"action","name":"ok"},{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");
        let error = mismatch.build(&registry).err().expect("length mismatch");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidTree { .. }
        ));

        let bad_value = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"test.config.phase.bad","values":["x"],"children":[{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");
        let error = bad_value.build(&registry).err().expect("bad value");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
    }

    #[test]
    fn switch_config_supports_a_default_branch() {
        static PHASE: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.config.phase.default");

        let mut registry = NodeRegistry::<()>::new();
        registry.switch_key(PHASE).expect("register switch key");
        registry
            .action::<()>("fail", |_| |_: &mut Context<'_, ()>| Status::Failure)
            .unwrap();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"test.config.phase.default","values":[1],"children":[{"type":"action","name":"fail"}],"default":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = ();
        tree.blackboard_mut().set(&PHASE, 1_u32);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

        tree.blackboard_mut().set(&PHASE, 2_u32);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        tree.blackboard_mut().clear_key(&PHASE);
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn switch_config_rejects_duplicate_values() {
        static PHASE: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.config.phase.duplicate");

        let mut registry = NodeRegistry::<()>::new();
        registry.switch_key(PHASE).expect("register switch key");
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"switch","key":"test.config.phase.duplicate","values":[1,1],"children":[{"type":"action","name":"ok"},{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");
        let error = spec.build(&registry).err().expect("duplicate values");
        assert!(
            matches!(
                error.kind(),
                ConfigBuildErrorKind::DuplicateSwitchValue { index } if *index == 1
            ),
            "{error:?}"
        );
    }

    #[test]
    fn builds_utility_selector_from_json() {
        let mut registry = NodeRegistry::<f32>::new();
        registry
            .score::<()>("world", |_| |ctx: &Context<'_, f32>| *ctx.world_ref())
            .unwrap();
        registry
            .score::<()>("fixed", |_| |_: &Context<'_, f32>| 5.0)
            .unwrap();
        registry
            .action::<()>("high", |_| |_: &mut Context<'_, f32>| Status::Success)
            .unwrap();
        registry
            .action::<()>("low", |_| |_: &mut Context<'_, f32>| Status::Failure)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"utility_selector","branches":[
                {"score":"world","child":{"type":"action","name":"high"}},
                {"score":"fixed","child":{"type":"action","name":"low"}}
            ]}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::UtilitySelector);

        let mut world = 10.0;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        world = 1.0;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
    }

    #[test]
    fn utility_config_rejects_unknown_score() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"utility_selector","branches":[
                {"score":"missing","child":{"type":"action","name":"ok"}}
            ]}}"#,
        )
        .expect("valid spec");
        let error = spec.build(&registry).err().expect("unknown score");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownScore { name } if name == "missing"
        ));
        assert_eq!(error.path(), Some("root.branches[0].score"));
    }

    #[test]
    fn builds_set_value_from_json() {
        static HP: crate::blackboard::Key<u32> = crate::blackboard::Key::new("test.config.hp");

        let mut registry = NodeRegistry::<()>::new();
        registry.set_value_key(HP).expect("register set-value key");

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"set_value","key":"test.config.hp","value":42}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::SetValue);

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&HP), Some(&42));
        spec.validate(&ValidationLimits::default())
            .expect("valid spec");
    }

    #[test]
    fn set_value_config_rejects_unknown_key_and_bad_value() {
        static HP: crate::blackboard::Key<u32> = crate::blackboard::Key::new("test.config.hp.bad");

        let mut registry = NodeRegistry::<()>::new();
        registry.set_value_key(HP).expect("register set-value key");

        let unknown =
            TreeSpec::from_json_str(r#"{"root":{"type":"set_value","key":"missing","value":1}}"#)
                .expect("valid spec");
        let error = unknown.build(&registry).err().expect("unknown key");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownSetValueKey { key } if key == "missing"
        ));
        assert_eq!(error.path(), Some("root"));

        let bad_value = TreeSpec::from_json_str(
            r#"{"root":{"type":"set_value","key":"test.config.hp.bad","value":"x"}}"#,
        )
        .expect("valid spec");
        let error = bad_value.build(&registry).err().expect("bad value");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
    }

    #[test]
    fn builds_wait_until_from_json() {
        let mut registry = NodeRegistry::<bool>::new();
        registry
            .condition::<()>("flag", |_| |ctx: &Context<'_, bool>| *ctx.world_ref())
            .unwrap();

        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"wait_until","condition":"flag"}}"#)
            .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = false;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
        world = true;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn builds_wait_for_event_from_json() {
        static SIGNAL: crate::event::EventKey<u32> =
            crate::event::EventKey::new("test.config.signal");

        let mut registry = NodeRegistry::<()>::new();
        registry.event_key(SIGNAL).expect("register event key");
        registry
            .action::<()>("emit", |_| {
                move |ctx: &mut Context<'_, ()>| {
                    SIGNAL.push(ctx, 7);
                    Status::Success
                }
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"sequence","children":[
                {"type":"action","name":"emit"},
                {"type":"wait_for_event","event":"test.config.signal"}
            ]}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::Sequence);

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        let wait_only = TreeSpec::from_json_str(
            r#"{"root":{"type":"wait_for_event","event":"test.config.signal"}}"#,
        )
        .expect("valid spec");
        let mut waiting = wait_only.build(&registry).expect("build tree");
        assert_eq!(waiting.tick(&mut world, Time::ZERO), Status::Running);
    }

    #[test]
    fn builds_try_action_from_json() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .try_action::<(), &'static str>("risky", |_| |_: &mut Context<'_, ()>| Err("boom"))
            .expect("register try action");

        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"try_action","name":"risky"}}"#)
            .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::TryAction);

        let stats = crate::stats::StatsTracer::new();
        tree.set_tracer(Some(Box::new(stats.clone())));
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        assert_eq!(stats.node(&[]).expect("root stats").errors, 1);
    }

    #[test]
    fn try_action_config_rejects_unknown_name() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"try_action","name":"missing"}}"#)
            .expect("valid spec");
        let error = spec
            .build(&NodeRegistry::<()>::new())
            .err()
            .expect("unknown try action");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownTryAction { name } if name == "missing"
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn builds_async_action_from_json() {
        struct ImmediateTask;

        impl crate::async_action::AsyncTask for ImmediateTask {
            fn poll(&mut self) -> Status {
                Status::Success
            }

            fn cancel(&mut self) {}
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .async_action::<()>("remote", |_| {
                |_: &mut Context<'_, ()>| -> Box<dyn crate::async_action::AsyncTask> {
                    Box::new(ImmediateTask)
                }
            })
            .expect("register async action");

        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"async_action","name":"remote"}}"#)
            .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");
        assert_eq!(tree.describe().kind, Kind::AsyncAction);

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn async_action_config_rejects_unknown_name() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"async_action","name":"missing"}}"#)
            .expect("valid spec");
        let error = spec
            .build(&NodeRegistry::<()>::new())
            .err()
            .expect("unknown async action");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownAsyncAction { name } if name == "missing"
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn wait_for_event_config_rejects_unknown_key() {
        let spec =
            TreeSpec::from_json_str(r#"{"root":{"type":"wait_for_event","event":"missing"}}"#)
                .expect("valid spec");
        let error = spec
            .build(&NodeRegistry::<()>::new())
            .err()
            .expect("unknown event key");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownEventKey { key } if key == "missing"
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn validate_uses_utility_branch_paths() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"utility_selector","branches":[
                {"score":"unused","child":{"type":"wait","duration_ms":1}}
            ]}}"#,
        )
        .expect("valid spec");
        let error = spec
            .validate(&ValidationLimits {
                max_depth: 1,
                max_nodes: 10,
            })
            .expect_err("depth limit");
        assert_eq!(error.path(), Some("root.branches[0].child"));
    }

    #[test]
    fn predicate_registration_and_typed_params() {
        #[derive(serde::Deserialize)]
        struct Above {
            value: u32,
        }

        let mut registry = NodeRegistry::<u32>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, u32>| Status::Success)
            .unwrap();
        registry
            .predicate::<Above>("above", |params: Above| {
                move |ctx: &Context<'_, u32>| *ctx.world_ref() > params.value
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"guard","condition":"above","params":{"value":5},"child":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");
        let mut tree = spec.build(&registry).expect("build tree");

        let mut world = 10;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        world = 1;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);

        let unknown = TreeSpec::from_json_str(
            r#"{"root":{"type":"guard","condition":"missing","child":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");
        let error = unknown.build(&registry).err().expect("unknown predicate");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownPredicate { name } if name == "missing"
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn validate_uses_named_branch_paths() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"if_then_else","condition":"unused","then":{"type":"wait","duration_ms":1},"else":{"type":"wait","duration_ms":1}}}"#,
        )
        .expect("valid spec");

        let error = spec
            .validate(&ValidationLimits {
                max_depth: 1,
                max_nodes: 10,
            })
            .expect_err("depth limit");
        assert_eq!(error.path(), Some("root.then"));
    }

    #[test]
    fn builds_throttle_from_json() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"throttle","window_ms":100,"max":1,"child":{"type":"action","name":"ok"}}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&action_registry()).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(100, 50)),
            Status::Success
        );
    }

    #[test]
    fn include_without_resolver_errors() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"include","path":"sub"}}"#)
            .expect("valid spec");

        let error = spec
            .build(&action_registry())
            .err()
            .expect("include requires resolver");
        assert!(matches!(error.kind(), ConfigBuildErrorKind::Include { .. }));
    }

    #[test]
    fn include_resolves_nested_spec() {
        let resolver = |path: &str| -> Result<TreeSpec, ConfigError> {
            match path {
                "sub" => TreeSpec::from_json_str(r#"{"root":{"type":"action","name":"ok"}}"#),
                other => Err(ConfigError::new(format!("unknown include `{other}`"))),
            }
        };

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"include","path":"sub","name":"included"}}"#,
        )
        .expect("valid spec");

        let mut tree = spec
            .build_with_resolver(&action_registry(), &resolver)
            .expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.describe().name, "included");
    }

    #[test]
    fn include_cycle_is_rejected() {
        let resolver = |_path: &str| -> Result<TreeSpec, ConfigError> {
            TreeSpec::from_json_str(r#"{"root":{"type":"include","path":"loop"}}"#)
        };

        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"include","path":"loop"}}"#)
            .expect("valid spec");

        let error = spec
            .build_with_resolver(&action_registry(), &resolver)
            .err()
            .expect("cycle error");
        assert!(error.to_string().contains("cycle"));
    }

    #[test]
    fn typed_params_are_deserialized_at_build_time() {
        #[derive(serde::Deserialize)]
        struct Hp {
            ratio: f64,
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .condition::<Hp>("hp_below", |params: Hp| {
                move |_: &Context<'_, ()>| params.ratio < 0.3
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"condition","name":"hp_below","params":{"ratio":0.2}}}"#,
        )
        .expect("valid spec");

        let mut tree = spec.build(&registry).expect("build tree");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    struct CustomLeaf;

    impl Node<()> for CustomLeaf {
        fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
            Status::Success
        }

        fn kind(&self) -> Kind {
            Kind::Custom("custom_leaf")
        }

        fn name(&self) -> &str {
            "custom_leaf"
        }
    }

    #[test]
    fn custom_factory_receives_children() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .custom::<()>("wrap", |_params: (), children: Vec<BoxedNode<()>>| {
                assert!(children.is_empty());
                Ok(Box::new(CustomLeaf))
            })
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"custom","kind":"wrap","name":"my_custom"}}"#,
        )
        .expect("valid spec");

        let tree = spec.build(&registry).expect("build tree");
        let description = tree.describe();
        assert_eq!(description.name, "my_custom");
        assert_eq!(description.kind, Kind::Custom("custom_leaf"));
    }

    #[test]
    fn validate_accepts_within_limits() {
        let spec = TreeSpec::from_json_str(
            r#"{
                "version": 1,
                "root": {
                    "type": "sequence",
                    "children": [
                        {"type": "wait", "duration_ms": 1},
                        {"type": "wait", "duration_ms": 2}
                    ]
                }
            }"#,
        )
        .unwrap();

        spec.validate(&ValidationLimits {
            max_depth: 3,
            max_nodes: 3,
        })
        .unwrap();
    }

    #[test]
    fn validate_rejects_depth_and_node_count() {
        let spec = TreeSpec::from_json_str(
            r#"{
                "version": 1,
                "root": {
                    "type": "inverter",
                    "child": {
                        "type": "inverter",
                        "child": {"type": "wait", "duration_ms": 1}
                    }
                }
            }"#,
        )
        .unwrap();

        let depth_error = spec
            .validate(&ValidationLimits {
                max_depth: 2,
                max_nodes: 10,
            })
            .expect_err("depth limit");
        assert!(depth_error.message().contains("depth"));
        assert_eq!(depth_error.path(), Some("root.child.child"));

        let count_error = spec
            .validate(&ValidationLimits {
                max_depth: 10,
                max_nodes: 2,
            })
            .expect_err("node limit");
        assert!(count_error.message().contains("node count"));
        assert_eq!(count_error.path(), Some("root.child.child"));
    }

    #[test]
    fn validate_rejects_unsupported_version() {
        let spec = TreeSpec::from_json_str(
            r#"{"version": 2, "root": {"type": "wait", "duration_ms": 0}}"#,
        )
        .unwrap();

        let error = spec
            .validate(&ValidationLimits::default())
            .expect_err("unsupported version");
        assert_eq!(error.path(), Some("version"));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn json_schema_contains_built_in_node_types() {
        let schema = TreeSpec::json_schema();
        let text = schema.to_string();
        assert!(text.contains("\"root\""));
        assert!(text.contains("\"sequence\""));
        assert!(text.contains("\"wait\""));
        assert!(text.contains("\"identified\""));
        assert!(text.contains("\"scoped\""));
        assert!(text.contains("\"contract\""));
        assert!(text.contains("\"subtree\""));
        assert!(text.contains("\"if_then_else\""));
        assert!(text.contains("\"then\""));
        assert!(text.contains("\"else\""));
        assert!(text.contains("\"guard\""));
        assert!(text.contains("\"while\""));
        assert!(text.contains("\"switch\""));
        assert!(text.contains("\"utility_selector\""));
        assert!(text.contains("\"set_value\""));
        assert!(text.contains("\"wait_until\""));
        assert!(text.contains("\"wait_for_event\""));
        assert!(text.contains("\"try_action\""));
        assert!(text.contains("\"async_action\""));
        assert!(text.contains("\"services\""));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn registry_schema_injects_registered_names() {
        static PHASE: Key<u32> = Key::new("test.config.schema.phase");
        static HP: Key<u32> = Key::new("test.config.schema.hp");
        static SHARED: Key<u32> = Key::new("test.config.schema.shared");
        static SIGNAL: EventKey<u32> = EventKey::new("test.config.schema.signal");

        struct DoneTask;

        impl crate::async_action::AsyncTask for DoneTask {
            fn poll(&mut self) -> Status {
                Status::Success
            }

            fn cancel(&mut self) {}
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .condition::<()>("always", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .predicate::<()>("flag", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .score::<()>("value", |_| |_: &Context<'_, ()>| 1.0)
            .unwrap();
        registry
            .try_action::<(), &'static str>("risky", |_| |_: &mut Context<'_, ()>| Err("boom"))
            .unwrap();
        registry
            .async_action::<()>("remote", |_| {
                |_: &mut Context<'_, ()>| -> Box<dyn crate::async_action::AsyncTask> {
                    Box::new(DoneTask)
                }
            })
            .unwrap();
        registry.switch_key(PHASE).unwrap();
        registry.set_value_key(HP).unwrap();
        registry.event_key(SIGNAL).unwrap();
        registry.scoped_key(&SHARED).unwrap();
        registry.contract_key(&SHARED).unwrap();
        registry
            .custom::<()>(
                "custom.kind",
                |_params: (), _children: Vec<BoxedNode<()>>| {
                    Ok(BehaviorTreeBuilder::<()>::new("custom")
                        .action("ok", |_| Status::Success)
                        .build()
                        .expect("custom tree")
                        .into_root())
                },
            )
            .unwrap();
        registry.subtree("template", ok_subtree()).unwrap();

        let schema = registry.json_schema();

        assert_eq!(
            schema_enum(schema_variant(&schema, "action"), "/properties/name/enum"),
            ["ok"]
        );
        assert_eq!(
            schema_enum(
                schema_variant(&schema, "condition"),
                "/properties/name/enum"
            ),
            ["always"]
        );
        assert_eq!(
            schema_enum(
                schema_variant(&schema, "try_action"),
                "/properties/name/enum"
            ),
            ["risky"]
        );
        assert_eq!(
            schema_enum(
                schema_variant(&schema, "async_action"),
                "/properties/name/enum"
            ),
            ["remote"]
        );
        for kind in ["guard", "while", "if_then_else", "wait_until"] {
            assert_eq!(
                schema_enum(schema_variant(&schema, kind), "/properties/condition/enum"),
                ["always", "flag"],
                "predicate list for `{kind}`"
            );
        }
        assert_eq!(
            schema_enum(schema_variant(&schema, "switch"), "/properties/key/enum"),
            ["test.config.schema.phase"]
        );
        assert_eq!(
            schema_enum(schema_variant(&schema, "set_value"), "/properties/key/enum"),
            ["test.config.schema.hp"]
        );
        assert_eq!(
            schema_enum(
                schema_variant(&schema, "wait_for_event"),
                "/properties/event/enum"
            ),
            ["test.config.schema.signal"]
        );
        for field in ["inputs", "outputs"] {
            assert_eq!(
                schema_enum(
                    schema_variant(&schema, "scoped"),
                    &format!("/properties/{field}/items/enum")
                ),
                ["test.config.schema.shared"],
                "scoped `{field}`"
            );
        }
        for field in ["required", "provided"] {
            assert_eq!(
                schema_enum(
                    schema_variant(&schema, "contract"),
                    &format!("/properties/{field}/items/enum")
                ),
                ["test.config.schema.shared"],
                "contract `{field}`"
            );
        }
        assert_eq!(
            schema_enum(schema_variant(&schema, "custom"), "/properties/kind/enum"),
            ["custom.kind"]
        );
        assert_eq!(
            schema_enum(
                schema_variant(&schema, "subtree"),
                "/properties/template/enum"
            ),
            ["template"]
        );
        assert_eq!(
            schema_enum(
                schema
                    .pointer("/$defs/UtilityBranchSpec")
                    .expect("branch def"),
                "/properties/score/enum"
            ),
            ["value"]
        );
    }

    #[cfg(feature = "schema")]
    #[test]
    fn registry_schema_omits_empty_categories() {
        let schema = NodeRegistry::<()>::new().json_schema();
        assert!(
            schema_variant(&schema, "action")
                .pointer("/properties/name/enum")
                .is_none()
        );
        assert!(
            schema_variant(&schema, "subtree")
                .pointer("/properties/template/enum")
                .is_none()
        );
    }

    #[cfg(feature = "schema")]
    #[test]
    fn registry_schema_injects_descriptions_and_params() {
        struct DoneTask;

        impl crate::async_action::AsyncTask for DoneTask {
            fn poll(&mut self) -> Status {
                Status::Success
            }

            fn cancel(&mut self) {}
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<PatrolParams>("patrol", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .try_action::<(), &'static str>("risky", |_| |_: &mut Context<'_, ()>| Err("boom"))
            .unwrap();
        registry
            .async_action::<()>("remote", |_| {
                |_: &mut Context<'_, ()>| -> Box<dyn crate::async_action::AsyncTask> {
                    Box::new(DoneTask)
                }
            })
            .unwrap();
        registry
            .action::<()>("attack", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .condition::<()>("always", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .predicate::<()>("flag", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .score::<PatrolParams>("morale", |_| |_: &Context<'_, ()>| 1.0)
            .unwrap();
        registry
            .custom::<PatrolParams>(
                "combo",
                |_params: PatrolParams, children: Vec<BoxedNode<()>>| {
                    Ok(Box::new(Selector::new(children)))
                },
            )
            .unwrap();
        registry.subtree("idle", ok_subtree()).unwrap();
        registry
            .subtree_with_params::<PatrolParams>("route", |_params| ok_subtree())
            .unwrap();

        registry
            .describe_params::<PatrolParams>(
                NodeCategory::Action,
                "patrol",
                "Walk the patrol route.",
            )
            .unwrap();
        registry
            .describe(NodeCategory::Action, "attack", "Strike the current target.")
            .unwrap();
        registry
            .describe(NodeCategory::TryAction, "risky", "May fail.")
            .unwrap();
        registry
            .describe(
                NodeCategory::AsyncAction,
                "remote",
                "Runs in the background.",
            )
            .unwrap();
        registry
            .describe(NodeCategory::Condition, "always", "Always true.")
            .unwrap();
        registry
            .describe(NodeCategory::Predicate, "flag", "A flag is set.")
            .unwrap();
        registry
            .describe_params::<PatrolParams>(NodeCategory::Score, "morale", "Prefers high morale.")
            .unwrap();
        registry
            .describe_params::<PatrolParams>(
                NodeCategory::Custom,
                "combo",
                "Tries children in order.",
            )
            .unwrap();
        registry
            .describe(NodeCategory::Subtree, "idle", "Idle loop.")
            .unwrap();
        registry
            .describe_params::<PatrolParams>(NodeCategory::Subtree, "route", "Route loop.")
            .unwrap();

        let schema = registry.json_schema();
        let action = schema_variant(&schema, "action");

        assert_eq!(
            one_of_entry(action, "name", "patrol")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Walk the patrol route.")
        );
        assert_eq!(
            one_of_entry(action, "name", "attack")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Strike the current target.")
        );

        let patrol_params = resolve_ref(
            &schema,
            clause_for(action, "name", "patrol")
                .pointer("/then/properties/params")
                .expect("patrol params"),
        );
        assert_eq!(
            patrol_params
                .pointer("/properties/waypoints/description")
                .and_then(serde_json::Value::as_str),
            Some("Number of waypoints to visit.")
        );
        assert!(patrol_params.pointer("/properties/speed").is_some());
        assert!(patrol_params.pointer("/$schema").is_none());
        assert!(
            action
                .pointer("/allOf")
                .and_then(serde_json::Value::as_array)
                .expect("action clauses")
                .iter()
                .all(|clause| {
                    clause
                        .pointer("/if/properties/name/const")
                        .and_then(serde_json::Value::as_str)
                        != Some("attack")
                })
        );

        assert_eq!(
            one_of_entry(schema_variant(&schema, "try_action"), "name", "risky")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("May fail.")
        );
        assert_eq!(
            one_of_entry(schema_variant(&schema, "async_action"), "name", "remote")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Runs in the background.")
        );

        let condition = schema_variant(&schema, "condition");
        assert_eq!(
            one_of_entry(condition, "name", "always")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Always true.")
        );

        let guard = schema_variant(&schema, "guard");
        assert_eq!(
            one_of_entry(guard, "condition", "always")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Always true.")
        );
        assert_eq!(
            one_of_entry(guard, "condition", "flag")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("A flag is set.")
        );

        let branch = schema
            .pointer("/$defs/UtilityBranchSpec")
            .expect("branch def");
        assert_eq!(
            one_of_entry(branch, "score", "morale")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Prefers high morale.")
        );
        let morale_params = resolve_ref(
            &schema,
            clause_for(branch, "score", "morale")
                .pointer("/then/properties/params")
                .expect("morale params"),
        );
        assert!(morale_params.pointer("/properties/waypoints").is_some());

        let custom = schema_variant(&schema, "custom");
        assert_eq!(
            one_of_entry(custom, "kind", "combo")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Tries children in order.")
        );
        assert!(
            custom
                .pointer("/allOf")
                .and_then(serde_json::Value::as_array)
                .expect("custom clauses")
                .iter()
                .any(|clause| {
                    clause
                        .pointer("/if/properties/kind/const")
                        .and_then(serde_json::Value::as_str)
                        == Some("combo")
                })
        );

        let subtree = schema_variant(&schema, "subtree");
        assert_eq!(
            one_of_entry(subtree, "template", "idle")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Idle loop.")
        );
        assert_eq!(
            one_of_entry(subtree, "template", "route")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Route loop.")
        );
        let route_params = resolve_ref(
            &schema,
            clause_for(subtree, "template", "route")
                .pointer("/then/properties/params")
                .expect("route params"),
        );
        assert!(route_params.pointer("/properties/waypoints").is_some());
    }

    #[cfg(feature = "schema")]
    #[test]
    fn markdown_catalog_renders_registry_metadata() {
        static MODE: Key<String> = Key::new("test.config.catalog.mode");
        static SIGNAL: EventKey<()> = EventKey::new("test.config.catalog.signal");

        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<PatrolParams>("patrol", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .action::<()>("attack", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .condition::<()>("always", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry
            .predicate::<()>("flag", |_| |_: &Context<'_, ()>| true)
            .unwrap();
        registry.switch_key(MODE).unwrap();
        registry.event_key(SIGNAL).unwrap();

        registry
            .describe_params::<PatrolParams>(
                NodeCategory::Action,
                "patrol",
                "Walk the patrol route.",
            )
            .unwrap();
        registry
            .describe(NodeCategory::Action, "attack", "Strike | dodge the target.")
            .unwrap();
        registry
            .describe(NodeCategory::Condition, "always", "Always true.")
            .unwrap();
        registry
            .describe(NodeCategory::Predicate, "flag", "A flag is set.")
            .unwrap();
        registry
            .describe_switch_key::<String>(MODE, "Game mode.")
            .unwrap();
        registry
            .describe(
                NodeCategory::EventKey,
                "test.config.catalog.signal",
                "Alarm signal.",
            )
            .unwrap();

        let catalog = registry.markdown_catalog();

        assert!(catalog.starts_with("# Node catalog\n"));
        assert!(!catalog.contains("No nodes are registered."));
        assert!(catalog.contains("## Actions"));
        assert!(catalog.contains("## Conditions"));
        assert!(catalog.contains("## Predicates"));
        assert!(catalog.contains("## Switch keys"));
        assert!(catalog.contains("## Event keys"));
        assert!(!catalog.contains("## Custom nodes"));

        let actions = catalog_section(&catalog, "Actions");
        let attack = actions.find("| `attack` |").expect("attack row");
        let patrol = actions.find("| `patrol` |").expect("patrol row");
        assert!(attack < patrol, "names are sorted");
        assert!(actions.contains("| `attack` | Strike \\| dodge the target. | — |"));
        assert!(
            actions.contains("`waypoints` (integer, required) — Number of waypoints to visit.")
        );
        assert!(actions.contains("`speed` (number, required) — Movement speed multiplier."));

        let predicates = catalog_section(&catalog, "Predicates");
        assert!(predicates.contains("| `flag` | A flag is set. | — |"));
        assert!(!predicates.contains("`always`"));

        let switch_keys = catalog_section(&catalog, "Switch keys");
        assert!(switch_keys.contains("| `test.config.catalog.mode` | Game mode. | string |"));

        let event_keys = catalog_section(&catalog, "Event keys");
        assert!(event_keys.contains("| `test.config.catalog.signal` | Alarm signal. | — |"));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn markdown_catalog_handles_empty_registry() {
        let catalog = NodeRegistry::<()>::new().markdown_catalog();
        assert!(catalog.contains("No nodes are registered."));
        assert!(!catalog.contains("## "));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn registry_schema_documents_keys_and_values() {
        static MODE: Key<String> = Key::new("test.config.schema.mode");
        static HP: Key<u32> = Key::new("test.config.schema.hp");
        static SIGNAL: EventKey<()> = EventKey::new("test.config.schema.signal");
        static SHARED: Key<u32> = Key::new("test.config.schema.shared");

        let mut registry = NodeRegistry::<()>::new();
        registry.switch_key(MODE).unwrap();
        registry.set_value_key(HP).unwrap();
        registry.event_key(SIGNAL).unwrap();
        registry.scoped_key(&SHARED).unwrap();
        registry.contract_key(&SHARED).unwrap();

        registry
            .describe_switch_key::<String>(MODE, "Game mode.")
            .unwrap();
        registry
            .describe_set_value_key::<u32>(HP, "Health value.")
            .unwrap();
        registry
            .describe(
                NodeCategory::EventKey,
                "test.config.schema.signal",
                "Alarm signal.",
            )
            .unwrap();
        registry
            .describe(
                NodeCategory::ScopedKey,
                "test.config.schema.shared",
                "Shared counter.",
            )
            .unwrap();
        registry
            .describe(
                NodeCategory::ContractKey,
                "test.config.schema.shared",
                "Contract counter.",
            )
            .unwrap();

        let schema = registry.json_schema();

        let switch = schema_variant(&schema, "switch");
        assert_eq!(
            one_of_entry(switch, "key", "test.config.schema.mode")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Game mode.")
        );
        assert_eq!(
            clause_for(switch, "key", "test.config.schema.mode")
                .pointer("/then/properties/values/items/type")
                .and_then(serde_json::Value::as_str),
            Some("string")
        );

        let set_value = schema_variant(&schema, "set_value");
        assert_eq!(
            one_of_entry(set_value, "key", "test.config.schema.hp")
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
            Some("Health value.")
        );
        assert_eq!(
            clause_for(set_value, "key", "test.config.schema.hp")
                .pointer("/then/properties/value/type")
                .and_then(serde_json::Value::as_str),
            Some("integer")
        );

        assert_eq!(
            one_of_entry(
                schema_variant(&schema, "wait_for_event"),
                "event",
                "test.config.schema.signal"
            )
            .pointer("/description")
            .and_then(serde_json::Value::as_str),
            Some("Alarm signal.")
        );

        let scoped = schema_variant(&schema, "scoped");
        for field in ["inputs", "outputs"] {
            let pointer = format!("/properties/{field}/items");
            assert_eq!(
                one_of_at(
                    scoped,
                    &format!("{pointer}/oneOf"),
                    "test.config.schema.shared"
                )
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
                Some("Shared counter."),
                "scoped `{field}` description"
            );
            assert_eq!(
                schema_enum(scoped, &format!("{pointer}/enum")),
                ["test.config.schema.shared"],
                "scoped `{field}` enum"
            );
        }

        let contract = schema_variant(&schema, "contract");
        for field in ["required", "provided"] {
            let pointer = format!("/properties/{field}/items");
            assert_eq!(
                one_of_at(
                    contract,
                    &format!("{pointer}/oneOf"),
                    "test.config.schema.shared"
                )
                .pointer("/description")
                .and_then(serde_json::Value::as_str),
                Some("Contract counter."),
                "contract `{field}` description"
            );
        }
    }

    #[cfg(feature = "schema")]
    #[test]
    fn registry_schema_relocates_recursive_param_defs() {
        static GROW: Key<RecursiveParams> = Key::new("test.config.schema.grow");

        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<RecursiveParams>("grow", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .describe_params::<RecursiveParams>(NodeCategory::Action, "grow", "Grows a tree.")
            .unwrap();
        registry.set_value_key(GROW).unwrap();
        registry
            .describe_set_value_key::<RecursiveParams>(GROW, "Grow value.")
            .unwrap();

        let schema = registry.json_schema();
        let params = clause_for(schema_variant(&schema, "action"), "name", "grow")
            .pointer("/then/properties/params")
            .expect("recursive params");
        assert!(params.pointer("/$defs").is_none());
        let reference = params
            .pointer("/$ref")
            .and_then(serde_json::Value::as_str)
            .expect("recursive params reference");
        let definition_name = reference
            .strip_prefix("#/$defs/")
            .expect("definition reference");
        assert!(
            definition_name.starts_with("playact_params_"),
            "{definition_name}"
        );

        let definition = schema
            .pointer(&format!("/$defs/{definition_name}"))
            .expect("relocated definition");
        assert!(definition.pointer("/properties/depth").is_some());
        let child_ref = definition
            .pointer("/properties/children/items/$ref")
            .and_then(serde_json::Value::as_str)
            .expect("child reference");
        assert_eq!(child_ref, reference);

        let value = clause_for(
            schema_variant(&schema, "set_value"),
            "key",
            "test.config.schema.grow",
        )
        .pointer("/then/properties/value")
        .expect("recursive value");
        let value_ref = value
            .pointer("/$ref")
            .and_then(serde_json::Value::as_str)
            .expect("recursive value reference");
        let value_name = value_ref
            .strip_prefix("#/$defs/")
            .expect("value definition reference");
        assert!(value_name.starts_with("playact_value_"), "{value_name}");
        assert!(
            schema
                .pointer(&format!("/$defs/{value_name}"))
                .expect("relocated value definition")
                .pointer("/properties/depth")
                .is_some()
        );

        let catalog = registry.markdown_catalog();
        assert!(catalog.contains("`children` (array<object>, required)"));
    }

    #[cfg(feature = "schema")]
    #[test]
    fn describe_rejects_unknown_names_and_ignores_empty_descriptions() {
        let mut registry = NodeRegistry::<()>::new();
        match registry.describe(NodeCategory::Action, "missing", "text") {
            Err(RegistryError::UnknownName { category, name }) => {
                assert_eq!(category, "action");
                assert_eq!(name, "missing");
            }
            other => panic!("unexpected describe result: {other:?}"),
        }
        match registry.describe_params::<()>(NodeCategory::Score, "missing", "text") {
            Err(RegistryError::UnknownName { category, name }) => {
                assert_eq!(category, "score");
                assert_eq!(name, "missing");
            }
            other => panic!("unexpected describe_params result: {other:?}"),
        }
        match registry.describe_params::<()>(NodeCategory::SwitchKey, "missing", "text") {
            Err(RegistryError::UnsupportedSchema { category, target }) => {
                assert_eq!(category, "switch key");
                assert_eq!(target, "params");
            }
            other => panic!("unexpected key params result: {other:?}"),
        }

        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .unwrap();
        registry
            .describe(NodeCategory::Action, "ok", "   ")
            .unwrap();
        let schema = registry.json_schema();
        assert!(
            schema_variant(&schema, "action")
                .pointer("/properties/name/oneOf")
                .is_none()
        );
    }

    #[test]
    fn identified_nodes_carry_stable_ids() {
        let spec = TreeSpec::from_json_str(
            r#"{
                "root": {
                    "type": "identified",
                    "id": "root_id",
                    "child": {"type": "action", "name": "ok"}
                }
            }"#,
        )
        .unwrap();
        let tree = spec.build(&action_registry()).expect("tree");

        assert_eq!(
            tree.describe().id.as_ref().map(|id| id.as_str()),
            Some("root_id")
        );
    }

    #[test]
    fn unknown_action_reports_path() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"sequence","children":[{"type":"action","name":"missing"}]}}"#,
        )
        .expect("valid spec");

        let error = spec
            .build(&NodeRegistry::<()>::new())
            .err()
            .expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnknownAction { name } if name == "missing"
        ));
        assert_eq!(error.path(), Some("root.children[0]"));
    }

    #[test]
    fn invalid_params_reports_path() {
        #[derive(serde::Deserialize)]
        struct Params {
            _ratio: f64,
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .condition::<Params>("needs_object", |_| |_: &Context<'_, ()>| true)
            .unwrap();

        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"condition","name":"needs_object","params":42}}"#,
        )
        .expect("valid spec");

        let error = spec.build(&registry).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidParams { .. }
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn invalid_parallel_threshold_reports_path() {
        let spec = TreeSpec::from_json_str(
            r#"{"root":{"type":"parallel","success":{"at_least":2},"children":[{"type":"action","name":"ok"}]}}"#,
        )
        .expect("valid spec");

        let error = spec.build(&action_registry()).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::InvalidThreshold(_)
        ));
        assert_eq!(error.path(), Some("root"));
    }

    #[test]
    fn unsupported_version_is_rejected() {
        let spec =
            TreeSpec::from_json_str(r#"{"version":99,"root":{"type":"action","name":"ok"}}"#)
                .expect("valid spec");

        let error = spec.build(&action_registry()).err().expect("must fail");
        assert!(matches!(
            error.kind(),
            ConfigBuildErrorKind::UnsupportedVersion {
                found: 99,
                supported: 1
            }
        ));
        assert_eq!(error.path(), Some("version"));
    }

    #[test]
    fn version_defaults_to_one() {
        let spec = TreeSpec::from_json_str(r#"{"root":{"type":"action","name":"ok"}}"#)
            .expect("valid spec");
        assert_eq!(spec.version, CURRENT_VERSION);
    }

    #[test]
    fn registry_rejects_duplicate_and_empty_names() {
        let mut registry = NodeRegistry::<()>::new();
        registry
            .action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success)
            .expect("register action");

        match registry.action::<()>("ok", |_| |_: &mut Context<'_, ()>| Status::Success) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "action");
                assert_eq!(name, "ok");
            }
            other => panic!("unexpected duplicate result: {other:?}"),
        }

        match registry.condition::<()>("  ", |_| |_: &Context<'_, ()>| true) {
            Err(RegistryError::EmptyName { category }) => {
                assert_eq!(category, "condition");
            }
            other => panic!("unexpected empty-name result: {other:?}"),
        }

        registry
            .predicate::<()>("yes", |_| |_: &Context<'_, ()>| true)
            .expect("register predicate");
        match registry.predicate::<()>("yes", |_| |_: &Context<'_, ()>| true) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "predicate");
                assert_eq!(name, "yes");
            }
            other => panic!("unexpected predicate duplicate result: {other:?}"),
        }
        match registry.condition::<()>("yes", |_| |_: &Context<'_, ()>| true) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "predicate");
                assert_eq!(name, "yes");
            }
            other => panic!("unexpected condition/predicate conflict: {other:?}"),
        }
        match registry.predicate::<()>("  ", |_| |_: &Context<'_, ()>| true) {
            Err(RegistryError::EmptyName { category }) => {
                assert_eq!(category, "predicate");
            }
            other => panic!("unexpected predicate empty-name result: {other:?}"),
        }

        static SWITCH: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.registry.switch");
        registry.switch_key(SWITCH).expect("register switch key");
        match registry.switch_key(SWITCH) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "switch key");
                assert_eq!(name, "test.registry.switch");
            }
            other => panic!("unexpected switch-key duplicate result: {other:?}"),
        }

        static SET_VALUE: crate::blackboard::Key<u32> =
            crate::blackboard::Key::new("test.registry.set_value");
        registry
            .set_value_key(SET_VALUE)
            .expect("register set-value key");
        match registry.set_value_key(SET_VALUE) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "set value key");
                assert_eq!(name, "test.registry.set_value");
            }
            other => panic!("unexpected set-value-key duplicate result: {other:?}"),
        }

        static EVENT: crate::event::EventKey<u32> =
            crate::event::EventKey::new("test.registry.event");
        registry.event_key(EVENT).expect("register event key");
        match registry.event_key(EVENT) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "event key");
                assert_eq!(name, "test.registry.event");
            }
            other => panic!("unexpected event-key duplicate result: {other:?}"),
        }

        registry
            .score::<()>("total", |_| |_: &Context<'_, ()>| 1.0)
            .expect("register score");
        match registry.score::<()>("total", |_| |_: &Context<'_, ()>| 1.0) {
            Err(RegistryError::Duplicate { category, name }) => {
                assert_eq!(category, "score");
                assert_eq!(name, "total");
            }
            other => panic!("unexpected score duplicate result: {other:?}"),
        }
    }

    #[test]
    fn misspelled_fields_are_rejected() {
        let error = TreeSpec::from_json_str(
            r#"{"root":{"type":"sequence","chidren":[{"type":"action","name":"ok"}]}}"#,
        )
        .expect_err("misspelled field must be rejected");
        assert!(
            error.to_string().contains("chidren"),
            "unexpected error: {error}"
        );

        let error = TreeSpec::from_json_str(
            r#"{"root":{"type":"parallel","success_threshold":"any","children":[]}}"#,
        )
        .expect_err("misspelled field must be rejected");
        assert!(
            error.to_string().contains("success_threshold"),
            "unexpected error: {error}"
        );
    }

    #[cfg(any(feature = "toml", feature = "yaml", feature = "ron"))]
    fn typed_params_registry() -> NodeRegistry<()> {
        #[derive(serde::Deserialize)]
        struct Params {
            value: u32,
        }

        let mut registry = NodeRegistry::<()>::new();
        registry
            .condition::<Params>("eq", |params: Params| {
                move |_: &Context<'_, ()>| params.value == 1
            })
            .expect("register condition");
        registry
    }

    #[cfg(feature = "toml")]
    #[test]
    fn parses_toml() {
        let spec = TreeSpec::from_toml_str(
            r#"
version = 1
[root]
type = "action"
name = "ok"
"#,
        )
        .expect("valid toml");
        assert!(matches!(spec.root, SpecNode::Action { .. }));
    }

    #[cfg(feature = "toml")]
    #[test]
    fn builds_toml_with_typed_params() {
        let spec = TreeSpec::from_toml_str(
            r#"
version = 1
[root]
type = "condition"
name = "eq"
params = { value = 1 }
"#,
        )
        .expect("valid toml");

        let mut tree = spec.build(&typed_params_registry()).expect("build");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn parses_yaml() {
        let spec = TreeSpec::from_yaml_str(
            r#"
version: 1
root:
  type: action
  name: ok
"#,
        )
        .expect("valid yaml");
        assert!(matches!(spec.root, SpecNode::Action { .. }));
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn builds_yaml_with_typed_params() {
        let spec = TreeSpec::from_yaml_str(
            r#"
version: 1
root:
  type: condition
  name: eq
  params:
    value: 1
"#,
        )
        .expect("valid yaml");

        let mut tree = spec.build(&typed_params_registry()).expect("build");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[cfg(feature = "ron")]
    #[test]
    fn parses_ron() {
        let spec = TreeSpec::from_ron_str(r#"(version: 1, root: (type: "action", name: "ok"))"#)
            .expect("valid ron");
        assert!(matches!(spec.root, SpecNode::Action { .. }));
    }

    #[cfg(feature = "ron")]
    #[test]
    fn builds_ron_with_typed_params() {
        let spec = TreeSpec::from_ron_str(
            r#"(version: 1, root: (type: "condition", name: "eq", params: (value: 1)))"#,
        )
        .expect("valid ron");

        let mut tree = spec.build(&typed_params_registry()).expect("build");
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }
}
