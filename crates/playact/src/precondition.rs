//! Node preconditions aligned with BehaviorTree.CPP 4.x semantics.
//!
//! Preconditions are evaluated in this order before a node starts its
//! activation:
//!
//! `failure_if` → `success_if` → `skip_if` → `while_true` → `only_if` →
//! `on_start`.
//!
//! `while_true` is also evaluated while the wrapped child is `Running` or an
//! `on_start` hook is retrying; when it becomes false the running child or hook
//! is aborted and the node returns [`Status::Skipped`]. All other preconditions
//! are evaluated only when the node is idle or skipped.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::context::Context;
#[cfg(feature = "config")]
use crate::expr::CompiledExpr;
use crate::node::{BoxedNode, Kind, Node};
use crate::snapshot::state;
use crate::status::Status;
use crate::trace::AbortReason;
#[cfg(feature = "config")]
use crate::trace::PRECONDITION_HOOK_PATH_INDEX;

type PredicateFn<W> = Box<dyn for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static>;
type OnStartFn<W> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static>;

pub(crate) enum Predicate<W> {
    Closure(PredicateFn<W>),
    #[cfg(feature = "config")]
    Compiled(CompiledExpr),
}

enum OnStart<W> {
    Closure(OnStartFn<W>),
    #[cfg(feature = "config")]
    Node(BoxedNode<W>),
}

impl<W> OnStart<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        match self {
            Self::Closure(hook) => hook(ctx),
            #[cfg(feature = "config")]
            Self::Node(node) => ctx.tick_hook(PRECONDITION_HOOK_PATH_INDEX, node),
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>, reason: AbortReason) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            ctx.abort_hook(PRECONDITION_HOOK_PATH_INDEX, node, reason);
        }
        #[cfg(not(feature = "config"))]
        let _ = (ctx, reason);
    }

    fn reset(&mut self) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            node.reset();
        }
    }

    fn normalize_time(&mut self, now: crate::time::Time) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            crate::tree::normalize_time_tree(node, now);
        }
        #[cfg(not(feature = "config"))]
        let _ = now;
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            crate::tree::abort_terminal_children(node, ctx);
        }
        #[cfg(not(feature = "config"))]
        let _ = ctx;
    }

    fn reseed(&mut self, seed: u64) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            node.reseed(seed);
        }
        #[cfg(not(feature = "config"))]
        let _ = seed;
    }

    fn reseed_self(&mut self, seed: u64) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            node.reseed_self(seed);
        }
        #[cfg(not(feature = "config"))]
        let _ = seed;
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        match self {
            Self::Closure(_) => None,
            #[cfg(feature = "config")]
            Self::Node(node) => node.save_state(),
        }
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        match self {
            Self::Closure(_) => bytes.is_empty(),
            #[cfg(feature = "config")]
            Self::Node(node) => node.load_state(bytes),
        }
    }
}

/// Preconditions attached to a node; see [`PreconditionedNode`].
pub struct Preconditions<W> {
    failure_if: Option<Predicate<W>>,
    success_if: Option<Predicate<W>>,
    skip_if: Option<Predicate<W>>,
    while_true: Option<Predicate<W>>,
    only_if: Option<Predicate<W>>,
    on_start: Option<OnStart<W>>,
}

impl<W: 'static> Default for Preconditions<W> {
    fn default() -> Self {
        Self::new()
    }
}

impl<W: 'static> Preconditions<W> {
    /// Creates an empty precondition set.
    #[must_use]
    pub fn new() -> Self {
        Self {
            failure_if: None,
            success_if: None,
            skip_if: None,
            while_true: None,
            only_if: None,
            on_start: None,
        }
    }

    /// Returns `Failure` immediately when `predicate` holds.
    #[must_use]
    pub fn failure_if<F>(mut self, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.failure_if = Some(Predicate::Closure(Box::new(predicate)));
        self
    }

    /// Returns `Success` immediately when `predicate` holds.
    #[must_use]
    pub fn success_if<F>(mut self, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.success_if = Some(Predicate::Closure(Box::new(predicate)));
        self
    }

    /// Returns `Skipped` immediately when `predicate` holds.
    #[must_use]
    pub fn skip_if<F>(mut self, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.skip_if = Some(Predicate::Closure(Box::new(predicate)));
        self
    }

    /// Returns `Skipped` when `predicate` is false before starting and aborts a
    /// running child with `Skipped` when it turns false while running.
    #[must_use]
    pub fn while_true<F>(mut self, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.while_true = Some(Predicate::Closure(Box::new(predicate)));
        self
    }

    /// Returns `Skipped` immediately when `predicate` is false.
    #[must_use]
    pub fn only_if<F>(mut self, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        self.only_if = Some(Predicate::Closure(Box::new(predicate)));
        self
    }

    /// Runs `hook` before the first child tick of each activation.
    ///
    /// `Success` proceeds to the child, `Running` retries the hook on the next
    /// tick, and `Failure`/`Skipped` end the activation without ticking the
    /// child.
    #[must_use]
    pub fn on_start<F>(mut self, hook: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        self.on_start = Some(OnStart::Closure(Box::new(hook)));
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn failure_if_predicate(mut self, predicate: Predicate<W>) -> Self {
        self.failure_if = Some(predicate);
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn success_if_predicate(mut self, predicate: Predicate<W>) -> Self {
        self.success_if = Some(predicate);
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn skip_if_predicate(mut self, predicate: Predicate<W>) -> Self {
        self.skip_if = Some(predicate);
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn while_true_predicate(mut self, predicate: Predicate<W>) -> Self {
        self.while_true = Some(predicate);
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn only_if_predicate(mut self, predicate: Predicate<W>) -> Self {
        self.only_if = Some(predicate);
        self
    }

    #[cfg(feature = "config")]
    pub(crate) fn on_start_node(mut self, node: BoxedNode<W>) -> Self {
        self.on_start = Some(OnStart::Node(node));
        self
    }

    fn labels(&self) -> String {
        let mut labels = String::new();
        let entries = [
            (self.failure_if.is_some(), "failure_if"),
            (self.success_if.is_some(), "success_if"),
            (self.skip_if.is_some(), "skip_if"),
            (self.while_true.is_some(), "while_true"),
            (self.only_if.is_some(), "only_if"),
            (self.on_start.is_some(), "on_start"),
        ];
        for (present, label) in entries {
            if present {
                if !labels.is_empty() {
                    labels.push(',');
                }
                labels.push_str(label);
            }
        }
        labels
    }
}

fn evaluate<W>(
    predicate: &mut Predicate<W>,
    ctx: &mut Context<'_, W>,
    name: &str,
    kind: Kind,
) -> Result<bool, Status> {
    #[cfg(not(feature = "config"))]
    let _ = (name, kind);
    match predicate {
        Predicate::Closure(predicate) => Ok(predicate(ctx)),
        #[cfg(feature = "config")]
        Predicate::Compiled(expr) => {
            match ctx.with_blackboard(|board| expr.eval_condition(board)) {
                Ok(value) => Ok(value),
                Err(error) => {
                    ctx.report_error(name, kind, error);
                    Err(Status::Failure)
                }
            }
        }
    }
}

fn gate<W>(
    predicate: &mut Option<Predicate<W>>,
    ctx: &mut Context<'_, W>,
    name: &str,
    kind: Kind,
    triggers_on: bool,
    result: Status,
) -> Option<Status> {
    let predicate = predicate.as_mut()?;
    match evaluate(predicate, ctx, name, kind) {
        Ok(value) if value == triggers_on => Some(result),
        Ok(_) => None,
        Err(status) => Some(status),
    }
}

/// Wraps a node with BehaviorTree.CPP-style preconditions.
///
/// The wrapper is transparent to `describe()`, tracing paths, children, and
/// identity: it delegates the inner node's name, kind, identity, and children
/// while evaluating preconditions before delegating `tick()`. Snapshots also
/// include the wrapper's activation flags, so restoring requires the same
/// preconditioned wrapper structure; wrapped and unwrapped snapshots are not
/// interchangeable.
pub struct PreconditionedNode<W> {
    name: Option<String>,
    preconditions: Preconditions<W>,
    child: BoxedNode<W>,
    running: bool,
    hook_active: bool,
}

impl<W: 'static> PreconditionedNode<W> {
    /// Wraps `child` with `preconditions`.
    #[must_use]
    pub fn new(preconditions: Preconditions<W>, child: BoxedNode<W>) -> Self {
        Self {
            name: None,
            preconditions,
            child,
            running: false,
            hook_active: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    fn node_name(&self) -> String {
        match &self.name {
            Some(name) => name.clone(),
            None => String::from(self.child.name()),
        }
    }

    fn abort_running_child(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_current(&mut self.child, AbortReason::Precondition);
        self.running = false;
    }

    fn abort_hook_active(&mut self, ctx: &mut Context<'_, W>, reason: AbortReason) {
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.abort(ctx, reason);
            hook.reset();
        }
        self.hook_active = false;
    }

    fn encode_state(&self, child_state: Option<Vec<u8>>) -> Vec<u8> {
        let hook_state = self
            .preconditions
            .on_start
            .as_ref()
            .and_then(OnStart::save_state);
        state::encode(&(self.running, self.hook_active, child_state, hook_state))
    }

    fn load_state_with(
        &mut self,
        bytes: &[u8],
        load_child: impl FnOnce(&mut BoxedNode<W>, &[u8]) -> bool,
    ) -> bool {
        let Some((running, hook_active, child_state, hook_state)) =
            state::decode::<(bool, bool, Option<Vec<u8>>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if running && hook_active {
            return false;
        }
        if self.preconditions.on_start.is_none() && (hook_active || hook_state.is_some()) {
            return false;
        }
        if let Some(child_state) = child_state
            && !load_child(&mut self.child, &child_state)
        {
            return false;
        }
        if let Some(hook_state) = hook_state {
            let Some(hook) = self.preconditions.on_start.as_mut() else {
                return false;
            };
            if !hook.load_state(&hook_state) {
                return false;
            }
        }
        self.running = running;
        self.hook_active = hook_active;
        true
    }
}

impl<W: 'static> Node<W> for PreconditionedNode<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let name = self.node_name();
        let kind = self.child.kind();

        if self.running {
            if let Some(status) = gate(
                &mut self.preconditions.while_true,
                ctx,
                &name,
                kind,
                false,
                Status::Skipped,
            ) {
                self.abort_running_child(ctx);
                return status;
            }
        } else if self.hook_active {
            if let Some(status) = gate(
                &mut self.preconditions.while_true,
                ctx,
                &name,
                kind,
                false,
                Status::Skipped,
            ) {
                self.abort_hook_active(ctx, AbortReason::Precondition);
                return status;
            }
        } else {
            if let Some(status) = gate(
                &mut self.preconditions.failure_if,
                ctx,
                &name,
                kind,
                true,
                Status::Failure,
            ) {
                return status;
            }
            if let Some(status) = gate(
                &mut self.preconditions.success_if,
                ctx,
                &name,
                kind,
                true,
                Status::Success,
            ) {
                return status;
            }
            if let Some(status) = gate(
                &mut self.preconditions.skip_if,
                ctx,
                &name,
                kind,
                true,
                Status::Skipped,
            ) {
                return status;
            }
            if let Some(status) = gate(
                &mut self.preconditions.while_true,
                ctx,
                &name,
                kind,
                false,
                Status::Skipped,
            ) {
                return status;
            }
            if let Some(status) = gate(
                &mut self.preconditions.only_if,
                ctx,
                &name,
                kind,
                false,
                Status::Skipped,
            ) {
                return status;
            }
        }

        if !self.running
            && let Some(hook) = self.preconditions.on_start.as_mut()
        {
            match hook.tick(ctx) {
                Status::Success => {
                    hook.reset();
                    self.hook_active = false;
                }
                Status::Running => {
                    self.hook_active = true;
                    return Status::Running;
                }
                status => {
                    hook.reset();
                    self.hook_active = false;
                    return status;
                }
            }
        }

        let status = self.child.tick(ctx);
        self.running = status.is_running();
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.running {
            self.child.abort(ctx);
            self.child.reset();
            self.running = false;
        }
        if self.hook_active {
            self.abort_hook_active(ctx, AbortReason::Preempted);
        }
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        self.child.abort_terminal(ctx);
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.abort_terminal(ctx);
        }
    }

    fn normalize_time(&mut self, now: crate::time::Time) {
        self.child.normalize_time(now);
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.normalize_time(now);
        }
    }

    fn reset(&mut self) {
        self.running = false;
        self.hook_active = false;
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.reset();
        }
        self.child.reset();
    }

    fn reseed(&mut self, seed: u64) {
        self.child.reseed(seed);
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.reseed(crate::random::derive_seed(
                seed,
                crate::trace::PRECONDITION_HOOK_PATH_INDEX as u64,
            ));
        }
    }

    fn reseed_self(&mut self, seed: u64) {
        self.child.reseed_self(seed);
        if let Some(hook) = self.preconditions.on_start.as_mut() {
            hook.reseed_self(seed);
        }
    }

    fn name(&self) -> &str {
        match &self.name {
            Some(name) => name,
            None => self.child.name(),
        }
    }

    fn kind(&self) -> Kind {
        self.child.kind()
    }

    fn id(&self) -> Option<&crate::node::NodeId> {
        self.child.id()
    }

    fn children(&self) -> &[BoxedNode<W>] {
        self.child.children()
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        self.child.children_mut()
    }

    fn details(&self) -> Vec<(String, String)> {
        let mut details = self.child.details();
        let labels = self.preconditions.labels();
        if !labels.is_empty() {
            details.push((String::from("preconditions"), labels));
        }
        details
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(self.encode_state(self.child.save_own_state()))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        self.load_state_with(bytes, |child, state| child.load_own_state(state))
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(self.encode_state(self.child.save_state()))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        self.load_state_with(bytes, |child, state| child.load_state(state))
    }
}

#[cfg(all(test, feature = "config"))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct HookProbe {
        normalized: Arc<AtomicU32>,
        reseeded: Arc<AtomicU32>,
        terminal: Arc<AtomicU32>,
    }

    impl Node<()> for HookProbe {
        fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
            Status::Success
        }

        fn abort_terminal(&mut self, _ctx: &mut Context<'_, ()>) {
            self.terminal.fetch_add(1, Ordering::Relaxed);
        }

        fn normalize_time(&mut self, _now: crate::time::Time) {
            self.normalized.fetch_add(1, Ordering::Relaxed);
        }

        fn reseed(&mut self, _seed: u64) {
            self.reseeded.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn hidden_on_start_node_forwards_tree_operations() {
        let normalized = Arc::new(AtomicU32::new(0));
        let reseeded = Arc::new(AtomicU32::new(0));
        let terminal = Arc::new(AtomicU32::new(0));
        let preconditions = Preconditions::<()>::new().on_start_node(Box::new(HookProbe {
            normalized: Arc::clone(&normalized),
            reseeded: Arc::clone(&reseeded),
            terminal: Arc::clone(&terminal),
        }));
        let mut node = PreconditionedNode::new(
            preconditions,
            Box::new(crate::leaf::Action::new("child", |_| Status::Success)),
        );
        node.normalize_time(crate::time::Time::from_millis(5, 5));
        node.reseed(7);

        let mut world = ();
        let mut board = crate::blackboard::Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, crate::time::Time::ZERO);
        node.abort_terminal(&mut ctx);

        assert_eq!(normalized.load(Ordering::Relaxed), 1);
        assert_eq!(reseeded.load(Ordering::Relaxed), 1);
        assert_eq!(terminal.load(Ordering::Relaxed), 1);
    }
}
