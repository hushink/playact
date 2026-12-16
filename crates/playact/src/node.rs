//! The node contract and node type tags.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::context::Context;
use crate::status::Status;
use crate::time::Time;

/// A node type tag.
///
/// Built-in nodes use fixed variants and get compile-time exhaustiveness; custom
/// nodes use [`Kind::Custom`] to carry a readable `'static` name.
///
/// `Kind` is only a type tag; it carries no parameters or runtime state. The
/// config layer's `SpecNode` uses its own `type` tag, and no string lookup
/// happens at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// Memorizing sequence node.
    Sequence,
    /// Reactive sequence node.
    ReactiveSequence,
    /// Memorizing selector node.
    Selector,
    /// Reactive selector node.
    ReactiveSelector,
    /// Random selector with memory.
    RandomSelector,
    /// Weighted random selector with a deterministic seed.
    WeightedRandomSelector,
    /// Random sequence with a deterministic seed.
    RandomSequence,
    /// Weighted random sequence with a deterministic seed.
    WeightedRandomSequence,
    /// Utility selector that picks a child by dynamic score.
    UtilitySelector,
    /// Executes the child only when the condition holds.
    Guard,
    /// Picks the then/else branch by condition.
    IfThenElse,
    /// Selects a child by a typed blackboard value.
    Switch,
    /// Parallel node.
    Parallel,
    /// Parallel node that remembers terminal states across ticks.
    MemParallel,
    /// Parallel node where the first terminal state wins.
    Race,
    /// Parallel node whose children must succeed in child order.
    After,
    /// Inverts the result.
    Inverter,
    /// Always succeeds.
    AlwaysSucceed,
    /// Always fails.
    AlwaysFail,
    /// Repeats execution.
    Repeat,
    /// Retries on failure.
    Retry,
    /// Repeats until success.
    UntilSuccess,
    /// Repeats until failure.
    UntilFailure,
    /// Probability-gated child execution.
    Probability,
    /// Repeats the child while a condition holds.
    While,
    /// Cooldown after success.
    Cooldown,
    /// Execution timeout.
    Timeout,
    /// Usage limit.
    Limiter,
    /// Time-window quota.
    Throttle,
    /// Waits for a duration.
    Wait,
    /// Waits until a predicate holds.
    WaitUntil,
    /// Waits for a typed event.
    WaitForEvent,
    /// Waits for the next event from any of several typed event queues.
    WaitForAnyEvent,
    /// Waits for the next event on a broadcast event channel.
    WaitForBroadcastEvent,
    /// Waits for the next event on any of several broadcast event channels.
    WaitForAnyBroadcastEvent,
    /// Waits until a watched blackboard key changes.
    WaitForKeyChange,
    /// Aborts the child when a watched blackboard key changes.
    OnChange,
    /// Aborts the child when a watched predicate value changes.
    OnConditionChange,
    /// Aborts the child when an event queue receives an event.
    OnEvent,
    /// Aborts the child when a broadcast event channel receives an event.
    OnBroadcastEvent,
    /// Aborts the child when any of several broadcast event channels receives an event.
    OnAnyBroadcastEvent,
    /// Delays the first tick of the child.
    Delay,
    /// Retries failures with exponential virtual-time backoff.
    RetryBackoff,
    /// Runs the child once and caches its terminal status.
    RunOnce,
    /// Runs an action before the first tick of the child in each activation.
    EntryAction,
    /// Runs an action when the wrapped child terminates or is aborted.
    ExitAction,
    /// Remaps each child status to a configured status.
    StatusMap,
    /// Default-parallel point of entry.
    SimpleParallel,
    /// Closure action.
    Action,
    /// Fallible closure action.
    TryAction,
    /// Async/remote action.
    AsyncAction,
    /// Runs async task starters in sequence.
    AsyncSequence,
    /// Runs async task starters until one succeeds.
    AsyncFallback,
    /// Runs async task starters concurrently with configurable thresholds.
    AsyncParallel,
    /// Runs async task starters concurrently and returns the first terminal result.
    AsyncRace,
    /// Runs one async task starter with a virtual-time timeout.
    AsyncTimeout,
    /// Typed blackboard value comparison.
    Compare,
    /// Comparison between two typed blackboard keys.
    CompareKeys,
    /// Closure condition.
    Condition,
    /// Writes a fixed value to the blackboard.
    SetValue,
    /// Writes an expression result to a typed blackboard key.
    ExprSetValue,
    /// Executes a sequence of expression assignments.
    ExprScript,
    /// Appends a command to a typed command buffer.
    EmitCommand,
    /// Generates and appends a command from a closure.
    EmitCommandWith,
    /// Appends a value to a queue event key.
    EmitEvent,
    /// Publishes a value to a broadcast event key.
    PublishBroadcastEvent,
    /// Logs a message leaf.
    Log,
    /// Constant success leaf.
    Succeed,
    /// Constant failure leaf.
    Fail,
    /// Leaf that stays running forever.
    AlwaysRunning,
    /// No-op success leaf.
    Noop,
    /// Subtree slot switched dynamically by a blackboard key.
    SubtreeSlot,
    /// Subtree boundary with required/provided blackboard keys.
    Contract,
    /// Subtree executed with a private blackboard.
    ScopedSubtree,
    /// A whole behavior tree as a node.
    Tree,
    /// Custom node type.
    Custom(&'static str),
}

impl Kind {
    /// Readable snake_case name; a custom kind returns its static string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sequence => "sequence",
            Self::ReactiveSequence => "reactive_sequence",
            Self::Selector => "selector",
            Self::ReactiveSelector => "reactive_selector",
            Self::RandomSelector => "random_selector",
            Self::WeightedRandomSelector => "weighted_random_selector",
            Self::RandomSequence => "random_sequence",
            Self::WeightedRandomSequence => "weighted_random_sequence",
            Self::UtilitySelector => "utility_selector",
            Self::Guard => "guard",
            Self::IfThenElse => "if_then_else",
            Self::Switch => "switch",
            Self::Parallel => "parallel",
            Self::MemParallel => "mem_parallel",
            Self::Race => "race",
            Self::After => "after",
            Self::Inverter => "inverter",
            Self::AlwaysSucceed => "always_succeed",
            Self::AlwaysFail => "always_fail",
            Self::Repeat => "repeat",
            Self::Retry => "retry",
            Self::UntilSuccess => "until_success",
            Self::UntilFailure => "until_failure",
            Self::Probability => "probability",
            Self::While => "while",
            Self::Cooldown => "cooldown",
            Self::Timeout => "timeout",
            Self::Limiter => "limiter",
            Self::Throttle => "throttle",
            Self::Wait => "wait",
            Self::WaitUntil => "wait_until",
            Self::WaitForEvent => "wait_for_event",
            Self::WaitForAnyEvent => "wait_for_any_event",
            Self::WaitForBroadcastEvent => "wait_for_broadcast_event",
            Self::WaitForAnyBroadcastEvent => "wait_for_any_broadcast_event",
            Self::WaitForKeyChange => "wait_for_key_change",
            Self::OnChange => "on_change",
            Self::OnConditionChange => "on_condition_change",
            Self::OnEvent => "on_event",
            Self::OnBroadcastEvent => "on_broadcast_event",
            Self::OnAnyBroadcastEvent => "on_any_broadcast_event",
            Self::Delay => "delay",
            Self::RetryBackoff => "retry_backoff",
            Self::RunOnce => "run_once",
            Self::EntryAction => "entry_action",
            Self::ExitAction => "exit_action",
            Self::StatusMap => "status_map",
            Self::SimpleParallel => "simple_parallel",
            Self::Action => "action",
            Self::TryAction => "try_action",
            Self::AsyncAction => "async_action",
            Self::AsyncSequence => "async_sequence",
            Self::AsyncFallback => "async_fallback",
            Self::AsyncParallel => "async_parallel",
            Self::AsyncRace => "async_race",
            Self::AsyncTimeout => "async_timeout",
            Self::Compare => "compare",
            Self::CompareKeys => "compare_keys",
            Self::Condition => "condition",
            Self::SetValue => "set_value",
            Self::ExprSetValue => "expr_set_value",
            Self::ExprScript => "expr_script",
            Self::EmitCommand => "emit_command",
            Self::EmitCommandWith => "emit_command_with",
            Self::EmitEvent => "emit_event",
            Self::PublishBroadcastEvent => "publish_broadcast_event",
            Self::Log => "log",
            Self::Succeed => "succeed",
            Self::Fail => "fail",
            Self::AlwaysRunning => "always_running",
            Self::Noop => "noop",
            Self::SubtreeSlot => "subtree_slot",
            Self::Contract => "contract",
            Self::ScopedSubtree => "scoped_subtree",
            Self::Tree => "tree",
            Self::Custom(name) => name,
        }
    }

    /// Looks up a built-in kind by the name returned from [`Kind::as_str`].
    ///
    /// Returns `None` for unknown names and for custom kinds: [`Kind::Custom`]
    /// stores a `'static` name, so an owned name from JSON cannot be turned into
    /// one safely. Custom kinds therefore serialize but do not deserialize.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "sequence" => Self::Sequence,
            "reactive_sequence" => Self::ReactiveSequence,
            "selector" => Self::Selector,
            "reactive_selector" => Self::ReactiveSelector,
            "random_selector" => Self::RandomSelector,
            "weighted_random_selector" => Self::WeightedRandomSelector,
            "random_sequence" => Self::RandomSequence,
            "weighted_random_sequence" => Self::WeightedRandomSequence,
            "utility_selector" => Self::UtilitySelector,
            "guard" => Self::Guard,
            "if_then_else" => Self::IfThenElse,
            "switch" => Self::Switch,
            "parallel" => Self::Parallel,
            "mem_parallel" => Self::MemParallel,
            "race" => Self::Race,
            "after" => Self::After,
            "inverter" => Self::Inverter,
            "always_succeed" => Self::AlwaysSucceed,
            "always_fail" => Self::AlwaysFail,
            "repeat" => Self::Repeat,
            "retry" => Self::Retry,
            "until_success" => Self::UntilSuccess,
            "until_failure" => Self::UntilFailure,
            "probability" => Self::Probability,
            "while" => Self::While,
            "cooldown" => Self::Cooldown,
            "timeout" => Self::Timeout,
            "limiter" => Self::Limiter,
            "throttle" => Self::Throttle,
            "wait" => Self::Wait,
            "wait_until" => Self::WaitUntil,
            "wait_for_event" => Self::WaitForEvent,
            "wait_for_any_event" => Self::WaitForAnyEvent,
            "wait_for_broadcast_event" => Self::WaitForBroadcastEvent,
            "wait_for_any_broadcast_event" => Self::WaitForAnyBroadcastEvent,
            "wait_for_key_change" => Self::WaitForKeyChange,
            "on_change" => Self::OnChange,
            "on_condition_change" => Self::OnConditionChange,
            "on_event" => Self::OnEvent,
            "on_broadcast_event" => Self::OnBroadcastEvent,
            "on_any_broadcast_event" => Self::OnAnyBroadcastEvent,
            "delay" => Self::Delay,
            "retry_backoff" => Self::RetryBackoff,
            "run_once" => Self::RunOnce,
            "entry_action" => Self::EntryAction,
            "exit_action" => Self::ExitAction,
            "status_map" => Self::StatusMap,
            "simple_parallel" => Self::SimpleParallel,
            "action" => Self::Action,
            "try_action" => Self::TryAction,
            "async_action" => Self::AsyncAction,
            "async_sequence" => Self::AsyncSequence,
            "async_fallback" => Self::AsyncFallback,
            "async_parallel" => Self::AsyncParallel,
            "async_race" => Self::AsyncRace,
            "async_timeout" => Self::AsyncTimeout,
            "compare" => Self::Compare,
            "compare_keys" => Self::CompareKeys,
            "condition" => Self::Condition,
            "set_value" => Self::SetValue,
            "expr_set_value" => Self::ExprSetValue,
            "expr_script" => Self::ExprScript,
            "emit_command" => Self::EmitCommand,
            "emit_command_with" => Self::EmitCommandWith,
            "emit_event" => Self::EmitEvent,
            "publish_broadcast_event" => Self::PublishBroadcastEvent,
            "log" => Self::Log,
            "succeed" => Self::Succeed,
            "fail" => Self::Fail,
            "always_running" => Self::AlwaysRunning,
            "noop" => Self::Noop,
            "subtree_slot" => Self::SubtreeSlot,
            "contract" => Self::Contract,
            "scoped_subtree" => Self::ScopedSubtree,
            "tree" => Self::Tree,
            _ => return None,
        })
    }

    /// Whether this is a custom type tag.
    #[must_use]
    pub const fn is_custom(self) -> bool {
        matches!(self, Self::Custom(_))
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(any(feature = "diff-serde", feature = "trace-serde"))]
impl serde::Serialize for Kind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

#[cfg(any(feature = "diff-serde", feature = "trace-serde"))]
impl<'de> serde::Deserialize<'de> for Kind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct KindVisitor;

        impl<'de> serde::de::Visitor<'de> for KindVisitor {
            type Value = Kind;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a built-in node kind name")
            }

            fn visit_str<E>(self, value: &str) -> Result<Kind, E>
            where
                E: serde::de::Error,
            {
                Kind::from_name(value)
                    .ok_or_else(|| E::custom(alloc::format!("unknown node kind `{value}`")))
            }
        }

        deserializer.deserialize_str(KindVisitor)
    }
}

/// Stable, user-assigned node identity.
///
/// Names are display labels and may change; a `NodeId` is intended for
/// snapshots, metrics, debugging tools, and configuration reloads that need to
/// recognize the same logical node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(
    any(
        feature = "diff-serde",
        feature = "snapshot-serde",
        feature = "trace-serde"
    ),
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct NodeId(String);

impl NodeId {
    /// Creates an ID from any string-like value.
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the ID as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for NodeId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for NodeId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl AsRef<str> for NodeId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A node wrapper that attaches a stable [`NodeId`] without changing behavior.
///
/// Existing custom nodes can opt into identities by returning
/// [`Node::id`]; this wrapper is the built-in way to add one to any node.
pub struct IdentifiedNode<W> {
    id: NodeId,
    inner: BoxedNode<W>,
}

impl<W> IdentifiedNode<W> {
    /// Wraps a node with an identity.
    #[must_use]
    pub fn new(id: impl Into<NodeId>, inner: BoxedNode<W>) -> Self {
        Self {
            id: id.into(),
            inner,
        }
    }

    /// The attached identity.
    #[must_use]
    pub fn node_id(&self) -> &NodeId {
        &self.id
    }

    /// Unwraps the inner node.
    #[must_use]
    pub fn into_inner(self) -> BoxedNode<W> {
        self.inner
    }
}

impl<W> Node<W> for IdentifiedNode<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        self.inner.tick(ctx)
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.inner.abort(ctx);
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        self.inner.abort_terminal(ctx);
    }

    fn normalize_time(&mut self, now: Time) {
        self.inner.normalize_time(now);
    }

    fn reset(&mut self) {
        self.inner.reset();
    }

    fn reseed(&mut self, seed: u64) {
        self.inner.reseed(seed);
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }

    fn id(&self) -> Option<&NodeId> {
        Some(&self.id)
    }

    fn children(&self) -> &[BoxedNode<W>] {
        self.inner.children()
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        self.inner.children_mut()
    }

    fn details(&self) -> Vec<(String, String)> {
        self.inner.details()
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.inner.save_own_state()
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        self.inner.load_own_state(state)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.inner.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.inner.load_state(state)
    }
}

/// The unified contract for all nodes.
///
/// `W` is the world/client type supplied by the user; the engine does not care
/// what it contains.
///
/// # Lifecycle contract
///
/// - [`Node::tick`] is called once per logic frame.
/// - [`Node::abort`] is called when a subtree that is still `Running` is
///   abandoned, to release external side effects such as held keys and active
///   skills; empty by default.
/// - [`Node::reset`] clears internal memory for global resets such as character
///   revival or combat restart; empty by default.
/// - When the engine abandons a Running subtree it calls `abort` first, then
///   `reset`; both must be idempotent.
/// - A node returning `Success` / `Failure` must restore itself to a state where
///   it can start again.
pub trait Node<W>: Send {
    /// Advance one logic frame.
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status;

    /// Called when the current Running subtree is abandoned; responsible for
    /// cleaning up external side effects.
    fn abort(&mut self, _ctx: &mut Context<'_, W>) {}

    /// Releases engine-managed work that can still be `Running` when a
    /// terminal subtree is abandoned.
    ///
    /// [`BehaviorTree::abort`](crate::BehaviorTree::abort) calls this on a
    /// terminal root so a nested tree can stop services that are still
    /// running. The default does nothing; wrapper nodes that hide children
    /// should forward it.
    fn abort_terminal(&mut self, _ctx: &mut Context<'_, W>) {}

    /// Clamps restored absolute timestamps to `now`.
    ///
    /// [`BehaviorTree::restore_at`](crate::BehaviorTree::restore_at) calls this
    /// after loading state, so a save written under a different clock base does
    /// not keep time-based nodes disabled until the old timestamp is reached.
    /// The default does nothing; time-based nodes override it.
    fn normalize_time(&mut self, _now: Time) {}

    /// Clear internal memory. Called on global reset or by the engine after
    /// abort.
    fn reset(&mut self) {}

    /// Installs a deterministic base seed for this node and its children.
    ///
    /// Random built-in nodes override [`Node::reseed_self`]; the default
    /// implementation calls `reseed_self` and then forwards a derived seed
    /// ([`crate::random::derive_seed`]) to each child, so one call on the root
    /// reseeds the whole tree with distinct per-node seeds.
    fn reseed(&mut self, seed: u64) {
        self.reseed_self(seed);
        for (index, child) in self.children_mut().iter_mut().enumerate() {
            child.reseed(crate::random::derive_seed(seed, index as u64));
        }
    }

    /// Installs a deterministic seed on this node only.
    ///
    /// Random nodes override this to reset their RNG state from `seed`;
    /// wrapper nodes that hide their inner node from `children_mut` should
    /// override [`Node::reseed`] to forward into it.
    fn reseed_self(&mut self, _seed: u64) {}

    /// Display name for debugging.
    fn name(&self) -> &str {
        "node"
    }

    /// Node type tag.
    fn kind(&self) -> Kind {
        Kind::Custom("node")
    }

    /// Stable identity assigned by the tree author, if any.
    fn id(&self) -> Option<&NodeId> {
        None
    }

    /// Direct children; empty by default. Used by `describe()` and custom
    /// tooling.
    fn children(&self) -> &[BoxedNode<W>] {
        &[]
    }

    /// Mutable direct children; empty by default.
    ///
    /// Required for ID-keyed snapshot traversal. Custom composites that want
    /// their children restored from [`NodeIdSnapshot`] must implement it.
    ///
    /// [`NodeIdSnapshot`]: crate::NodeIdSnapshot
    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut []
    }

    /// Key/value parameters for debugging and inspection.
    ///
    /// Built-in nodes report their timing, limits, keys, and thresholds so
    /// `describe()` and the inspector can display them. The default is empty;
    /// wrapper nodes that hide an inner node should forward this method.
    fn details(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Export only this node's own state, excluding child state.
    ///
    /// Used by ID-keyed snapshots. The default is `None`; stateful custom nodes
    /// must implement this together with [`Node::load_own_state`].
    fn save_own_state(&self) -> Option<Vec<u8>> {
        None
    }

    /// Load state produced by [`Node::save_own_state`].
    fn load_own_state(&mut self, _state: &[u8]) -> bool {
        false
    }

    /// Export the node's internal state; unsupported by default, returns `None`.
    ///
    /// Composite/decorator nodes should encode their subtree state as well (the
    /// built-in nodes already do); leaves may return `None`. The node defines the
    /// state byte format itself; the engine only saves and restores it.
    fn save_state(&self) -> Option<Vec<u8>> {
        None
    }

    /// Load state produced by [`Node::save_state`]; returns `false` on rejection.
    fn load_state(&mut self, _state: &[u8]) -> bool {
        false
    }
}

/// The unified carrier for children in a tree.
///
/// Heterogeneous trees require dynamic dispatch; `Send` lets the tree move to a
/// thread pool or worker thread.
pub type BoxedNode<W> = Box<dyn Node<W> + Send>;

#[cfg(test)]
mod tests {
    use super::Kind;

    const BUILT_INS: &[Kind] = &[
        Kind::Sequence,
        Kind::ReactiveSequence,
        Kind::Selector,
        Kind::ReactiveSelector,
        Kind::RandomSelector,
        Kind::WeightedRandomSelector,
        Kind::UtilitySelector,
        Kind::Guard,
        Kind::IfThenElse,
        Kind::Switch,
        Kind::Parallel,
        Kind::MemParallel,
        Kind::Race,
        Kind::Inverter,
        Kind::AlwaysSucceed,
        Kind::AlwaysFail,
        Kind::Repeat,
        Kind::Retry,
        Kind::UntilSuccess,
        Kind::UntilFailure,
        Kind::Probability,
        Kind::While,
        Kind::Cooldown,
        Kind::Timeout,
        Kind::Limiter,
        Kind::Throttle,
        Kind::Wait,
        Kind::WaitUntil,
        Kind::WaitForEvent,
        Kind::Action,
        Kind::TryAction,
        Kind::AsyncAction,
        Kind::Condition,
        Kind::SetValue,
        Kind::SubtreeSlot,
        Kind::Contract,
        Kind::ScopedSubtree,
        Kind::Tree,
    ];

    #[test]
    fn from_name_roundtrips_built_in_kinds() {
        for kind in BUILT_INS {
            assert_eq!(Kind::from_name(kind.as_str()), Some(*kind));
        }
        assert_eq!(Kind::from_name("npc_ai"), None);
    }

    #[cfg(feature = "diff-serde")]
    #[test]
    fn kind_json_roundtrips_built_ins_and_rejects_custom_names() {
        for kind in BUILT_INS {
            let json = serde_json::to_string(kind).expect("serialize kind");
            assert_eq!(json, alloc::format!("\"{}\"", kind.as_str()));
            let parsed: Kind = serde_json::from_str(&json).expect("deserialize kind");
            assert_eq!(parsed, *kind);
        }
        assert!(serde_json::from_str::<Kind>("\"npc_ai\"").is_err());
    }
}
