//! Leaf nodes: the execution nodes that do the actual work.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;
use core::time::Duration;

use crate::blackboard::Key;
use crate::command::CommandBuffer;
use crate::context::Context;
use crate::event::{BroadcastEventKey, EventKey, EventSubscription};
use crate::node::{Kind, Node};
use crate::snapshot::state;
use crate::status::Status;
use crate::time::Time;

type TickFn<W> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> Status + Send>;
type TryTickFn<W, E> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> Result<Status, E> + Send>;
type AbortFn<W> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) + Send>;
type ResetFn = Box<dyn FnMut() + Send>;
type PredicateFn<W> = Box<dyn for<'a> Fn(&Context<'a, W>) -> bool + Send>;
type SaveStateFn = Box<dyn Fn() -> Vec<u8> + Send>;
type LoadStateFn = Box<dyn FnMut(&[u8]) -> bool + Send>;

pub(crate) struct StateHooks {
    save: SaveStateFn,
    load: LoadStateFn,
}

impl StateHooks {
    pub(crate) fn new<S, L>(save: S, load: L) -> Self
    where
        S: Fn() -> Vec<u8> + Send + 'static,
        L: FnMut(&[u8]) -> bool + Send + 'static,
    {
        Self {
            save: Box::new(save),
            load: Box::new(load),
        }
    }

    pub(crate) fn save(&self) -> Vec<u8> {
        (self.save)()
    }

    pub(crate) fn load(&mut self, bytes: &[u8]) -> bool {
        (self.load)(bytes)
    }
}

/// Closure-based action node.
///
/// Simple actions return `Success` / `Failure` directly; actions spanning
/// multiple ticks return `Running` and keep their state inside the closure.
///
/// Use [`Action::with_abort`] when external side effects need cleanup, and
/// [`Action::with_reset`] when the closure's internal state needs resetting.
/// The engine calls both at the corresponding lifecycle points. Because a
/// closure's captures are invisible to the engine, use [`Action::with_state`]
/// to include closure state in tree snapshots.
pub struct Action<W> {
    name: String,
    tick: TickFn<W>,
    abort: Option<AbortFn<W>>,
    reset: Option<ResetFn>,
    state: Option<StateHooks>,
}

impl<W> Action<W> {
    /// Creates the node from a name and a tick closure.
    pub fn new<F>(name: impl Into<String>, tick: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Status + Send + 'static,
    {
        Self {
            name: name.into(),
            tick: Box::new(tick),
            abort: None,
            reset: None,
            state: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Registers an external cleanup callback invoked on preemption.
    #[must_use]
    pub fn with_abort<F>(mut self, abort: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) + Send + 'static,
    {
        self.abort = Some(Box::new(abort));
        self
    }

    /// Registers a callback that resets internal state.
    #[must_use]
    pub fn with_reset<F>(mut self, reset: F) -> Self
    where
        F: FnMut() + Send + 'static,
    {
        self.reset = Some(Box::new(reset));
        self
    }

    /// Registers callbacks that export and restore the closure's captured
    /// state for snapshots.
    ///
    /// The save callback returns the node's own state bytes; the load callback
    /// receives those bytes and returns whether they were accepted.
    #[must_use]
    pub fn with_state<S, L>(mut self, save: S, load: L) -> Self
    where
        S: Fn() -> Vec<u8> + Send + 'static,
        L: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.state = Some(StateHooks::new(save, load));
        self
    }
}

impl<W> Node<W> for Action<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        (self.tick)(ctx)
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if let Some(abort) = &mut self.abort {
            abort(ctx);
        }
    }

    fn reset(&mut self) {
        if let Some(reset) = &mut self.reset {
            reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Action
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.state.as_ref().map(StateHooks::save)
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        match &mut self.state {
            Some(hooks) => hooks.load(state),
            None => false,
        }
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.save_own_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.load_own_state(state)
    }
}

/// Read-only condition node; `true` → Success, `false` → Failure.
pub struct Condition<W> {
    name: String,
    predicate: PredicateFn<W>,
}

impl<W> Condition<W> {
    /// Creates the node from a name and a predicate closure.
    pub fn new<F>(name: impl Into<String>, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: name.into(),
            predicate: Box::new(predicate),
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Condition<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        Status::from_bool((self.predicate)(ctx))
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Condition
    }
}

/// Wait node: returns Running for `duration`, then Success once it elapses.
pub struct Wait<W> {
    name: String,
    duration: Duration,
    start: Option<Duration>,
    _marker: core::marker::PhantomData<fn() -> W>,
}

impl<W> Wait<W> {
    /// Creates the node.
    #[must_use]
    pub fn new(duration: Duration) -> Self {
        Self {
            name: String::from("Wait"),
            duration,
            start: None,
            _marker: core::marker::PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for Wait<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let now = ctx.time().now;
        let start = *self.start.get_or_insert(now);

        if now.saturating_sub(start) >= self.duration {
            self.start = None;
            Status::Success
        } else {
            ctx.wake_at(start.saturating_add(self.duration));
            Status::Running
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.start = None;
    }

    fn reset(&mut self) {
        self.start = None;
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Wait
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(
            String::from("duration_ms"),
            alloc::format!("{}", self.duration.as_millis())
        )]
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.start))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(start) = state::decode::<Option<Duration>>(bytes) else {
            return false;
        };
        self.start = start;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.start))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let Some(start) = state::decode::<Option<Duration>>(bytes) else {
            return false;
        };
        self.start = start;
        true
    }

    fn normalize_time(&mut self, now: Time) {
        if self.start.is_some_and(|start| start > now.now) {
            self.start = Some(now.now);
        }
    }
}

/// Wait until a predicate becomes true.
///
/// Returns `Running` while the predicate is false and `Success` once it becomes
/// true. Unlike [`Condition`], a false predicate is not a failure.
pub struct WaitUntil<W> {
    name: String,
    predicate: PredicateFn<W>,
}

impl<W> WaitUntil<W> {
    /// Creates the node from a name and predicate.
    pub fn new<F>(name: impl Into<String>, predicate: F) -> Self
    where
        F: for<'a> Fn(&Context<'a, W>) -> bool + Send + 'static,
    {
        Self {
            name: name.into(),
            predicate: Box::new(predicate),
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W> Node<W> for WaitUntil<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if (self.predicate)(ctx) {
            Status::Success
        } else {
            Status::Running
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitUntil
    }
}

/// Wait for the next event of a typed event queue.
///
/// The event is consumed in FIFO order. Use [`crate::EventKey::push`] from an
/// action or service to publish events.
pub struct WaitForEvent<W, T: Send + Sync + 'static> {
    name: String,
    key: EventKey<T>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> WaitForEvent<W, T> {
    /// Creates the node for the given event key.
    #[must_use]
    pub fn new(key: EventKey<T>) -> Self {
        Self {
            name: String::from("WaitForEvent"),
            key,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W, T: Send + Sync + 'static> Node<W> for WaitForEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.key.pop(ctx).is_some() {
            Status::Success
        } else {
            ctx.wake_on_event();
            Status::Running
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitForEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }
}

/// Waits for the next event from any of several typed event queues.
///
/// Each tick checks the configured queues in order and consumes the oldest
/// event from the first non-empty queue, returning `Success`. If all queues are
/// empty the node registers an event wake hint and returns `Running`.
pub struct WaitForAnyEvent<W, T: Send + Sync + 'static> {
    name: String,
    keys: Vec<EventKey<T>>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> WaitForAnyEvent<W, T> {
    /// Creates the node for a list of event keys.
    #[must_use]
    pub fn new(keys: Vec<EventKey<T>>) -> Self {
        Self {
            name: String::from("WaitForAnyEvent"),
            keys,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The event keys checked in order.
    #[must_use]
    pub fn keys(&self) -> &[EventKey<T>] {
        &self.keys
    }
}

impl<W, T: Send + Sync + 'static> Node<W> for WaitForAnyEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let received = ctx
            .with_blackboard_mut(|board| self.keys.iter().any(|key| key.pop_from(board).is_some()));
        if received {
            Status::Success
        } else {
            ctx.wake_on_event();
            Status::Running
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitForAnyEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        let names: Vec<&str> = self.keys.iter().map(EventKey::name).collect();
        alloc::vec![(String::from("events"), names.join(","))]
    }
}

/// Wait for the next event on a broadcast event channel.
///
/// The first tick subscribes at the current channel tail; each later tick
/// probes the subscription, returning `Success` and re-arming after an event
/// arrives. Unlike [`WaitForEvent`], multiple waiters observe the same event
/// without consuming it from one another.
pub struct WaitForBroadcastEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    key: BroadcastEventKey<T>,
    subscription: Option<EventSubscription<T>>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Clone + Send + Sync + 'static> WaitForBroadcastEvent<W, T> {
    /// Creates the node for the given broadcast event key.
    #[must_use]
    pub fn new(key: BroadcastEventKey<T>) -> Self {
        Self {
            name: String::from("WaitForBroadcastEvent"),
            key,
            subscription: None,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The broadcast event key waited on.
    #[must_use]
    pub fn key(&self) -> &BroadcastEventKey<T> {
        &self.key
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for WaitForBroadcastEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.subscription.is_none() {
            self.subscription = Some(self.key.subscribe(ctx));
        }
        let received = self
            .subscription
            .as_mut()
            .is_some_and(|subscription| subscription.next(ctx).is_some());
        if received {
            self.subscription = None;
            Status::Success
        } else {
            ctx.wake_on_event();
            Status::Running
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.subscription = None;
    }

    fn reset(&mut self) {
        self.subscription = None;
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitForBroadcastEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }
}

/// Waits for the next event on any of several broadcast event channels.
///
/// The first tick subscribes to each channel at its current tail. Each later
/// tick probes the subscriptions in key order; the first channel with an unread
/// event returns `Success` and the node re-arms on the next activation.
pub struct WaitForAnyBroadcastEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    keys: Vec<BroadcastEventKey<T>>,
    subscriptions: Option<Vec<EventSubscription<T>>>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Clone + Send + Sync + 'static> WaitForAnyBroadcastEvent<W, T> {
    /// Creates the node for a list of broadcast event keys.
    #[must_use]
    pub fn new(keys: Vec<BroadcastEventKey<T>>) -> Self {
        Self {
            name: String::from("WaitForAnyBroadcastEvent"),
            keys,
            subscriptions: None,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The broadcast event keys waited on.
    #[must_use]
    pub fn keys(&self) -> &[BroadcastEventKey<T>] {
        &self.keys
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for WaitForAnyBroadcastEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if self.subscriptions.is_none() {
            self.subscriptions = Some(self.keys.iter().map(|key| key.subscribe(ctx)).collect());
        }
        let received = self.subscriptions.as_mut().is_some_and(|subscriptions| {
            subscriptions
                .iter_mut()
                .any(|subscription| subscription.next(ctx).is_some())
        });
        if received {
            self.subscriptions = None;
            Status::Success
        } else {
            ctx.wake_on_event();
            Status::Running
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.subscriptions = None;
    }

    fn reset(&mut self) {
        self.subscriptions = None;
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitForAnyBroadcastEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        let names: Vec<&str> = self.keys.iter().map(BroadcastEventKey::name).collect();
        alloc::vec![(String::from("events"), names.join(","))]
    }
}

/// An action whose failure carries a user-defined error.
///
/// On `Err`, the error is reported through the installed [`crate::Tracer`] and
/// the node returns `Failure`. This keeps the core [`Node`] contract unchanged
/// while making network, file, and automation errors observable.
pub struct TryAction<W, E> {
    name: String,
    tick: TryTickFn<W, E>,
    state: Option<StateHooks>,
}

impl<W, E> TryAction<W, E>
where
    E: fmt::Display + Send + 'static,
{
    /// Creates the node from a name and fallible tick closure.
    pub fn new<F>(name: impl Into<String>, tick: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> Result<Status, E> + Send + 'static,
    {
        Self {
            name: name.into(),
            tick: Box::new(tick),
            state: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Registers callbacks that export and restore the closure's captured
    /// state for snapshots; see [`Action::with_state`].
    #[must_use]
    pub fn with_state<S, L>(mut self, save: S, load: L) -> Self
    where
        S: Fn() -> Vec<u8> + Send + 'static,
        L: FnMut(&[u8]) -> bool + Send + 'static,
    {
        self.state = Some(StateHooks::new(save, load));
        self
    }
}

impl<W, E> Node<W> for TryAction<W, E>
where
    E: fmt::Display + Send + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        match (self.tick)(ctx) {
            Ok(status) => status,
            Err(error) => {
                ctx.report_error(&self.name, Kind::TryAction, &error);
                Status::Failure
            }
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::TryAction
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.state.as_ref().map(StateHooks::save)
    }

    fn load_own_state(&mut self, state: &[u8]) -> bool {
        match &mut self.state {
            Some(hooks) => hooks.load(state),
            None => false,
        }
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.save_own_state()
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        self.load_own_state(state)
    }
}

/// Leaf node that writes a fixed value into the typed blackboard.
///
/// It writes on every tick and returns `Success`, so it also keeps the value
/// up to date inside loops such as `Repeat`; `T` must be `Clone`. `reset` does
/// not clear values already written to the blackboard.
pub struct SetValue<W, T: Send + Sync + 'static> {
    name: String,
    key: Key<T>,
    value: T,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> SetValue<W, T> {
    /// Creates the node from a key and a fixed value.
    #[must_use]
    pub fn new(name: impl Into<String>, key: &Key<T>, value: T) -> Self {
        Self {
            name: name.into(),
            key: *key,
            value,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for SetValue<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        ctx.with_blackboard_mut(|board| {
            board.set(&self.key, self.value.clone());
        });
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::SetValue
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }
}

/// Leaf that appends a value to an [`EventKey`] queue.
///
/// Each tick pushes one clone of `event` and returns `Success`.
pub struct EmitEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    key: EventKey<T>,
    event: T,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Clone + Send + Sync + 'static> EmitEvent<W, T> {
    /// Creates the leaf for an event key and value.
    #[must_use]
    pub fn new(name: impl Into<String>, key: EventKey<T>, event: T) -> Self {
        Self {
            name: name.into(),
            key,
            event,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The event key used by this leaf.
    #[must_use]
    pub fn key(&self) -> &EventKey<T> {
        &self.key
    }

    /// The value pushed on each tick.
    #[must_use]
    pub fn event(&self) -> &T {
        &self.event
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for EmitEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        self.key.push(ctx, self.event.clone());
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::EmitEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }
}

/// Leaf that appends a cloned command to a typed [`CommandBuffer`].
///
/// The buffer is stored in a typed blackboard key and created on first use.
/// Each tick pushes one clone of `command` and returns `Success`; the driver
/// drains the buffer outside the tick.
pub struct EmitCommand<W, C: Clone + Send + Sync + 'static> {
    name: String,
    key: Key<CommandBuffer<C>>,
    command: C,
    _marker: PhantomData<fn() -> W>,
}

impl<W, C: Clone + Send + Sync + 'static> EmitCommand<W, C> {
    /// Creates the leaf for a command buffer key and command value.
    #[must_use]
    pub fn new(name: impl Into<String>, key: &Key<CommandBuffer<C>>, command: C) -> Self {
        Self {
            name: name.into(),
            key: *key,
            command,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The blackboard key storing the command buffer.
    #[must_use]
    pub fn key(&self) -> &Key<CommandBuffer<C>> {
        &self.key
    }

    /// The command pushed on each tick.
    #[must_use]
    pub fn command(&self) -> &C {
        &self.command
    }
}

impl<W, C: Clone + Send + Sync + 'static> Node<W> for EmitCommand<W, C> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let command = self.command.clone();
        ctx.with_blackboard_mut(|board| {
            board
                .get_or_insert_with(&self.key, CommandBuffer::new)
                .push(command);
        });
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::EmitCommand
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }
}

type CommandFactory<W, C> = Box<dyn for<'a> FnMut(&mut Context<'a, W>) -> C + Send>;

/// Leaf that generates a command from the context and appends it to a typed
/// [`CommandBuffer`].
///
/// Unlike [`EmitCommand`], the command is produced by a closure on every tick,
/// so it can depend on the world or blackboard. The buffer is stored in a typed
/// blackboard key and created on first use; each tick pushes one generated
/// command and returns `Success`.
pub struct EmitCommandWith<W, C: Send + Sync + 'static> {
    name: String,
    key: Key<CommandBuffer<C>>,
    make: CommandFactory<W, C>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, C: Send + Sync + 'static> EmitCommandWith<W, C> {
    /// Creates the leaf from a command buffer key and a command generator.
    #[must_use]
    pub fn new<F>(name: impl Into<String>, key: &Key<CommandBuffer<C>>, make: F) -> Self
    where
        F: for<'a> FnMut(&mut Context<'a, W>) -> C + Send + 'static,
    {
        Self {
            name: name.into(),
            key: *key,
            make: Box::new(make),
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The blackboard key storing the command buffer.
    #[must_use]
    pub fn key(&self) -> &Key<CommandBuffer<C>> {
        &self.key
    }
}

impl<W, C: Send + Sync + 'static> Node<W> for EmitCommandWith<W, C> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let command = (self.make)(ctx);
        ctx.with_blackboard_mut(|board| {
            board
                .get_or_insert_with(&self.key, CommandBuffer::new)
                .push(command);
        });
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::EmitCommandWith
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }
}

/// Leaf that publishes a value to a [`BroadcastEventKey`] channel.
///
/// Each tick publishes one clone of `event` and returns `Success`.
pub struct PublishBroadcastEvent<W, T: Clone + Send + Sync + 'static> {
    name: String,
    key: BroadcastEventKey<T>,
    event: T,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Clone + Send + Sync + 'static> PublishBroadcastEvent<W, T> {
    /// Creates the leaf for a broadcast event key and value.
    #[must_use]
    pub fn new(name: impl Into<String>, key: BroadcastEventKey<T>, event: T) -> Self {
        Self {
            name: name.into(),
            key,
            event,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The broadcast event key used by this leaf.
    #[must_use]
    pub fn key(&self) -> &BroadcastEventKey<T> {
        &self.key
    }

    /// The value published on each tick.
    #[must_use]
    pub fn event(&self) -> &T {
        &self.event
    }
}

impl<W, T: Clone + Send + Sync + 'static> Node<W> for PublishBroadcastEvent<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        self.key.publish(ctx, self.event.clone());
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::PublishBroadcastEvent
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("event"), String::from(self.key.name()))]
    }
}

/// Waits until a typed blackboard key changes.
///
/// The first tick arms the node at the key's current version and returns
/// `Running`. A later tick returns `Success` once [`Blackboard::key_version`]
/// changes; subsequent ticks re-arm at the new version. While waiting the node
/// registers an event wake hint, and blackboard mutations notify the board's
/// wake notifier.
///
/// [`Blackboard::key_version`]: crate::Blackboard::key_version
pub struct WaitForKeyChange<W, T: Send + Sync + 'static> {
    name: String,
    key: Key<T>,
    last_version: Option<u64>,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> WaitForKeyChange<W, T> {
    /// Creates the node for a typed key.
    #[must_use]
    pub fn new(key: &Key<T>) -> Self {
        Self {
            name: String::from("WaitForKeyChange"),
            key: *key,
            last_version: None,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The watched key.
    #[must_use]
    pub fn key(&self) -> &Key<T> {
        &self.key
    }
}

impl<W, T: Send + Sync + 'static> Node<W> for WaitForKeyChange<W, T> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let version = ctx.with_blackboard(|board| board.key_version(&self.key));
        match self.last_version {
            Some(previous) if previous != version => {
                self.last_version = Some(version);
                Status::Success
            }
            Some(_) => {
                ctx.wake_on_event();
                Status::Running
            }
            None => {
                self.last_version = Some(version);
                ctx.wake_on_event();
                Status::Running
            }
        }
    }

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {
        self.last_version = None;
    }

    fn reset(&mut self) {
        self.last_version = None;
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::WaitForKeyChange
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.last_version))
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        let Some(last_version) = state::decode::<Option<u64>>(bytes) else {
            return false;
        };
        self.last_version = last_version;
        true
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(state::encode(&self.last_version))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        self.load_own_state(bytes)
    }
}

/// Severity used by the [`Log`] leaf.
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
pub enum LogLevel {
    /// Debug message.
    Debug,
    /// Informational message (default).
    #[default]
    Info,
    /// Warning message.
    Warn,
    /// Error message.
    Error,
}

impl LogLevel {
    /// Stable lowercase name used in configuration files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Leaf that emits a diagnostic log message and always returns `Success`.
///
/// With the `tracing` feature enabled the message is emitted at the configured
/// level through `tracing`; otherwise the leaf is a no-op that still exposes
/// its message in [`Node::details`].
pub struct Log<W> {
    name: String,
    level: LogLevel,
    message: String,
    _marker: PhantomData<fn() -> W>,
}

impl<W> Log<W> {
    /// Creates an informational log leaf.
    #[must_use]
    pub fn new(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level: LogLevel::Info,
            message: message.into(),
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets the log level.
    #[must_use]
    pub fn with_level(mut self, level: LogLevel) -> Self {
        self.level = level;
        self
    }

    /// The configured log level.
    #[must_use]
    pub fn level(&self) -> LogLevel {
        self.level
    }

    /// The message emitted on each tick.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl<W> Node<W> for Log<W> {
    fn tick(&mut self, _ctx: &mut Context<'_, W>) -> Status {
        #[cfg(feature = "tracing")]
        match self.level {
            LogLevel::Debug => tracing::debug!(target: "playact", "{}", self.message),
            LogLevel::Info => tracing::info!(target: "playact", "{}", self.message),
            LogLevel::Warn => tracing::warn!(target: "playact", "{}", self.message),
            LogLevel::Error => tracing::error!(target: "playact", "{}", self.message),
        }
        Status::Success
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Log
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("level"), String::from(self.level.as_str())),
            (String::from("message"), self.message.clone()),
        ]
    }
}

macro_rules! constant_leaf {
    ($type:ident, $kind:ident, $default_name:literal, $status:expr) => {
        #[doc = concat!("Leaf that always returns `", stringify!($status), "`.")]
        pub struct $type<W> {
            name: String,
            _marker: PhantomData<fn() -> W>,
        }

        impl<W> $type<W> {
            /// Creates the leaf with the default display name.
            #[must_use]
            pub fn new() -> Self {
                Self {
                    name: String::from($default_name),
                    _marker: PhantomData,
                }
            }

            /// Overrides the display name.
            #[must_use]
            pub fn with_name(mut self, name: impl Into<String>) -> Self {
                self.name = name.into();
                self
            }
        }

        impl<W> Default for $type<W> {
            fn default() -> Self {
                Self::new()
            }
        }

        impl<W> Node<W> for $type<W> {
            fn tick(&mut self, _ctx: &mut Context<'_, W>) -> Status {
                $status
            }

            fn name(&self) -> &str {
                &self.name
            }

            fn kind(&self) -> Kind {
                Kind::$kind
            }
        }
    };
}

constant_leaf!(Succeed, Succeed, "Succeed", Status::Success);
constant_leaf!(Fail, Fail, "Fail", Status::Failure);
constant_leaf!(
    AlwaysRunning,
    AlwaysRunning,
    "AlwaysRunning",
    Status::Running
);
constant_leaf!(Noop, Noop, "Noop", Status::Success);

#[cfg(test)]
mod tests {
    use crate::blackboard::Blackboard;
    use crate::time::Time;
    use crate::trace::{TraceEvent, Tracer};

    use super::*;

    #[test]
    fn condition_maps_bool() {
        let mut node = Condition::<()>::new("always", |_| true);
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Success);

        let mut node = Condition::<()>::new("never", |_| false);
        assert_eq!(node.tick(&mut ctx), Status::Failure);
    }

    #[test]
    fn wait_uses_virtual_time() {
        let mut node = Wait::<()>::new(Duration::from_millis(100));
        let mut world = ();
        let mut bb = Blackboard::new();

        let mut ctx = Context::new(&mut world, &mut bb, Time::from_millis(0, 0));
        assert_eq!(node.tick(&mut ctx), Status::Running);

        let mut ctx = Context::new(&mut world, &mut bb, Time::from_millis(50, 50));
        assert_eq!(node.tick(&mut ctx), Status::Running);

        let mut ctx = Context::new(&mut world, &mut bb, Time::from_millis(100, 50));
        assert_eq!(node.tick(&mut ctx), Status::Success);
    }

    #[test]
    fn wait_until_turns_success_when_predicate_holds() {
        let mut node = WaitUntil::<bool>::new("ready", |ctx| *ctx.world_ref());
        let mut world = false;
        let mut bb = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut bb, Time::ZERO);
        assert_eq!(node.tick(&mut ctx), Status::Running);

        *ctx.world() = true;
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(node.kind(), Kind::WaitUntil);
    }

    #[test]
    fn wait_for_event_consumes_typed_events_in_fifo_order() {
        static EVENTS: EventKey<u32> = EventKey::new("test.events");

        let mut producer = Action::<()>::new("emit", |ctx| {
            EVENTS.push(ctx, 7);
            EVENTS.push(ctx, 8);
            Status::Success
        });
        let mut waiter = WaitForEvent::<(), u32>::new(EVENTS);
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut bb, Time::ZERO);

        assert_eq!(producer.tick(&mut ctx), Status::Success);
        assert_eq!(EVENTS.len(&ctx), 2);
        assert_eq!(waiter.tick(&mut ctx), Status::Success);
        assert_eq!(waiter.tick(&mut ctx), Status::Success);
        assert_eq!(waiter.tick(&mut ctx), Status::Running);
        assert_eq!(waiter.kind(), Kind::WaitForEvent);
    }

    #[derive(Clone, Default)]
    struct ErrorSink(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    impl Tracer for ErrorSink {
        fn event(&mut self, event: TraceEvent<'_>) {
            if let TraceEvent::Error { message, .. } = event {
                self.0
                    .lock()
                    .expect("error sink lock")
                    .push(String::from(message));
            }
        }
    }

    #[test]
    fn try_action_reports_the_error_and_fails() {
        let sink = ErrorSink::default();
        let mut tracer = sink.clone();
        let mut node = TryAction::<(), &'static str>::new("fallible", |_| Err("boom"));
        let mut world = ();
        let mut bb = Blackboard::new();
        let mut ctx = Context::with_tracer(&mut world, &mut bb, Time::ZERO, Some(&mut tracer));

        assert_eq!(node.tick(&mut ctx), Status::Failure);
        assert_eq!(node.kind(), Kind::TryAction);
        assert_eq!(
            sink.0
                .lock()
                .expect("error sink lock")
                .first()
                .map(String::as_str),
            Some("boom")
        );
    }

    #[test]
    fn set_value_writes_blackboard_each_tick() {
        static VALUE: Key<u32> = Key::new("test.set_value");

        let mut node = SetValue::<(), u32>::new("set", &VALUE, 7_u32);
        let mut world = ();
        let mut bb = Blackboard::new();

        {
            let mut ctx = Context::new(&mut world, &mut bb, Time::ZERO);
            assert_eq!(node.tick(&mut ctx), Status::Success);
        }
        assert_eq!(bb.get(&VALUE), Some(&7));

        bb.set(&VALUE, 9);
        {
            let mut ctx = Context::new(&mut world, &mut bb, Time::from_millis(16, 16));
            assert_eq!(node.tick(&mut ctx), Status::Success);
        }
        assert_eq!(bb.get(&VALUE), Some(&7));
        assert_eq!(node.kind(), Kind::SetValue);
    }

    #[test]
    fn action_abort_and_reset_callbacks() {
        let aborted = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let reset = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));

        let aborted_in_cb = std::sync::Arc::clone(&aborted);
        let reset_in_cb = std::sync::Arc::clone(&reset);

        let mut node = Action::<()>::new("a", |_| Status::Running)
            .with_abort(move |_| {
                aborted_in_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            })
            .with_reset(move || {
                reset_in_cb.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            });

        let mut world = ();
        let mut bb = Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut bb, Time::ZERO);

        node.abort(&mut ctx);
        node.reset();
        assert_eq!(aborted.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(reset.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
