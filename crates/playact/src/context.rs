//! The tick context.

use alloc::vec::Vec;
use core::fmt;

use crate::blackboard::Blackboard;
use crate::node::{BoxedNode, Kind, NodeId};
use crate::status::Status;
use crate::time::Time;
use crate::trace::{AbortReason, TraceEvent, Tracer};

/// Default number of node work units a tree may consume in one tick.
///
/// Shared by every [`Context`] created during a tick (including services and
/// scoped subtrees). Loop-heavy nodes such as `Repeat` charge the node count of
/// the subtree they expand on every iteration, so nested loops cannot multiply
/// a wide subtree into millions of child ticks in one frame.
pub const DEFAULT_STEP_BUDGET: usize = 65_536;

/// Per-tick loop budget shared by the root context and its child contexts.
///
/// The owning context keeps the count inline so a tick does not allocate; child
/// contexts borrow it mutably for the duration of their tick. This keeps
/// `Context` `Send` when the world is `Send`.
enum StepBudget<'a> {
    Owned(usize),
    Borrowed(&'a mut usize),
}

impl StepBudget<'_> {
    fn get(&self) -> usize {
        match self {
            Self::Owned(steps) => *steps,
            Self::Borrowed(steps) => **steps,
        }
    }

    fn set(&mut self, steps: usize) {
        match self {
            Self::Owned(current) => *current = steps,
            Self::Borrowed(current) => **current = steps,
        }
    }

    fn borrow_mut(&mut self) -> &mut usize {
        match self {
            Self::Owned(steps) => steps,
            Self::Borrowed(steps) => steps,
        }
    }
}

struct TraceState<'a> {
    tracer: Option<&'a mut (dyn Tracer + Send)>,
    path: Vec<usize>,
    current_id: Option<NodeId>,
}

impl<'a> TraceState<'a> {
    fn new(tracer: Option<&'a mut (dyn Tracer + Send)>) -> Self {
        Self {
            tracer,
            path: Vec::new(),
            current_id: None,
        }
    }

    fn scoped() -> Self {
        Self::new(None)
    }
}

/// The context passed to a node on every tick.
///
/// All fields are private: nodes cannot replace the world/blackboard/time, nor
/// bypass path and Tracer semantics. Custom composites should use
/// [`Context::tick_child`] and [`Context::abort_child`] to reuse tracing and
/// abort/reset propagation.
pub struct Context<'a, W> {
    world: &'a mut W,
    blackboard: &'a mut Blackboard,
    time: Time,
    trace: TraceState<'a>,
    step_budget: StepBudget<'a>,
}

impl<'a, W> Context<'a, W> {
    /// Create a context without a Tracer, mainly for unit tests that tick a node
    /// directly.
    #[must_use]
    pub fn new(world: &'a mut W, blackboard: &'a mut Blackboard, time: Time) -> Self {
        Self {
            world,
            blackboard,
            time,
            trace: TraceState::new(None),
            step_budget: StepBudget::Owned(DEFAULT_STEP_BUDGET),
        }
    }

    /// Tracer-only constructor kept for unit tests that tick a node directly.
    #[cfg(test)]
    pub(crate) fn with_tracer(
        world: &'a mut W,
        blackboard: &'a mut Blackboard,
        time: Time,
        tracer: Option<&'a mut (dyn Tracer + Send)>,
    ) -> Self {
        Self::with_tracer_and_budget(world, blackboard, time, tracer, DEFAULT_STEP_BUDGET)
    }

    pub(crate) fn with_tracer_and_budget(
        world: &'a mut W,
        blackboard: &'a mut Blackboard,
        time: Time,
        tracer: Option<&'a mut (dyn Tracer + Send)>,
        step_budget: usize,
    ) -> Self {
        Self {
            world,
            blackboard,
            time,
            trace: TraceState::new(tracer),
            step_budget: StepBudget::Owned(step_budget),
        }
    }

    /// Consumes one step from the shared per-tick budget.
    ///
    /// Returns `false` when the budget is exhausted. Loop-heavy custom nodes
    /// should check this before each iteration and return `Running` when it is
    /// exhausted, so remaining work resumes on the next tick.
    #[must_use]
    pub fn consume_step(&mut self) -> bool {
        self.consume_steps(1)
    }

    /// Consumes `steps` from the shared per-tick budget.
    ///
    /// Returns `false` without changing the budget when fewer than `steps`
    /// remain. Loop nodes that expand a whole subtree per iteration should
    /// charge the subtree's node count here, so a loop cannot multiply a wide
    /// subtree into an unbounded number of node ticks in one frame.
    #[must_use]
    pub fn consume_steps(&mut self, steps: usize) -> bool {
        let remaining = self.step_budget.get();
        if steps > remaining {
            false
        } else {
            self.step_budget.set(remaining - steps);
            true
        }
    }

    /// Remaining loop steps for the current tick.
    #[must_use]
    pub fn steps_remaining(&self) -> usize {
        self.step_budget.get()
    }

    /// Replaces the shared per-tick step budget.
    pub fn set_step_budget(&mut self, steps: usize) {
        self.step_budget.set(steps);
    }

    /// Mutable access to the world.
    pub fn world(&mut self) -> &mut W {
        self.world
    }

    /// Read-only access to the world.
    #[must_use]
    pub fn world_ref(&self) -> &W {
        self.world
    }

    /// Mutable access to the blackboard.
    pub fn blackboard(&mut self) -> &mut Blackboard {
        self.blackboard
    }

    /// Read-only access to the blackboard.
    #[must_use]
    pub fn blackboard_ref(&self) -> &Blackboard {
        self.blackboard
    }

    /// The current time.
    #[must_use]
    pub fn time(&self) -> Time {
        self.time
    }

    /// Reports a recoverable node error through the installed [`Tracer`].
    ///
    /// The message is formatted only when a tracer is installed. Use this from
    /// fallible actions or custom nodes that return `Failure` but want to
    /// preserve the underlying error for diagnostics.
    pub fn report_error(&mut self, name: &str, kind: Kind, error: impl fmt::Display) {
        if self.trace.tracer.is_none() {
            return;
        }

        let message = alloc::format!("{error}");
        let path = &self.trace.path;
        let id = self.trace.current_id.as_ref();
        let time = self.time;
        if let Some(tracer) = self.trace.tracer.as_mut() {
            tracer.event(TraceEvent::Error {
                id,
                name,
                kind,
                path,
                message: &message,
                time,
            });
        }
    }

    /// Tick the child at child index `index`, emitting Enter/Exit events
    /// automatically.
    ///
    /// Built-in composite/decorator nodes tick their children through this.
    /// Custom composites should use it too, otherwise that subtree will not
    /// appear in the Tracer path.
    pub fn tick_child(&mut self, index: usize, child: &mut BoxedNode<W>) -> Status {
        let time = self.time;
        let tracing = self.trace.tracer.is_some();
        let previous_id = if tracing {
            core::mem::replace(&mut self.trace.current_id, child.id().cloned())
        } else {
            None
        };

        if tracing {
            self.trace.path.push(index);
            let id = self.trace.current_id.as_ref();
            let kind = child.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Enter {
                    id,
                    name: child.name(),
                    kind,
                    path: &self.trace.path,
                    time,
                });
            }
        }

        let status = child.tick(self);

        if tracing {
            let id = self.trace.current_id.as_ref();
            let kind = child.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Exit {
                    id,
                    name: child.name(),
                    kind,
                    path: &self.trace.path,
                    status,
                    time,
                });
            }
            self.trace.path.pop();
            self.trace.current_id = previous_id;
        }

        status
    }

    /// Abandon a Running child: emit an Abort event, then call `abort` followed
    /// by `reset`.
    ///
    /// Built-in composite/decorator nodes use it for preemption, timeouts, and
    /// when a Parallel finishes.
    pub fn abort_child(&mut self, index: usize, child: &mut BoxedNode<W>, reason: AbortReason) {
        let time = self.time;
        let tracing = self.trace.tracer.is_some();
        let previous_id = if tracing {
            core::mem::replace(&mut self.trace.current_id, child.id().cloned())
        } else {
            None
        };

        if tracing {
            self.trace.path.push(index);
            let id = self.trace.current_id.as_ref();
            let kind = child.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Abort {
                    id,
                    name: child.name(),
                    kind,
                    path: &self.trace.path,
                    reason,
                    time,
                });
            }
        }

        child.abort(self);
        child.reset();

        if tracing {
            self.trace.path.pop();
            self.trace.current_id = previous_id;
        }
    }

    pub(crate) fn tick_root(&mut self, root: &mut BoxedNode<W>) -> Status {
        let time = self.time;
        let tracing = self.trace.tracer.is_some();
        let previous_id = if tracing {
            core::mem::replace(&mut self.trace.current_id, root.id().cloned())
        } else {
            None
        };

        if self.trace.tracer.is_some() {
            let kind = root.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Enter {
                    id: self.trace.current_id.as_ref(),
                    name: root.name(),
                    kind,
                    path: &[],
                    time,
                });
            }
        }

        let status = root.tick(self);

        if self.trace.tracer.is_some() {
            let kind = root.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Exit {
                    id: self.trace.current_id.as_ref(),
                    name: root.name(),
                    kind,
                    path: &[],
                    status,
                    time,
                });
            }
        }
        if tracing {
            self.trace.current_id = previous_id;
        }

        status
    }

    /// Create a child context for service nodes that emits no Tracer events.
    ///
    /// Services share the world / blackboard / time with the main tree, but
    /// service subtrees do not enter the main tree's event path; callers should
    /// drop the returned context as soon as one service tick ends.
    pub(crate) fn service_context(&mut self) -> Context<'_, W> {
        let step_budget = self.step_budget.borrow_mut();
        Context {
            world: &mut *self.world,
            blackboard: &mut *self.blackboard,
            time: self.time,
            trace: TraceState::new(None),
            step_budget: StepBudget::Borrowed(step_budget),
        }
    }

    pub(crate) fn scoped_context<'b>(
        &'b mut self,
        blackboard: &'b mut Blackboard,
    ) -> Context<'b, W> {
        let step_budget = self.step_budget.borrow_mut();
        Context {
            world: &mut *self.world,
            blackboard,
            time: self.time,
            trace: TraceState::scoped(),
            step_budget: StepBudget::Borrowed(step_budget),
        }
    }

    pub(crate) fn abort_root(&mut self, root: &mut BoxedNode<W>, reason: AbortReason) {
        let time = self.time;
        let tracing = self.trace.tracer.is_some();
        let previous_id = if tracing {
            core::mem::replace(&mut self.trace.current_id, root.id().cloned())
        } else {
            None
        };

        if self.trace.tracer.is_some() {
            let kind = root.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Abort {
                    id: self.trace.current_id.as_ref(),
                    name: root.name(),
                    kind,
                    path: &[],
                    reason,
                    time,
                });
            }
        }

        root.abort(self);
        root.reset();
        if tracing {
            self.trace.current_id = previous_id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_is_send_when_the_world_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Context<'static, ()>>();
    }

    #[test]
    fn step_budget_is_exhaustible() {
        let mut world = ();
        let mut board = Blackboard::new();
        let mut context = Context::new(&mut world, &mut board, Time::ZERO);

        assert_eq!(context.steps_remaining(), DEFAULT_STEP_BUDGET);
        context.set_step_budget(2);
        assert_eq!(context.steps_remaining(), 2);
        assert!(context.consume_step());
        assert!(context.consume_step());
        assert!(!context.consume_step());
        assert_eq!(context.steps_remaining(), 0);
    }

    #[test]
    fn service_context_shares_the_step_budget() {
        let mut world = ();
        let mut board = Blackboard::new();
        let mut context = Context::new(&mut world, &mut board, Time::ZERO);
        context.set_step_budget(2);

        {
            let mut service = context.service_context();
            assert!(service.consume_step());
        }
        assert_eq!(context.steps_remaining(), 1);
    }
}
