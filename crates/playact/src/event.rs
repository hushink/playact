//! Type-safe event queues.
//!
//! Events are ordinary values stored in a per-key FIFO queue on the
//! [`crate::Blackboard`]. [`EventKey`] hides the underlying queue type while
//! preserving compile-time key/type checking; no public `Any` or string lookup
//! is involved.

use alloc::collections::VecDeque;
use core::fmt;

use crate::blackboard::{Blackboard, Key};
use crate::context::Context;

/// A FIFO queue of events of one type.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventQueue<T> {
    events: VecDeque<T>,
    capacity: Option<usize>,
}

impl<T> EventQueue<T> {
    /// Creates an empty queue with no size limit.
    #[must_use]
    pub fn new() -> Self {
        Self {
            events: VecDeque::new(),
            capacity: None,
        }
    }

    /// Creates an empty queue that keeps at most `capacity` events.
    ///
    /// When the queue is full, the oldest event is dropped to make room for the
    /// new one. Use this for event types where a slow consumer must not grow
    /// memory without bound.
    #[must_use]
    pub fn bounded(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            capacity: Some(capacity.max(1)),
        }
    }

    /// The configured maximum length, or `None` for an unbounded queue.
    #[must_use]
    pub fn capacity(&self) -> Option<usize> {
        self.capacity
    }

    /// Appends an event, dropping the oldest one when a bounded queue is full.
    pub fn push(&mut self, event: T) {
        if let Some(capacity) = self.capacity
            && self.events.len() >= capacity
        {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    /// Removes and returns the oldest event.
    pub fn pop(&mut self) -> Option<T> {
        self.events.pop_front()
    }

    /// Returns the oldest event without removing it.
    #[must_use]
    pub fn peek(&self) -> Option<&T> {
        self.events.front()
    }

    /// Number of queued events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether the queue is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Drops all queued events.
    pub fn clear(&mut self) {
        self.events.clear();
    }
}

/// A typed key for an [`EventQueue`].
///
/// Create one with [`EventKey::new`] or the [`event_key!`](crate::event_key)
/// macro and store it in a `static`. Producers call [`EventKey::push`]; wait
/// nodes consume events in FIFO order.
pub struct EventKey<T: Send + Sync + 'static> {
    key: Key<EventQueue<T>>,
}

impl<T: Send + Sync + 'static> EventKey<T> {
    /// Creates an event key from a `'static` name.
    pub const fn new(name: &'static str) -> Self {
        Self {
            key: Key::new(name),
        }
    }

    /// The key's static name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.key.name()
    }

    /// Appends an event to the queue, creating the queue on first use.
    ///
    /// On a [`crate::SharedBlackboard`] this mutates and calls
    /// [`Blackboard::notify_wake`](crate::Blackboard::notify_wake) while the
    /// exclusive write lock is held; installed listeners and wake notifiers
    /// must be non-blocking and must not re-enter the board.
    pub fn push<W>(&self, ctx: &mut Context<'_, W>, event: T) {
        ctx.with_blackboard_mut(|board| {
            board
                .get_or_insert_with(&self.key, EventQueue::new)
                .push(event);
            board.notify_wake();
        });
    }

    /// Replaces the queue with a bounded one, dropping the oldest event when
    /// full.
    ///
    /// Call this during setup when a producer may outpace its consumer; the
    /// default queue is unbounded.
    pub fn init_bounded<W>(&self, ctx: &mut Context<'_, W>, capacity: usize) {
        ctx.with_blackboard_mut(|board| {
            board.set(&self.key, EventQueue::bounded(capacity));
        });
    }

    /// Removes the oldest event, if any.
    pub fn pop<W>(&self, ctx: &mut Context<'_, W>) -> Option<T> {
        ctx.with_blackboard_mut(|board| board.get_mut(&self.key)?.pop())
    }

    pub(crate) fn pop_from(&self, board: &mut Blackboard) -> Option<T> {
        board.get_mut(&self.key)?.pop()
    }

    /// Number of queued events.
    #[must_use]
    pub fn len<W>(&self, ctx: &Context<'_, W>) -> usize {
        ctx.with_blackboard(|board| board.get(&self.key).map_or(0, EventQueue::len))
    }

    /// Whether the queue is empty.
    #[must_use]
    pub fn is_empty<W>(&self, ctx: &Context<'_, W>) -> bool {
        self.len(ctx) == 0
    }

    /// Drops all queued events.
    pub fn clear<W>(&self, ctx: &mut Context<'_, W>) {
        ctx.with_blackboard_mut(|board| {
            if let Some(queue) = board.get_mut(&self.key) {
                queue.clear();
            }
        });
    }
}

impl<T: Send + Sync + 'static> Clone for EventKey<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for EventKey<T> {}

impl<T: Send + Sync + 'static> fmt::Debug for EventKey<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventKey")
            .field("name", &self.name())
            .field("type", &core::any::type_name::<T>())
            .finish()
    }
}

struct BroadcastChannel<T> {
    events: VecDeque<(u64, T)>,
    next_seq: u64,
    capacity: Option<usize>,
}

impl<T> Default for BroadcastChannel<T> {
    fn default() -> Self {
        Self {
            events: VecDeque::new(),
            next_seq: 0,
            capacity: None,
        }
    }
}

impl<T> BroadcastChannel<T> {
    fn push(&mut self, event: T) {
        if let Some(capacity) = self.capacity
            && self.events.len() >= capacity
        {
            self.events.pop_front();
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.events.push_back((seq, event));
    }
}

/// A typed key for a broadcast event channel.
///
/// Unlike [`EventKey`]'s consuming queue, a broadcast channel keeps events (up
/// to an optional capacity) and each [`EventSubscription`] maintains its own
/// cursor. Multiple nodes can therefore wait for and observe the same event
/// stream without competing. New subscriptions start after events that were
/// already published.
pub struct BroadcastEventKey<T: Clone + Send + Sync + 'static> {
    key: Key<BroadcastChannel<T>>,
}

impl<T: Clone + Send + Sync + 'static> BroadcastEventKey<T> {
    /// Creates a broadcast event key from a `'static` name.
    pub const fn new(name: &'static str) -> Self {
        Self {
            key: Key::new(name),
        }
    }

    /// The key's static name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        Key::name(self.key)
    }

    /// Publishes an event to every current and future subscriber.
    ///
    /// On a [`crate::SharedBlackboard`] this mutates and calls
    /// [`Blackboard::notify_wake`](crate::Blackboard::notify_wake) while the
    /// exclusive write lock is held; installed listeners and wake notifiers
    /// must be non-blocking and must not re-enter the board.
    pub fn publish<W>(&self, ctx: &mut Context<'_, W>, event: T) {
        ctx.with_blackboard_mut(|board| {
            board
                .get_or_insert_with(&self.key, BroadcastChannel::default)
                .push(event);
            board.notify_wake();
        });
    }

    /// Sets a bounded capacity, dropping the oldest events when full.
    ///
    /// Calling this replaces the stored channel; existing subscriptions keep
    /// their sequence cursor and skip dropped events.
    pub fn init_bounded<W>(&self, ctx: &mut Context<'_, W>, capacity: usize) {
        ctx.with_blackboard_mut(|board| {
            let next_seq = board.get(&self.key).map_or(0, |channel| channel.next_seq);
            board.set(
                &self.key,
                BroadcastChannel {
                    events: VecDeque::new(),
                    next_seq,
                    capacity: Some(capacity.max(1)),
                },
            );
        });
    }

    /// Subscribes from the current tail: only future events are delivered.
    #[must_use]
    pub fn subscribe<W>(&self, ctx: &Context<'_, W>) -> EventSubscription<T> {
        let next_seq =
            ctx.with_blackboard(|board| board.get(&self.key).map_or(0, |channel| channel.next_seq));
        EventSubscription {
            key: Self { key: self.key },
            next_seq,
        }
    }

    /// Discards all retained events without resetting the next sequence number.
    pub fn clear<W>(&self, ctx: &mut Context<'_, W>) {
        ctx.with_blackboard_mut(|board| {
            if let Some(channel) = board.get_mut(&self.key) {
                channel.events.clear();
            }
        });
    }

    /// Number of events currently retained by the channel.
    #[must_use]
    pub fn retained<W>(&self, ctx: &Context<'_, W>) -> usize {
        ctx.with_blackboard(|board| {
            board
                .get(&self.key)
                .map_or(0, |channel| channel.events.len())
        })
    }
}

impl<T: Clone + Send + Sync + 'static> Clone for BroadcastEventKey<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Clone + Send + Sync + 'static> Copy for BroadcastEventKey<T> {}

impl<T: Clone + Send + Sync + 'static> fmt::Debug for BroadcastEventKey<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BroadcastEventKey")
            .field("name", &self.name())
            .finish()
    }
}

/// An independent cursor over a [`BroadcastEventKey`]'s event stream.
///
/// The subscription does not consume events from other subscribers. If a
/// bounded channel drops events that this subscriber has not read yet, the
/// cursor skips forward to the oldest retained event.
pub struct EventSubscription<T: Clone + Send + Sync + 'static> {
    key: BroadcastEventKey<T>,
    next_seq: u64,
}

impl<T: Clone + Send + Sync + 'static> EventSubscription<T> {
    /// Returns the next unread event, if any.
    pub fn next<W>(&mut self, ctx: &Context<'_, W>) -> Option<T> {
        let key = self.key.key;
        ctx.with_blackboard(|board| {
            let channel = board.get(&key)?;
            let front_seq = channel
                .events
                .front()
                .map_or(channel.next_seq, |(seq, _)| *seq);
            if self.next_seq < front_seq {
                self.next_seq = front_seq;
            }
            let offset = usize::try_from(self.next_seq.checked_sub(front_seq)?).ok()?;
            let (seq, event) = channel.events.get(offset)?;
            if *seq != self.next_seq {
                return None;
            }
            self.next_seq += 1;
            Some(event.clone())
        })
    }

    /// Whether at least one unread event is currently retained.
    ///
    /// A bounded channel may have dropped older unread events; this still
    /// reports whether anything remains to read.
    #[must_use]
    pub fn has_pending<W>(&self, ctx: &Context<'_, W>) -> bool {
        let key = self.key.key;
        ctx.with_blackboard(|board| {
            let Some(channel) = board.get(&key) else {
                return false;
            };
            let Some((front_seq, _)) = channel.events.front() else {
                return false;
            };
            let next = self.next_seq.max(*front_seq);
            match channel.events.back() {
                Some((back_seq, _)) => next <= *back_seq,
                None => false,
            }
        })
    }
}

impl<T: Clone + Send + Sync + 'static> Clone for EventSubscription<T> {
    fn clone(&self) -> Self {
        Self {
            key: self.key,
            next_seq: self.next_seq,
        }
    }
}

impl<T: Clone + Send + Sync + 'static> fmt::Debug for EventSubscription<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventSubscription")
            .field("key", &self.key)
            .field("next_seq", &self.next_seq)
            .finish()
    }
}

/// Generate an [`EventKey`] prefixed with the current module path.
///
/// ```
/// use playact::EventKey;
///
/// static EVENTS: EventKey<u32> = playact::event_key!("events");
/// assert!(EVENTS.name().ends_with("::events"));
/// ```
#[macro_export]
macro_rules! event_key {
    ($name:literal) => {
        $crate::EventKey::new(concat!(module_path!(), "::", $name))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_is_fifo_and_clearable() {
        let mut queue = EventQueue::new();
        queue.push(1);
        queue.push(2);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.peek(), Some(&1));
        assert_eq!(queue.pop(), Some(1));
        assert_eq!(queue.pop(), Some(2));
        assert_eq!(queue.pop(), None);
        assert!(queue.is_empty());

        queue.push(3);
        queue.clear();
        assert!(queue.is_empty());
    }

    #[test]
    fn event_key_is_copy_and_namespaced() {
        static EVENTS: EventKey<u32> = event_key!("events");
        let copied = EVENTS;
        assert_eq!(copied.name(), EVENTS.name());
        assert!(EVENTS.name().ends_with("::events"));
    }

    #[test]
    fn bounded_queue_drops_the_oldest_event() {
        let mut queue = EventQueue::bounded(2);
        queue.push(1);
        queue.push(2);
        queue.push(3);
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.pop(), Some(2));
        assert_eq!(queue.pop(), Some(3));
        assert_eq!(queue.pop(), None);
    }

    #[test]
    fn event_key_can_initialize_a_bounded_queue() {
        static EVENTS: EventKey<u32> = event_key!("bounded_events");
        let mut world = ();
        let mut board = crate::blackboard::Blackboard::new();
        let mut ctx = Context::new(&mut world, &mut board, crate::time::Time::ZERO);

        EVENTS.init_bounded(&mut ctx, 1);
        EVENTS.push(&mut ctx, 1);
        EVENTS.push(&mut ctx, 2);
        assert_eq!(EVENTS.len(&ctx), 1);
        assert_eq!(EVENTS.pop(&mut ctx), Some(2));
    }
}
