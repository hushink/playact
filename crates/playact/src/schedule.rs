//! Lightweight tick scheduling for LOD and staggered multi-tree updates.
//!
//! [`TickSchedule`] is a pure predicate over frame numbers: a tree ticks every
//! `interval` frames, optionally starting at `offset`. [`TickScheduler`] keeps
//! a frame counter and a set of schedules so a driver can tick only the trees
//! that are due on the current frame.

use alloc::vec::Vec;
use core::num::NonZeroU64;

/// Determines which frames a tree or group is due on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickSchedule {
    interval: NonZeroU64,
    offset: u64,
}

impl TickSchedule {
    /// A schedule that is due every `interval` frames starting at frame zero.
    #[must_use]
    pub const fn every(interval: NonZeroU64) -> Self {
        Self {
            interval,
            offset: 0,
        }
    }

    /// A schedule that is due every `interval` frames starting at `offset`.
    #[must_use]
    pub const fn with_offset(interval: NonZeroU64, offset: u64) -> Self {
        Self { interval, offset }
    }

    /// Frames between consecutive due ticks.
    #[must_use]
    pub const fn interval(&self) -> NonZeroU64 {
        self.interval
    }

    /// First due frame.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }

    /// Whether `frame` is a due frame for this schedule.
    #[must_use]
    pub const fn due(&self, frame: u64) -> bool {
        if frame < self.offset {
            return false;
        }
        (frame - self.offset).is_multiple_of(self.interval.get())
    }

    /// The first due frame greater than or equal to `frame`.
    #[must_use]
    pub fn next_due(&self, frame: u64) -> u64 {
        if frame <= self.offset {
            return self.offset;
        }
        let delta = frame - self.offset;
        let remainder = delta % self.interval;
        if remainder == 0 {
            frame
        } else {
            frame.saturating_add(self.interval.get() - remainder)
        }
    }
}

/// A frame counter paired with numbered [`TickSchedule`] slots.
///
/// Typical usage:
///
/// ```
/// use std::num::NonZeroU64;
/// use playact::schedule::{TickSchedule, TickScheduler};
///
/// let mut scheduler = TickScheduler::new();
/// let every_tick = scheduler.register(TickSchedule::every(NonZeroU64::new(1).unwrap()));
/// let staggered = scheduler.register(TickSchedule::with_offset(
///     NonZeroU64::new(3).unwrap(),
///     1,
/// ));
///
/// assert_eq!(scheduler.due_slots().collect::<Vec<_>>(), vec![every_tick]);
/// scheduler.advance();
/// assert_eq!(
///     scheduler.due_slots().collect::<Vec<_>>(),
///     vec![every_tick, staggered]
/// );
/// scheduler.advance();
/// ```
#[derive(Debug, Default)]
pub struct TickScheduler {
    frame: u64,
    schedules: Vec<TickSchedule>,
}

impl TickScheduler {
    /// Creates an empty scheduler at frame zero.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a schedule and returns its slot index.
    pub fn register(&mut self, schedule: TickSchedule) -> usize {
        let index = self.schedules.len();
        self.schedules.push(schedule);
        index
    }

    /// Number of registered slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.schedules.len()
    }

    /// Whether no slots are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.schedules.is_empty()
    }

    /// The current frame number.
    #[must_use]
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// The schedule of slot `index`, if it exists.
    #[must_use]
    pub fn slot_schedule(&self, index: usize) -> Option<TickSchedule> {
        self.schedules.get(index).copied()
    }

    /// Whether slot `index` is due on the current frame.
    ///
    /// Unknown slots are never due.
    #[must_use]
    pub fn is_due(&self, index: usize) -> bool {
        self.schedules
            .get(index)
            .is_some_and(|schedule| schedule.due(self.frame))
    }

    /// Iterates over the slot indices due on the current frame, in order.
    pub fn due_slots(&self) -> impl Iterator<Item = usize> + '_ {
        let frame = self.frame;
        self.schedules
            .iter()
            .enumerate()
            .filter(move |(_, schedule)| schedule.due(frame))
            .map(|(index, _)| index)
    }

    /// The earliest frame at or after the current frame on which any slot is
    /// due, or `None` when no slots are registered.
    #[must_use]
    pub fn next_due_frame(&self) -> Option<u64> {
        self.schedules
            .iter()
            .map(|schedule| schedule.next_due(self.frame))
            .min()
    }

    /// Advances to the next frame and returns its number.
    pub fn advance(&mut self) -> u64 {
        self.frame = self.frame.saturating_add(1);
        self.frame
    }
}
