//! A closure-scoped, typestate-based builder.
//!
//! A root must have exactly one child, and a decorator closure must produce
//! exactly one child. The type system enforces these constraints, so no
//! `.end()` calls are needed and nothing panics at runtime.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::time::Duration;

#[cfg(feature = "std")]
use crate::async_action::{
    AsyncAction, AsyncFallback, AsyncParallel, AsyncRace, AsyncSequence, AsyncTask,
    AsyncTaskStarter, AsyncTimeout,
};
use crate::blackboard::Key;
use crate::command::CommandBuffer;
use crate::compare::{Compare, CompareKeys, CompareOp};
use crate::composite::{
    After, IfThenElse, MemParallel, Parallel, Race, RandomSelector, RandomSequence,
    ReactiveSelector, ReactiveSequence, Selector, Sequence, SimpleParallel, Switch, Threshold,
    UtilityChild, UtilitySelector, WeightedChild, WeightedRandomSelector, WeightedRandomSequence,
};
use crate::context::Context;
use crate::contract::{KeySpec, SubtreeContract};
use crate::decorator::{
    AlwaysFail, AlwaysSucceed, Cooldown, CooldownTrigger, Delay, EntryAction, ExitAction, Guard,
    Inverter, Limiter, OnAnyBroadcastEvent, OnBroadcastEvent, OnChange, OnConditionChange, OnEvent,
    Probability, Repeat, Retry, RetryBackoff, RunOnce, StatusMap, Throttle, Timeout, UntilFailure,
    UntilSuccess, While,
};
use crate::error::BuildError;
use crate::event::{BroadcastEventKey, EventKey};
use crate::expr::{CompiledExpr, CompiledScript, ExprConvert, ExprScript, ExprSetValue};
use crate::leaf::{
    Action, AlwaysRunning, Condition, EmitCommand, EmitCommandWith, EmitEvent, Fail, Log, LogLevel,
    Noop, PublishBroadcastEvent, SetValue, Succeed, TryAction, Wait, WaitForAnyBroadcastEvent,
    WaitForAnyEvent, WaitForBroadcastEvent, WaitForEvent, WaitForKeyChange, WaitUntil,
};
use crate::node::{BoxedNode, IdentifiedNode, NodeId};
use crate::precondition::{PreconditionedNode, Preconditions};
use crate::scope::{ScopedKeySpec, ScopedSubtree};
use crate::status::Status;
use crate::subtree::SubtreeFactory;
use crate::tree::BehaviorTree;

mod sealed {
    pub trait Sealed {}
}

/// Sealed trait for builder state markers.
#[doc(hidden)]
pub trait BuilderState: sealed::Sealed {
    /// The state after appending one node.
    type Next: BuilderState;
}

/// No children yet. A [`BuilderState`] marker type.
#[doc(hidden)]
pub struct Empty;

/// Exactly one child. A [`BuilderState`] marker type.
#[doc(hidden)]
pub struct One;

/// Two or more children. A [`BuilderState`] marker type.
#[doc(hidden)]
pub struct Many;

impl sealed::Sealed for Empty {}
impl sealed::Sealed for One {}
impl sealed::Sealed for Many {}

impl BuilderState for Empty {
    type Next = One;
}

impl BuilderState for One {
    type Next = Many;
}

impl BuilderState for Many {
    type Next = Many;
}

struct Frame<W> {
    children: Vec<BoxedNode<W>>,
    error: Option<BuildError>,
}

impl<W> Frame<W> {
    fn new() -> Self {
        Self {
            children: Vec::new(),
            error: None,
        }
    }
}

/// A behavior tree builder.
///
/// Create the root builder with [`BehaviorTreeBuilder::new`]; the closure
/// parameter type is [`BranchBuilder`]. Example:
///
/// ```
/// use std::time::Duration;
/// use playact::{BehaviorTreeBuilder, Status};
///
/// let tree = BehaviorTreeBuilder::<()>::new("demo")
///     .reactive_selector(|b| {
///         b.sequence(|b| {
///             b.condition("ready", |_| true)
///                 .action("work", |_| Status::Success)
///         })
///         .action("idle", |_| Status::Running)
///     })
///     .build()
///     .unwrap();
///
/// assert_eq!(tree.name(), "demo");
/// ```
pub struct BehaviorTreeBuilder<W, S = Empty> {
    tree_name: Option<String>,
    frame: Frame<W>,
    _state: PhantomData<S>,
}

/// Alias for the branch builder used inside closures.
pub type BranchBuilder<W, S = Empty> = BehaviorTreeBuilder<W, S>;

impl<W: 'static> BehaviorTreeBuilder<W, Empty> {
    /// Creates a root builder.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            tree_name: Some(name.into()),
            frame: Frame::new(),
            _state: PhantomData,
        }
    }

    fn branch() -> Self {
        Self {
            tree_name: None,
            frame: Frame::new(),
            _state: PhantomData,
        }
    }
}

impl<W: 'static, S> BehaviorTreeBuilder<W, S>
where
    S: BuilderState,
{
    fn push_node(self, node: BoxedNode<W>) -> BehaviorTreeBuilder<W, S::Next> {
        let Self {
            tree_name,
            mut frame,
            ..
        } = self;
        frame.children.push(node);
        BehaviorTreeBuilder {
            tree_name,
            frame,
            _state: PhantomData,
        }
    }

    fn set_error(mut self, error: Option<BuildError>) -> Self {
        if let Some(error) = error
            && self.frame.error.is_none()
        {
            self.frame.error = Some(error);
        }
        self
    }

    fn into_parts(self) -> (Vec<BoxedNode<W>>, Option<BuildError>) {
        (self.frame.children, self.frame.error)
    }

    fn into_single(mut self) -> (Option<BoxedNode<W>>, Option<BuildError>) {
        let child = self.frame.children.pop();
        let mut error = self.frame.error;
        if !self.frame.children.is_empty() && error.is_none() {
            error = Some(BuildError::InvalidTree {
                message: "decorator requires exactly one child",
            });
        }
        if child.is_none() && error.is_none() {
            error = Some(BuildError::InvalidTree {
                message: "decorator requires one child",
            });
        }
        (child, error)
    }

    // ---------- Leaves ----------

    /// Appends a closure action.
    pub fn action<F>(self, name: impl Into<String>, f: F) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        self.push_node(Box::new(Action::new(name, f)))
    }

    /// Appends a closure action whose captured state participates in snapshots.
    ///
    /// `save` returns the closure's state bytes; `load` restores them and
    /// returns whether the bytes were accepted. See [`Action::with_state`].
    pub fn action_with_state<F, Sv, Ld>(
        self,
        name: impl Into<String>,
        f: F,
        save: Sv,
        load: Ld,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
        Sv: Fn() -> Vec<u8> + Send + 'static,
        Ld: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.push_node(Box::new(Action::new(name, f).with_state(save, load)))
    }

    /// Appends a fallible action.
    ///
    /// On `Err`, the error is reported through the installed tracer and the
    /// node returns `Failure`.
    pub fn try_action<F, E>(self, name: impl Into<String>, f: F) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Result<Status, E> + Send + 'static,
        E: core::fmt::Display + Send + 'static,
    {
        self.push_node(Box::new(TryAction::new(name, f)))
    }

    /// Appends a fallible action whose captured state participates in
    /// snapshots; see [`TryAction::with_state`].
    pub fn try_action_with_state<F, E, Sv, Ld>(
        self,
        name: impl Into<String>,
        f: F,
        save: Sv,
        load: Ld,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Result<Status, E> + Send + 'static,
        E: core::fmt::Display + Send + 'static,
        Sv: Fn() -> Vec<u8> + Send + 'static,
        Ld: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.push_node(Box::new(TryAction::new(name, f).with_state(save, load)))
    }

    /// Appends an async/remote action.
    #[cfg(feature = "std")]
    pub fn async_action<F>(
        self,
        name: impl Into<String>,
        start: F,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Box<dyn AsyncTask> + Send + 'static,
    {
        self.push_node(Box::new(AsyncAction::new(name, start)))
    }

    /// Appends an async/remote action with snapshot state hooks.
    #[cfg(feature = "std")]
    pub fn async_action_with_state<F, Sv, Ld>(
        self,
        name: impl Into<String>,
        start: F,
        save: Sv,
        load: Ld,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Box<dyn AsyncTask> + Send + 'static,
        Sv: Fn() -> Vec<u8> + Send + 'static,
        Ld: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.push_node(Box::new(
            AsyncAction::new(name, start).with_state(save, load),
        ))
    }

    /// Appends an async sequence of task starters.
    #[cfg(feature = "std")]
    pub fn async_sequence(
        self,
        steps: Vec<AsyncTaskStarter<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AsyncSequence::new(steps)))
    }

    /// Appends an async fallback of task starters.
    #[cfg(feature = "std")]
    pub fn async_fallback(
        self,
        steps: Vec<AsyncTaskStarter<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AsyncFallback::new(steps)))
    }

    /// Appends an async parallel of task starters.
    #[cfg(feature = "std")]
    pub fn async_parallel(
        self,
        steps: Vec<AsyncTaskStarter<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AsyncParallel::new(steps)))
    }

    /// Appends an async parallel with custom success and failure thresholds.
    #[cfg(feature = "std")]
    pub fn async_parallel_with_thresholds(
        self,
        success: Threshold,
        failure: Threshold,
        steps: Vec<AsyncTaskStarter<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        match AsyncParallel::try_new(steps, success, failure) {
            Ok(node) => self.push_node(Box::new(node)),
            Err(error) => self
                .push_node(Box::new(Noop::<W>::new()))
                .set_error(Some(error)),
        }
    }

    /// Appends an async race of task starters.
    #[cfg(feature = "std")]
    pub fn async_race(self, steps: Vec<AsyncTaskStarter<W>>) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AsyncRace::new(steps)))
    }

    /// Appends an async timeout around one task starter.
    #[cfg(feature = "std")]
    pub fn async_timeout(
        self,
        duration: Duration,
        step: AsyncTaskStarter<W>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AsyncTimeout::new(duration, step)))
    }

    /// Appends a read-only condition.
    pub fn condition<F>(self, name: impl Into<String>, f: F) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.push_node(Box::new(Condition::new(name, f)))
    }

    /// Appends a wait leaf.
    pub fn wait(self, duration: Duration) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Wait::new(duration)))
    }

    /// Appends a leaf that returns `Running` until the predicate becomes true.
    pub fn wait_until<F>(
        self,
        name: impl Into<String>,
        predicate: F,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.push_node(Box::new(WaitUntil::new(name, predicate)))
    }

    /// Appends a leaf that waits for the next event of a typed event queue.
    pub fn wait_for_event<T>(self, key: EventKey<T>) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Send + Sync + 'static,
    {
        self.push_node(Box::new(WaitForEvent::new(key)))
    }

    /// Appends a leaf that waits for the next event from any of several typed
    /// event queues.
    pub fn wait_for_any_event<T>(self, keys: Vec<EventKey<T>>) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Send + Sync + 'static,
    {
        self.push_node(Box::new(WaitForAnyEvent::new(keys)))
    }

    /// Appends a leaf that waits until the typed blackboard key changes.
    pub fn wait_for_key_change<T>(self, key: &Key<T>) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Send + Sync + 'static,
    {
        self.push_node(Box::new(WaitForKeyChange::new(key)))
    }

    /// Appends a leaf that pushes a value to a typed event queue.
    pub fn emit_event<T>(
        self,
        name: impl Into<String>,
        key: EventKey<T>,
        event: T,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(EmitEvent::new(name, key, event)))
    }

    /// Appends a leaf that pushes a cloned command to a typed blackboard
    /// command buffer.
    pub fn emit_command<C>(
        self,
        name: impl Into<String>,
        key: &Key<CommandBuffer<C>>,
        command: C,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        C: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(EmitCommand::new(name, key, command)))
    }

    /// Appends a leaf that generates a command from the context on every tick
    /// and pushes it to a typed blackboard command buffer.
    pub fn emit_command_with<C, F>(
        self,
        name: impl Into<String>,
        key: &Key<CommandBuffer<C>>,
        make: F,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        C: Send + Sync + 'static,
        F: for<'a> FnMut(&mut Context<'a, W>) -> C + Send + 'static,
    {
        self.push_node(Box::new(EmitCommandWith::new(name, key, make)))
    }

    /// Appends a leaf that publishes a value to a broadcast event channel.
    pub fn publish_broadcast_event<T>(
        self,
        name: impl Into<String>,
        key: BroadcastEventKey<T>,
        event: T,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(PublishBroadcastEvent::new(name, key, event)))
    }

    /// Appends a leaf that waits for the next event on a broadcast channel.
    pub fn wait_for_broadcast_event<T>(
        self,
        key: BroadcastEventKey<T>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(WaitForBroadcastEvent::new(key)))
    }

    /// Appends a leaf that waits for the next event on any of several broadcast
    /// channels.
    pub fn wait_for_any_broadcast_event<T>(
        self,
        keys: Vec<BroadcastEventKey<T>>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(WaitForAnyBroadcastEvent::new(keys)))
    }

    /// Appends a leaf that writes a fixed value to the blackboard on every
    /// tick.
    pub fn set_value<T>(
        self,
        name: impl Into<String>,
        key: &Key<T>,
        value: T,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.push_node(Box::new(SetValue::<W, T>::new(name, key, value)))
    }

    /// Appends a leaf that compares a typed blackboard value with a fixed
    /// value.
    ///
    /// Returns `Success` when the comparison holds and `Failure` when it does
    /// not or when the key is missing.
    pub fn compare<T>(
        self,
        name: impl Into<String>,
        key: &Key<T>,
        op: CompareOp,
        expected: T,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: PartialOrd + Send + Sync + 'static,
    {
        self.push_node(Box::new(Compare::new(name, key, op, expected)))
    }

    /// Appends a leaf that compares two typed blackboard keys.
    pub fn compare_keys<T>(
        self,
        name: impl Into<String>,
        left: &Key<T>,
        right: &Key<T>,
        op: CompareOp,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: PartialOrd + Send + Sync + 'static,
    {
        self.push_node(Box::new(CompareKeys::new(name, left, right, op)))
    }

    /// Appends a leaf that compiles a boolean expression against the context
    /// blackboard; evaluation errors count as `false`.
    pub fn expr_condition(
        self,
        name: impl Into<String>,
        expr: CompiledExpr,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Condition::new(
            name,
            move |ctx: &Context<'_, W>| {
                ctx.with_blackboard(|board| expr.eval_condition(board).unwrap_or(false))
            },
        )))
    }

    /// Appends a leaf that waits until an expression evaluates to `true`.
    pub fn expr_wait_until(
        self,
        name: impl Into<String>,
        expr: CompiledExpr,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(WaitUntil::new(
            name,
            move |ctx: &Context<'_, W>| {
                ctx.with_blackboard(|board| expr.eval_condition(board).unwrap_or(false))
            },
        )))
    }

    /// Appends a leaf that writes an expression result to a typed key.
    ///
    /// Type mismatches or non-assignable destination types are reported by
    /// [`BehaviorTreeBuilder::build`].
    pub fn expr_set_value<T>(
        self,
        name: impl Into<String>,
        key: &Key<T>,
        expr: CompiledExpr,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: ExprConvert + Send + Sync + 'static,
    {
        if !T::supports_set() {
            return self.push_node(Box::new(Noop::new())).set_error(Some(
                BuildError::ExpressionNotAssignable { key: key.name() },
            ));
        }
        if expr.result_type() != T::expr_type() {
            return self.push_node(Box::new(Noop::new())).set_error(Some(
                BuildError::ExpressionTypeMismatch {
                    expected: T::expr_type().as_str(),
                    found: expr.result_type().as_str(),
                },
            ));
        }
        match ExprSetValue::new(name, expr, key) {
            Ok(node) => self.push_node(Box::new(node)),
            Err(_) => self.push_node(Box::new(Noop::new())).set_error(Some(
                BuildError::ExpressionNotAssignable { key: key.name() },
            )),
        }
    }

    /// Appends a leaf that executes a compiled expression script.
    pub fn expr_script(
        self,
        name: impl Into<String>,
        script: CompiledScript,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(ExprScript::new(name, script)))
    }

    /// Runs the child only while an expression evaluates to `true`.
    pub fn expr_guard(
        self,
        expr: CompiledExpr,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(Guard::new(
                move |ctx: &Context<'_, W>| {
                    ctx.with_blackboard(|board| expr.eval_condition(board).unwrap_or(false))
                },
                child,
            ))
        })
    }

    /// Repeats the child while an expression evaluates to `true`.
    pub fn expr_while_do(
        self,
        expr: CompiledExpr,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(While::new(
                move |ctx: &Context<'_, W>| {
                    ctx.with_blackboard(|board| expr.eval_condition(board).unwrap_or(false))
                },
                child,
            ))
        })
    }

    /// Selects the then/else branch using an expression.
    pub fn expr_if_then_else(
        self,
        expr: CompiledExpr,
        then_branch: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
        else_branch: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.if_then_else(
            move |ctx: &Context<'_, W>| {
                ctx.with_blackboard(|board| expr.eval_condition(board).unwrap_or(false))
            },
            then_branch,
            else_branch,
        )
    }

    /// Appends a leaf that logs a message and returns `Success`.
    pub fn log(
        self,
        name: impl Into<String>,
        message: impl Into<String>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Log::new(name, message)))
    }

    /// Appends a leaf that logs a message at an explicit level.
    pub fn log_with_level(
        self,
        name: impl Into<String>,
        level: LogLevel,
        message: impl Into<String>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Log::new(name, message).with_level(level)))
    }

    /// Appends a leaf that always succeeds.
    pub fn succeed(self) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Succeed::new()))
    }

    /// Appends a leaf that always fails.
    pub fn fail(self) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Fail::new()))
    }

    /// Appends a leaf that always returns `Running`.
    pub fn always_running(self) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(AlwaysRunning::new()))
    }

    /// Appends a no-op leaf that always succeeds.
    pub fn noop(self) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(Noop::new()))
    }

    /// Appends a pre-built custom node or subtree.
    pub fn raw(self, node: BoxedNode<W>) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(node)
    }

    /// Assigns a stable identity to the most recently appended node.
    ///
    /// The identity is metadata only; it does not change tick behavior. It is
    /// preserved by [`crate::TreeDescription`] and is intended for snapshots,
    /// metrics, and tooling that must recognize a node across tree edits.
    ///
    /// ```
    /// use playact::{BehaviorTreeBuilder, Status};
    ///
    /// let tree = BehaviorTreeBuilder::<()>::new("demo")
    ///     .action("work", |_| Status::Success)
    ///     .id("worker")
    ///     .build()
    ///     .unwrap();
    ///
    /// assert_eq!(
    ///     tree.describe().id.as_ref().map(|id| id.as_str()),
    ///     Some("worker")
    /// );
    /// ```
    pub fn id(mut self, id: impl Into<NodeId>) -> Self {
        match self.frame.children.pop() {
            Some(node) => self
                .frame
                .children
                .push(Box::new(IdentifiedNode::new(id, node))),
            None if self.frame.error.is_none() => {
                self.frame.error = Some(BuildError::InvalidTree {
                    message: "id requires a preceding node",
                });
            }
            None => {}
        }
        self
    }

    /// Appends a freshly instantiated subtree from a subtree factory.
    pub fn subtree(self, factory: &SubtreeFactory<W>) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(factory.instantiate())
    }

    // ---------- Composites ----------

    /// Opens a memory sequence node.
    pub fn sequence<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(Sequence::new(children)))
            .set_error(error)
    }

    /// Opens a reactive sequence node.
    pub fn reactive_sequence<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(ReactiveSequence::new(children)))
            .set_error(error)
    }

    /// Opens a memory selector node.
    pub fn selector<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(Selector::new(children)))
            .set_error(error)
    }

    /// Opens a reactive selector node.
    pub fn reactive_selector<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(ReactiveSelector::new(children)))
            .set_error(error)
    }

    /// Opens a random selector node with memory.
    pub fn random_selector<S2>(
        self,
        seed: u64,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(RandomSelector::new(children, seed)))
            .set_error(error)
    }

    /// Appends a weighted random selector node.
    ///
    /// A builder closure cannot express per-child weights, so this takes
    /// pre-built [`WeightedChild`] values directly; when closure scoping is
    /// needed, build the node first and attach it with `.raw(...)`.
    pub fn weighted_random_selector(
        self,
        children: Vec<WeightedChild<W>>,
        seed: u64,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(WeightedRandomSelector::new(children, seed)))
    }

    /// Appends a simple parallel composite (main child + optional background).
    pub fn simple_parallel(
        self,
        main: BoxedNode<W>,
        background: Option<BoxedNode<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(SimpleParallel::new(main, background)))
    }

    /// Opens a random sequence node with memory.
    pub fn random_sequence<S2>(
        self,
        seed: u64,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(RandomSequence::new(children, seed)))
            .set_error(error)
    }

    /// Appends a weighted random sequence node.
    pub fn weighted_random_sequence(
        self,
        children: Vec<WeightedChild<W>>,
        seed: u64,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(WeightedRandomSequence::new(children, seed)))
    }

    /// Appends a utility selector node.
    ///
    /// Scoring closures cannot be expressed through a builder closure, so this
    /// takes pre-built [`UtilityChild`] values directly; when hysteresis is
    /// needed, build the node first and attach it with `.raw(...)`.
    pub fn utility_selector(
        self,
        children: Vec<UtilityChild<W>>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.push_node(Box::new(UtilitySelector::new(children)))
    }

    /// Opens a parallel node (aggregated within a single tick).
    pub fn parallel<S2>(
        self,
        success: Threshold,
        failure: Threshold,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, mut error) = branch.into_parts();
        let node = Parallel::new(children, success, failure);
        if error.is_none() {
            error = node.validate().err();
        }
        self.push_node(Box::new(node)).set_error(error)
    }

    /// Opens a parallel node that accumulates terminal statuses across ticks.
    pub fn mem_parallel<S2>(
        self,
        success: Threshold,
        failure: Threshold,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, mut error) = branch.into_parts();
        let node = MemParallel::new(children, success, failure);
        if error.is_none() {
            error = node.validate().err();
        }
        self.push_node(Box::new(node)).set_error(error)
    }

    /// Opens an if/then/else branch node; each branch must have exactly one
    /// child.
    pub fn if_then_else<F, T, E>(
        self,
        condition: F,
        then_branch: T,
        else_branch: E,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
        T: FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
        E: FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    {
        let then_branch = then_branch(BehaviorTreeBuilder::branch());
        let (then_child, mut error) = then_branch.into_single();
        let else_branch = else_branch(BehaviorTreeBuilder::branch());
        let (else_child, else_error) = else_branch.into_single();
        if error.is_none() {
            error = else_error;
        }

        let then_child = then_child.unwrap_or_else(|| {
            Box::new(Action::<W>::new("__invalid_then__", |_| Status::Failure)) as BoxedNode<W>
        });
        let else_child = else_child.unwrap_or_else(|| {
            Box::new(Action::<W>::new("__invalid_else__", |_| Status::Failure)) as BoxedNode<W>
        });

        self.push_node(Box::new(IfThenElse::new(condition, then_child, else_child)))
            .set_error(error)
    }

    /// Appends a switch node selecting among pre-built branches by a typed
    /// blackboard key.
    ///
    /// Duplicate branch values are reported as [`BuildError::DuplicateSwitchKey`].
    pub fn switch<K>(
        self,
        name: impl Into<String>,
        key: &Key<K>,
        branches: Vec<(K, BoxedNode<W>)>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        K: Clone + PartialEq + Send + Sync + 'static,
    {
        match Switch::try_new(name, key, branches) {
            Ok(node) => self.push_node(Box::new(node)),
            Err(error) => {
                let placeholder = Switch::new("Switch", key, Vec::new());
                self.push_node(Box::new(placeholder)).set_error(Some(error))
            }
        }
    }

    /// Like [`BehaviorTreeBuilder::switch`], with a default branch.
    pub fn switch_with_default<K>(
        self,
        name: impl Into<String>,
        key: &Key<K>,
        branches: Vec<(K, BoxedNode<W>)>,
        default: BoxedNode<W>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        K: Clone + PartialEq + Send + Sync + 'static,
    {
        match Switch::try_new(name, key, branches) {
            Ok(node) => self.push_node(Box::new(node.with_default(default))),
            Err(error) => {
                let placeholder = Switch::new("Switch", key, Vec::new());
                self.push_node(Box::new(placeholder)).set_error(Some(error))
            }
        }
    }

    /// Opens an `After` node: children tick in parallel but must succeed in
    /// child order.
    pub fn after<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(After::new(children)))
            .set_error(error)
    }

    /// Opens a race node: the first child to return a terminal status wins.
    pub fn race<S2>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, S2>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        S2: BuilderState,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (children, error) = branch.into_parts();
        self.push_node(Box::new(Race::new(children)))
            .set_error(error)
    }

    // ---------- Decorators ----------

    fn decorator<M>(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
        make: M,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        M: FnOnce(BoxedNode<W>) -> BoxedNode<W>,
    {
        let branch = f(BehaviorTreeBuilder::branch());
        let (child, mut error) = branch.into_single();

        let node = match child {
            Some(child) => make(child),
            None => {
                if error.is_none() {
                    error = Some(BuildError::InvalidTree {
                        message: "decorator requires one child",
                    });
                }
                Box::new(Action::<W>::new("__invalid_decorator__", |_| {
                    Status::Failure
                }))
            }
        };

        self.push_node(node).set_error(error)
    }

    /// Inverts the result.
    pub fn inverter(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(Inverter::new(child)))
    }

    /// Always ends in success.
    pub fn always_succeed(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(AlwaysSucceed::new(child)))
    }

    /// Always ends in failure.
    pub fn always_fail(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(AlwaysFail::new(child)))
    }

    /// Repeats on success `times` times.
    pub fn repeat(
        self,
        times: core::num::NonZeroUsize,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Repeat::new(times, child)))
    }

    /// Retries on failure up to `max_attempts` times, one attempt per tick.
    pub fn retry(
        self,
        max_attempts: core::num::NonZeroUsize,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Retry::new(max_attempts, child)))
    }

    /// Runs until success.
    pub fn until_success(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(UntilSuccess::new(child)))
    }

    /// Runs until failure.
    pub fn until_failure(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(UntilFailure::new(child)))
    }

    /// Conditional guard; ticks the child only when the condition holds.
    pub fn guard<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.decorator(f, move |child| Box::new(Guard::new(condition, child)))
    }

    /// Wraps the child with BehaviorTree.CPP-style preconditions; see
    /// [`Preconditions`].
    pub fn precondition(
        self,
        preconditions: Preconditions<W>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(PreconditionedNode::new(preconditions, child))
        })
    }

    /// Returns `Failure` before ticking the child when the condition holds.
    pub fn failure_if<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.precondition(Preconditions::new().failure_if(condition), f)
    }

    /// Returns `Success` before ticking the child when the condition holds.
    pub fn success_if<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.precondition(Preconditions::new().success_if(condition), f)
    }

    /// Returns `Skipped` before ticking the child when the condition holds.
    pub fn skip_if<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.precondition(Preconditions::new().skip_if(condition), f)
    }

    /// Skips while the condition is false, aborting a running child if it turns
    /// false mid-activation.
    pub fn while_true<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.precondition(Preconditions::new().while_true(condition), f)
    }

    /// Returns `Skipped` before ticking the child when the condition is false.
    pub fn only_if<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.precondition(Preconditions::new().only_if(condition), f)
    }

    /// Runs an `on_start` hook before the first child tick of each activation.
    pub fn on_start<F>(
        self,
        hook: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        self.precondition(Preconditions::new().on_start(hook), f)
    }

    /// Runs the child with a deterministic probability.
    pub fn probability(
        self,
        chance: f64,
        seed: u64,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(Probability::new(chance, seed, child))
        })
    }

    /// Repeats the child while the condition holds.
    pub fn while_do<F>(
        self,
        condition: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.decorator(f, move |child| Box::new(While::new(condition, child)))
    }

    /// Cooldown after success.
    pub fn cooldown(
        self,
        duration: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Cooldown::new(duration, child)))
    }

    /// Cooldown after failure.
    pub fn cooldown_on_failure(
        self,
        duration: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(Cooldown::new(duration, child).with_trigger(CooldownTrigger::Failure))
        })
    }

    /// Cooldown after any terminal status, whether success or failure.
    pub fn cooldown_on_any(
        self,
        duration: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(Cooldown::new(duration, child).with_trigger(CooldownTrigger::Any))
        })
    }

    /// Cooldown after the configured trigger status.
    pub fn cooldown_with_trigger(
        self,
        duration: Duration,
        trigger: CooldownTrigger,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(Cooldown::new(duration, child).with_trigger(trigger))
        })
    }

    /// Runs an entry action before the wrapped child's first tick in each
    /// activation; see [`EntryAction`].
    pub fn entry_action<F>(
        self,
        entry: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        self.decorator(f, move |child| Box::new(EntryAction::new(entry, child)))
    }

    /// Runs an exit action when the wrapped child terminates or is aborted; see
    /// [`ExitAction`].
    pub fn exit_action<F>(
        self,
        exit: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        self.decorator(f, move |child| Box::new(ExitAction::new(exit, child)))
    }

    /// Remaps each child status through the given success/failure/running
    /// table; skipped results pass through unchanged; see [`StatusMap`].
    pub fn status_map(
        self,
        success: Status,
        failure: Status,
        running: Status,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(
                StatusMap::new(child)
                    .map_success(success)
                    .map_failure(failure)
                    .map_running(running),
            )
        })
    }

    /// Remaps every child status, including `Skipped`; see [`StatusMap`].
    pub fn status_map_with_skipped(
        self,
        success: Status,
        failure: Status,
        running: Status,
        skipped: Status,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(
                StatusMap::new(child)
                    .map_success(success)
                    .map_failure(failure)
                    .map_running(running)
                    .map_skipped(skipped),
            )
        })
    }

    /// Enforces a timeout on the running child.
    pub fn timeout(
        self,
        duration: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Timeout::new(duration, child)))
    }

    /// Limits the number of runs.
    pub fn limiter(
        self,
        max: core::num::NonZeroUsize,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Limiter::new(max, child)))
    }

    /// Rate-limits within a time window.
    pub fn throttle(
        self,
        window: Duration,
        max: core::num::NonZeroUsize,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Throttle::new(window, max, child)))
    }

    /// Aborts the running child when a predicate value changes; see
    /// [`OnConditionChange`].
    pub fn on_condition_change<F>(
        self,
        predicate: F,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.decorator(f, move |child| {
            Box::new(OnConditionChange::new(predicate, child))
        })
    }

    /// Aborts the running child when an event queue receives an event.
    pub fn on_event<T>(
        self,
        key: EventKey<T>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Send + Sync + 'static,
    {
        self.decorator(f, move |child| Box::new(OnEvent::new(key, child)))
    }

    /// Aborts the running child when a broadcast event arrives.
    pub fn on_broadcast_event<T>(
        self,
        key: BroadcastEventKey<T>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.decorator(f, move |child| Box::new(OnBroadcastEvent::new(key, child)))
    }

    /// Aborts the running child when an event arrives on any of several
    /// broadcast channels.
    pub fn on_any_broadcast_event<T>(
        self,
        keys: Vec<BroadcastEventKey<T>>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Clone + Send + Sync + 'static,
    {
        self.decorator(f, move |child| {
            Box::new(OnAnyBroadcastEvent::new(keys, child))
        })
    }

    /// Delays the first tick of the child by a virtual-time duration.
    pub fn delay(
        self,
        duration: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| Box::new(Delay::new(duration, child)))
    }

    /// Retries failed children with exponential virtual-time backoff.
    pub fn retry_backoff(
        self,
        max_attempts: core::num::NonZeroUsize,
        initial_delay: Duration,
        max_delay: Duration,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            Box::new(RetryBackoff::new(
                max_attempts,
                initial_delay,
                max_delay,
                child,
            ))
        })
    }

    /// Runs the child once and caches its terminal status until reset.
    pub fn run_once(
        self,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, |child| Box::new(RunOnce::new(child)))
    }

    /// Aborts the running child when `key` changes; see [`OnChange`].
    pub fn on_change<T>(
        self,
        key: &Key<T>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next>
    where
        T: Send + Sync + 'static,
    {
        let key = *key;
        self.decorator(f, move |child| {
            Box::new(OnChange::new("OnChange", &key, child))
        })
    }

    /// Wraps a subtree in a contract: required keys must exist before each
    /// activation, and provided keys are cleared on activation/abort.
    pub fn contract<const N: usize, const M: usize>(
        self,
        name: impl Into<String>,
        required: [&'static dyn KeySpec; N],
        provided: [&'static dyn KeySpec; M],
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            let mut node = SubtreeContract::new(name, child);
            for key in required {
                node = node.require(key);
            }
            for key in provided {
                node = node.provide(key);
            }
            Box::new(node)
        })
    }

    /// Wraps a child branch and assigns it a stable [`NodeId`].
    pub fn identified(
        self,
        id: impl Into<NodeId>,
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        let id = id.into();
        self.decorator(f, move |child| Box::new(IdentifiedNode::new(id, child)))
    }

    /// Wraps a subtree in a private blackboard.
    ///
    /// `inputs` are copied from the parent when the subtree activates; `outputs`
    /// are copied back when it terminates. Undeclared keys stay private.
    pub fn scoped<const N: usize, const M: usize>(
        self,
        name: impl Into<String>,
        inputs: [&'static dyn ScopedKeySpec; N],
        outputs: [&'static dyn ScopedKeySpec; M],
        f: impl FnOnce(BranchBuilder<W, Empty>) -> BranchBuilder<W, One>,
    ) -> BehaviorTreeBuilder<W, S::Next> {
        self.decorator(f, move |child| {
            let mut node = ScopedSubtree::new(name, child);
            for key in inputs {
                node = node.input(key);
            }
            for key in outputs {
                node = node.output(key);
            }
            Box::new(node)
        })
    }
}

impl<W: 'static> BehaviorTreeBuilder<W, One> {
    /// Builds the behavior tree.
    ///
    /// Duplicate stable [`NodeId`] values in the root subtree are rejected.
    pub fn build(mut self) -> Result<BehaviorTree<W>, BuildError> {
        if let Some(error) = self.frame.error {
            return Err(error);
        }

        let root = match self.frame.children.pop() {
            Some(root) => root,
            None => {
                return Err(BuildError::InvalidTree {
                    message: "empty behavior tree",
                });
            }
        };

        if !self.frame.children.is_empty() {
            return Err(BuildError::InvalidTree {
                message: "behavior tree must have exactly one root node",
            });
        }

        let name = self
            .tree_name
            .take()
            .unwrap_or_else(|| String::from("BehaviorTree"));
        let tree = BehaviorTree::new(root).with_name(name);

        if let Some((id, path)) = tree.duplicate_node_id_path() {
            return Err(BuildError::DuplicateNodeId { id, path });
        }

        Ok(tree)
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroUsize;
    use core::time::Duration;

    use crate::async_action::AsyncTask;
    use crate::leaf::Action;
    use crate::subtree::SubtreeFactory;
    use crate::time::Time;

    use super::*;

    struct ImmediateTask;

    impl AsyncTask for ImmediateTask {
        fn poll(&mut self) -> Status {
            Status::Success
        }

        fn cancel(&mut self) {}
    }

    static SCOPE_INPUT: Key<u32> = Key::new("test.builder.scope.input");
    static SCOPE_OUTPUT: Key<u32> = Key::new("test.builder.scope.output");
    static SCOPE_PRIVATE: Key<u32> = Key::new("test.builder.scope.private");

    #[test]
    fn scoped_builder_isolates_blackboard() {
        let mut tree = BehaviorTreeBuilder::<()>::new("scope")
            .scoped("skill", [&SCOPE_INPUT], [&SCOPE_OUTPUT], |b| {
                b.action("work", |ctx| {
                    let input = ctx.blackboard_ref().get(&SCOPE_INPUT).copied().unwrap_or(0);
                    ctx.blackboard().set(&SCOPE_OUTPUT, input * 2);
                    ctx.blackboard().set(&SCOPE_PRIVATE, 1_u32);
                    Status::Success
                })
            })
            .build()
            .expect("tree");

        tree.blackboard_mut().set(&SCOPE_INPUT, 4_u32);
        tree.blackboard_mut().set(&SCOPE_OUTPUT, 99_u32);
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&SCOPE_INPUT), Some(&4));
        assert_eq!(tree.blackboard().get(&SCOPE_OUTPUT), Some(&8));
        assert_eq!(tree.blackboard().get(&SCOPE_PRIVATE), None);
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let error = BehaviorTreeBuilder::<()>::new("duplicate")
            .selector(|b| {
                b.action("first", |_| Status::Success)
                    .id("same")
                    .action("second", |_| Status::Success)
                    .id("same")
            })
            .build()
            .err()
            .expect("duplicate ids");

        let expected_path = crate::tree::NodePath::root().with_child(1);
        assert!(matches!(
            error,
            BuildError::DuplicateNodeId { id, path }
                if id == NodeId::new("same") && path == expected_path
        ));
    }

    #[test]
    fn builds_nested_tree() {
        let mut tree = BehaviorTreeBuilder::<()>::new("demo")
            .reactive_selector(|b| {
                b.sequence(|b| {
                    b.condition("ready", |_| true)
                        .action("work", |_| Status::Success)
                })
                .action("idle", |_| Status::Running)
            })
            .build()
            .expect("tree should build");

        let mut world = ();
        assert_eq!(tree.name(), "demo");
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn decorators_accept_single_child() {
        let mut tree = BehaviorTreeBuilder::<()>::new("decorated")
            .cooldown(Duration::from_millis(100), |b| {
                b.action("work", |_| Status::Success)
            })
            .build()
            .expect("tree should build");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(50, 50)),
            Status::Failure
        );
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(150, 50)),
            Status::Success
        );
    }

    #[test]
    fn guard_builds() {
        let mut tree = BehaviorTreeBuilder::<bool>::new("guard")
            .guard(
                |ctx: &Context<'_, bool>| *ctx.world_ref(),
                |b| b.action("work", |_| Status::Success),
            )
            .build()
            .expect("tree");

        let mut world = false;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Failure);
        world = true;
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(16, 16)),
            Status::Success
        );
    }

    #[test]
    fn if_then_else_builds_both_branches() {
        let mut tree = BehaviorTreeBuilder::<bool>::new("branch")
            .if_then_else(
                |ctx: &Context<'_, bool>| *ctx.world_ref(),
                |b| b.action("then", |_| Status::Success),
                |b| b.action("else", |_| Status::Success),
            )
            .build()
            .expect("tree");

        let mut world = true;
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        world = false;
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(16, 16)),
            Status::Success
        );
    }

    #[test]
    fn invalid_parallel_threshold_is_reported_at_build() {
        let result = BehaviorTreeBuilder::<()>::new("bad")
            .parallel(
                Threshold::AtLeast(NonZeroUsize::new(2).unwrap()),
                Threshold::Any,
                |b| b.action("only", |_| Status::Success),
            )
            .build();

        match result {
            Err(BuildError::InvalidSuccessThreshold { at_least, children }) => {
                assert_eq!(at_least.get(), 2);
                assert_eq!(children, 1);
            }
            _ => panic!("expected invalid success threshold"),
        }
    }

    #[test]
    fn mem_parallel_builds() {
        let mut tree = BehaviorTreeBuilder::<()>::new("mem_parallel")
            .mem_parallel(Threshold::All, Threshold::Any, |b| {
                b.action("only", |_| Status::Success)
            })
            .build()
            .expect("mem parallel tree");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn async_action_builds() {
        let mut tree = BehaviorTreeBuilder::<()>::new("async")
            .async_action("now", |_| Box::new(ImmediateTask) as Box<dyn AsyncTask>)
            .build()
            .expect("async action tree");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn subtree_factory_builds_fresh_instances() {
        let factory = SubtreeFactory::<()>::new(|| {
            Box::new(Action::<()>::new("leaf", |_| Status::Success)) as BoxedNode<()>
        });

        let mut tree = BehaviorTreeBuilder::<()>::new("subtree")
            .sequence(|b| b.subtree(&factory).subtree(&factory))
            .build()
            .expect("subtree tree");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn random_selector_builds() {
        let mut tree = BehaviorTreeBuilder::<()>::new("random")
            .random_selector(7, |b| b.action("only", |_| Status::Success))
            .build()
            .expect("random selector tree");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }

    #[test]
    fn empty_composite_is_allowed() {
        let mut tree = BehaviorTreeBuilder::<()>::new("empty")
            .sequence(|b| b)
            .build()
            .expect("empty sequence is valid");

        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    }
}
