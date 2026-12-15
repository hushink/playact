//! Node preconditions aligned with BehaviorTree.CPP 4.x semantics.
//!
//! Preconditions are evaluated in this order before a node starts its
//! activation:
//!
//! `failure_if` → `success_if` → `skip_if` → `while_true` → `only_if` →
//! `on_start`.
//!
//! `while_true` is also evaluated while the wrapped child is `Running`; when it
//! becomes false the child is aborted and the node returns [`Status::Skipped`].
//! All other preconditions are evaluated only when the node is idle or skipped.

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
            Self::Node(node) => node.tick(ctx),
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            node.abort(ctx);
        }
        #[cfg(not(feature = "config"))]
        let _ = ctx;
    }

    fn reset(&mut self) {
        #[cfg(feature = "config")]
        if let Self::Node(node) = self {
            node.reset();
        }
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        match self {
            Self::Closure(_) => None,
            #[cfg(feature = "config")]
            Self::Node(node) => node.save_own_state(),
        }
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        match self {
            Self::Closure(_) => bytes.is_empty(),
            #[cfg(feature = "config")]
            Self::Node(node) => node.load_own_state(bytes),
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
    _name: &str,
    _kind: Kind,
) -> Result<bool, Status> {
    match predicate {
        Predicate::Closure(predicate) => Ok(predicate(ctx)),
        #[cfg(feature = "config")]
        Predicate::Compiled(expr) => {
            match ctx.with_blackboard(|board| expr.eval_condition(board)) {
                Ok(value) => Ok(value),
                Err(error) => {
                    ctx.report_error(_name, _kind, error);
                    Err(Status::Failure)
                }
            }
        }
    }
}

/// Wraps a node with BehaviorTree.CPP-style preconditions.
///
/// The wrapper is transparent to `describe()`, tracing paths, children, and
/// snapshots: it delegates the inner node's name, kind, identity, children, and
/// state while evaluating preconditions before delegating `tick()`.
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
}

impl<W: 'static> Node<W> for PreconditionedNode<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let name = self.node_name();
        let kind = self.child.kind();

        if self.running {
            if let Some(predicate) = self.preconditions.while_true.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.abort_running_child(ctx);
                        return Status::Skipped;
                    }
                    Err(status) => {
                        self.abort_running_child(ctx);
                        return status;
                    }
                }
            }
        } else if !self.hook_active {
            if let Some(predicate) = self.preconditions.failure_if.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => return Status::Failure,
                    Ok(false) => {}
                    Err(status) => return status,
                }
            }
            if let Some(predicate) = self.preconditions.success_if.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => return Status::Success,
                    Ok(false) => {}
                    Err(status) => return status,
                }
            }
            if let Some(predicate) = self.preconditions.skip_if.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => return Status::Skipped,
                    Ok(false) => {}
                    Err(status) => return status,
                }
            }
            if let Some(predicate) = self.preconditions.while_true.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => {}
                    Ok(false) => return Status::Skipped,
                    Err(status) => return status,
                }
            }
            if let Some(predicate) = self.preconditions.only_if.as_mut() {
                match evaluate(predicate, ctx, &name, kind) {
                    Ok(true) => {}
                    Ok(false) => return Status::Skipped,
                    Err(status) => return status,
                }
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
            if let Some(hook) = self.preconditions.on_start.as_mut() {
                hook.abort(ctx);
                hook.reset();
            }
            self.hook_active = false;
        }
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        self.child.abort_terminal(ctx);
    }

    fn normalize_time(&mut self, now: crate::time::Time) {
        self.child.normalize_time(now);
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
    }

    fn reseed_self(&mut self, seed: u64) {
        self.child.reseed_self(seed);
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
        let hook_state = self
            .preconditions
            .on_start
            .as_ref()
            .and_then(OnStart::save_own_state);
        Some(state::encode(&(
            self.running,
            self.hook_active,
            self.child.save_own_state(),
            hook_state,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((running, hook_active, child_state, hook_state)) =
            state::decode::<(bool, bool, Option<Vec<u8>>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if running && hook_active {
            return false;
        }
        if hook_active && self.preconditions.on_start.is_none() {
            return false;
        }
        if let Some(child_state) = child_state
            && !self.child.load_own_state(&child_state)
        {
            return false;
        }
        if let Some(hook_state) = hook_state {
            let Some(hook) = self.preconditions.on_start.as_mut() else {
                return false;
            };
            if !hook.load_own_state(&hook_state) {
                return false;
            }
        }
        self.running = running;
        self.hook_active = hook_active;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        let hook_state = self
            .preconditions
            .on_start
            .as_ref()
            .and_then(OnStart::save_own_state);
        Some(state::encode(&(
            self.running,
            self.hook_active,
            self.child.save_state(),
            hook_state,
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((running, hook_active, child_state, hook_state)) =
            state::decode::<(bool, bool, Option<Vec<u8>>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if running && hook_active {
            return false;
        }
        if hook_active && self.preconditions.on_start.is_none() {
            return false;
        }
        if let Some(child_state) = child_state
            && !self.child.load_state(&child_state)
        {
            return false;
        }
        if let Some(hook_state) = hook_state {
            let Some(hook) = self.preconditions.on_start.as_mut() else {
                return false;
            };
            if !hook.load_own_state(&hook_state) {
                return false;
            }
        }
        self.running = running;
        self.hook_active = hook_active;
        true
    }
}
