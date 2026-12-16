//! A blackboard that can be shared across behavior trees and threads.
//!
//! [`SharedBlackboard`] wraps `Arc<RwLock<Blackboard>>`. [`SharedBlackboard::tick`]
//! no longer holds the board lock for the whole tick: nodes access the board
//! through [`Context::with_blackboard`](crate::Context::with_blackboard) and
//! [`Context::with_blackboard_mut`](crate::Context::with_blackboard_mut), which
//! hold a read or write lock only for the duration of the closure. Multiple
//! trees can therefore execute non-board work and read-only board closures
//! concurrently, while write closures are serialized per board.
//!
//! Rules:
//! - board closures should be short and must not tick children or re-enter the
//!   same shared board; reentrant access on the same thread panics with a
//!   diagnostic instead of deadlocking;
//! - blackboard change listeners and wake notifiers run synchronously while
//!   the shared board's write lock is held; they must be non-blocking, must not
//!   re-enter this board, and must not wait on another thread that may need
//!   this board or rely on lock ordering with locks taken by this board;
//! - raw `ctx.blackboard()` / `ctx.blackboard_ref()` are only valid on local
//!   boards; using them in a shared tick panics;
//! - all values in a shared blackboard must be `Send + Sync` (the `Blackboard`
//!   API enforces this bound on every key).

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

thread_local! {
    /// `SharedBlackboard` addresses currently entered by this thread through
    /// closures or guards.
    static ACTIVE_BOARDS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct ReentryGuard(usize);

impl Drop for ReentryGuard {
    fn drop(&mut self) {
        ACTIVE_BOARDS.with(|active| {
            let mut active = active.borrow_mut();
            if let Some(position) = active.iter().rposition(|id| *id == self.0) {
                active.remove(position);
            }
        });
    }
}

fn board_is_active(id: usize) -> bool {
    ACTIVE_BOARDS.with(|active| active.borrow().contains(&id))
}

fn ensure_board_not_active(id: usize) {
    if board_is_active(id) {
        panic!(
            "SharedBlackboard is already locked on this thread; do not re-enter the same \
             shared blackboard from an active board closure or guard"
        );
    }
}

fn enter_board(id: usize) -> ReentryGuard {
    ACTIVE_BOARDS.with(|active| active.borrow_mut().push(id));
    ReentryGuard(id)
}

use crate::blackboard::Blackboard;
use crate::status::Status;
use crate::time::Time;
use crate::tree::BehaviorTree;

/// A cloneable blackboard that can be shared across threads.
///
/// Read closures ([`SharedBlackboard::with`]) may run concurrently; write
/// closures ([`SharedBlackboard::with_mut`]) and [`SharedBlackboard::lock`] are
/// exclusive. Tree ticks acquire the lock only around each board access, never
/// for the whole tick.
///
/// # Callbacks and locking
///
/// Change listeners registered with
/// [`Blackboard::on_change`](crate::Blackboard::on_change) (and its variants)
/// and the wake notifier installed with
/// [`Blackboard::set_wake_notifier`](crate::Blackboard::set_wake_notifier) run
/// synchronously while the exclusive write lock is held. They must be
/// non-blocking, must not access this board, and must not wait on another
/// thread that may need this board or acquire locks in a conflicting order;
/// doing so can deadlock. On a local, lock-free `Blackboard` they run on the
/// mutating thread with no shared lock held.
///
/// # Example
///
/// ```
/// use playact::prelude::*;
///
/// static HP: Key<u32> = playact::key!("hp");
///
/// let shared = SharedBlackboard::new();
///
/// let mut writer = BehaviorTree::new(Box::new(Action::<()>::new("write", |ctx| {
///     ctx.with_blackboard_mut(|board| {
///         board.set(&HP, 10);
///     });
///     Status::Success
/// })));
/// let mut reader = BehaviorTree::new(Box::new(Condition::<()>::new("read", |ctx| {
///     ctx.with_blackboard(|board| board.get(&HP) == Some(&10))
/// })));
///
/// let mut world = ();
/// assert_eq!(shared.tick(&mut writer, &mut world, Time::ZERO), Status::Success);
/// assert_eq!(shared.tick(&mut reader, &mut world, Time::ZERO), Status::Success);
/// ```
#[derive(Clone, Default)]
pub struct SharedBlackboard {
    board: Arc<RwLock<Blackboard>>,
}

impl SharedBlackboard {
    /// Create an empty shared blackboard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a shared blackboard from an existing blackboard.
    #[must_use]
    pub fn from_board(board: Blackboard) -> Self {
        Self {
            board: Arc::new(RwLock::new(board)),
        }
    }

    fn id(&self) -> usize {
        Arc::as_ptr(&self.board) as usize
    }

    /// Run a closure with read-only access while holding the shared read lock.
    ///
    /// Multiple `with` closures may execute concurrently on different threads.
    ///
    /// # Panics
    ///
    /// Panics when called reentrantly on the same thread while this board is
    /// already entered through a closure or guard.
    pub fn with<R>(&self, f: impl FnOnce(&Blackboard) -> R) -> R {
        ensure_board_not_active(self.id());
        let guard = self
            .board
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let _reentry = enter_board(self.id());
        f(&guard)
    }

    /// Run a closure with mutable access while holding the exclusive write lock.
    ///
    /// All mutations inside one closure are one atomic transaction with respect
    /// to other trees.
    ///
    /// Change listeners and the wake notifier run synchronously while this
    /// exclusive lock is held; callbacks must be non-blocking, must not
    /// re-enter this board, and must not wait on a thread that may need it.
    ///
    /// # Panics
    ///
    /// Panics when called reentrantly on the same thread while this board is
    /// already entered through a closure or guard.
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut Blackboard) -> R) -> R {
        ensure_board_not_active(self.id());
        let mut guard = self
            .board
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let _reentry = enter_board(self.id());
        f(&mut guard)
    }

    /// Acquire the exclusive write guard.
    ///
    /// If the lock is poisoned, the inner data is recovered and used.
    ///
    /// Mutating the board through the guard runs change listeners and the wake
    /// notifier synchronously while the guard's write lock is held; callbacks
    /// must be non-blocking, must not re-enter this board, and must not wait on
    /// a thread that may need it.
    ///
    /// # Panics
    ///
    /// Panics when called reentrantly on the same thread while this board is
    /// already entered through a closure or guard.
    pub fn lock(&self) -> SharedWriteGuard<'_> {
        ensure_board_not_active(self.id());
        let guard = self
            .board
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let reentry = enter_board(self.id());
        SharedWriteGuard {
            guard,
            _reentry: reentry,
        }
    }

    /// Try to acquire the exclusive write guard.
    ///
    /// Returns `None` when another thread holds the lock, when this board is
    /// already entered on the current thread, or when a writer is active. A
    /// poisoned lock recovers the inner data.
    pub fn try_lock(&self) -> Option<SharedWriteGuard<'_>> {
        if board_is_active(self.id()) {
            return None;
        }
        match self.board.try_write() {
            Ok(guard) => Some(SharedWriteGuard {
                guard,
                _reentry: enter_board(self.id()),
            }),
            Err(TryLockError::Poisoned(poison)) => Some(SharedWriteGuard {
                guard: poison.into_inner(),
                _reentry: enter_board(self.id()),
            }),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Acquire a shared read guard.
    ///
    /// # Panics
    ///
    /// Panics when called reentrantly on the same thread while this board is
    /// already entered through a closure or guard.
    pub fn read_lock(&self) -> SharedReadGuard<'_> {
        ensure_board_not_active(self.id());
        let guard = self
            .board
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let reentry = enter_board(self.id());
        SharedReadGuard {
            guard,
            _reentry: reentry,
        }
    }

    /// Try to acquire a shared read guard.
    ///
    /// Returns `None` when an exclusive writer is active or this board is
    /// already entered on the current thread. A poisoned lock recovers the
    /// inner data.
    pub fn try_read_lock(&self) -> Option<SharedReadGuard<'_>> {
        if board_is_active(self.id()) {
            return None;
        }
        match self.board.try_read() {
            Ok(guard) => Some(SharedReadGuard {
                guard,
                _reentry: enter_board(self.id()),
            }),
            Err(TryLockError::Poisoned(poison)) => Some(SharedReadGuard {
                guard: poison.into_inner(),
                _reentry: enter_board(self.id()),
            }),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Tick a tree with the shared blackboard.
    ///
    /// The board is locked only while a node executes a
    /// `with_blackboard`/`with_blackboard_mut` closure, not for the whole tick.
    /// The tree's own blackboard is not used for this tick.
    pub fn tick<W>(&self, tree: &mut BehaviorTree<W>, world: &mut W, time: Time) -> Status {
        tree.tick_with_shared_blackboard(world, time, self)
    }

    /// Abort a tree with the shared blackboard.
    ///
    /// Uses the same per-access lock semantics as [`SharedBlackboard::tick`].
    pub fn abort<W>(&self, tree: &mut BehaviorTree<W>, world: &mut W, time: Time) {
        tree.abort_with_shared_blackboard(world, time, self);
    }

    /// Recover the blackboard if this is the only remaining reference.
    #[must_use]
    pub fn into_inner(self) -> Option<Blackboard> {
        Arc::try_unwrap(self.board).ok().map(|lock| {
            lock.into_inner()
                .unwrap_or_else(|poison| poison.into_inner())
        })
    }
}

impl core::fmt::Debug for SharedBlackboard {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SharedBlackboard").finish_non_exhaustive()
    }
}

/// Exclusive write guard returned by [`SharedBlackboard::lock`] and
/// [`SharedBlackboard::try_lock`].
pub struct SharedWriteGuard<'a> {
    guard: RwLockWriteGuard<'a, Blackboard>,
    _reentry: ReentryGuard,
}

impl Deref for SharedWriteGuard<'_> {
    type Target = Blackboard;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for SharedWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl core::fmt::Debug for SharedWriteGuard<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SharedWriteGuard")
            .field("board", &*self.guard)
            .finish()
    }
}

/// Shared read guard returned by [`SharedBlackboard::read_lock`] and
/// [`SharedBlackboard::try_read_lock`].
pub struct SharedReadGuard<'a> {
    guard: RwLockReadGuard<'a, Blackboard>,
    _reentry: ReentryGuard,
}

impl Deref for SharedReadGuard<'_> {
    type Target = Blackboard;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl core::fmt::Debug for SharedReadGuard<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SharedReadGuard")
            .field("board", &*self.guard)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::blackboard::Key;
    use crate::leaf::{Action, Condition};

    use super::*;

    static SHARED_VALUE: Key<u32> = crate::key!("shared_value");

    #[test]
    fn trees_share_typed_blackboard_data() {
        let shared = SharedBlackboard::new();

        let mut writer = BehaviorTree::new(Box::new(Action::<()>::new("write", |ctx| {
            ctx.with_blackboard_mut(|board| {
                board.set(&SHARED_VALUE, 42);
            });
            Status::Success
        })));
        let mut reader = BehaviorTree::new(Box::new(Condition::<()>::new("read", |ctx| {
            ctx.with_blackboard(|board| board.get(&SHARED_VALUE).copied() == Some(42))
        })));

        let mut world = ();
        assert_eq!(
            shared.tick(&mut writer, &mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(
            shared.tick(&mut reader, &mut world, Time::ZERO),
            Status::Success
        );
        assert_eq!(
            shared.with(|board| board.get(&SHARED_VALUE).copied()),
            Some(42)
        );

        // The tree's own blackboard was not used.
        assert!(writer.blackboard().is_empty());
        assert!(reader.blackboard().is_empty());
    }

    #[test]
    fn shared_blackboard_is_cloneable_across_threads() {
        let shared = SharedBlackboard::new();
        let cloned = shared.clone();
        let writes = Arc::new(AtomicU32::new(0));
        let writes_in_thread = Arc::clone(&writes);

        let handle = std::thread::spawn(move || {
            cloned.with_mut(|board| {
                board.set(&SHARED_VALUE, 7);
            });
            writes_in_thread.fetch_add(1, Ordering::Relaxed);
        });

        handle.join().expect("thread");
        assert_eq!(writes.load(Ordering::Relaxed), 1);
        assert_eq!(
            shared.with(|board| board.get(&SHARED_VALUE).copied()),
            Some(7)
        );
    }

    #[test]
    fn locking_shared_board_inside_tick_does_not_deadlock() {
        let shared = SharedBlackboard::new();
        let node_shared = shared.clone();
        let (sender, receiver) = std::sync::mpsc::channel();

        std::thread::spawn(move || {
            let mut tree =
                BehaviorTree::new(Box::new(Action::<()>::new("lock_inside", move |_ctx| {
                    node_shared.with(|_| {});
                    Status::Success
                })));
            let mut world = ();
            let status = shared.tick(&mut tree, &mut world, Time::ZERO);
            let _ = sender.send(status);
        });

        let status = receiver
            .recv_timeout(std::time::Duration::from_millis(500))
            .expect("tick must not hold the board lock for the whole tick");
        assert_eq!(status, Status::Success);
    }

    #[test]
    fn reentrant_access_inside_active_board_closure_panics() {
        let shared = SharedBlackboard::new();
        let nested = shared.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            shared.with_mut(|_| {
                // Calling any access method on the same board from inside an
                // active board closure must panic instead of deadlocking.
                nested.with(|_| {});
            });
        }));
        assert!(result.is_err(), "reentrant access must panic");
    }

    #[test]
    fn try_lock_reports_contention() {
        let shared = SharedBlackboard::new();
        let guard = shared.lock();
        assert!(shared.try_lock().is_none());
        drop(guard);
        assert!(shared.try_lock().is_some());
    }

    #[test]
    fn into_inner_when_unique() {
        let shared = SharedBlackboard::new();
        shared.with_mut(|board| board.set(&SHARED_VALUE, 9));
        let board = shared.into_inner().expect("unique board");
        assert_eq!(board.get(&SHARED_VALUE), Some(&9));
    }
}
