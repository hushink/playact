//! The tick context.

use alloc::vec::Vec;
use core::fmt;
use core::time::Duration;

use crate::blackboard::Blackboard;
use crate::node::{BoxedNode, Kind, NodeId};
#[cfg(feature = "std")]
use crate::shared::SharedBlackboard;
use crate::status::Status;
use crate::time::Time;
use crate::trace::{AbortReason, TraceEvent, Tracer};

/// Storage used by a [`Context`] for blackboard access.
pub(crate) enum BoardAccess<'a> {
    /// A tree-owned or scoped local blackboard (lock-free fast path).
    Local(&'a mut Blackboard),
    /// A [`SharedBlackboard`] accessed through its read/write lock.
    #[cfg(feature = "std")]
    Shared(&'a SharedBlackboard),
}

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

    fn tracer_mut(&mut self) -> Option<&mut (dyn Tracer + Send)> {
        match self.tracer.as_mut() {
            Some(tracer) => Some(&mut **tracer),
            None => None,
        }
    }
}

/// A hint for drivers describing when a tree next needs attention.
///
/// [`BehaviorTree::wake_hint`](crate::BehaviorTree::wake_hint) reports the
/// aggregate hint of the last tick. A driver can keep ticking every frame when
/// [`WakeHint::poll`] is true, or sleep until [`WakeHint::deadline`] and wake
/// early on event notifications when [`WakeHint::on_event`] is true.
///
/// Nodes that return `Running` without registering a timing or event wait are
/// conservatively treated as needing polling, so custom nodes remain correct
/// without opting in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeHint {
    /// The tree should be ticked again on the next frame or signal.
    pub poll: bool,
    /// Earliest absolute time deadline (same clock as [`Time::now`]) at which
    /// the tree needs a tick.
    pub deadline: Option<Duration>,
    /// An event-waiting node may become runnable when an event is published.
    pub on_event: bool,
}

impl WakeHint {
    /// A hint that requires immediate polling.
    #[must_use]
    pub const fn poll() -> Self {
        Self {
            poll: true,
            deadline: None,
            on_event: false,
        }
    }

    /// Whether a driver may sleep until the deadline/event instead of polling.
    #[must_use]
    pub const fn is_sleepable(&self) -> bool {
        !self.poll
    }
}

impl Default for WakeHint {
    fn default() -> Self {
        Self::poll()
    }
}

#[derive(Debug, Clone, Copy)]
struct WakeTracker {
    hint: WakeHint,
    marks: u64,
}

impl WakeTracker {
    const fn clean() -> Self {
        Self {
            hint: WakeHint {
                poll: false,
                deadline: None,
                on_event: false,
            },
            marks: 0,
        }
    }

    fn request_poll(&mut self) {
        self.hint.poll = true;
        self.marks += 1;
    }

    fn wake_at(&mut self, at: Duration) {
        self.hint.deadline = Some(match self.hint.deadline {
            Some(existing) => existing.min(at),
            None => at,
        });
        self.marks += 1;
    }

    fn wake_on_event(&mut self) {
        self.hint.on_event = true;
        self.marks += 1;
    }

    fn marks(&self) -> u64 {
        self.marks
    }

    fn hint(&self) -> WakeHint {
        self.hint
    }
}

enum WakeState<'a> {
    Owned(WakeTracker),
    Borrowed(&'a mut WakeTracker),
}

impl WakeState<'_> {
    fn tracker(&self) -> &WakeTracker {
        match self {
            Self::Owned(tracker) => tracker,
            Self::Borrowed(tracker) => tracker,
        }
    }

    fn tracker_mut(&mut self) -> &mut WakeTracker {
        match self {
            Self::Owned(tracker) => tracker,
            Self::Borrowed(tracker) => tracker,
        }
    }

    fn borrow_mut(&mut self) -> &mut WakeTracker {
        match self {
            Self::Owned(tracker) => tracker,
            Self::Borrowed(tracker) => tracker,
        }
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
    board: BoardAccess<'a>,
    time: Time,
    trace: TraceState<'a>,
    step_budget: StepBudget<'a>,
    wake: WakeState<'a>,
}

impl<'a, W> Context<'a, W> {
    /// Create a context without a Tracer, mainly for unit tests that tick a node
    /// directly.
    #[must_use]
    pub fn new(world: &'a mut W, blackboard: &'a mut Blackboard, time: Time) -> Self {
        Self {
            world,
            board: BoardAccess::Local(blackboard),
            time,
            trace: TraceState::new(None),
            step_budget: StepBudget::Owned(DEFAULT_STEP_BUDGET),
            wake: WakeState::Owned(WakeTracker::clean()),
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
        Self::with_tracer_and_board(
            world,
            BoardAccess::Local(blackboard),
            time,
            tracer,
            step_budget,
        )
    }

    pub(crate) fn with_tracer_and_board(
        world: &'a mut W,
        board: BoardAccess<'a>,
        time: Time,
        tracer: Option<&'a mut (dyn Tracer + Send)>,
        step_budget: usize,
    ) -> Self {
        Self {
            world,
            board,
            time,
            trace: TraceState::new(tracer),
            step_budget: StepBudget::Owned(step_budget),
            wake: WakeState::Owned(WakeTracker::clean()),
        }
    }

    #[cfg(feature = "std")]
    pub(crate) fn with_tracer_and_shared(
        world: &'a mut W,
        shared: &'a SharedBlackboard,
        time: Time,
        tracer: Option<&'a mut (dyn Tracer + Send)>,
        step_budget: usize,
    ) -> Self {
        Self::with_tracer_and_board(
            world,
            BoardAccess::Shared(shared),
            time,
            tracer,
            step_budget,
        )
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

    /// Mutable access to the local blackboard.
    ///
    /// # Panics
    ///
    /// Panics when this context runs on a [`crate::SharedBlackboard`]; use
    /// [`Context::with_blackboard_mut`] there so access goes through the shared
    /// lock.
    pub fn blackboard(&mut self) -> &mut Blackboard {
        match &mut self.board {
            BoardAccess::Local(board) => board,
            #[cfg(feature = "std")]
            BoardAccess::Shared(_) => panic!(
                "Context::blackboard() is unavailable with SharedBlackboard; \
                 use Context::with_blackboard_mut(|board| ...) instead"
            ),
        }
    }

    /// Read-only access to the local blackboard.
    ///
    /// # Panics
    ///
    /// Panics when this context runs on a [`crate::SharedBlackboard`]; use
    /// [`Context::with_blackboard`] there so access goes through the shared
    /// lock.
    #[must_use]
    pub fn blackboard_ref(&self) -> &Blackboard {
        match &self.board {
            BoardAccess::Local(board) => board,
            #[cfg(feature = "std")]
            BoardAccess::Shared(_) => panic!(
                "Context::blackboard_ref() is unavailable with SharedBlackboard; \
                 use Context::with_blackboard(|board| ...) instead"
            ),
        }
    }

    /// Runs `f` with read access to the blackboard.
    ///
    /// For local trees this directly borrows the tree's blackboard. For
    /// [`crate::SharedBlackboard`] contexts it acquires a shared read lock for
    /// the duration of `f`, so multiple read closures may run concurrently on
    /// different threads. Keep `f` short and do not call `tick_child`,
    /// `abort_child`, or another board access on the same shared board from
    /// inside `f`.
    pub fn with_blackboard<R>(&self, f: impl FnOnce(&Blackboard) -> R) -> R {
        match &self.board {
            BoardAccess::Local(board) => f(board),
            #[cfg(feature = "std")]
            BoardAccess::Shared(shared) => shared.with(f),
        }
    }

    /// Runs `f` with mutable access to the blackboard.
    ///
    /// For local trees this directly borrows the tree's blackboard. For
    /// [`crate::SharedBlackboard`] contexts it acquires the exclusive write
    /// lock for the duration of `f`, so all updates inside one call form one
    /// atomic transaction with respect to other trees. Keep `f` short and do
    /// not call `tick_child`, `abort_child`, or another board access on the same
    /// shared board from inside `f`.
    pub fn with_blackboard_mut<R>(&mut self, f: impl FnOnce(&mut Blackboard) -> R) -> R {
        match &mut self.board {
            BoardAccess::Local(board) => f(board),
            #[cfg(feature = "std")]
            BoardAccess::Shared(shared) => shared.with_mut(f),
        }
    }

    /// The current time.
    #[must_use]
    pub fn time(&self) -> Time {
        self.time
    }

    /// Marks that this node needs to be ticked again next frame rather than
    /// sleeping until a timer or event.
    ///
    /// Returning `Running` without calling any wake method has the same
    /// effect, so custom nodes are safe by default.
    pub fn request_poll(&mut self) {
        self.wake.tracker_mut().request_poll();
    }

    /// Returns a clone of the blackboard's installed wake notifier, if any.
    ///
    /// Async task start closures can capture this notifier and call it from a
    /// worker thread when the task finishes, so an event-driven driver wakes
    /// without polling. Works on both local and shared blackboards.
    #[must_use]
    pub fn wake_notifier(&self) -> Option<alloc::sync::Arc<dyn Fn() + Send + Sync>> {
        match &self.board {
            BoardAccess::Local(board) => board.wake_notifier(),
            #[cfg(feature = "std")]
            BoardAccess::Shared(shared) => shared.with(|board| board.wake_notifier()),
        }
    }

    /// Registers an absolute deadline at which this node can next advance.
    ///
    /// Typical time-based leaves such as `Wait` call this while returning
    /// `Running`; drivers may sleep until the earliest deadline across the
    /// tree.
    pub fn wake_at(&mut self, deadline: Duration) {
        self.wake.tracker_mut().wake_at(deadline);
    }

    /// Marks that this node waits for an event notification.
    pub fn wake_on_event(&mut self) {
        self.wake.tracker_mut().wake_on_event();
    }

    /// The wake hint accumulated so far during this tick.
    #[must_use]
    pub fn wake_hint(&self) -> WakeHint {
        self.wake.tracker().hint()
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
        self.tick_indexed_child(index, child)
    }

    pub(crate) fn tick_hook(&mut self, slot: usize, child: &mut BoxedNode<W>) -> Status {
        self.tick_indexed_child(slot, child)
    }

    fn tick_indexed_child(&mut self, index: usize, child: &mut BoxedNode<W>) -> Status {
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

        let marks_before = self.wake.tracker().marks();
        let status = child.tick(self);
        if status.is_running() && self.wake.tracker().marks() == marks_before {
            self.wake.tracker_mut().request_poll();
        }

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
        self.abort_indexed_child(index, child, reason);
    }

    pub(crate) fn abort_hook(
        &mut self,
        slot: usize,
        child: &mut BoxedNode<W>,
        reason: AbortReason,
    ) {
        self.abort_indexed_child(slot, child, reason);
    }

    fn abort_indexed_child(&mut self, index: usize, child: &mut BoxedNode<W>, reason: AbortReason) {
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
                    path: &self.trace.path,
                    time,
                });
            }
        }

        let marks_before = self.wake.tracker().marks();
        let status = root.tick(self);
        if status.is_running() && self.wake.tracker().marks() == marks_before {
            self.wake.tracker_mut().request_poll();
        }

        if self.trace.tracer.is_some() {
            let kind = root.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Exit {
                    id: self.trace.current_id.as_ref(),
                    name: root.name(),
                    kind,
                    path: &self.trace.path,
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

    /// Create a child context for service nodes (service index 0).
    #[cfg(test)]
    pub(crate) fn service_context(&mut self) -> Context<'_, W> {
        self.service_context_for(0)
    }

    /// Create a child context for the service at `service_index`.
    ///
    /// Services share the world / blackboard / time with the main tree. Service
    /// events use paths prefixed with [`crate::trace::SERVICE_PATH_PREFIX`] and
    /// the service index, and callers should drop the returned context as soon
    /// as one service tick ends.
    pub(crate) fn service_context_for<'b>(&'b mut self, service_index: usize) -> Context<'b, W>
    where
        'a: 'b,
    {
        let Self {
            world,
            board,
            time,
            trace,
            step_budget,
            wake,
        } = self;
        let child_board = match board {
            BoardAccess::Local(board) => BoardAccess::Local(board),
            #[cfg(feature = "std")]
            BoardAccess::Shared(shared) => BoardAccess::Shared(shared),
        };
        let step_budget = step_budget.borrow_mut();
        let wake = wake.borrow_mut();
        let tracer: Option<&'b mut (dyn Tracer + Send)> = trace.tracer_mut();
        let mut child_trace = TraceState::new(tracer);
        child_trace
            .path
            .extend([crate::trace::SERVICE_PATH_PREFIX, service_index]);
        Context {
            world: &mut **world,
            board: child_board,
            time: *time,
            trace: child_trace,
            step_budget: StepBudget::Borrowed(step_budget),
            wake: WakeState::Borrowed(wake),
        }
    }

    pub(crate) fn scoped_context<'b>(&'b mut self, blackboard: &'b mut Blackboard) -> Context<'b, W>
    where
        'a: 'b,
    {
        let Self {
            world,
            time,
            trace,
            step_budget,
            wake,
            ..
        } = self;
        let parent_path = trace.path.clone();
        let parent_id = trace.current_id.clone();
        let step_budget = step_budget.borrow_mut();
        let wake = wake.borrow_mut();
        let tracer: Option<&'b mut (dyn Tracer + Send)> = trace.tracer_mut();
        let mut child_trace = TraceState::new(tracer);
        child_trace.path = parent_path;
        child_trace.current_id = parent_id;
        Context {
            world: &mut **world,
            board: BoardAccess::Local(blackboard),
            time: *time,
            trace: child_trace,
            step_budget: StepBudget::Borrowed(step_budget),
            wake: WakeState::Borrowed(wake),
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

    /// Aborts the currently traced node (a transparent wrapper delegating to its
    /// inner node) without adding an extra path segment.
    pub(crate) fn abort_current(&mut self, child: &mut BoxedNode<W>, reason: AbortReason) {
        let time = self.time;
        let tracing = self.trace.tracer.is_some();
        let previous_id = if tracing {
            core::mem::replace(&mut self.trace.current_id, child.id().cloned())
        } else {
            None
        };

        if self.trace.tracer.is_some() {
            let kind = child.kind();
            if let Some(tracer) = self.trace.tracer.as_mut() {
                tracer.event(TraceEvent::Abort {
                    id: self.trace.current_id.as_ref(),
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
