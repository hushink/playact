//! Composite nodes: they orchestrate only `Status` transitions, never business logic.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use crate::blackboard::Key;
use crate::context::Context;
use crate::error::BuildError;
use crate::node::{BoxedNode, Kind, Node};
use crate::snapshot::{load_children, save_children, state};
use crate::status::Status;
use crate::trace::AbortReason;

/// Success/failure thresholds for `Parallel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Threshold {
    /// Every child must satisfy it.
    All,
    /// Any child satisfying it is enough.
    Any,
    /// At least `n` children must satisfy it.
    AtLeast(NonZeroUsize),
}

impl Threshold {
    /// Whether the threshold is reached when `count` out of `total` children satisfy it.
    #[must_use]
    pub fn is_satisfied(self, count: usize, total: usize) -> bool {
        match self {
            Self::All => count == total,
            Self::Any => count > 0,
            Self::AtLeast(n) => count >= n.get(),
        }
    }

    /// Whether the success threshold is reached, counting skipped children as
    /// satisfied slots only for `Threshold::All`.
    pub(crate) fn is_satisfied_with_skipped(
        self,
        successes: usize,
        skipped: usize,
        total: usize,
    ) -> bool {
        let effective_successes = match self {
            Self::All => successes + skipped,
            Self::Any | Self::AtLeast(_) => successes,
        };
        self.is_satisfied(effective_successes, total)
    }
}

fn threshold_label(threshold: Threshold) -> String {
    match threshold {
        Threshold::All => String::from("all"),
        Threshold::Any => String::from("any"),
        Threshold::AtLeast(n) => alloc::format!("at_least:{}", n.get()),
    }
}

// ==================== Memory-based sequence ====================

/// Memory-based sequence node.
///
/// Remembers the currently Running child and never re-runs steps that already
/// succeeded. Suited to combos, multi-step interactions, and other
/// "once started, finish it" flows.
pub struct Sequence<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    current: usize,
    running: bool,
    any_succeeded: bool,
}

impl<W> Sequence<W> {
    /// Creates the node from its children; the default name is `Sequence`.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        Self {
            name: String::from("Sequence"),
            children,
            current: 0,
            running: false,
            any_succeeded: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Sequence<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        while self.current < self.children.len() {
            let status = ctx.tick_child(self.current, &mut self.children[self.current]);
            match status {
                Status::Success => {
                    self.any_succeeded = true;
                    self.current += 1;
                    self.running = false;
                }
                Status::Skipped => {
                    self.current += 1;
                    self.running = false;
                }
                Status::Failure => {
                    self.current = 0;
                    self.running = false;
                    self.any_succeeded = false;
                    return Status::Failure;
                }
                Status::Running => {
                    self.running = true;
                    return Status::Running;
                }
            }
        }
        let result = if self.children.is_empty() || self.any_succeeded {
            Status::Success
        } else {
            Status::Skipped
        };
        self.current = 0;
        self.running = false;
        self.any_succeeded = false;
        result
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.running && self.current < self.children.len() {
            ctx.abort_child(
                self.current,
                &mut self.children[self.current],
                AbortReason::Preempted,
            );
        }
        self.current = 0;
        self.running = false;
        self.any_succeeded = false;
    }

    fn reset(&mut self) {
        self.current = 0;
        self.running = false;
        self.any_succeeded = false;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Sequence
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.current,
            self.running,
            self.any_succeeded,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((current, running, any_succeeded)) = state::decode::<(usize, bool, bool)>(bytes)
        else {
            return false;
        };
        if current > self.children.len() {
            return false;
        }
        self.current = current;
        self.running = running;
        self.any_succeeded = any_succeeded;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.current,
            self.running,
            self.any_succeeded,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((current, running, any_succeeded, children)) =
            state::decode::<(usize, bool, bool, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if current > self.children.len() || !load_children(&mut self.children, &children) {
            return false;
        }
        self.current = current;
        self.running = running;
        self.any_succeeded = any_succeeded;
        true
    }
}

// ==================== Reactive sequence ====================

/// Reactive sequence node.
///
/// Re-evaluates from the first child on every tick; if the previously Running
/// child is superseded by a new Running/failure result, the old child is
/// aborted first. Suited to flows whose conditions may change at any time;
/// use [`Sequence`] for combos.
pub struct ReactiveSequence<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    last_running: Option<usize>,
}

impl<W> ReactiveSequence<W> {
    /// Creates the node from its children; the default name is `ReactiveSequence`.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        Self {
            name: String::from("ReactiveSequence"),
            children,
            last_running: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for ReactiveSequence<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let mut previous = self.last_running.take();
        let mut all_skipped = !self.children.is_empty();

        for index in 0..self.children.len() {
            if let Some(old) = previous
                && index > old
            {
                // Defensive: the old Running child was skipped over, so the state is inconsistent.
                self.abort_index(ctx, old);
                previous = None;
            }

            let status = ctx.tick_child(index, &mut self.children[index]);
            match status {
                Status::Success => {
                    all_skipped = false;
                    if previous == Some(index) {
                        previous = None;
                    }
                }
                Status::Skipped => {
                    if previous == Some(index) {
                        previous = None;
                    }
                    self.children[index].reset();
                }
                Status::Failure => {
                    if let Some(old) = previous
                        && old != index
                    {
                        self.abort_index(ctx, old);
                    }
                    self.last_running = None;
                    return Status::Failure;
                }
                Status::Running => {
                    if let Some(old) = previous
                        && old != index
                    {
                        self.abort_index(ctx, old);
                    }
                    self.last_running = Some(index);
                    return Status::Running;
                }
            }
        }

        if let Some(old) = previous {
            // Under normal invariants `previous` is consumed by the branches
            // above; this fallback keeps a future change from missing the abort.
            self.abort_index(ctx, old);
        }
        self.last_running = None;
        if all_skipped {
            Status::Skipped
        } else {
            Status::Success
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.last_running.take() {
            self.abort_index(ctx, index);
        }
    }

    fn reset(&mut self) {
        self.last_running = None;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ReactiveSequence
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.last_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(last_running) = state::decode::<Option<usize>>(bytes) else {
            return false;
        };
        if last_running.is_some_and(|index| index >= self.children.len()) {
            return false;
        }
        self.last_running = last_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.last_running,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_running, children)) =
            state::decode::<(Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if last_running.is_some_and(|index| index >= self.children.len())
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.last_running = last_running;
        true
    }
}

// ==================== Memory-based selector ====================

/// Memory-based selector node.
///
/// Tries branches from left to right; once a branch enters Running, subsequent
/// ticks keep running it and fall back to the next branch only when it fails.
/// Suited to long flows where "Plan A should not switch to Plan B mid-flight";
/// use [`ReactiveSelector`] when safe interruption is required.
pub struct Selector<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    current: usize,
    running: bool,
    saw_failure: bool,
}

impl<W> Selector<W> {
    /// Creates the node from its children; the default name is `Selector`.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        Self {
            name: String::from("Selector"),
            children,
            current: 0,
            running: false,
            saw_failure: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Selector<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        while self.current < self.children.len() {
            let status = ctx.tick_child(self.current, &mut self.children[self.current]);
            match status {
                Status::Failure => {
                    self.saw_failure = true;
                    self.current += 1;
                    self.running = false;
                }
                Status::Skipped => {
                    self.current += 1;
                    self.running = false;
                }
                Status::Success => {
                    self.current = 0;
                    self.running = false;
                    self.saw_failure = false;
                    return Status::Success;
                }
                Status::Running => {
                    self.running = true;
                    return Status::Running;
                }
            }
        }
        let result = if self.children.is_empty() || self.saw_failure {
            Status::Failure
        } else {
            Status::Skipped
        };
        self.current = 0;
        self.running = false;
        self.saw_failure = false;
        result
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.running && self.current < self.children.len() {
            ctx.abort_child(
                self.current,
                &mut self.children[self.current],
                AbortReason::Preempted,
            );
        }
        self.current = 0;
        self.running = false;
        self.saw_failure = false;
    }

    fn reset(&mut self) {
        self.current = 0;
        self.running = false;
        self.saw_failure = false;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Selector
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.current,
            self.running,
            self.saw_failure,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((current, running, saw_failure)) = state::decode::<(usize, bool, bool)>(bytes)
        else {
            return false;
        };
        if current > self.children.len() {
            return false;
        }
        self.current = current;
        self.running = running;
        self.saw_failure = saw_failure;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.current,
            self.running,
            self.saw_failure,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((current, running, saw_failure, children)) =
            state::decode::<(usize, bool, bool, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if current > self.children.len() || !load_children(&mut self.children, &children) {
            return false;
        }
        self.current = current;
        self.running = running;
        self.saw_failure = saw_failure;
        true
    }
}

// ==================== Reactive selector ====================

/// Reactive selector node.
///
/// Re-evaluates from highest to lowest priority on every tick; if a
/// higher-priority branch starts Running or succeeds, the previously Running
/// lower-priority branch is aborted. This is how "low health interrupts a chase
/// at any moment" is implemented.
pub struct ReactiveSelector<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    last_running: Option<usize>,
}

impl<W> ReactiveSelector<W> {
    /// Creates the node from its children; the default name is `ReactiveSelector`.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        Self {
            name: String::from("ReactiveSelector"),
            children,
            last_running: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for ReactiveSelector<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let mut previous = self.last_running.take();
        let mut all_skipped = !self.children.is_empty();

        for index in 0..self.children.len() {
            if let Some(old) = previous
                && index > old
            {
                // Defensive: under normal invariants `old` is consumed when index == old.
                self.abort_index(ctx, old);
                previous = None;
            }

            let status = ctx.tick_child(index, &mut self.children[index]);
            match status {
                Status::Success => {
                    if let Some(old) = previous
                        && old != index
                    {
                        self.abort_index(ctx, old);
                    }
                    self.last_running = None;
                    return Status::Success;
                }
                Status::Skipped => {
                    if previous == Some(index) {
                        previous = None;
                    }
                    self.children[index].reset();
                }
                Status::Failure => {
                    all_skipped = false;
                    if previous == Some(index) {
                        previous = None;
                    }
                }
                Status::Running => {
                    if let Some(old) = previous
                        && old != index
                    {
                        self.abort_index(ctx, old);
                    }
                    self.last_running = Some(index);
                    return Status::Running;
                }
            }
        }

        if let Some(old) = previous {
            // Under normal invariants `previous` is consumed by the branches
            // above; this fallback keeps a future change from missing the abort.
            self.abort_index(ctx, old);
        }
        self.last_running = None;
        if all_skipped {
            Status::Skipped
        } else {
            Status::Failure
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.last_running.take() {
            self.abort_index(ctx, index);
        }
    }

    fn reset(&mut self) {
        self.last_running = None;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ReactiveSelector
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.last_running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(last_running) = state::decode::<Option<usize>>(bytes) else {
            return false;
        };
        if last_running.is_some_and(|index| index >= self.children.len()) {
            return false;
        }
        self.last_running = last_running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.last_running,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((last_running, children)) =
            state::decode::<(Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if last_running.is_some_and(|index| index >= self.children.len())
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.last_running = last_running;
        true
    }
}

// ==================== Random selector ====================

/// Memory-based random selector node.
///
/// When a new activation starts, a deterministic PRNG shuffles the child order.
/// The order then stays fixed for the rest of that activation: once a branch
/// enters `Running`, subsequent ticks keep running it, and if it fails, the
/// remaining branches are tried in the already-shuffled order. A branch that
/// failed during the activation is never retried in the same activation.
///
/// The same `seed` and the same tick sequence produce the same order;
/// `reset()` restores the initial seed.
pub struct RandomSelector<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    seed: u64,
    rng: u64,
    order: Vec<usize>,
    position: usize,
    current: Option<usize>,
}

impl<W> RandomSelector<W> {
    /// Creates the node from its children and a deterministic seed. `seed = 0` is replaced with a fixed non-zero value.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>, seed: u64) -> Self {
        let seed = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        let order = (0..children.len()).collect();

        Self {
            name: String::from("RandomSelector"),
            children,
            seed,
            rng: seed,
            order,
            position: 0,
            current: None,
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

    fn shuffle(&mut self) {
        for index in (1..self.order.len()).rev() {
            let swap_with = (self.next_u64() % (index as u64 + 1)) as usize;
            self.order.swap(index, swap_with);
        }
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }

    fn finish_activation(&mut self) {
        self.current = None;
        self.position = self.order.len();
    }

    /// Derives the next order position from the persisted order/current pair.
    ///
    /// The persisted state keeps the historical `(rng, order, current)` format:
    /// while a branch is Running, the next branch to try is the one after it in
    /// `order`, so the position is derived instead of stored.
    fn position_for(order: &[usize], current: Option<usize>) -> Option<usize> {
        match current {
            Some(index) => order
                .iter()
                .position(|&candidate| candidate == index)
                .map(|position| position + 1),
            None => Some(0),
        }
    }
}

impl<W> Node<W> for RandomSelector<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Failure;
        }

        if let Some(index) = self.current {
            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Success => {
                    self.finish_activation();
                    return Status::Success;
                }
                Status::Running => return Status::Running,
                Status::Skipped => {
                    self.finish_activation();
                    return Status::Skipped;
                }
                Status::Failure => {
                    // Continue with the branches after this one in the order
                    // chosen for this activation; never reshuffle or retry.
                    self.current = None;
                }
            }
        } else {
            self.shuffle();
            self.position = 0;
        }

        while self.position < self.order.len() {
            let index = self.order[self.position];
            self.position += 1;

            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Failure => continue,
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Skipped => {
                    self.finish_activation();
                    return Status::Skipped;
                }
                Status::Success => {
                    self.finish_activation();
                    return Status::Success;
                }
            }
        }

        self.finish_activation();
        Status::Failure
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.current.take() {
            self.abort_index(ctx, index);
        }
    }

    fn reset(&mut self) {
        self.current = None;
        self.position = 0;
        self.rng = self.seed;
        for (index, slot) in self.order.iter_mut().enumerate() {
            *slot = index;
        }
        for child in &mut self.children {
            child.reset();
        }
    }

    fn reseed_self(&mut self, seed: u64) {
        let seed = crate::random::normalize_seed(seed);
        self.seed = seed;
        self.rng = seed;
        self.current = None;
        self.position = 0;
        for (index, slot) in self.order.iter_mut().enumerate() {
            *slot = index;
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::RandomSelector
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("seed"), alloc::format!("{}", self.seed))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.rng, self.order.clone(), self.current)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, current)) = state::decode::<(u64, Vec<usize>, Option<usize>)>(bytes)
        else {
            return false;
        };
        if order.len() != self.children.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        let Some(position) = Self::position_for(&order, current) else {
            return false;
        };
        self.rng = rng;
        self.order = order;
        self.current = current;
        self.position = position;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.current,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, current, children)) =
            state::decode::<(u64, Vec<usize>, Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };

        if order.len() != self.children.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }

        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }

        let Some(position) = Self::position_for(&order, current) else {
            return false;
        };

        if !load_children(&mut self.children, &children) {
            return false;
        }

        self.rng = rng;
        self.order = order;
        self.current = current;
        self.position = position;
        true
    }
}

// ==================== Weighted random selector ====================

/// A child with a weight for random selection.
///
/// `weight = 0` means the branch is never selected; higher weights are more
/// likely to be drawn.
pub struct WeightedChild<W> {
    weight: u32,
    child: BoxedNode<W>,
}

impl<W> WeightedChild<W> {
    /// Creates the child from a weight and a node.
    #[must_use]
    pub fn new(weight: u32, child: BoxedNode<W>) -> Self {
        Self { weight, child }
    }

    /// The branch's relative weight.
    #[must_use]
    pub fn weight(&self) -> u32 {
        self.weight
    }
}

impl<W> core::fmt::Debug for WeightedChild<W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WeightedChild")
            .field("weight", &self.weight)
            .finish_non_exhaustive()
    }
}

/// Random selector with weights and a deterministic seed.
///
/// When a new branch has to be chosen, weighted sampling without replacement
/// produces a deterministic attempt order; once a branch enters `Running`,
/// subsequent ticks continue it without re-sampling and losing progress. Only
/// after a branch fails is the next branch in the order tried within the same
/// tick.
///
/// The same `seed` and the same tick sequence produce the same order;
/// `reset()` restores the initial seed. If every branch has weight 0 (or there
/// are no children), the result is `Failure` immediately.
pub struct WeightedRandomSelector<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    weights: Vec<u32>,
    seed: u64,
    rng: u64,
    order: Vec<usize>,
    position: usize,
    current: Option<usize>,
}

impl<W> WeightedRandomSelector<W> {
    /// Creates the node from weighted children and a deterministic seed. `seed = 0` is replaced with a fixed non-zero value.
    #[must_use]
    pub fn new(children: Vec<WeightedChild<W>>, seed: u64) -> Self {
        let seed = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };

        let mut nodes = Vec::with_capacity(children.len());
        let mut weights = Vec::with_capacity(children.len());
        for weighted in children {
            nodes.push(weighted.child);
            weights.push(weighted.weight);
        }

        Self {
            name: String::from("WeightedRandomSelector"),
            children: nodes,
            weights,
            seed,
            rng: seed,
            order: Vec::new(),
            position: 0,
            current: None,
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

    fn build_order(&mut self) {
        self.order.clear();
        self.position = 0;
        self.order.extend(
            self.weights
                .iter()
                .enumerate()
                .filter_map(|(index, &weight)| (weight > 0).then_some(index)),
        );

        // Sample without replacement in place, reusing `order` as the candidate
        // pool. The picked entry is moved to the tail, which reproduces the
        // historical push order after the final reverse and avoids allocating a
        // temporary vector on every activation.
        let mut remaining = self.order.len();
        let mut total: u64 = self.order[..remaining]
            .iter()
            .map(|&index| u64::from(self.weights[index]))
            .sum();
        while remaining > 0 {
            let mut draw = self.next_u64() % total;
            let mut picked = 0;
            for (position, &index) in self.order[..remaining].iter().enumerate() {
                let weight = u64::from(self.weights[index]);
                if draw < weight {
                    picked = position;
                    break;
                }
                draw -= weight;
            }
            self.order.swap(picked, remaining - 1);
            total -= u64::from(self.weights[self.order[remaining - 1]]);
            remaining -= 1;
        }
        self.order.reverse();
    }

    fn finish_activation(&mut self) {
        self.order.clear();
        self.position = 0;
        self.current = None;
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for WeightedRandomSelector<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Failure;
        }

        if let Some(index) = self.current.take() {
            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Success => {
                    self.finish_activation();
                    return Status::Success;
                }
                Status::Failure => {}
                Status::Skipped => {
                    self.finish_activation();
                    return Status::Skipped;
                }
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
            }
        }

        if self.order.is_empty() {
            self.build_order();
        }

        while self.position < self.order.len() {
            let index = self.order[self.position];
            self.position += 1;

            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Failure => {}
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Skipped => {
                    self.finish_activation();
                    return Status::Skipped;
                }
                Status::Success => {
                    self.finish_activation();
                    return Status::Success;
                }
            }
        }

        self.finish_activation();
        Status::Failure
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.current.take() {
            self.abort_index(ctx, index);
        }
        self.finish_activation();
    }

    fn reset(&mut self) {
        self.finish_activation();
        self.rng = self.seed;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn reseed_self(&mut self, seed: u64) {
        self.seed = crate::random::normalize_seed(seed);
        self.rng = self.seed;
        self.finish_activation();
        self.order.clear();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WeightedRandomSelector
    }

    fn details(&self) -> Vec<(String, String)> {
        let weights = self
            .weights
            .iter()
            .map(|weight| alloc::format!("{weight}"))
            .collect::<Vec<_>>()
            .join(",");
        alloc::vec![
            (String::from("seed"), alloc::format!("{}", self.seed)),
            (String::from("weights"), weights),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current)) =
            state::decode::<(u64, Vec<usize>, usize, Option<usize>)>(bytes)
        else {
            return false;
        };
        if current.is_some_and(|index| index >= self.children.len())
            || position > order.len()
            || (current.is_some() && order.is_empty())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current, children)) =
            state::decode::<(u64, Vec<usize>, usize, Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };

        if current.is_some_and(|index| index >= self.children.len())
            || position > order.len()
            || (current.is_some() && order.is_empty())
        {
            return false;
        }

        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }

        if !load_children(&mut self.children, &children) {
            return false;
        }

        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        true
    }
}

// ==================== Random sequence ====================

/// Memory-based random sequence node.
///
/// When a new activation starts, a deterministic PRNG shuffles the child order.
/// The sequence then runs children in that order: a `Running` child pauses the
/// sequence until the next tick, and a `Failure` ends the activation with
/// `Failure`. The same `seed` and tick sequence produce the same order;
/// `reset()` restores the initial seed.
pub struct RandomSequence<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    seed: u64,
    rng: u64,
    order: Vec<usize>,
    position: usize,
    current: Option<usize>,
    saw_success: bool,
}

impl<W> RandomSequence<W> {
    /// Creates the node from its children and a deterministic seed. `seed = 0`
    /// is replaced with a fixed non-zero value.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>, seed: u64) -> Self {
        let seed = crate::random::normalize_seed(seed);
        Self {
            name: String::from("RandomSequence"),
            children,
            seed,
            rng: seed,
            order: Vec::new(),
            position: 0,
            current: None,
            saw_success: false,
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

    fn shuffle(&mut self) {
        self.order.clear();
        self.order.extend(0..self.children.len());
        for index in (1..self.order.len()).rev() {
            let swap_with = (self.next_u64() % (index as u64 + 1)) as usize;
            self.order.swap(index, swap_with);
        }
        self.position = 0;
    }

    fn finish_activation(&mut self) {
        self.order.clear();
        self.position = 0;
        self.current = None;
        self.saw_success = false;
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for RandomSequence<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Success;
        }

        if let Some(index) = self.current.take() {
            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Failure => {
                    self.finish_activation();
                    return Status::Failure;
                }
                Status::Skipped => {}
                Status::Success => {
                    self.saw_success = true;
                }
            }
        }

        if self.order.is_empty() {
            self.shuffle();
        }

        while self.position < self.order.len() {
            let index = self.order[self.position];
            self.position += 1;

            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Success => {
                    self.saw_success = true;
                }
                Status::Skipped => continue,
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Failure => {
                    self.finish_activation();
                    return Status::Failure;
                }
            }
        }

        let result = if self.saw_success {
            Status::Success
        } else {
            Status::Skipped
        };
        self.finish_activation();
        result
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.current.take() {
            self.abort_index(ctx, index);
        }
        self.finish_activation();
    }

    fn reset(&mut self) {
        self.finish_activation();
        self.rng = self.seed;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn reseed_self(&mut self, seed: u64) {
        self.seed = crate::random::normalize_seed(seed);
        self.rng = self.seed;
        self.finish_activation();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::RandomSequence
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("seed"), alloc::format!("{}", self.seed))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
            self.saw_success,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current, saw_success)) =
            state::decode::<(u64, Vec<usize>, usize, Option<usize>, bool)>(bytes)
        else {
            return false;
        };
        if order.len() > self.children.len()
            || position > order.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        self.saw_success = saw_success;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
            (self.saw_success, save_children(&self.children)),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current, (saw_success, children))) = state::decode::<(
            u64,
            Vec<usize>,
            usize,
            Option<usize>,
            (bool, Vec<Option<Vec<u8>>>),
        )>(bytes) else {
            return false;
        };
        if order.len() > self.children.len()
            || position > order.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        if !load_children(&mut self.children, &children) {
            return false;
        }
        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        self.saw_success = saw_success;
        true
    }
}

/// Weighted random sequence with a deterministic seed.
///
/// Weighted sampling without replacement produces the order for one activation;
/// children run in that order until all succeed (`Success`), one fails
/// (`Failure`), or one stays `Running`. Children with weight zero are skipped.
/// If all weights are zero (and there are children) the result is `Failure`.
pub struct WeightedRandomSequence<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    weights: Vec<u32>,
    seed: u64,
    rng: u64,
    order: Vec<usize>,
    position: usize,
    current: Option<usize>,
    saw_success: bool,
}

impl<W> WeightedRandomSequence<W> {
    /// Creates the node from weighted children and a deterministic seed.
    /// `seed = 0` is replaced with a fixed non-zero value.
    #[must_use]
    pub fn new(children: Vec<WeightedChild<W>>, seed: u64) -> Self {
        let seed = crate::random::normalize_seed(seed);
        let mut nodes = Vec::with_capacity(children.len());
        let mut weights = Vec::with_capacity(children.len());
        for weighted in children {
            nodes.push(weighted.child);
            weights.push(weighted.weight);
        }
        Self {
            name: String::from("WeightedRandomSequence"),
            children: nodes,
            weights,
            seed,
            rng: seed,
            order: Vec::new(),
            position: 0,
            current: None,
            saw_success: false,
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

    fn build_order(&mut self) {
        self.order.clear();
        self.position = 0;
        self.order.extend(
            self.weights
                .iter()
                .enumerate()
                .filter_map(|(index, &weight)| (weight > 0).then_some(index)),
        );

        let mut remaining = self.order.len();
        let mut total: u64 = self.order[..remaining]
            .iter()
            .map(|&index| u64::from(self.weights[index]))
            .sum();
        while remaining > 0 {
            let mut draw = self.next_u64() % total;
            let mut picked = 0;
            for (position, &index) in self.order[..remaining].iter().enumerate() {
                let weight = u64::from(self.weights[index]);
                if draw < weight {
                    picked = position;
                    break;
                }
                draw -= weight;
            }
            self.order.swap(picked, remaining - 1);
            total -= u64::from(self.weights[self.order[remaining - 1]]);
            remaining -= 1;
        }
        self.order.reverse();
    }

    fn finish_activation(&mut self) {
        self.order.clear();
        self.position = 0;
        self.current = None;
        self.saw_success = false;
    }

    fn abort_index(&mut self, ctx: &mut Context<'_, W>, index: usize) {
        if index < self.children.len() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for WeightedRandomSequence<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Success;
        }

        if let Some(index) = self.current.take() {
            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Failure => {
                    self.finish_activation();
                    return Status::Failure;
                }
                Status::Skipped => {}
                Status::Success => {
                    self.saw_success = true;
                }
            }
        }

        if self.order.is_empty() {
            self.build_order();
            if self.order.is_empty() {
                self.finish_activation();
                return Status::Failure;
            }
        }

        while self.position < self.order.len() {
            let index = self.order[self.position];
            self.position += 1;

            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Success => {
                    self.saw_success = true;
                }
                Status::Skipped => continue,
                Status::Running => {
                    self.current = Some(index);
                    return Status::Running;
                }
                Status::Failure => {
                    self.finish_activation();
                    return Status::Failure;
                }
            }
        }

        let result = if self.saw_success {
            Status::Success
        } else {
            Status::Skipped
        };
        self.finish_activation();
        result
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.current.take() {
            self.abort_index(ctx, index);
        }
        self.finish_activation();
    }

    fn reset(&mut self) {
        self.finish_activation();
        self.rng = self.seed;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn reseed_self(&mut self, seed: u64) {
        self.seed = crate::random::normalize_seed(seed);
        self.rng = self.seed;
        self.finish_activation();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WeightedRandomSequence
    }

    fn details(&self) -> Vec<(String, String)> {
        let weights = self
            .weights
            .iter()
            .map(|weight| alloc::format!("{weight}"))
            .collect::<Vec<_>>()
            .join(",");
        alloc::vec![
            (String::from("seed"), alloc::format!("{}", self.seed)),
            (String::from("weights"), weights),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
            self.saw_success,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current, saw_success)) =
            state::decode::<(u64, Vec<usize>, usize, Option<usize>, bool)>(bytes)
        else {
            return false;
        };
        if order.len() > self.children.len()
            || position > order.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        self.saw_success = saw_success;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.rng,
            self.order.clone(),
            self.position,
            self.current,
            (self.saw_success, save_children(&self.children)),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((rng, order, position, current, (saw_success, children))) = state::decode::<(
            u64,
            Vec<usize>,
            usize,
            Option<usize>,
            (bool, Vec<Option<Vec<u8>>>),
        )>(bytes) else {
            return false;
        };
        if order.len() > self.children.len()
            || position > order.len()
            || current.is_some_and(|index| index >= self.children.len())
        {
            return false;
        }
        let mut seen = alloc::vec![false; self.children.len()];
        for &index in &order {
            if index >= seen.len() || seen[index] {
                return false;
            }
            seen[index] = true;
        }
        if !load_children(&mut self.children, &children) {
            return false;
        }
        self.rng = rng;
        self.order = order;
        self.position = position;
        self.current = current;
        self.saw_success = saw_success;
        true
    }
}

// ==================== Simple parallel ====================

/// Runs a main child and an optional background child in parallel.
///
/// The main child determines the result. While it is `Running`, the background
/// child is ticked until it reaches a terminal state; once the main child
/// finishes, a still-running background child is `abort → reset` and the main
/// child's status is returned.
pub struct SimpleParallel<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    active: bool,
    background_running: bool,
    background_done: bool,
}

impl<W> SimpleParallel<W> {
    /// Creates the composite from a main child and an optional background child.
    #[must_use]
    pub fn new(main: BoxedNode<W>, background: Option<BoxedNode<W>>) -> Self {
        let mut children = Vec::with_capacity(2);
        children.push(main);
        if let Some(background) = background {
            children.push(background);
        }
        Self {
            name: String::from("SimpleParallel"),
            children,
            active: false,
            background_running: false,
            background_done: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Whether a background child is present.
    #[must_use]
    pub fn has_background(&self) -> bool {
        self.children.len() > 1
    }
}

impl<W> Node<W> for SimpleParallel<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if !self.active {
            self.active = true;
            self.background_running = false;
            self.background_done = false;
        }

        let main_status = ctx.tick_child(0, &mut self.children[0]);
        if main_status.is_running() {
            if self.children.len() > 1 && !self.background_done {
                let background_status = ctx.tick_child(1, &mut self.children[1]);
                self.background_running = background_status.is_running();
                if !background_status.is_running() {
                    self.background_done = true;
                }
            }
            return Status::Running;
        }

        if self.children.len() > 1 && self.background_running {
            ctx.abort_child(1, &mut self.children[1], AbortReason::ParallelDone);
            self.background_running = false;
        }
        self.active = false;
        self.background_done = false;
        main_status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.active || self.background_running {
            ctx.abort_child(0, &mut self.children[0], AbortReason::Preempted);
        }
        if self.children.len() > 1 && self.background_running {
            ctx.abort_child(1, &mut self.children[1], AbortReason::Preempted);
        }
        self.active = false;
        self.background_running = false;
        self.background_done = false;
    }

    fn reset(&mut self) {
        self.active = false;
        self.background_running = false;
        self.background_done = false;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::SimpleParallel
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("background"),
            String::from(if self.children.len() > 1 {
                "true"
            } else {
                "false"
            })
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.background_running,
            self.background_done,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, background_running, background_done)) =
            state::decode::<(bool, bool, bool)>(bytes)
        else {
            return false;
        };
        if self.children.len() == 1 && (background_running || background_done) {
            return false;
        }
        self.active = active;
        self.background_running = background_running;
        self.background_done = background_done;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.active,
            self.background_running,
            self.background_done,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, background_running, background_done, children)) =
            state::decode::<(bool, bool, bool, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if children.len() != self.children.len()
            || (self.children.len() == 1 && (background_running || background_done))
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.active = active;
        self.background_running = background_running;
        self.background_done = background_done;
        true
    }
}

// ==================== Utility selector ====================

type ScoreFn<W> = Box<dyn for<'a> Fn(&Context<'a, W>) -> f32 + Send>;

/// Normalization curve applied to a utility score before weighting.
///
/// Inputs are clamped to `[0, 1]`; `NaN` maps to `0`.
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
pub enum UtilityCurve {
    /// Identity: `x`.
    #[default]
    Linear,
    /// `x^2`.
    Quadratic,
    /// `x^3`.
    Cubic,
    /// `1 - (1 - x)^2`.
    InverseQuadratic,
    /// Smoothstep `x^2 * (3 - 2x)`.
    SmoothStep,
}

impl UtilityCurve {
    /// Evaluates the curve for an input clamped to `[0, 1]`.
    #[must_use]
    pub fn evaluate(self, value: f32) -> f32 {
        let x = if value.is_nan() {
            0.0
        } else {
            value.clamp(0.0, 1.0)
        };
        match self {
            Self::Linear => x,
            Self::Quadratic => x * x,
            Self::Cubic => x * x * x,
            Self::InverseQuadratic => 1.0 - (1.0 - x) * (1.0 - x),
            Self::SmoothStep => x * x * (3.0 - 2.0 * x),
        }
    }
}

/// Utility child with a dynamic score and optional curve/weight.
///
/// The scoring closure only reads [`Context`] and is re-evaluated every tick;
/// `NaN` is treated as the lowest score. When a curve is configured it is
/// applied to the score clamped to `[0, 1]`; the result is multiplied by the
/// weight (non-positive or non-finite weights evaluate to zero).
pub struct UtilityChild<W> {
    score: ScoreFn<W>,
    curve: Option<UtilityCurve>,
    weight: f32,
    child: BoxedNode<W>,
}

impl<W> UtilityChild<W> {
    /// Creates the child from a scoring closure and a node.
    #[must_use]
    pub fn new<F>(score: F, child: BoxedNode<W>) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> f32 + Send + 'static,
    {
        Self {
            score: Box::new(score),
            curve: None,
            weight: 1.0,
            child,
        }
    }

    /// Applies a normalization curve to the raw score.
    #[must_use]
    pub fn with_curve(mut self, curve: UtilityCurve) -> Self {
        self.curve = Some(curve);
        self
    }

    /// Multiplies the score (after the optional curve) by a weight.
    #[must_use]
    pub fn with_weight(mut self, weight: f32) -> Self {
        self.weight = weight;
        self
    }

    /// The configured curve, if any.
    #[must_use]
    pub fn curve(&self) -> Option<UtilityCurve> {
        self.curve
    }

    /// The configured weight.
    #[must_use]
    pub fn weight(&self) -> f32 {
        self.weight
    }
}

impl<W> core::fmt::Debug for UtilityChild<W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UtilityChild")
            .field("curve", &self.curve)
            .field("weight", &self.weight)
            .finish_non_exhaustive()
    }
}

/// Utility selector node: picks the child with the highest current score.
///
/// - With no Running branch, picks the highest score (ties go to the earlier
///   child);
/// - While the current branch is still Running it is continued, unless another
///   branch's score exceeds `current + hysteresis`, in which case the old
///   branch is `abort → reset` and then switched away from;
/// - Once the current branch returns a terminal status, scores are recomputed
///   on the next tick.
///
/// All scores are recomputed every tick; scoring closures must not modify the
/// world/blackboard.
pub struct UtilitySelector<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    scores: Vec<ScoreFn<W>>,
    curves: Vec<Option<UtilityCurve>>,
    weights: Vec<f32>,
    current: Option<usize>,
    hysteresis: f32,
}

impl<W> UtilitySelector<W> {
    /// Creates the node from utility children; `hysteresis = 0` by default.
    #[must_use]
    pub fn new(children: Vec<UtilityChild<W>>) -> Self {
        let mut nodes = Vec::with_capacity(children.len());
        let mut scores = Vec::with_capacity(children.len());
        let mut curves = Vec::with_capacity(children.len());
        let mut weights = Vec::with_capacity(children.len());
        for child in children {
            let UtilityChild {
                score,
                curve,
                weight,
                child,
            } = child;
            nodes.push(child);
            scores.push(score);
            curves.push(curve);
            weights.push(if weight.is_finite() && weight > 0.0 {
                weight
            } else {
                0.0
            });
        }
        Self {
            name: String::from("UtilitySelector"),
            children: nodes,
            scores,
            curves,
            weights,
            current: None,
            hysteresis: 0.0,
        }
    }

    /// Sets the score advantage required to switch; negative values are treated as 0.
    #[must_use]
    pub fn with_hysteresis(mut self, hysteresis: f32) -> Self {
        self.hysteresis = hysteresis.max(0.0);
        self
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn evaluate_score(&self, index: usize, ctx: &Context<'_, W>) -> f32 {
        let raw = (self.scores[index])(ctx);
        if raw.is_nan() {
            return f32::NEG_INFINITY;
        }
        let base = match self.curves[index] {
            Some(curve) => curve.evaluate(raw),
            None => raw,
        };
        let value = base * self.weights[index];
        if value.is_nan() {
            f32::NEG_INFINITY
        } else {
            value
        }
    }

    fn best_score(&self, ctx: &Context<'_, W>, exclude: Option<usize>) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;

        for index in 0..self.scores.len() {
            if Some(index) == exclude {
                continue;
            }

            let score = self.evaluate_score(index, ctx);

            match best {
                Some((_, best_score)) if best_score >= score => {}
                _ => best = Some((index, score)),
            }
        }

        best
    }

    fn abort_current(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.current.take() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W> Node<W> for UtilitySelector<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Failure;
        }

        let chosen = if let Some(current) = self.current {
            let current_score = self.evaluate_score(current, ctx);

            match self.best_score(ctx, Some(current)) {
                Some((index, score)) if score > current_score + self.hysteresis => {
                    self.abort_current(ctx);
                    index
                }
                _ => current,
            }
        } else {
            match self.best_score(ctx, None) {
                Some((index, _)) => index,
                None => return Status::Failure,
            }
        };

        let status = ctx.tick_child(chosen, &mut self.children[chosen]);
        self.current = if status.is_running() {
            Some(chosen)
        } else {
            None
        };
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_current(ctx);
    }

    fn reset(&mut self) {
        self.current = None;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::UtilitySelector
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("hysteresis"),
            alloc::format!("{}", self.hysteresis)
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.current))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(current) = state::decode::<Option<usize>>(bytes) else {
            return false;
        };
        if current.is_some_and(|index| index >= self.children.len()) {
            return false;
        }
        self.current = current;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.current,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((current, children)) =
            state::decode::<(Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if current.is_some_and(|index| index >= self.children.len())
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.current = current;
        true
    }
}

// ==================== Conditional branch ====================

type PredicateFn<W> = Box<dyn for<'a> Fn(&Context<'a, W>) -> bool + Send>;

/// Conditional branch node: runs `then` when the condition is true, otherwise
/// runs `else`.
///
/// The condition is re-evaluated every tick; if the selection changes while the
/// old branch was `Running` on the previous tick, the old branch is
/// `abort → reset` before the new branch is ticked.
pub struct IfThenElse<W> {
    name: String,
    condition: PredicateFn<W>,
    children: [BoxedNode<W>; 2],
    selected: Option<bool>,
    running: bool,
}

impl<W> IfThenElse<W> {
    /// Creates the node from a condition, a `then` child, and an `else` child.
    #[must_use]
    pub fn new<F>(condition: F, then_branch: BoxedNode<W>, else_branch: BoxedNode<W>) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: String::from("IfThenElse"),
            condition: Box::new(condition),
            children: [then_branch, else_branch],
            selected: None,
            running: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn abort_selected(&mut self, ctx: &mut Context<'_, W>) {
        if self.running
            && let Some(selected) = self.selected
        {
            let index = if selected { 0 } else { 1 };
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
        self.running = false;
    }
}

impl<W> Node<W> for IfThenElse<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let choose_then = (self.condition)(ctx);

        if let Some(previous) = self.selected
            && previous != choose_then
            && self.running
        {
            let index = if previous { 0 } else { 1 };
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }

        self.selected = Some(choose_then);
        let index = if choose_then { 0 } else { 1 };
        let status = ctx.tick_child(index, &mut self.children[index]);
        self.running = status.is_running();
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_selected(ctx);
    }

    fn reset(&mut self) {
        self.selected = None;
        self.running = false;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::IfThenElse
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.selected, self.running)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((selected, running)) = state::decode::<(Option<bool>, bool)>(bytes) else {
            return false;
        };
        self.selected = selected;
        self.running = running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.selected,
            self.running,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((selected, running, children)) =
            state::decode::<(Option<bool>, bool, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if !load_children(&mut self.children, &children) {
            return false;
        }
        self.selected = selected;
        self.running = running;
        true
    }
}

// ==================== Switch ====================

/// Selects a child by a typed blackboard value.
///
/// The key is read on every tick. If the selected branch changes while the old
/// branch is `Running`, the old branch is `abort → reset` first. A missing key
/// or an unmatched value runs the default branch when one is configured,
/// otherwise it returns `Failure`.
///
/// The default branch is stored as an extra child after the keyed branches, so
/// it shows up in `children()`, descriptions and snapshots like any other
/// child.
pub struct Switch<W, K: Clone + PartialEq + Send + Sync + 'static> {
    name: String,
    key: Key<K>,
    keys: Vec<K>,
    children: Vec<BoxedNode<W>>,
    active: Option<usize>,
}

impl<W, K> Switch<W, K>
where
    K: Clone + PartialEq + Send + Sync + 'static,
{
    /// Creates a switch from typed branch keys and child nodes.
    ///
    /// The `branches` vector supplies keys and children in matching order. If
    /// duplicate keys are passed, the first matching branch wins; use
    /// [`Switch::try_new`] to reject duplicates at build time.
    #[must_use]
    pub fn new(name: impl Into<String>, key: &Key<K>, branches: Vec<(K, BoxedNode<W>)>) -> Self {
        let mut keys = Vec::with_capacity(branches.len());
        let mut children = Vec::with_capacity(branches.len());
        for (branch_key, child) in branches {
            keys.push(branch_key);
            children.push(child);
        }
        Self {
            name: name.into(),
            key: *key,
            keys,
            children,
            active: None,
        }
    }

    /// Creates a switch and rejects duplicate branch keys.
    ///
    /// The reported index is the position of the second occurrence. Prefer this
    /// constructor when keys come from untrusted configuration.
    pub fn try_new(
        name: impl Into<String>,
        key: &Key<K>,
        branches: Vec<(K, BoxedNode<W>)>,
    ) -> Result<Self, BuildError> {
        let mut keys: Vec<K> = Vec::with_capacity(branches.len());
        let mut children = Vec::with_capacity(branches.len());
        for (index, (branch_key, child)) in branches.into_iter().enumerate() {
            if keys.iter().any(|existing| existing == &branch_key) {
                return Err(BuildError::DuplicateSwitchKey { index });
            }
            keys.push(branch_key);
            children.push(child);
        }
        Ok(Self {
            name: name.into(),
            key: *key,
            keys,
            children,
            active: None,
        })
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets or replaces the branch used when the key is missing or unmatched.
    #[must_use]
    pub fn with_default(mut self, child: BoxedNode<W>) -> Self {
        let default_index = self.keys.len();
        if self.children.len() > default_index {
            self.children[default_index] = child;
        } else {
            self.children.push(child);
        }
        self
    }

    /// The default branch index, when a default branch is configured.
    fn default_index(&self) -> Option<usize> {
        (self.children.len() > self.keys.len()).then_some(self.keys.len())
    }

    fn abort_active(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(index) = self.active.take() {
            ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
        }
    }
}

impl<W, K> Node<W> for Switch<W, K>
where
    K: Clone + PartialEq + Send + Sync + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let selected = ctx.with_blackboard(|board| {
            board
                .get(&self.key)
                .and_then(|value| self.keys.iter().position(|key| key == value))
                .or_else(|| self.default_index())
        });

        if selected != self.active {
            if let Some(index) = self.active.take() {
                ctx.abort_child(index, &mut self.children[index], AbortReason::Preempted);
            }
            self.active = selected;
        }

        let Some(index) = selected else {
            return Status::Failure;
        };

        let status = ctx.tick_child(index, &mut self.children[index]);
        if !status.is_running() {
            self.active = None;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_active(ctx);
    }

    fn reset(&mut self) {
        self.active = None;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Switch
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.active))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(active) = state::decode::<Option<usize>>(bytes) else {
            return false;
        };
        if active.is_some_and(|index| index >= self.children.len()) {
            return false;
        }
        self.active = active;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(self.active, save_children(&self.children))))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((active, children)) =
            state::decode::<(Option<usize>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if active.is_some_and(|index| index >= self.children.len())
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.active = active;
        true
    }
}

// ==================== Parallel ====================

pub(crate) fn validate_parallel_thresholds(
    success: Threshold,
    failure: Threshold,
    children: usize,
) -> Result<(), BuildError> {
    if let Threshold::AtLeast(at_least) = success
        && at_least.get() > children
    {
        return Err(BuildError::InvalidSuccessThreshold { at_least, children });
    }
    if let Threshold::AtLeast(at_least) = failure
        && at_least.get() > children
    {
        return Err(BuildError::InvalidFailureThreshold { at_least, children });
    }
    Ok(())
}

/// Parallel node.
///
/// On each tick every child is ticked first, then the statuses are aggregated
/// against the thresholds. Failure takes priority: as soon as the failure
/// threshold is met, the whole node returns Failure and aborts the remaining
/// Running children; otherwise the success threshold is checked. An empty
/// `Parallel` returns Success immediately.
///
/// Thresholds are evaluated over the **single tick's aggregate** and do not
/// accumulate terminal statuses across ticks: if two children return Success on
/// different ticks, `Threshold::All` does not succeed just because both
/// succeeded once; `Threshold::Any` aborts the other still-Running siblings on
/// every success. For the cumulative semantics of "the whole node succeeds once
/// every parallel task has completed", use [`MemParallel`].
///
/// [`Parallel::new`] accepts "impossible" thresholds; use [`Parallel::try_new`]
/// for build-time validation.
pub struct Parallel<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    success: Threshold,
    failure: Threshold,
    running: Vec<bool>,
}

impl<W> Parallel<W> {
    /// Creates a parallel node without threshold validation.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>, success: Threshold, failure: Threshold) -> Self {
        let running = alloc::vec![false; children.len()];
        Self {
            name: String::from("Parallel"),
            children,
            success,
            failure,
            running,
        }
    }

    /// Creates the node and validates that any `AtLeast(n)` threshold does not exceed the child count.
    pub fn try_new(
        children: Vec<BoxedNode<W>>,
        success: Threshold,
        failure: Threshold,
    ) -> Result<Self, BuildError> {
        let node = Self::new(children, success, failure);
        node.validate()?;
        Ok(node)
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Validates the thresholds.
    pub fn validate(&self) -> Result<(), BuildError> {
        validate_parallel_thresholds(self.success, self.failure, self.children.len())
    }

    fn abort_running(&mut self, ctx: &mut Context<'_, W>, reason: AbortReason) {
        for index in 0..self.children.len() {
            if self.running[index] {
                ctx.abort_child(index, &mut self.children[index], reason);
                self.running[index] = false;
            }
        }
    }
}

impl<W> Node<W> for Parallel<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Success;
        }

        let mut successes = 0usize;
        let mut failures = 0usize;
        let mut skipped = 0usize;

        for index in 0..self.children.len() {
            let status = ctx.tick_child(index, &mut self.children[index]);
            self.running[index] = status.is_running();
            match status {
                Status::Success => successes += 1,
                Status::Failure => failures += 1,
                Status::Skipped => skipped += 1,
                Status::Running => {}
            }
        }

        let total = self.children.len();

        if self.failure.is_satisfied(failures, total) {
            self.abort_running(ctx, AbortReason::ParallelDone);
            return Status::Failure;
        }
        if skipped == total {
            return Status::Skipped;
        }
        if self
            .success
            .is_satisfied_with_skipped(successes, skipped, total)
        {
            self.abort_running(ctx, AbortReason::ParallelDone);
            return Status::Success;
        }
        if self.running.iter().all(|running| !running) {
            return Status::Failure;
        }

        Status::Running
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_running(ctx, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.running.fill(false);
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Parallel
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("success"), threshold_label(self.success)),
            (String::from("failure"), threshold_label(self.failure)),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(running) = state::decode::<Vec<bool>>(bytes) else {
            return false;
        };
        if running.len() != self.children.len() {
            return false;
        }
        self.running = running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.running.clone(),
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((running, children)) = state::decode::<(Vec<bool>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if running.len() != self.children.len() || !load_children(&mut self.children, &children) {
            return false;
        }
        self.running = running;
        true
    }
}

/// Parallel node that remembers terminal statuses across ticks.
///
/// Within one activation, a child that returns Success/Failure is no longer
/// ticked; terminal counts keep accumulating until the success or failure
/// threshold is met. Once the outcome is determined, the remaining Running
/// children are aborted and the internal state is reset so the next activation
/// starts from scratch.
///
/// Compared with [`Parallel`]: `Parallel` only looks at a single tick's
/// aggregate; `MemParallel` remembers which children already succeeded/failed
/// within the current activation. An empty `MemParallel` returns Success
/// immediately.
pub struct MemParallel<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    success: Threshold,
    failure: Threshold,
    states: Vec<MemChildState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemChildState {
    Pending,
    Running,
    Success,
    Failure,
}

fn mem_parallel_states(states: &[MemChildState]) -> Vec<u8> {
    states
        .iter()
        .map(|state| match state {
            MemChildState::Pending => 0,
            MemChildState::Running => 1,
            MemChildState::Success => 2,
            MemChildState::Failure => 3,
        })
        .collect()
}

fn decode_mem_parallel_states(states: &[u8], expected: usize) -> Option<Vec<MemChildState>> {
    if states.len() != expected {
        return None;
    }
    states
        .iter()
        .map(|value| match value {
            0 => Some(MemChildState::Pending),
            1 => Some(MemChildState::Running),
            2 => Some(MemChildState::Success),
            3 => Some(MemChildState::Failure),
            _ => None,
        })
        .collect()
}

impl<W> MemParallel<W> {
    /// Creates a parallel node without threshold validation.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>, success: Threshold, failure: Threshold) -> Self {
        let states = alloc::vec![MemChildState::Pending; children.len()];
        Self {
            name: String::from("MemParallel"),
            children,
            success,
            failure,
            states,
        }
    }

    /// Creates the node and validates that any `AtLeast(n)` threshold does not exceed the child count.
    pub fn try_new(
        children: Vec<BoxedNode<W>>,
        success: Threshold,
        failure: Threshold,
    ) -> Result<Self, BuildError> {
        let node = Self::new(children, success, failure);
        node.validate()?;
        Ok(node)
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Validates the thresholds.
    pub fn validate(&self) -> Result<(), BuildError> {
        validate_parallel_thresholds(self.success, self.failure, self.children.len())
    }

    fn abort_running(&mut self, ctx: &mut Context<'_, W>, reason: AbortReason) {
        for index in 0..self.children.len() {
            if self.states[index] == MemChildState::Running {
                ctx.abort_child(index, &mut self.children[index], reason);
            }
        }
    }

    fn reset_states(&mut self) {
        self.states.fill(MemChildState::Pending);
    }
}

impl<W> Node<W> for MemParallel<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Success;
        }

        let mut successes = 0usize;
        let mut failures = 0usize;
        let mut skipped = 0usize;
        let mut running = false;

        for index in 0..self.children.len() {
            match self.states[index] {
                MemChildState::Success => {
                    successes += 1;
                    continue;
                }
                MemChildState::Failure => {
                    failures += 1;
                    continue;
                }
                MemChildState::Pending | MemChildState::Running => {}
            }

            match ctx.tick_child(index, &mut self.children[index]) {
                Status::Success => {
                    self.states[index] = MemChildState::Success;
                    successes += 1;
                }
                Status::Failure => {
                    self.states[index] = MemChildState::Failure;
                    failures += 1;
                }
                Status::Skipped => {
                    self.states[index] = MemChildState::Pending;
                    skipped += 1;
                }
                Status::Running => {
                    self.states[index] = MemChildState::Running;
                    running = true;
                }
            }
        }

        let total = self.children.len();

        if self.failure.is_satisfied(failures, total) {
            self.abort_running(ctx, AbortReason::ParallelDone);
            self.reset_states();
            return Status::Failure;
        }
        if successes == 0 && failures == 0 && skipped == total {
            self.reset_states();
            return Status::Skipped;
        }
        if self
            .success
            .is_satisfied_with_skipped(successes, skipped, total)
        {
            self.abort_running(ctx, AbortReason::ParallelDone);
            self.reset_states();
            return Status::Success;
        }
        if !running {
            self.reset_states();
            return Status::Failure;
        }

        Status::Running
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_running(ctx, AbortReason::Preempted);
        self.reset_states();
    }

    fn reset(&mut self) {
        self.reset_states();
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::MemParallel
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("success"), threshold_label(self.success)),
            (String::from("failure"), threshold_label(self.failure)),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&mem_parallel_states(&self.states)))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(states) = state::decode::<Vec<u8>>(bytes) else {
            return false;
        };
        let Some(converted) = decode_mem_parallel_states(&states, self.children.len()) else {
            return false;
        };
        self.states = converted;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            mem_parallel_states(&self.states),
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((states, children)) = state::decode::<(Vec<u8>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if states.len() != self.children.len() || !load_children(&mut self.children, &children) {
            return false;
        }

        let mut converted = Vec::with_capacity(states.len());
        for value in states {
            converted.push(match value {
                0 => MemChildState::Pending,
                1 => MemChildState::Running,
                2 => MemChildState::Success,
                3 => MemChildState::Failure,
                _ => return false,
            });
        }
        self.states = converted;
        true
    }
}

// ==================== Race ====================

/// Parallel node whose children must succeed in child order.
///
/// Every child from the first not-yet-succeeded index onward is ticked each
/// activation. A child may return `Running`; children after it are still ticked
/// in parallel, but if a later child succeeds before an earlier one has
/// succeeded, the node aborts the remaining running children and returns
/// `Failure`. Skipped children do not block later ordered successes. When all
/// children succeed in order the node returns `Success` and starts fresh on the
/// next tick; if every child is skipped it returns `Skipped`. An empty `After`
/// returns `Success`.
pub struct After<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    next_success_index: usize,
    running: Vec<bool>,
    any_succeeded: bool,
}

impl<W> After<W> {
    /// Creates the node from its children.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        let running = alloc::vec![false; children.len()];
        Self {
            name: String::from("After"),
            children,
            next_success_index: 0,
            running,
            any_succeeded: false,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn abort_running(&mut self, ctx: &mut Context<'_, W>, reason: AbortReason) {
        for index in 0..self.children.len() {
            if self.running[index] {
                ctx.abort_child(index, &mut self.children[index], reason);
            }
            self.running[index] = false;
        }
    }
}

impl<W> Node<W> for After<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Success;
        }

        let start = self.next_success_index;
        for index in start..self.children.len() {
            let status = ctx.tick_child(index, &mut self.children[index]);
            self.running[index] = status.is_running();
            match status {
                Status::Running => {}
                Status::Skipped => {
                    self.running[index] = false;
                    if index == self.next_success_index {
                        self.next_success_index += 1;
                    }
                }
                Status::Failure => {
                    self.running[index] = false;
                    self.abort_running(ctx, AbortReason::ParallelDone);
                    self.next_success_index = 0;
                    self.any_succeeded = false;
                    return Status::Failure;
                }
                Status::Success => {
                    self.running[index] = false;
                    if index != self.next_success_index {
                        self.abort_running(ctx, AbortReason::ParallelDone);
                        self.next_success_index = 0;
                        self.any_succeeded = false;
                        return Status::Failure;
                    }
                    self.any_succeeded = true;
                    self.next_success_index += 1;
                }
            }
        }

        if self.next_success_index == self.children.len() {
            self.next_success_index = 0;
            let result = if self.any_succeeded {
                Status::Success
            } else {
                Status::Skipped
            };
            self.any_succeeded = false;
            result
        } else {
            Status::Running
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_running(ctx, AbortReason::Preempted);
        self.next_success_index = 0;
        self.any_succeeded = false;
    }

    fn reset(&mut self) {
        self.next_success_index = 0;
        self.running.fill(false);
        self.any_succeeded = false;
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::After
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("next_success_index"),
            alloc::format!("{}", self.next_success_index)
        )]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.next_success_index,
            self.running.clone(),
            self.any_succeeded,
        )))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some((next_success_index, running, any_succeeded)) =
            state::decode::<(usize, Vec<bool>, bool)>(bytes)
        else {
            return false;
        };
        if next_success_index > self.children.len() || running.len() != self.children.len() {
            return false;
        }
        self.next_success_index = next_success_index;
        self.running = running;
        self.any_succeeded = any_succeeded;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.next_success_index,
            self.running.clone(),
            self.any_succeeded,
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((next_success_index, running, any_succeeded, children)) =
            state::decode::<(usize, Vec<bool>, bool, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if next_success_index > self.children.len()
            || running.len() != self.children.len()
            || !load_children(&mut self.children, &children)
        {
            return false;
        }
        self.next_success_index = next_success_index;
        self.running = running;
        self.any_succeeded = any_succeeded;
        true
    }
}

/// Race node: all children advance in parallel, and the first child to return a
/// terminal status wins.
///
/// When several children return a terminal status within the same tick, the
/// first in child order wins; the winner then aborts the remaining children
/// still `Running`. An empty `Race` returns `Failure`.
pub struct Race<W> {
    name: String,
    children: Vec<BoxedNode<W>>,
    running: Vec<bool>,
}

impl<W> Race<W> {
    /// Creates the node from its children.
    #[must_use]
    pub fn new(children: Vec<BoxedNode<W>>) -> Self {
        let running = alloc::vec![false; children.len()];
        Self {
            name: String::from("Race"),
            children,
            running,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn abort_running(
        &mut self,
        ctx: &mut Context<'_, W>,
        winner: Option<usize>,
        reason: AbortReason,
    ) {
        for index in 0..self.children.len() {
            if winner != Some(index) && self.running[index] {
                ctx.abort_child(index, &mut self.children[index], reason);
            }
            self.running[index] = false;
        }
    }
}

impl<W> Node<W> for Race<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.children.is_empty() {
            return Status::Failure;
        }

        let mut skipped = 0usize;
        for index in 0..self.children.len() {
            let status = ctx.tick_child(index, &mut self.children[index]);
            self.running[index] = status.is_running();

            match status {
                Status::Skipped => skipped += 1,
                Status::Success | Status::Failure => {
                    self.abort_running(ctx, Some(index), AbortReason::RaceDone);
                    return status;
                }
                Status::Running => {}
            }
        }

        if skipped == self.children.len() {
            Status::Skipped
        } else {
            Status::Running
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.abort_running(ctx, None, AbortReason::Preempted);
    }

    fn reset(&mut self) {
        self.running.fill(false);
        for child in &mut self.children {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Race
    }

    fn children(&self) -> &[BoxedNode<W>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        &mut self.children
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.running))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(running) = state::decode::<Vec<bool>>(bytes) else {
            return false;
        };
        if running.len() != self.children.len() {
            return false;
        }
        self.running = running;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&(
            self.running.clone(),
            save_children(&self.children),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some((running, children)) = state::decode::<(Vec<bool>, Vec<Option<Vec<u8>>>)>(bytes)
        else {
            return false;
        };
        if running.len() != self.children.len() || !load_children(&mut self.children, &children) {
            return false;
        }
        self.running = running;
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::blackboard::Blackboard;
    use crate::decorator::Timeout;
    use crate::leaf::{Action, Condition};
    use crate::node::BoxedNode;
    use crate::time::Time;

    use super::*;

    fn ctx<'a>(world: &'a mut (), bb: &'a mut Blackboard) -> Context<'a, ()> {
        Context::new(world, bb, Time::from_millis(0, 100))
    }

    #[test]
    fn switch_selects_branch_and_fails_on_missing_key() {
        static PHASE: Key<u32> = Key::new("test.switch.phase");
        static MARK: Key<u32> = Key::new("test.switch.mark");

        let branches = vec![
            (
                1_u32,
                Box::new(Action::<()>::new("one", |ctx| {
                    ctx.blackboard().set(&MARK, 1_u32);
                    Status::Success
                })) as BoxedNode<()>,
            ),
            (
                2_u32,
                Box::new(Action::<()>::new("two", |ctx| {
                    ctx.blackboard().set(&MARK, 2_u32);
                    Status::Success
                })) as BoxedNode<()>,
            ),
        ];
        let mut node = Switch::new("switch", &PHASE, branches);
        let mut world = ();
        let mut board = Blackboard::new();

        board.set(&PHASE, 1_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(board.get(&MARK), Some(&1));

        board.set(&PHASE, 2_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(board.get(&MARK), Some(&2));

        board.clear_key(&PHASE);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Failure);
        }
    }

    #[test]
    fn switch_aborts_the_old_running_branch() {
        static PHASE: Key<u32> = Key::new("test.switch.abort.phase");
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_one = Arc::clone(&aborts);

        let branches = vec![
            (
                1_u32,
                Box::new(
                    Action::<()>::new("one", |_| Status::Running).with_abort(move |_| {
                        aborts_in_one.fetch_add(1, Ordering::Relaxed);
                    }),
                ) as BoxedNode<()>,
            ),
            (
                2_u32,
                Box::new(Action::<()>::new("two", |_| Status::Success)) as BoxedNode<()>,
            ),
        ];
        let mut node = Switch::new("switch", &PHASE, branches);
        let mut world = ();
        let mut board = Blackboard::new();

        board.set(&PHASE, 1_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Running);
        }

        board.set(&PHASE, 2_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn switch_uses_a_default_branch() {
        static PHASE: Key<u32> = Key::new("test.switch.default.phase");
        static MARK: Key<u32> = Key::new("test.switch.default.mark");

        let branches = vec![(
            1_u32,
            Box::new(Action::<()>::new("one", |ctx| {
                ctx.blackboard().set(&MARK, 1_u32);
                Status::Success
            })) as BoxedNode<()>,
        )];
        let default = Box::new(Action::<()>::new("default", |ctx| {
            ctx.blackboard().set(&MARK, 99_u32);
            Status::Success
        }));
        let mut node = Switch::new("switch", &PHASE, branches).with_default(default);

        let mut world = ();
        let mut board = Blackboard::new();

        // A missing key uses the default.
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(board.get(&MARK), Some(&99));

        // An unmatched key uses the default.
        board.set(&PHASE, 2_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(board.get(&MARK), Some(&99));

        // A matching key uses its branch.
        board.set(&PHASE, 1_u32);
        {
            let mut context = ctx(&mut world, &mut board);
            assert_eq!(node.tick(&mut context), Status::Success);
        }
        assert_eq!(board.get(&MARK), Some(&1));
    }

    #[test]
    fn switch_try_new_rejects_duplicate_keys() {
        static PHASE: Key<u32> = Key::new("test.switch.dupes.phase");
        let branches = vec![
            (
                1_u32,
                Box::new(Action::<()>::new("one", |_| Status::Success)) as BoxedNode<()>,
            ),
            (
                1_u32,
                Box::new(Action::<()>::new("two", |_| Status::Success)) as BoxedNode<()>,
            ),
        ];

        let error = Switch::try_new("switch", &PHASE, branches)
            .err()
            .expect("duplicate key");
        assert!(
            matches!(error, BuildError::DuplicateSwitchKey { index: 1 }),
            "{error:?}"
        );
    }

    #[test]
    fn sequence_is_memory_based() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let calls_in_action = std::sync::Arc::clone(&calls);

        let mut tree = Sequence::new(vec![
            Box::new(Action::new("first", move |_| {
                calls_in_action.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Status::Success
            })),
            Box::new(Action::new("second", |_| Status::Running)),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);

        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn reactive_sequence_rechecks_first_child() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let calls_in_action = std::sync::Arc::clone(&calls);

        let mut tree = ReactiveSequence::new(vec![
            Box::new(Action::new("first", move |_| {
                calls_in_action.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Status::Success
            })),
            Box::new(Action::new("second", |_| Status::Running)),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);

        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    #[test]
    fn selector_memory_and_empty() {
        let mut empty = Selector::<()>::new(Vec::new());
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(empty.tick(&mut c), Status::Failure);

        let mut tree = Selector::new(vec![
            Box::new(Action::new("a", |_| Status::Failure)),
            Box::new(Action::new("b", |_| Status::Success)),
        ]);
        assert_eq!(tree.tick(&mut c), Status::Success);
    }

    #[test]
    fn parallel_thresholds_and_validation() {
        let mut tree = Parallel::try_new(
            vec![
                Box::new(Action::new("a", |_| Status::Success)),
                Box::new(Action::new("b", |_| Status::Running)),
                Box::new(Action::new("c", |_| Status::Failure)),
            ],
            Threshold::AtLeast(NonZeroUsize::new(1).unwrap()),
            Threshold::All,
        )
        .unwrap();

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(tree.tick(&mut c), Status::Success);

        let err = Parallel::<()>::try_new(
            vec![Box::new(Condition::new("never", |_| false))],
            Threshold::AtLeast(NonZeroUsize::new(2).unwrap()),
            Threshold::Any,
        )
        .err()
        .expect("threshold must be rejected");
        assert!(matches!(
            err,
            BuildError::InvalidSuccessThreshold { children: 1, .. }
        ));
    }

    #[test]
    fn empty_parallel_succeeds() {
        let mut tree = Parallel::<()>::new(Vec::new(), Threshold::All, Threshold::Any);
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(tree.tick(&mut c), Status::Success);
    }

    #[test]
    fn reactive_sequence_aborts_old_running_child() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let low = Action::<bool>::new("low", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, bool>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = ReactiveSequence::new(vec![
            Box::new(Condition::new("gate", |ctx: &Context<'_, bool>| {
                *ctx.world_ref()
            })) as BoxedNode<bool>,
            Box::new(low) as BoxedNode<bool>,
        ]);

        let mut world = true;
        let mut bb = Blackboard::new();

        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(aborts.load(Ordering::Relaxed), 0);

        *c.world() = false;
        assert_eq!(tree.tick(&mut c), Status::Failure);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn reactive_selector_aborts_preempted_branch() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let low = Action::<bool>::new("low", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, bool>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let high = Sequence::new(vec![
            Box::new(Condition::new("high_gate", |ctx: &Context<'_, bool>| {
                *ctx.world_ref()
            })) as BoxedNode<bool>,
            Box::new(Action::<bool>::new("high_action", |_| Status::Success)) as BoxedNode<bool>,
        ]);

        let mut tree = ReactiveSelector::new(vec![
            Box::new(high) as BoxedNode<bool>,
            Box::new(low) as BoxedNode<bool>,
        ]);

        let mut world = false;
        let mut bb = Blackboard::new();

        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(aborts.load(Ordering::Relaxed), 0);

        *c.world() = true;
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn mem_parallel_accumulates_successes_across_ticks() {
        let a_calls = Arc::new(AtomicU32::new(0));
        let a_calls_in_action = Arc::clone(&a_calls);
        let b_calls = Arc::new(AtomicU32::new(0));
        let b_calls_in_action = Arc::clone(&b_calls);

        let a = Action::<()>::new("a", move |_| {
            a_calls_in_action.fetch_add(1, Ordering::Relaxed);
            Status::Success
        });
        let b = Action::<()>::new("b", move |_| {
            let attempt = b_calls_in_action.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                Status::Running
            } else {
                Status::Success
            }
        });

        let mut tree = MemParallel::new(
            vec![Box::new(a) as BoxedNode<()>, Box::new(b) as BoxedNode<()>],
            Threshold::All,
            Threshold::Any,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(a_calls.load(Ordering::Relaxed), 1);
        assert_eq!(b_calls.load(Ordering::Relaxed), 1);

        // A already succeeded and must not be ticked again; B's success brings the count to 2/2.
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(a_calls.load(Ordering::Relaxed), 1);
        assert_eq!(b_calls.load(Ordering::Relaxed), 2);

        // The next activation starts over.
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(a_calls.load(Ordering::Relaxed), 2);
        assert_eq!(b_calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn mem_parallel_keeps_failure_and_aborts_running() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let failing = Action::<()>::new("fail", |_| Status::Failure);
        let running = Action::<()>::new("running", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = MemParallel::new(
            vec![
                Box::new(failing) as BoxedNode<()>,
                Box::new(running) as BoxedNode<()>,
            ],
            Threshold::All,
            Threshold::Any,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Failure);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn empty_mem_parallel_succeeds() {
        let mut tree = MemParallel::<()>::new(Vec::new(), Threshold::All, Threshold::Any);
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Success);
    }

    #[test]
    fn random_selector_empty_fails() {
        let mut tree = RandomSelector::<()>::new(Vec::new(), 42);
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Failure);
    }

    #[test]
    fn random_selector_aborts_current_branch() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let child = Action::<()>::new("running", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = RandomSelector::new(vec![Box::new(child) as BoxedNode<()>], 7);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Running);
        tree.abort(&mut c);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn random_selector_does_not_retry_failed_branches_in_one_activation() {
        let a_calls = Arc::new(AtomicU32::new(0));
        let b_calls = Arc::new(AtomicU32::new(0));
        let c_calls = Arc::new(AtomicU32::new(0));

        let a_calls_cb = Arc::clone(&a_calls);
        let b_calls_cb = Arc::clone(&b_calls);
        let c_calls_cb = Arc::clone(&c_calls);

        let a = Action::<()>::new("a", move |_| {
            a_calls_cb.fetch_add(1, Ordering::Relaxed);
            Status::Failure
        });
        let b = Action::<()>::new("b", move |_| {
            let attempt = b_calls_cb.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                Status::Running
            } else {
                Status::Failure
            }
        });
        let c = Action::<()>::new("c", move |_| {
            c_calls_cb.fetch_add(1, Ordering::Relaxed);
            Status::Failure
        });

        let mut node = RandomSelector::new(
            vec![Box::new(a) as BoxedNode<()>, Box::new(b), Box::new(c)],
            7,
        );
        // Force a deterministic activation order: A fails, B runs, then C.
        node.order = vec![0, 1, 2];
        node.position = 0;
        node.current = None;

        let mut world = ();
        let mut board = Blackboard::new();
        let mut context = ctx(&mut world, &mut board);

        assert_eq!(node.tick(&mut context), Status::Running);
        assert_eq!(node.tick(&mut context), Status::Failure);
        assert_eq!(a_calls.load(Ordering::Relaxed), 1);
        assert_eq!(b_calls.load(Ordering::Relaxed), 2);
        assert_eq!(c_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn random_selector_keeps_running_branch() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let child = Action::<()>::new("child", move |_| {
            let attempt = calls_in_action.fetch_add(1, Ordering::Relaxed);
            if attempt == 0 {
                Status::Running
            } else {
                Status::Success
            }
        });

        let mut tree = RandomSelector::new(vec![Box::new(child) as BoxedNode<()>], 7);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    fn random_tree(seed: u64, log: Arc<Mutex<Vec<usize>>>) -> RandomSelector<()> {
        let mut children: Vec<BoxedNode<()>> = Vec::new();
        for index in 0..5 {
            let log = Arc::clone(&log);
            children.push(Box::new(Action::<()>::new("choice", move |_| {
                log.lock().expect("log lock").push(index);
                Status::Failure
            })));
        }
        RandomSelector::new(children, seed)
    }

    #[test]
    fn random_selector_is_deterministic_and_resettable() {
        let log_a = Arc::new(Mutex::new(Vec::new()));
        let log_b = Arc::new(Mutex::new(Vec::new()));

        let mut tree_a = random_tree(42, Arc::clone(&log_a));
        let mut tree_b = random_tree(42, Arc::clone(&log_b));

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree_a.tick(&mut c), Status::Failure);
        assert_eq!(tree_b.tick(&mut c), Status::Failure);

        let first_order = log_a.lock().expect("log lock").clone();
        assert_eq!(&first_order, &*log_b.lock().expect("log lock"));
        assert_eq!(first_order.len(), 5);

        log_a.lock().expect("log lock").clear();
        tree_a.reset();
        assert_eq!(tree_a.tick(&mut c), Status::Failure);
        assert_eq!(&first_order, &*log_a.lock().expect("log lock"));
    }

    #[test]
    fn parallel_failure_takes_priority_over_success() {
        let mut tree = Parallel::new(
            vec![
                Box::new(Action::<()>::new("ok", |_| Status::Success)) as BoxedNode<()>,
                Box::new(Action::<()>::new("fail", |_| Status::Failure)) as BoxedNode<()>,
            ],
            Threshold::Any,
            Threshold::Any,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Failure);
    }

    #[test]
    fn reactive_selector_keeps_same_running_branch_without_abort() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let low = Action::<bool>::new("low", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, bool>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = ReactiveSelector::new(vec![
            Box::new(Condition::new("high_gate", |ctx: &Context<'_, bool>| {
                *ctx.world_ref()
            })) as BoxedNode<bool>,
            Box::new(low) as BoxedNode<bool>,
        ]);

        let mut world = false;
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(aborts.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn parallel_aborts_remaining_running_children() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let running = Action::<()>::new("running", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = Parallel::new(
            vec![
                Box::new(Action::<()>::new("done", |_| Status::Success)) as BoxedNode<()>,
                Box::new(running) as BoxedNode<()>,
            ],
            Threshold::Any,
            Threshold::Any,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn timeout_aborts_running_child() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let child = Action::<()>::new("work", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = Timeout::new(Duration::from_millis(100), Box::new(child));

        let mut world = ();
        let mut bb = Blackboard::new();

        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(aborts.load(Ordering::Relaxed), 0);

        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(150, 150));
        assert_eq!(tree.tick(&mut c), Status::Failure);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn if_then_else_selects_branch() {
        let then_calls = Arc::new(AtomicU32::new(0));
        let then_in_action = Arc::clone(&then_calls);
        let else_calls = Arc::new(AtomicU32::new(0));
        let else_in_action = Arc::clone(&else_calls);

        let mut tree = IfThenElse::new(
            |ctx: &Context<'_, bool>| *ctx.world_ref(),
            Box::new(Action::new("then", move |_| {
                then_in_action.fetch_add(1, Ordering::Relaxed);
                Status::Success
            })),
            Box::new(Action::new("else", move |_| {
                else_in_action.fetch_add(1, Ordering::Relaxed);
                Status::Success
            })),
        );

        let mut world = true;
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(then_calls.load(Ordering::Relaxed), 1);
        assert_eq!(else_calls.load(Ordering::Relaxed), 0);

        drop(c);
        world = false;
        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(16, 16));
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(then_calls.load(Ordering::Relaxed), 1);
        assert_eq!(else_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn if_then_else_aborts_switched_running_branch() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let then_branch = Action::<bool>::new("hold", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, bool>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );
        let else_branch = Action::<bool>::new("fallback", |_| Status::Success);

        let mut tree = IfThenElse::new(
            |ctx: &Context<'_, bool>| *ctx.world_ref(),
            Box::new(then_branch),
            Box::new(else_branch),
        );

        let mut world = true;
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);

        drop(c);
        world = false;
        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(16, 16));
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn if_then_else_keeps_same_running_branch() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let mut tree = IfThenElse::new(
            |_: &Context<'_, ()>| true,
            Box::new(Action::new("hold", move |_| {
                calls_in_action.fetch_add(1, Ordering::Relaxed);
                Status::Running
            })),
            Box::new(Action::new("else", |_| Status::Success)),
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn race_first_terminal_wins_and_aborts_others() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let running = Action::<()>::new("running", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, ()>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = Race::new(vec![
            Box::new(running) as BoxedNode<()>,
            Box::new(Action::new("winner", |_| Status::Success)),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);

        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn race_failure_also_wins() {
        let mut tree = Race::new(vec![
            Box::new(Action::<()>::new("running", |_| Status::Running)) as BoxedNode<()>,
            Box::new(Action::new("fail", |_| Status::Failure)),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);

        assert_eq!(tree.tick(&mut c), Status::Failure);
    }

    #[test]
    fn race_keeps_running_until_a_winner_appears() {
        let mut tree = Race::new(vec![
            Box::new(Action::<bool>::new("hold", |_| Status::Running)) as BoxedNode<bool>,
            Box::new(Action::new("finish", |ctx: &mut Context<'_, bool>| {
                if *ctx.world_ref() {
                    Status::Success
                } else {
                    Status::Running
                }
            })),
        ]);

        let mut world = false;
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);

        world = true;
        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(16, 16));
        assert_eq!(tree.tick(&mut c), Status::Success);
    }

    #[test]
    fn empty_race_fails() {
        let mut tree = Race::<()>::new(Vec::new());
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(tree.tick(&mut c), Status::Failure);
    }

    #[test]
    fn utility_selector_picks_highest_score_and_breaks_ties_by_order() {
        let low_calls = Arc::new(AtomicU32::new(0));
        let low_in_action = Arc::clone(&low_calls);
        let high_calls = Arc::new(AtomicU32::new(0));
        let high_in_action = Arc::clone(&high_calls);
        let first_calls = Arc::new(AtomicU32::new(0));
        let first_in_action = Arc::clone(&first_calls);

        let mut tree = UtilitySelector::new(vec![
            UtilityChild::new(
                |_ctx: &Context<'_, ()>| 1.0,
                Box::new(Action::new("low", move |_| {
                    low_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })),
            ),
            UtilityChild::new(
                |_ctx: &Context<'_, ()>| 5.0,
                Box::new(Action::new("high", move |_| {
                    high_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })),
            ),
            UtilityChild::new(
                |_ctx: &Context<'_, ()>| 5.0,
                Box::new(Action::new("first_of_ties", move |_| {
                    first_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })),
            ),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);

        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(low_calls.load(Ordering::Relaxed), 0);
        assert_eq!(high_calls.load(Ordering::Relaxed), 1);
        assert_eq!(first_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn utility_selector_uses_hysteresis_before_switching() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_cb = Arc::clone(&aborts);

        let hold = Action::<f32>::new("hold", |_| Status::Running).with_abort(
            move |_: &mut Context<'_, f32>| {
                aborts_cb.fetch_add(1, Ordering::Relaxed);
            },
        );

        let mut tree = UtilitySelector::new(vec![
            UtilityChild::new(|ctx: &Context<'_, f32>| *ctx.world_ref(), Box::new(hold)),
            UtilityChild::new(
                |_ctx: &Context<'_, f32>| 4.5,
                Box::new(Action::new("next", |_| Status::Success)),
            ),
        ])
        .with_hysteresis(1.0);

        let mut world = 5.0_f32;
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);

        world = 4.0;
        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(16, 16));
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(aborts.load(Ordering::Relaxed), 0);

        world = 3.0;
        let mut c = Context::new(&mut world, &mut bb, Time::from_millis(32, 16));
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn utility_selector_treats_nan_as_lowest_and_empty_as_failure() {
        let nan_calls = Arc::new(AtomicU32::new(0));
        let nan_in_action = Arc::clone(&nan_calls);
        let zero_calls = Arc::new(AtomicU32::new(0));
        let zero_in_action = Arc::clone(&zero_calls);

        let mut tree = UtilitySelector::new(vec![
            UtilityChild::new(
                |_ctx: &Context<'_, ()>| f32::NAN,
                Box::new(Action::new("nan", move |_| {
                    nan_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })),
            ),
            UtilityChild::new(
                |_ctx: &Context<'_, ()>| 0.0,
                Box::new(Action::new("zero", move |_| {
                    zero_in_action.fetch_add(1, Ordering::Relaxed);
                    Status::Success
                })),
            ),
        ]);

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = ctx(&mut world, &mut bb);
        assert_eq!(tree.tick(&mut c), Status::Success);
        assert_eq!(nan_calls.load(Ordering::Relaxed), 0);
        assert_eq!(zero_calls.load(Ordering::Relaxed), 1);

        let mut empty = UtilitySelector::<()>::new(Vec::new());
        assert_eq!(empty.tick(&mut c), Status::Failure);
    }

    #[test]
    fn weighted_random_selector_skips_zero_weight() {
        let zero_calls = Arc::new(AtomicU32::new(0));
        let zero_in_action = Arc::clone(&zero_calls);
        let weighted_calls = Arc::new(AtomicU32::new(0));
        let weighted_in_action = Arc::clone(&weighted_calls);

        let mut tree = WeightedRandomSelector::new(
            vec![
                WeightedChild::new(
                    0,
                    Box::new(Action::new("zero", move |_| {
                        zero_in_action.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    })),
                ),
                WeightedChild::new(
                    5,
                    Box::new(Action::new("weighted", move |_| {
                        weighted_in_action.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    })),
                ),
            ],
            7,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        for _ in 0..20 {
            assert_eq!(tree.tick(&mut c), Status::Success);
        }

        assert_eq!(zero_calls.load(Ordering::Relaxed), 0);
        assert_eq!(weighted_calls.load(Ordering::Relaxed), 20);

        let mut all_zero = WeightedRandomSelector::new(
            vec![WeightedChild::new(
                0,
                Box::new(Action::new("zero", |_| Status::Success)),
            )],
            7,
        );
        assert_eq!(all_zero.tick(&mut c), Status::Failure);
    }

    #[test]
    fn weighted_random_selector_keeps_running_branch() {
        let calls = Arc::new(AtomicU32::new(0));
        let calls_in_action = Arc::clone(&calls);

        let mut tree = WeightedRandomSelector::new(
            vec![
                WeightedChild::new(
                    1,
                    Box::new(Action::new("hold", move |_| {
                        calls_in_action.fetch_add(1, Ordering::Relaxed);
                        Status::Running
                    })),
                ),
                WeightedChild::new(0, Box::new(Action::new("never", |_| Status::Success))),
            ],
            7,
        );

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(tree.tick(&mut c), Status::Running);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn weighted_random_selector_is_deterministic_and_resettable() {
        fn build(seed: u64, log: Arc<Mutex<Vec<&'static str>>>) -> WeightedRandomSelector<()> {
            let mut children = Vec::new();
            for (name, weight) in [("a", 1), ("b", 2), ("c", 5)] {
                let log = Arc::clone(&log);
                children.push(WeightedChild::new(
                    weight,
                    Box::new(Action::new(name, move |_| {
                        log.lock().expect("log lock").push(name);
                        Status::Success
                    })),
                ));
            }
            WeightedRandomSelector::new(children, seed)
        }

        fn run(seed: u64) -> Vec<&'static str> {
            let log = Arc::new(Mutex::new(Vec::new()));
            let mut tree = build(seed, Arc::clone(&log));

            let mut world = ();
            let mut bb = Blackboard::new();
            let mut c = Context::new(&mut world, &mut bb, Time::ZERO);
            for _ in 0..12 {
                assert_eq!(tree.tick(&mut c), Status::Success);
            }

            tree.reset();
            for _ in 0..12 {
                assert_eq!(tree.tick(&mut c), Status::Success);
            }

            log.lock().expect("log lock").clone()
        }

        let first = run(1234);
        let second = run(1234);
        assert_eq!(first, second);
        assert_eq!(first.len(), 24);
        assert!(first.contains(&"a"));
        assert!(first.contains(&"b"));
        assert!(first.contains(&"c"));

        let first_half = &first[..12];
        let second_half = &first[12..];
        assert_eq!(first_half, second_half);
    }
}
