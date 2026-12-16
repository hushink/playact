//! Decorator nodes: they wrap a single child and change its status semantics.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use core::time::Duration;

use crate::blackboard::Key;
use crate::context::Context;
use crate::event::{BroadcastEventKey, EventKey, EventSubscription};
use crate::node::{BoxedNode, Kind, Node};
use crate::snapshot::state;
use crate::status::{Status, status_from_state_byte, status_to_state_byte};
use crate::time::Time;
use crate::trace::{AbortReason, ENTRY_HOOK_PATH_INDEX, EXIT_HOOK_PATH_INDEX};

fn single_child<W>(child: &BoxedNode<W>) -> &[BoxedNode<W>] {
    core::slice::from_ref(child)
}

/// Counts the nodes beneath (and including) `root` with an explicit stack, so a
/// deep tree cannot overflow the call stack while a loop node estimates its
/// per-iteration cost.
fn subtree_cost<W>(root: &BoxedNode<W>) -> usize {
    let mut total = 1usize;
    let mut stack: Vec<&BoxedNode<W>> = root.children().iter().collect();
    while let Some(node) = stack.pop() {
        total = total.saturating_add(1);
        stack.extend(node.children().iter());
    }
    total
}

fn single_child_mut<W>(child: &mut BoxedNode<W>) -> &mut [BoxedNode<W>] {
    core::slice::from_mut(child)
}

fn load_child_state<W>(child: &mut BoxedNode<W>, state: Option<Vec<u8>>) -> bool {
    match state {
        Some(state) => child.load_state(&state),
        None => true,
    }
}

// ==================== Result inversion ====================

/// Inverts Success / Failure; Running passes through.
pub struct Inverter<W> {
    name: String,
    child: BoxedNode<W>,
}

impl<W> Inverter<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Inverter"),
            child,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Inverter<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        match ctx.tick_child(0, &mut self.child) {
            Status::Success => Status::Failure,
            Status::Failure => Status::Success,
            Status::Running => Status::Running,
            Status::Skipped => Status::Skipped,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Inverter
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.child.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.child.load_state(state)
    }
}

// ==================== Constant results ====================

/// Returns Success for either terminal status of the child; Running passes through.
pub struct AlwaysSucceed<W> {
    name: String,
    child: BoxedNode<W>,
}

impl<W> AlwaysSucceed<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("AlwaysSucceed"),
            child,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for AlwaysSucceed<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        match ctx.tick_child(0, &mut self.child) {
            Status::Running => Status::Running,
            Status::Success | Status::Failure | Status::Skipped => Status::Success,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AlwaysSucceed
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.child.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.child.load_state(state)
    }
}

/// Returns Failure for either terminal status of the child; Running passes through.
pub struct AlwaysFail<W> {
    name: String,
    child: BoxedNode<W>,
}

impl<W> AlwaysFail<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("AlwaysFail"),
            child,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for AlwaysFail<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        match ctx.tick_child(0, &mut self.child) {
            Status::Running => Status::Running,
            Status::Success | Status::Failure | Status::Skipped => Status::Failure,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::AlwaysFail
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.child.save_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.child.load_state(state)
    }
}

// ==================== Repeat ====================

/// Maximum number of iterations `Repeat` advances within a single tick.
///
/// Once exceeded it returns `Running` and continues on the next frame. This
/// keeps one logic frame from stalling or piling up a huge number of commands
/// even if the configuration specifies a very large `times`.
///
/// `Repeat` also consumes from the tick-wide step budget set by
/// [`BehaviorTree::with_step_budget`](crate::BehaviorTree::with_step_budget);
/// whichever limit is reached first yields `Running`.
pub const MAX_REPEAT_STEPS_PER_TICK: usize = 1024;

/// Runs the child to Success `times` times in a row.
///
/// After each success the child is explicitly reset before the next round; at
/// most [`MAX_REPEAT_STEPS_PER_TICK`] iterations happen per tick, after which
/// `Running` is returned and the next frame continues. Iterations also consume
/// from the tick-wide step budget, so nested `Repeat` nodes share one bound
/// instead of multiplying their per-node caps.
pub struct Repeat<W> {
    name: String,
    child: BoxedNode<W>,
    times: NonZeroUsize,
    done: usize,
    child_running: bool,
}

impl<W> Repeat<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(times: NonZeroUsize, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Repeat"),
            child,
            times,
            done: 0,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Repeat<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let mut steps = 0usize;
        // Charge the whole expanded subtree per iteration, not just one unit
        // per loop iteration. Otherwise a wide subtree multiplied by a large
        // `times` could tick millions of nodes in one frame while consuming
        // only one budget unit per iteration.
        let cost = subtree_cost(&self.child);

        while self.done < self.times.get() {
            if steps >= MAX_REPEAT_STEPS_PER_TICK {
                // The child was not ticked in this call. If it was left Running
                // by the previous iteration, keep `child_running` set so abort
                // still cleans it up.
                return Status::Running;
            }
            // Always allow the first iteration of a tick to make progress, even
            // when the subtree is larger than the remaining budget. Later
            // iterations must fit in the budget.
            if !ctx.consume_steps(cost) && steps > 0 {
                return Status::Running;
            }

            match ctx.tick_child(0, &mut self.child) {
                Status::Success => {
                    self.child_running = false;
                    self.done += 1;
                    steps += 1;
                    if self.done >= self.times.get() {
                        self.done = 0;
                        return Status::Success;
                    }
                    self.child.reset();
                }
                Status::Failure => {
                    self.child_running = false;
                    self.done = 0;
                    return Status::Failure;
                }
                Status::Skipped => {
                    self.child_running = false;
                    self.done = 0;
                    self.child.reset();
                    return Status::Skipped;
                }
                Status::Running => {
                    self.child_running = true;
                    return Status::Running;
                }
            }
        }
        self.child_running = false;
        self.done = 0;
        Status::Success
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.done = 0;
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
            self.child_running = false;
        }
    }

    fn reset(&mut self) {
        self.done = 0;
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Repeat
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("times"),
            alloc::format!("{}", self.times.get())
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.done, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((done, child_running)) = state::decode::<(usize, bool)>(bytes) else {
            return false;
        };
        if done > self.times.get() {
            return false;
        }
        self.done = done;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.done,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((done, child_running, child)) =
            state::decode::<(usize, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if done > self.times.get() || !load_child_state(&mut self.child, child) {
            return false;
        }
        self.done = done;
        self.child_running = child_running;
        true
    }
}

// ==================== Retry ====================

/// Retries the child after a failure, up to `max_attempts` times.
///
/// At most one attempt per tick: while the failure count has not reached the
/// limit it returns Running, yielding a frame; this avoids firing side effects
/// repeatedly within the same logic frame.
pub struct Retry<W> {
    name: String,
    child: BoxedNode<W>,
    max_attempts: NonZeroUsize,
    attempts: usize,
    child_running: bool,
}

impl<W> Retry<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(max_attempts: NonZeroUsize, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Retry"),
            child,
            max_attempts,
            attempts: 0,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Retry<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.attempts >= self.max_attempts.get() {
            self.attempts = 0;
            self.child_running = false;
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();

        match status {
            Status::Success => {
                self.attempts = 0;
                self.child_running = false;
                Status::Success
            }
            Status::Skipped => {
                self.child_running = false;
                self.attempts = 0;
                self.child.reset();
                Status::Skipped
            }
            Status::Running => Status::Running,
            Status::Failure => {
                self.child_running = false;
                self.attempts += 1;
                if self.attempts >= self.max_attempts.get() {
                    self.attempts = 0;
                    Status::Failure
                } else {
                    Status::Running
                }
            }
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.attempts = 0;
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.attempts = 0;
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Retry
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("max_attempts"),
            alloc::format!("{}", self.max_attempts.get())
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.attempts, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((attempts, child_running)) = state::decode::<(usize, bool)>(bytes) else {
            return false;
        };
        if attempts > self.max_attempts.get() {
            return false;
        }
        self.attempts = attempts;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.attempts,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((attempts, child_running, child)) =
            state::decode::<(usize, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if attempts > self.max_attempts.get() || !load_child_state(&mut self.child, child) {
            return false;
        }
        self.attempts = attempts;
        self.child_running = child_running;
        true
    }
}

// ==================== Until success / failure ====================

/// Ticks the child repeatedly until Success; both Failure and Running report
/// Running.
///
/// Only one attempt per tick, so it does not spin within a single frame. Wrap
/// an unbounded `UntilSuccess` in a `Timeout`.
pub struct UntilSuccess<W> {
    name: String,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W> UntilSuccess<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("UntilSuccess"),
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for UntilSuccess<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        match status {
            Status::Success => {
                self.child_running = false;
                Status::Success
            }
            Status::Skipped => {
                self.child_running = false;
                self.child.reset();
                Status::Skipped
            }
            Status::Failure | Status::Running => Status::Running,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::UntilSuccess
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        true
    }
}

/// Ticks the child repeatedly until Failure, at which point the node returns Success.
pub struct UntilFailure<W> {
    name: String,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W> UntilFailure<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("UntilFailure"),
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for UntilFailure<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        match status {
            Status::Failure => {
                self.child_running = false;
                Status::Success
            }
            Status::Skipped => {
                self.child_running = false;
                self.child.reset();
                Status::Skipped
            }
            Status::Success | Status::Running => Status::Running,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::UntilFailure
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        true
    }
}

// ==================== Probability ====================

/// Runs the child with a fixed probability on each new activation.
///
/// The decision is rolled once when the child starts; if the child returns
/// `Running`, the same decision is kept. A new roll happens only after the child
/// finishes or the node is aborted/reset.
pub struct Probability<W> {
    name: String,
    child: BoxedNode<W>,
    chance: f64,
    seed: u64,
    rng: u64,
    active: Option<bool>,
}

impl<W> Probability<W> {
    /// Creates the node from a probability in `[0, 1]`, a deterministic seed,
    /// and a child.
    #[must_use]
    pub fn new(chance: f64, seed: u64, child: BoxedNode<W>) -> Self {
        let chance = if chance.is_nan() {
            0.0
        } else {
            chance.clamp(0.0, 1.0)
        };
        let seed = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        Self {
            name: String::from("Probability"),
            child,
            chance,
            seed,
            rng: seed,
            active: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn next_u64(&mut self) -> u64 {
        let mut value = self.rng;
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        self.rng = value;
        value.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn roll(&mut self) -> bool {
        if self.chance <= 0.0 {
            false
        } else if self.chance >= 1.0 {
            true
        } else {
            let value = (self.next_u64() >> 11) as f64 / (1_u64 << 53) as f64;
            value < self.chance
        }
    }
}

impl<W> Node<W> for Probability<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.active.is_none() {
            if !self.roll() {
                return Status::Failure;
            }
            self.active = Some(true);
        }

        let status = ctx.tick_child(0, &mut self.child);
        if !status.is_running() {
            self.active = None;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.active.is_some() {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.active = None;
    }

    fn reset(&mut self) {
        self.rng = self.seed;
        self.active = None;
        self.child.reset();
    }

    fn reseed_self(&mut self, seed: u64) {
        let seed = crate::random::normalize_seed(seed);
        self.seed = seed;
        self.rng = seed;
        self.active = None;
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Probability
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("chance"), alloc::format!("{}", self.chance)),
            (String::from("seed"), alloc::format!("{}", self.seed)),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.rng, self.active)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, active)) = state::decode::<(u64, Option<bool>)>(bytes) else {
            return false;
        };
        if active == Some(false) {
            return false;
        }
        self.rng = rng;
        self.active = active;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.active,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, active, child)) =
            state::decode::<(u64, Option<bool>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if active == Some(false) || !load_child_state(&mut self.child, child) {
            return false;
        }
        self.rng = rng;
        self.active = active;
        true
    }
}

// ==================== While ====================

/// Repeats the child while a condition holds.
///
/// At most one child step is performed per tick; a successful child makes the
/// node return `Running` and the condition is checked again next tick. When the
/// condition becomes false the node returns `Success`, aborting a still-Running
/// child first.
pub struct While<W> {
    name: String,
    condition: GuardFn<W>,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W> While<W> {
    /// Creates the node from a condition and a child.
    pub fn new<F>(condition: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: String::from("While"),
            condition: Box::new(condition),
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for While<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if !(self.condition)(ctx) {
            if self.child_running {
                ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
                self.child_running = false;
            }
            return Status::Success;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        match status {
            Status::Failure => Status::Failure,
            Status::Running => Status::Running,
            Status::Skipped => {
                self.child.reset();
                Status::Skipped
            }
            Status::Success => Status::Running,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::While
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        true
    }
}

// ==================== Cooldown ====================

/// Which child outcome starts a [`Cooldown`] timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "config",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
#[cfg_attr(
    feature = "schema",
    derive(schemars::JsonSchema),
    schemars(rename_all = "snake_case")
)]
pub enum CooldownTrigger {
    /// Start cooldown after `Success` (the default).
    #[default]
    Success,
    /// Start cooldown after `Failure`.
    Failure,
    /// Start cooldown after either completed status (`Success` or `Failure`).
    /// `Skipped` does not trigger a cooldown.
    Any,
}

impl CooldownTrigger {
    /// Stable lowercase name used in configuration files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Any => "any",
        }
    }

    fn matches(self, status: Status) -> bool {
        match self {
            Self::Success => status.is_success(),
            Self::Failure => status.is_failure(),
            Self::Any => status.is_completed(),
        }
    }
}

/// Enters cooldown after a configured trigger status; during cooldown it returns
/// Failure without ticking the child.
///
/// By default the cooldown starts after the child succeeds. Use
/// [`Cooldown::with_trigger`] to start it after failure or either completed
/// status (`Success`/`Failure`); skipped results do not trigger a cooldown.
/// The cooldown is per activation: when the engine abandons a Running subtree it
/// calls `abort → reset`, which clears the timer, matching [`Limiter`]. Store
/// the timestamp in a blackboard slot if it must survive preemption.
pub struct Cooldown<W> {
    name: String,
    child: BoxedNode<W>,
    duration: Duration,
    trigger: CooldownTrigger,
    last_triggered: Option<Duration>,
}

impl<W> Cooldown<W> {
    /// Creates the node with the default `Success` trigger.
    #[must_use]
    pub fn new(duration: Duration, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Cooldown"),
            child,
            duration,
            trigger: CooldownTrigger::Success,
            last_triggered: None,
        }
    }

    /// Sets which child outcome starts the cooldown timer.
    #[must_use]
    pub fn with_trigger(mut self, trigger: CooldownTrigger) -> Self {
        self.trigger = trigger;
        self
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The configured cooldown trigger.
    #[must_use]
    pub fn trigger(&self) -> CooldownTrigger {
        self.trigger
    }
}

impl<W> Node<W> for Cooldown<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        if let Some(last) = self.last_triggered
            && now.saturating_sub(last) < self.duration
        {
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        if self.trigger.matches(status) {
            self.last_triggered = Some(now);
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.last_triggered = None;
        self.child.reset();
    }

    fn normalize_time(&mut self, now: Time) {
        if self
            .last_triggered
            .is_some_and(|last_triggered| last_triggered > now.now)
        {
            self.last_triggered = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Cooldown
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (
                String::from("duration_ms"),
                alloc::format!("{}", self.duration.as_millis())
            ),
            (String::from("trigger"), String::from(self.trigger.as_str())),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.last_triggered))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(last_triggered) = state::decode::<Option<Duration>>(bytes) else {
            return false;
        };
        self.last_triggered = last_triggered;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.last_triggered,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_triggered, child)) =
            state::decode::<(Option<Duration>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.last_triggered = last_triggered;
        true
    }
}

// ==================== Timeout ====================

/// Aborts the child and returns Failure once it has been Running longer than
/// `duration`.
///
/// With `duration` of 0 the first tick returns Failure immediately without
/// ticking the child, and `reset` is not called on a child that has never run.
pub struct Timeout<W> {
    name: String,
    child: BoxedNode<W>,
    duration: Duration,
    start: Option<Duration>,
    child_running: bool,
}

impl<W> Timeout<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(duration: Duration, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Timeout"),
            child,
            duration,
            start: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Timeout<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        let start = *self.start.get_or_insert(now);

        if now.saturating_sub(start) >= self.duration {
            self.start = None;
            if self.child_running {
                ctx.abort_child(0, &mut self.child, AbortReason::Timeout);
            }
            self.child_running = false;
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();

        match status {
            Status::Running => Status::Running,
            other => {
                self.start = None;
                self.child_running = false;
                other
            }
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.start = None;
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.start = None;
        self.child_running = false;
        self.child.reset();
    }

    fn normalize_time(&mut self, now: Time) {
        if self.start.is_some_and(|start| start > now.now) {
            self.start = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Timeout
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("duration_ms"),
            alloc::format!("{}", self.duration.as_millis())
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.start, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((start, child_running)) = state::decode::<(Option<Duration>, bool)>(bytes) else {
            return false;
        };
        self.start = start;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.start,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((start, child_running, child)) =
            state::decode::<(Option<Duration>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.start = start;
        self.child_running = child_running;
        true
    }
}

// ==================== Usage limits ====================

/// Lets the child produce at most `max` terminal results; afterwards it returns
/// Failure directly.
///
/// `Failure` also counts. The count persists across ticks, but a global
/// `reset()` or the `abort→reset` performed when the engine abandons a Running
/// subtree clears it; in other words, `Limiter` is a per-activation quota. For a
/// quota that survives preemption, keep the count in a typed blackboard slot.
pub struct Limiter<W> {
    name: String,
    child: BoxedNode<W>,
    max: NonZeroUsize,
    used: usize,
}

impl<W> Limiter<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(max: NonZeroUsize, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Limiter"),
            child,
            max,
            used: 0,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Limiter<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.used >= self.max.get() {
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        if status.is_completed() {
            self.used += 1;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.used = 0;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Limiter
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("max"), alloc::format!("{}", self.max.get()))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.used))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(used) = state::decode::<usize>(bytes) else {
            return false;
        };
        if used > self.max.get() {
            return false;
        }
        self.used = used;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.used, self.child.save_state())))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((used, child)) = state::decode::<(usize, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if used > self.max.get() || !load_child_state(&mut self.child, child) {
            return false;
        }
        self.used = used;
        true
    }
}

type GuardFn<W> = Box<dyn for<'a> Fn(&Context<'a, W>) -> bool + Send>;

/// Conditional guard: ticks the child while the condition is true, otherwise
/// returns `Failure` directly.
///
/// The condition is re-evaluated every tick; when it turns false while the
/// child was `Running` on the previous tick, the child is `abort → reset`
/// first. Suited to reactive guards such as "keep chasing/casting only while
/// the target is still valid".
///
/// This is equivalent to the common `ReactiveSequence(condition, child)` shape,
/// but without the explicit condition leaf, and its semantics are more direct
/// in `describe()`/Tracer.
pub struct Guard<W> {
    name: String,
    condition: GuardFn<W>,
    child: BoxedNode<W>,
    running: bool,
}

impl<W> Guard<W> {
    /// Creates the node from a condition closure and a child.
    #[must_use]
    pub fn new<F>(condition: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: String::from("Guard"),
            condition: Box::new(condition),
            child,
            running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Guard<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if !(self.condition)(ctx) {
            if self.running {
                ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
                self.running = false;
            }
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.running = status.is_running();
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
            self.running = false;
        }
    }

    fn reset(&mut self) {
        self.running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Guard
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.running = running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.running, self.child.save_state())))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.running = running;
        true
    }
}

/// Time-window quota decorator.
///
/// Allows the child at most `max` terminal results within one `window`;
/// `Running` does not consume quota. When the quota is exhausted it returns
/// `Failure` directly without ticking the child. The window slides according to
/// `now` from [`Context::time`]; `window = 0` is equivalent to no throttling.
///
/// Compared with [`Limiter`]: `Limiter` caps a fixed count per activation;
/// `Throttle` restores quota by time window, making it suitable for limiting
/// the rate of key presses, abilities, or network requests.
///
/// The window and quota are per activation: `abort → reset` (preemption) clears
/// them. Store the window state in a blackboard slot if it must survive
/// preemption.
pub struct Throttle<W> {
    name: String,
    child: BoxedNode<W>,
    window: Duration,
    max: NonZeroUsize,
    window_start: Option<Duration>,
    used: usize,
}

impl<W> Throttle<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(window: Duration, max: NonZeroUsize, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Throttle"),
            child,
            window,
            max,
            window_start: None,
            used: 0,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Throttle<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        let expired = self
            .window_start
            .is_none_or(|start| now.saturating_sub(start) >= self.window);

        if expired {
            self.window_start = Some(now);
            self.used = 0;
        }

        if self.used >= self.max.get() {
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        if status.is_completed() {
            self.used += 1;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        self.window_start = None;
        self.used = 0;
    }

    fn reset(&mut self) {
        self.window_start = None;
        self.used = 0;
        self.child.reset();
    }

    fn normalize_time(&mut self, now: Time) {
        if self
            .window_start
            .is_some_and(|window_start| window_start > now.now)
        {
            self.window_start = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Throttle
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (
                String::from("window_ms"),
                alloc::format!("{}", self.window.as_millis())
            ),
            (String::from("max"), alloc::format!("{}", self.max.get())),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.window_start, self.used)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((window_start, used)) = state::decode::<(Option<Duration>, usize)>(bytes) else {
            return false;
        };
        if used > self.max.get() {
            return false;
        }
        self.window_start = window_start;
        self.used = used;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.window_start,
            self.used,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((window_start, used, child)) =
            state::decode::<(Option<Duration>, usize, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if used > self.max.get() || !load_child_state(&mut self.child, child) {
            return false;
        }
        self.window_start = window_start;
        self.used = used;
        true
    }
}

// ==================== OnChange ====================

/// Aborts a running child when a watched blackboard key changes.
///
/// On activation the node records the current per-key version
/// ([`crate::Blackboard::key_version`]). While the child runs, each tick checks
/// whether the watched key was written, removed, or invalidated by a clear;
/// when its version changed the child is `abort → reset` and the node returns
/// `Failure` (allowing a reactive parent to re-decide). The next activation
/// snapshots the new version and starts the child again. Changes to other keys
/// and reads do not affect the node.
///
/// The observer detects writes/removals of the key, including writing the same
/// value again.
pub struct OnChange<W, T: Send + Sync + 'static> {
    name: String,
    key: Key<T>,
    child: BoxedNode<W>,
    last_version: Option<u64>,
    child_running: bool,
}

impl<W, T: Send + Sync + 'static> OnChange<W, T> {
    /// Creates the decorator for `key` around `child`; the default name is
    /// `OnChange`.
    #[must_use]
    pub fn new(name: impl Into<String>, key: &Key<T>, child: BoxedNode<W>) -> Self {
        Self {
            name: name.into(),
            key: *key,
            child,
            last_version: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The watched blackboard key.
    #[must_use]
    pub fn key(&self) -> &Key<T> {
        &self.key
    }
}

impl<W, T: Send + Sync + 'static> Node<W> for OnChange<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let version = ctx.with_blackboard(|board| board.key_version(&self.key));
        if self.last_version.is_none() {
            self.last_version = Some(version);
        } else if self.last_version != Some(version) {
            self.last_version = Some(version);
            if self.child_running {
                ctx.abort_child(0, &mut self.child, AbortReason::Changed);
            }
            self.child_running = false;
            return Status::Failure;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.last_version = None;
            self.child_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.last_version = None;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.last_version = None;
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::OnChange
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.last_version, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_version, child_running)) = state::decode::<(Option<u64>, bool)>(bytes)
        else {
            return false;
        };
        self.last_version = last_version;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.last_version,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_version, child_running, child)) =
            state::decode::<(Option<u64>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.last_version = last_version;
        self.child_running = child_running;
        true
    }
}

// ==================== OnConditionChange / OnEvent ====================

/// Aborts a running child when a predicate's boolean result changes.
///
/// The first tick records the predicate value and ticks the child. Later ticks
/// compare the predicate value: when it differs from the recorded value a
/// running child is `abort → reset` and the node returns `Failure`. Once the
/// child reaches a terminal status the recorded value is cleared for the next
/// activation.
pub struct OnConditionChange<W> {
    name: String,
    predicate: GuardFn<W>,
    child: BoxedNode<W>,
    last_value: Option<bool>,
    child_running: bool,
}

impl<W> OnConditionChange<W> {
    /// Creates the decorator from a predicate and child.
    #[must_use]
    pub fn new<F>(predicate: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: String::from("OnConditionChange"),
            predicate: Box::new(predicate),
            child,
            last_value: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for OnConditionChange<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let current = (self.predicate)(ctx);
        if let Some(previous) = self.last_value {
            if previous != current {
                self.last_value = Some(current);
                if self.child_running {
                    ctx.abort_child(0, &mut self.child, AbortReason::Changed);
                }
                self.child_running = false;
                return Status::Failure;
            }
        } else {
            self.last_value = Some(current);
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.last_value = None;
            self.child_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.last_value = None;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.last_value = None;
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::OnConditionChange
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.last_value, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_value, child_running)) = state::decode::<(Option<bool>, bool)>(bytes) else {
            return false;
        };
        self.last_value = last_value;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.last_value,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_value, child_running, child)) =
            state::decode::<(Option<bool>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.last_value = last_value;
        self.child_running = child_running;
        true
    }
}

/// Aborts a running child when the event queue has a pending event.
///
/// Events are only consumed while the child is running; the event that
/// interrupts the child is consumed and the node returns `Failure`.
pub struct OnEvent<W, T: Send + Sync + 'static> {
    name: String,
    key: EventKey<T>,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W, T: Send + Sync + 'static> OnEvent<W, T> {
    /// Creates the decorator for an event key and child.
    #[must_use]
    pub fn new(key: EventKey<T>, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("OnEvent"),
            key,
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The watched event key.
    #[must_use]
    pub fn key(&self) -> &EventKey<T> {
        &self.key
    }
}

impl<W, T: Send + Sync + 'static> Node<W> for OnEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.child_running && self.key.pop(ctx).is_some() {
            ctx.abort_child(0, &mut self.child, AbortReason::Changed);
            self.child_running = false;
            return Status::Failure;
        }
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::OnEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        true
    }
}

/// Aborts a running child when a broadcast event arrives on a subscription.
///
/// The subscription starts at the current channel tail on activation and does
/// not consume events for other subscribers.
pub struct OnBroadcastEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    key: BroadcastEventKey<T>,
    subscription: Option<EventSubscription<T>>,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W, T: Clone + Send + Sync + 'static> OnBroadcastEvent<W, T> {
    /// Creates the decorator for a broadcast event key and child.
    #[must_use]
    pub fn new(key: BroadcastEventKey<T>, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("OnBroadcastEvent"),
            key,
            subscription: None,
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The watched broadcast event key.
    #[must_use]
    pub fn key(&self) -> &BroadcastEventKey<T> {
        &self.key
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for OnBroadcastEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.subscription.is_none() {
            self.subscription = Some(self.key.subscribe(ctx));
        }
        let interrupted = self.child_running
            && self
                .subscription
                .as_mut()
                .is_some_and(|subscription| subscription.next(ctx).is_some());
        if interrupted {
            ctx.abort_child(0, &mut self.child, AbortReason::Changed);
            self.child_running = false;
            self.subscription = None;
            return Status::Failure;
        }
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.child_running = false;
            self.subscription = None;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
        self.subscription = None;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.subscription = None;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::OnBroadcastEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        self.subscription = None;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        self.subscription = None;
        true
    }
}

/// Aborts a running child when any of several broadcast event channels receives
/// an event.
///
/// Subscriptions start at each channel's current tail on activation and do not
/// consume events for other subscribers.
pub struct OnAnyBroadcastEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    keys: Vec<BroadcastEventKey<T>>,
    subscriptions: Option<Vec<EventSubscription<T>>>,
    child: BoxedNode<W>,
    child_running: bool,
}

impl<W, T: Clone + Send + Sync + 'static> OnAnyBroadcastEvent<W, T> {
    /// Creates the decorator for a list of broadcast event keys and child.
    #[must_use]
    pub fn new(keys: Vec<BroadcastEventKey<T>>, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("OnAnyBroadcastEvent"),
            keys,
            subscriptions: None,
            child,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The watched broadcast event keys.
    #[must_use]
    pub fn keys(&self) -> &[BroadcastEventKey<T>] {
        &self.keys
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for OnAnyBroadcastEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.subscriptions.is_none() {
            self.subscriptions = Some(self.keys.iter().map(|key| key.subscribe(ctx)).collect());
        }
        let interrupted = self.child_running
            && self.subscriptions.as_mut().is_some_and(|subscriptions| {
                subscriptions
                    .iter_mut()
                    .any(|subscription| subscription.next(ctx).is_some())
            });
        if interrupted {
            ctx.abort_child(0, &mut self.child, AbortReason::Changed);
            self.child_running = false;
            self.subscriptions = None;
            return Status::Failure;
        }
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.child_running = false;
            self.subscriptions = None;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
        self.subscriptions = None;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.subscriptions = None;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::OnAnyBroadcastEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        let names: Vec<&str> = self.keys.iter().map(BroadcastEventKey::name).collect();
        alloc::vec![(String::from("events"), names.join(","))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        self.subscriptions = None;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        self.subscriptions = None;
        true
    }
}

// ==================== Delay / RetryBackoff / RunOnce ====================

/// Waits a duration of virtual time before ticking the child.
///
/// The timer starts on the first tick of an activation and registers a wake
/// deadline. After the child reaches a terminal status the next tick starts a
/// fresh delay.
pub struct Delay<W> {
    name: String,
    child: BoxedNode<W>,
    duration: Duration,
    started: Option<Duration>,
    child_running: bool,
}

impl<W> Delay<W> {
    /// Creates the decorator for a duration and child.
    #[must_use]
    pub fn new(duration: Duration, child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("Delay"),
            child,
            duration,
            started: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The configured delay duration.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }
}

impl<W> Node<W> for Delay<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        let started = match self.started {
            Some(started) if started <= now => started,
            _ => {
                self.started = Some(now);
                now
            }
        };
        let deadline = started.saturating_add(self.duration);
        if now < deadline {
            ctx.wake_at(deadline);
            return Status::Running;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.started = None;
            self.child_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.started = None;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.started = None;
        self.child_running = false;
        self.child.reset();
    }

    fn normalize_time(&mut self, now: Time) {
        if self.started.is_some_and(|started| started > now.now) {
            self.started = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Delay
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("duration_ms"),
            alloc::format!("{}", self.duration.as_millis())
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.started, self.child_running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((started, child_running)) = state::decode::<(Option<Duration>, bool)>(bytes)
        else {
            return false;
        };
        self.started = started;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.started,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((started, child_running, child)) =
            state::decode::<(Option<Duration>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.started = started;
        self.child_running = child_running;
        true
    }
}

/// Retries a failed child using exponential virtual-time backoff.
///
/// Each failure waits `initial_delay * 2^(failures - 1)` capped at `max_delay`
/// before the next attempt; `max_attempts` bounds the total attempts. While
/// waiting the node returns `Running` and registers a wake deadline.
pub struct RetryBackoff<W> {
    name: String,
    child: BoxedNode<W>,
    max_attempts: NonZeroUsize,
    initial_delay: Duration,
    max_delay: Duration,
    attempts: usize,
    next_ready: Option<Duration>,
    child_running: bool,
}

impl<W> RetryBackoff<W> {
    /// Creates the decorator; `max_delay` is clamped to at least
    /// `initial_delay`.
    #[must_use]
    pub fn new(
        max_attempts: NonZeroUsize,
        initial_delay: Duration,
        max_delay: Duration,
        child: BoxedNode<W>,
    ) -> Self {
        Self {
            name: String::from("RetryBackoff"),
            child,
            max_attempts,
            initial_delay,
            max_delay: max_delay.max(initial_delay),
            attempts: 0,
            next_ready: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn delay_for_attempts(&self, attempts: usize) -> Duration {
        if self.initial_delay.is_zero() || self.max_delay.is_zero() {
            return Duration::ZERO;
        }
        let mut delay = self.initial_delay;
        let mut count = 1;
        while count < attempts && delay < self.max_delay {
            let next = delay.saturating_mul(2).min(self.max_delay);
            if next == delay {
                break;
            }
            delay = next;
            count += 1;
        }
        delay.min(self.max_delay)
    }

    fn valid_restored_state(
        &self,
        attempts: usize,
        next_ready: Option<Duration>,
        child_running: bool,
    ) -> bool {
        if attempts > self.max_attempts.get() {
            return false;
        }
        match (attempts, child_running, next_ready) {
            (0, _, Some(_)) => false,
            (0, _, None) => true,
            (_, false, None) => false,
            (_, true, Some(_)) => false,
            _ => true,
        }
    }
}

impl<W> Node<W> for RetryBackoff<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.attempts >= self.max_attempts.get() {
            self.attempts = 0;
            self.next_ready = None;
            self.child_running = false;
            return Status::Failure;
        }

        let now = ctx.time().now;
        if let Some(ready_at) = self.next_ready {
            if now < ready_at {
                ctx.wake_at(ready_at);
                return Status::Running;
            }
            self.next_ready = None;
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        match status {
            Status::Success => {
                self.attempts = 0;
                self.next_ready = None;
                self.child_running = false;
                Status::Success
            }
            Status::Skipped => {
                self.child_running = false;
                self.attempts = 0;
                self.next_ready = None;
                self.child.reset();
                Status::Skipped
            }
            Status::Running => Status::Running,
            Status::Failure => {
                self.child_running = false;
                self.attempts += 1;
                if self.attempts >= self.max_attempts.get() {
                    self.attempts = 0;
                    self.next_ready = None;
                    Status::Failure
                } else {
                    let delay = self.delay_for_attempts(self.attempts);
                    let ready_at = now.saturating_add(delay);
                    self.next_ready = Some(ready_at);
                    ctx.wake_at(ready_at);
                    Status::Running
                }
            }
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.attempts = 0;
        self.next_ready = None;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.attempts = 0;
        self.next_ready = None;
        self.child_running = false;
        self.child.reset();
    }

    fn normalize_time(&mut self, now: Time) {
        if self.next_ready.is_some_and(|ready_at| ready_at > now.now) {
            self.next_ready = Some(now.now);
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::RetryBackoff
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (
                String::from("max_attempts"),
                alloc::format!("{}", self.max_attempts.get())
            ),
            (
                String::from("initial_delay_ms"),
                alloc::format!("{}", self.initial_delay.as_millis())
            ),
            (
                String::from("max_delay_ms"),
                alloc::format!("{}", self.max_delay.as_millis())
            ),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.attempts,
            self.next_ready,
            self.child_running,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((attempts, next_ready, child_running)) =
            state::decode::<(usize, Option<Duration>, bool)>(bytes)
        else {
            return false;
        };
        if !self.valid_restored_state(attempts, next_ready, child_running) {
            return false;
        }
        self.attempts = attempts;
        self.next_ready = next_ready;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.attempts,
            self.next_ready,
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((attempts, next_ready, child_running, child)) =
            state::decode::<(usize, Option<Duration>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !self.valid_restored_state(attempts, next_ready, child_running) {
            return false;
        }
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.attempts = attempts;
        self.next_ready = next_ready;
        self.child_running = child_running;
        true
    }
}

/// Runs the child once, caching its terminal status until reset.
///
/// While the child returns `Running` the node keeps ticking it. Once the child
/// returns `Success` or `Failure` the node caches that status and returns it on
/// subsequent ticks without ticking the child again. `reset` clears the cache.
pub struct RunOnce<W> {
    name: String,
    child: BoxedNode<W>,
    cached: Option<Status>,
    child_running: bool,
}

impl<W> RunOnce<W> {
    /// Creates the decorator around a child.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("RunOnce"),
            child,
            cached: None,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The cached terminal status, if the child has completed once.
    #[must_use]
    pub fn cached_status(&self) -> Option<Status> {
        self.cached
    }
}

impl<W> Node<W> for RunOnce<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if let Some(status) = self.cached {
            return status;
        }
        let status = ctx.tick_child(0, &mut self.child);
        if status.is_running() {
            self.child_running = true;
        } else if status.is_skipped() {
            self.child_running = false;
            self.child.reset();
        } else {
            self.cached = Some(status);
            self.child_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.cached = None;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.cached = None;
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::RunOnce
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.cached.map(status_to_state_byte),
            self.child_running,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((cached, child_running)) = state::decode::<(Option<u8>, bool)>(bytes) else {
            return false;
        };
        let Some(cached) = parse_run_once_cache(cached) else {
            return false;
        };
        if cached.is_some() && child_running {
            return false;
        }
        self.cached = cached;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.cached.map(status_to_state_byte),
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((cached, child_running, child)) =
            state::decode::<(Option<u8>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        let Some(cached) = parse_run_once_cache(cached) else {
            return false;
        };
        if cached.is_some() && child_running {
            return false;
        }
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.cached = cached;
        self.child_running = child_running;
        true
    }
}

fn parse_run_once_cache(cached: Option<u8>) -> Option<Option<Status>> {
    match cached {
        None => Some(None),
        Some(value) => match status_from_state_byte(value) {
            Some(status) if matches!(status, Status::Success | Status::Failure) => {
                Some(Some(status))
            }
            _ => None,
        },
    }
}

// ==================== EntryAction / ExitAction / StatusMap ====================

type ActionHookFn<W> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> Status + Send>;

enum ActionHook<W> {
    Closure(ActionHookFn<W>),
    Node(BoxedNode<W>),
}

impl<W> ActionHook<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>, slot: usize) -> Status {
        match self {
            Self::Closure(entry) => {
                let _ = slot;
                entry(ctx)
            }
            Self::Node(node) => ctx.tick_hook(slot, node),
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>, slot: usize) {
        if let Self::Node(node) = self {
            ctx.abort_hook(slot, node, AbortReason::Preempted);
        }
    }

    fn reset(&mut self) {
        if let Self::Node(node) = self {
            node.reset();
        }
    }

    fn normalize_time(&mut self, now: Time) {
        if let Self::Node(node) = self {
            crate::tree::normalize_time_tree(node, now);
        }
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        if let Self::Node(node) = self {
            crate::tree::abort_terminal_children(node, ctx);
        }
    }

    fn reseed(&mut self, seed: u64) {
        if let Self::Node(node) = self {
            node.reseed(seed);
        }
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        match self {
            Self::Closure(_) => None,
            Self::Node(node) => node.save_state(),
        }
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        match self {
            Self::Closure(_) => bytes.is_empty(),
            Self::Node(node) => node.load_state(bytes),
        }
    }
}

/// Runs an entry action before the wrapped child's first tick in each activation.
///
/// The entry action is ticked at most once per activation until it returns a
/// terminal status. `Success` proceeds to tick the child in the same tick;
/// `Running` keeps returning `Running` and retries the entry action on later
/// ticks; `Failure` ends the activation without ticking the child. Once the
/// child reaches a terminal status the next tick starts a new activation and
/// runs the entry action again.
pub struct EntryAction<W> {
    name: String,
    entry: ActionHook<W>,
    child: BoxedNode<W>,
    active: bool,
    entry_done: bool,
    child_running: bool,
}

impl<W> EntryAction<W> {
    /// Creates the decorator from an entry action closure and child.
    #[must_use]
    pub fn new<F>(entry: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        Self {
            name: String::from("EntryAction"),
            entry: ActionHook::Closure(Box::new(entry)),
            child,
            active: false,
            entry_done: false,
            child_running: false,
        }
    }

    /// Creates the decorator from a node that runs on entry.
    #[must_use]
    pub fn from_node(name: impl Into<String>, entry: BoxedNode<W>, child: BoxedNode<W>) -> Self {
        Self {
            name: name.into(),
            entry: ActionHook::Node(entry),
            child,
            active: false,
            entry_done: false,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for EntryAction<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if !self.active {
            self.active = true;
            self.entry_done = false;
            self.child_running = false;
        }
        if !self.entry_done {
            match self.entry.tick(ctx, ENTRY_HOOK_PATH_INDEX) {
                Status::Failure => {
                    self.active = false;
                    self.entry.reset();
                    return Status::Failure;
                }
                Status::Skipped => {
                    self.active = false;
                    self.entry.reset();
                    return Status::Skipped;
                }
                Status::Running => return Status::Running,
                Status::Success => {
                    self.entry_done = true;
                    self.entry.reset();
                }
            }
        }

        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.active = false;
            self.entry_done = false;
            self.child_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.active && !self.entry_done {
            self.entry.abort(ctx, ENTRY_HOOK_PATH_INDEX);
            self.entry.reset();
        }
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.active = false;
        self.entry_done = false;
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.active = false;
        self.entry_done = false;
        self.child_running = false;
        self.entry.reset();
        self.child.reset();
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        self.entry.abort_terminal(ctx);
    }

    fn normalize_time(&mut self, now: Time) {
        self.entry.normalize_time(now);
    }

    fn reseed(&mut self, seed: u64) {
        self.child.reseed(crate::random::derive_seed(seed, 0));
        self.entry.reseed(crate::random::derive_seed(
            seed,
            ENTRY_HOOK_PATH_INDEX as u64,
        ));
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::EntryAction
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.entry_done,
            self.child_running,
            self.entry.save_state(),
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, entry_done, child_running, entry_state)) =
            state::decode::<(bool, bool, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !active && (entry_done || child_running) {
            return false;
        }
        if let Some(entry_state) = entry_state
            && !self.entry.load_state(&entry_state)
        {
            return false;
        }
        self.active = active;
        self.entry_done = entry_done;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.entry_done,
            self.child_running,
            self.entry.save_state(),
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, entry_done, child_running, entry_state, child)) =
            state::decode::<(bool, bool, bool, Option<Vec<u8>>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if !active && (entry_done || child_running) {
            return false;
        }
        if let Some(entry_state) = entry_state
            && !self.entry.load_state(&entry_state)
        {
            return false;
        }
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.active = active;
        self.entry_done = entry_done;
        self.child_running = child_running;
        true
    }
}

/// Runs an exit action when the wrapped child terminates or is aborted.
///
/// The exit action runs after the child reaches `Success`/`Failure` or after a
/// running child is aborted; its returned status is ignored because the child's
/// status is what the decorator reports. It never runs twice for one activation.
/// When the decorator is reset without an active child, the exit action does not
/// run.
pub struct ExitAction<W> {
    name: String,
    exit: ActionHook<W>,
    child: BoxedNode<W>,
    active: bool,
    child_running: bool,
}

impl<W> ExitAction<W> {
    /// Creates the decorator from an exit action closure and child.
    #[must_use]
    pub fn new<F>(exit: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        Self {
            name: String::from("ExitAction"),
            exit: ActionHook::Closure(Box::new(exit)),
            child,
            active: false,
            child_running: false,
        }
    }

    /// Creates the decorator from a node that runs on exit.
    #[must_use]
    pub fn from_node(name: impl Into<String>, exit: BoxedNode<W>, child: BoxedNode<W>) -> Self {
        Self {
            name: name.into(),
            exit: ActionHook::Node(exit),
            child,
            active: false,
            child_running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn run_exit(&mut self, ctx: &mut Context<'_, W>) {
        let _ = self.exit.tick(ctx, EXIT_HOOK_PATH_INDEX);
        self.exit.reset();
    }
}

impl<W> Node<W> for ExitAction<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        self.active = true;
        let status = ctx.tick_child(0, &mut self.child);
        self.child_running = status.is_running();
        if !status.is_running() {
            self.active = false;
            self.child_running = false;
            self.run_exit(ctx);
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        let was_active = self.active;
        self.active = false;
        self.child_running = false;
        if was_active {
            self.run_exit(ctx);
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.child_running = false;
        self.exit.reset();
        self.child.reset();
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        self.exit.abort_terminal(ctx);
    }

    fn normalize_time(&mut self, now: Time) {
        self.exit.normalize_time(now);
    }

    fn reseed(&mut self, seed: u64) {
        self.child.reseed(crate::random::derive_seed(seed, 0));
        self.exit.reseed(crate::random::derive_seed(
            seed,
            EXIT_HOOK_PATH_INDEX as u64,
        ));
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ExitAction
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.child_running,
            self.exit.save_state(),
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, child_running, exit_state)) =
            state::decode::<(bool, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if child_running && !active {
            return false;
        }
        if let Some(exit_state) = exit_state
            && !self.exit.load_state(&exit_state)
        {
            return false;
        }
        self.active = active;
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.child_running,
            self.exit.save_state(),
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, child_running, exit_state, child)) =
            state::decode::<(bool, bool, Option<Vec<u8>>, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if child_running && !active {
            return false;
        }
        if let Some(exit_state) = exit_state
            && !self.exit.load_state(&exit_state)
        {
            return false;
        }
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.active = active;
        self.child_running = child_running;
        true
    }
}

/// Remaps each child status through a configurable table.
///
/// By default all four statuses map to themselves. `map_success`,
/// `map_failure`, `map_running`, and `map_skipped` change the returned status.
/// When a running child is mapped to a terminal status, the child is aborted
/// and reset before the mapped status is returned so it starts fresh on the
/// next activation.
pub struct StatusMap<W> {
    name: String,
    child: BoxedNode<W>,
    success: Status,
    failure: Status,
    running: Status,
    skipped: Status,
    child_running: bool,
}

impl<W> StatusMap<W> {
    /// Creates an identity status-mapping decorator.
    #[must_use]
    pub fn new(child: BoxedNode<W>) -> Self {
        Self {
            name: String::from("StatusMap"),
            child,
            success: Status::Success,
            failure: Status::Failure,
            running: Status::Running,
            skipped: Status::Skipped,
            child_running: false,
        }
    }

    /// Sets the status returned when the child succeeds.
    #[must_use]
    pub fn map_success(mut self, status: Status) -> Self {
        self.success = status;
        self
    }

    /// Sets the status returned when the child fails.
    #[must_use]
    pub fn map_failure(mut self, status: Status) -> Self {
        self.failure = status;
        self
    }

    /// Sets the status returned when the child is running.
    #[must_use]
    pub fn map_running(mut self, status: Status) -> Self {
        self.running = status;
        self
    }

    /// Sets the status returned when the child is skipped.
    #[must_use]
    pub fn map_skipped(mut self, status: Status) -> Self {
        self.skipped = status;
        self
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for StatusMap<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let raw = ctx.tick_child(0, &mut self.child);
        let mapped = match raw {
            Status::Success => self.success,
            Status::Failure => self.failure,
            Status::Running => self.running,
            Status::Skipped => self.skipped,
        };
        if raw.is_running() {
            if mapped.is_running() {
                self.child_running = true;
            } else {
                self.child_running = false;
                ctx.abort_child(0, &mut self.child, AbortReason::Mapped);
            }
        } else {
            self.child_running = false;
        }
        mapped
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.child_running {
            ctx.abort_child(0, &mut self.child, AbortReason::Preempted);
        }
        self.child_running = false;
    }

    fn reset(&mut self) {
        self.child_running = false;
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::StatusMap
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("success"), alloc::format!("{}", self.success)),
            (String::from("failure"), alloc::format!("{}", self.failure)),
            (String::from("running"), alloc::format!("{}", self.running)),
            (String::from("skipped"), alloc::format!("{}", self.skipped)),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        single_child(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        single_child_mut(&mut self.child)
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.child_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(child_running) = state::decode::<bool>(bytes) else {
            return false;
        };
        self.child_running = child_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.child_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((child_running, child)) = state::decode::<(bool, Option<Vec<u8>>)>(bytes) else {
            return false;
        };
        if !load_child_state(&mut self.child, child) {
            return false;
        }
        self.child_running = child_running;
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::blackboard::Blackboard;
    use crate::leaf::Action;
    use crate::time::Time;

    use super::*;

    fn context<'a>(world: &'a mut (), board: &'a mut Blackboard) -> Context<'a, ()> {
        Context::new(world, board, Time::ZERO)
    }

    #[test]
    fn probability_zero_and_one_are_deterministic() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);
        let mut never = Probability::<()>::new(
            0.0,
            1,
            Box::new(Action::new("child", move |_| {
                calls_in_action.fetch_add(1, Ordering::Relaxed);
                Status::Success
            })),
        );
        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);
        assert_eq!(never.tick(&mut ctx), Status::Failure);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        let mut always = Probability::<()>::new(
            1.0,
            1,
            Box::new(Action::<()>::new("child", |_| Status::Success)),
        );
        assert_eq!(always.tick(&mut ctx), Status::Success);
        assert_eq!(always.tick(&mut ctx), Status::Success);
    }

    #[test]
    fn probability_is_reproducible_after_reset() {
        fn run(seed: u64) -> Vec<Status> {
            let mut node = Probability::<()>::new(
                0.5,
                seed,
                Box::new(Action::<()>::new("child", |_| Status::Success)),
            );
            let mut world = ();
            let mut board = Blackboard::new();
            let mut ctx = context(&mut world, &mut board);
            (0..16).map(|_| node.tick(&mut ctx)).collect()
        }

        let first = run(42);
        assert_eq!(run(42), first);
        node_reset_check();
    }

    fn node_reset_check() {
        let mut node = Probability::<()>::new(
            0.5,
            42,
            Box::new(Action::<()>::new("child", |_| Status::Success)),
        );
        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);
        let first: Vec<Status> = (0..8).map(|_| node.tick(&mut ctx)).collect();
        node.reset();
        let second: Vec<Status> = (0..8).map(|_| node.tick(&mut ctx)).collect();
        assert_eq!(first, second);
    }

    #[test]
    fn while_repeats_and_aborts_on_condition_end() {
        let calls = Arc::new(AtomicU32::new(0));
        let aborts = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);
        let aborts_in_action = Arc::clone(&aborts);
        let mut node = While::<bool>::new(
            |ctx| *ctx.world_ref(),
            Box::new(
                Action::<bool>::new("step", move |_| {
                    calls_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Running
                })
                .with_abort(move |_| {
                    aborts_in_action.fetch_add(1, Ordering::Relaxed);
                }),
            ),
        );

        let mut world = true;
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        *ctx.world() = false;
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);

        let calls_after_end = calls.load(Ordering::Relaxed);
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), calls_after_end);
    }

    #[test]
    fn repeat_runs_child_n_times() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("count", move |_| {
            calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });

        let mut node = Repeat::new(NonZeroUsize::new(3).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn repeat_load_state_rejects_done_beyond_times() {
        let mut node = Repeat::new(
            NonZeroUsize::new(1).expect("non-zero"),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        );
        let bytes = state::encode(&(2_usize, Option::<Vec<u8>>::None));
        assert!(
            !node.load_state(&bytes),
            "a done count beyond `times` must be rejected"
        );
    }

    #[test]
    fn repeat_is_bounded_per_tick() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);
        let times = MAX_REPEAT_STEPS_PER_TICK + 7;

        let child = Action::<()>::new("count", move |_| {
            calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });

        let mut node = Repeat::new(NonZeroUsize::new(times).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            MAX_REPEAT_STEPS_PER_TICK as u32
        );

        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), times as u32);
    }

    #[test]
    fn repeat_charges_for_the_whole_subtree() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);
        let children: Vec<BoxedNode<()>> = (0..50)
            .map(|_| {
                let calls = Arc::clone(&calls_in_action);
                Box::new(Action::<()>::new("count", move |_| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })) as BoxedNode<()>
            })
            .collect();
        let wide = crate::composite::Sequence::new(children);
        let mut node = Repeat::new(NonZeroUsize::new(100).unwrap(), Box::new(wide));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);
        // The subtree holds 51 nodes (the sequence plus 50 actions), so a
        // 10-unit budget covers a single iteration, not ten.
        ctx.set_step_budget(10);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            50,
            "one iteration must execute the subtree once"
        );
    }

    #[test]
    fn repeat_budget_yield_does_not_abort_an_unrun_child() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_child = Arc::clone(&aborts);
        let child = Action::<()>::new("child", |_| Status::Success).with_abort(move |_| {
            aborts_in_child.fetch_add(1, Ordering::Relaxed);
        });
        let mut node = Repeat::new(NonZeroUsize::new(2).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);
        ctx.set_step_budget(0);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        node.abort(&mut ctx);
        assert_eq!(
            aborts.load(Ordering::Relaxed),
            0,
            "a child that never ticked must not receive abort"
        );
    }

    #[test]
    fn repeat_aborts_a_running_child_once() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_child = Arc::clone(&aborts);
        let child = Action::<()>::new("child", |_| Status::Running).with_abort(move |_| {
            aborts_in_child.fetch_add(1, Ordering::Relaxed);
        });
        let mut node = Repeat::new(NonZeroUsize::new(2).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        node.abort(&mut ctx);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
        node.abort(&mut ctx);
        assert_eq!(
            aborts.load(Ordering::Relaxed),
            1,
            "the child was reset after abort and must not be aborted twice"
        );
    }

    #[test]
    fn retry_attempts_once_per_tick() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("fail", move |_| {
            calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Failure
        });

        let mut node = Retry::new(NonZeroUsize::new(2).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        assert_eq!(node.tick(&mut ctx), Status::Failure);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn until_success_retries_next_tick() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("eventually", move |_| {
            let attempt = calls_in_action.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                Status::Failure
            } else {
                Status::Success
            }
        });

        let mut node = UntilSuccess::new(Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Running);
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn limiter_stops_after_max_terminal_results() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("once", move |_| {
            calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });

        let mut node = Limiter::new(NonZeroUsize::new(1).unwrap(), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(node.tick(&mut ctx), Status::Failure);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn until_failure_succeeds_when_child_fails() {
        let child = Action::<()>::new("fail", |_| Status::Failure);
        let mut node = UntilFailure::new(Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Success);
    }

    #[test]
    fn zero_timeout_does_not_reset_untouched_child() {
        let resets = Arc::new(AtomicU32::new(0));
        let resets_in_cb = Arc::clone(&resets);

        let child = Action::<()>::new("work", |_| Status::Running).with_reset(move || {
            resets_in_cb.fetch_add(1, Ordering::Relaxed);
        });

        let mut node = Timeout::new(Duration::ZERO, Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);

        assert_eq!(node.tick(&mut ctx), Status::Failure);
        assert_eq!(resets.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn cooldown_starts_only_after_success() {
        let child = Action::<()>::new("fail", |_| Status::Failure);
        let mut node = Cooldown::new(Duration::from_millis(100), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = context(&mut world, &mut board);
        assert_eq!(node.tick(&mut ctx), Status::Failure);

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(50, 50));
        assert_eq!(node.tick(&mut ctx), Status::Failure);
    }

    #[test]
    fn cooldown_is_per_activation() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_child = Arc::clone(&calls);
        let child = Action::<()>::new("attack", move |_| {
            calls_in_child.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });
        let mut node = Cooldown::new(Duration::from_millis(100), Box::new(child));

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(0, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);

        // Preemption performs abort -> reset, which clears the cooldown.
        node.abort(&mut ctx);
        node.reset();

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(10, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn throttle_quota_is_per_activation() {
        let mut node = Throttle::new(
            Duration::from_millis(100),
            NonZeroUsize::new(1).expect("non-zero"),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        );

        let mut world = ();
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(0, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(10, 10));
        assert_eq!(node.tick(&mut ctx), Status::Failure);

        // Preemption performs abort -> reset, which restores the quota.
        node.abort(&mut ctx);
        node.reset();

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(20, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);
    }

    #[test]
    fn guard_blocks_child_when_condition_is_false() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<bool>::new("work", move |_| {
            calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });
        let mut guard = Guard::new(|ctx: &Context<'_, bool>| *ctx.world_ref(), Box::new(child));

        let mut world = false;
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(guard.tick(&mut ctx), Status::Failure);
        assert_eq!(calls.load(Ordering::Relaxed), 0);

        world = true;
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
        assert_eq!(guard.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn guard_aborts_child_when_condition_turns_false() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let child = Action::<bool>::new("hold", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, bool>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );
        let mut guard = Guard::new(|ctx: &Context<'_, bool>| *ctx.world_ref(), Box::new(child));

        let mut world = true;
        let mut board = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
        assert_eq!(guard.tick(&mut ctx), Status::Running);

        world = false;
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
        assert_eq!(guard.tick(&mut ctx), Status::Failure);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn throttle_limits_terminal_results_per_window() {
        let mut node = Throttle::new(
            Duration::from_millis(100),
            NonZeroUsize::new(2).expect("non-zero"),
            Box::new(Action::<()>::new("ok", |_| Status::Success)),
        );

        let mut world = ();
        let mut board = Blackboard::new();

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(0, 50));
        assert_eq!(node.tick(&mut ctx), Status::Success);

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(50, 50));
        assert_eq!(node.tick(&mut ctx), Status::Success);

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(99, 49));
        assert_eq!(node.tick(&mut ctx), Status::Failure);

        // The window starts at now=0 on the first tick; quota is restored at now=100.
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(100, 1));
        assert_eq!(node.tick(&mut ctx), Status::Success);
    }

    #[test]
    fn throttle_does_not_count_running_ticks() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("eventually", move |_| {
            if calls_in_action.fetch_add(1, Ordering::Relaxed) < 2 {
                Status::Running
            } else {
                Status::Success
            }
        });
        let mut node = Throttle::new(
            Duration::from_secs(1),
            NonZeroUsize::new(1).expect("non-zero"),
            Box::new(child),
        );

        let mut world = ();
        let mut board = Blackboard::new();

        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(0, 10));
        assert_eq!(node.tick(&mut ctx), Status::Running);
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(10, 10));
        assert_eq!(node.tick(&mut ctx), Status::Running);
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(20, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(30, 10));
        assert_eq!(node.tick(&mut ctx), Status::Failure);

        node.reset();
        let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(40, 10));
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }
}
