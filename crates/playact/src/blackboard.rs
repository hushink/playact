//! Type-safe blackboard.
//!
//! The blackboard stores values by [`Key<T>`]; the public API exposes neither
//! string lookup nor `Any`. Keys with the same name but different types are
//! different slots, and `set`/`get` type mismatches are caught at compile time
//! by `Key<T>`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::{Any, TypeId, type_name};
use core::fmt;
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;

/// A type-safe blackboard key.
///
/// ```ignore
/// static TARGET: playact::Key<u32> = playact::key!("target");
/// ```
#[must_use]
pub struct Key<T: Send + Sync + 'static> {
    name: &'static str,
    _ty: PhantomData<fn() -> T>,
}

impl<T: Send + Sync + 'static> Key<T> {
    /// Construct from a `'static` string. Pair it with the `key!` macro to get
    /// namespacing.
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            _ty: PhantomData,
        }
    }

    /// The key's static name.
    pub const fn name(self) -> &'static str {
        self.name
    }
}

impl<T: Send + Sync + 'static> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for Key<T> {}

impl<T: Send + Sync + 'static> fmt::Debug for Key<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("name", &self.name)
            .field("type", &core::any::type_name::<T>())
            .finish()
    }
}

impl<T: Send + Sync + 'static> PartialEq for Key<T> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl<T: Send + Sync + 'static> Eq for Key<T> {}

impl<T: Send + Sync + 'static> Hash for Key<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}

/// Generate a [`Key`] prefixed with the current module path.
///
/// ```
/// use playact::Key;
///
/// static TARGET: Key<u32> = playact::key!("target");
/// assert!(TARGET.name().ends_with("::target"));
/// ```
#[macro_export]
macro_rules! key {
    ($name:literal) => {
        $crate::Key::new(concat!(module_path!(), "::", $name))
    };
}

type SlotKey = (&'static str, TypeId);
type Listener = Box<dyn FnMut(&BlackboardChange) + Send + Sync>;
type ListenerFilter = Box<dyn Fn(&BlackboardChange) -> bool + Send + Sync>;

struct ListenerEntry {
    id: BlackboardListenerId,
    filter: Option<ListenerFilter>,
    callback: Listener,
}

struct Slot {
    key: SlotKey,
    type_name: &'static str,
    value: Box<dyn Any + Send + Sync>,
}

fn format_debug<T: fmt::Debug + 'static>(value: &dyn Any) -> Option<String> {
    value.downcast_ref::<T>().map(|value| format!("{value:?}"))
}

type DebugFormatter = fn(&dyn Any) -> Option<String>;

/// A read-only snapshot of one blackboard slot for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlackboardEntry {
    /// Key name.
    pub key: &'static str,
    /// Rust type name of the stored value's type.
    pub type_name: &'static str,
    /// Debug-formatted value, or `None` when no formatter is registered.
    pub value: Option<String>,
}

fn same_slot(left: SlotKey, right: SlotKey) -> bool {
    left.1 == right.1 && (core::ptr::eq(left.0.as_ptr(), right.0.as_ptr()) || left.0 == right.0)
}

/// Identifies a blackboard change listener registered with
/// [`Blackboard::on_change`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlackboardListenerId(u64);

/// A blackboard mutation delivered to listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlackboardChange {
    /// A slot was written (inserted or replaced).
    Set {
        /// Key name.
        key: &'static str,
        /// Rust type name of the value type.
        type_name: &'static str,
    },
    /// A slot was removed.
    Removed {
        /// Key name.
        key: &'static str,
        /// Rust type name of the value type.
        type_name: &'static str,
    },
    /// Every slot was cleared.
    Cleared,
}

/// Type-safe shared data slots.
///
/// A blackboard lives as long as one [`crate::BehaviorTree`] and keeps its data
/// across ticks; the same blackboard lets different nodes pass targets, caches,
/// commands, and so on.
///
/// Slots are stored in a compact contiguous array (blackboards usually hold a
/// handful of keys), so overwriting an existing key reuses its heap box and
/// does not allocate. Keys and stored values must be `Send + Sync`; a local
/// blackboard stays lock-free, while a [`crate::SharedBlackboard`] protects
/// access with a read/write lock. The board also tracks a monotonic revision
/// and a per-key version ([`Blackboard::key_version`]) so observer nodes can
/// detect changes without cloning or comparing values. Listeners registered
/// with [`Blackboard::on_change`] and the wake notifier installed with
/// [`Blackboard::set_wake_notifier`] are invoked synchronously after each
/// mutation; on a shared board they run while the exclusive write lock is held
/// and must not re-enter the same shared board, block, or wait on a thread that
/// may need it (which can deadlock).
#[derive(Default)]
pub struct Blackboard {
    slots: Vec<Slot>,
    listeners: Vec<ListenerEntry>,
    next_listener_id: u64,
    revision: u64,
    slot_versions: Vec<(SlotKey, u64)>,
    clear_revision: u64,
    wake_notifier: Option<Arc<dyn Fn() + Send + Sync>>,
    debug_formatters: Vec<(TypeId, DebugFormatter)>,
}

impl Blackboard {
    /// Create an empty blackboard.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty blackboard with preallocated slot capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: Vec::with_capacity(capacity),
            slot_versions: Vec::with_capacity(capacity),
            ..Self::default()
        }
    }

    fn find_slot(&self, slot: SlotKey) -> Option<usize> {
        self.slots
            .iter()
            .position(|entry| same_slot(entry.key, slot))
    }

    fn find_version(&self, slot: SlotKey) -> Option<usize> {
        self.slot_versions
            .iter()
            .position(|(key, _)| same_slot(*key, slot))
    }

    fn next_revision(&mut self) -> u64 {
        match self.revision.checked_add(1) {
            Some(next) => {
                self.revision = next;
                next
            }
            None => {
                // Rebase rather than wrapping to a stale zero. Restored
                // metadata is validated well below u64::MAX, so this path is
                // only a defensive fallback.
                self.revision = 1;
                self.clear_revision = 0;
                self.slot_versions.clear();
                1
            }
        }
    }

    fn bump(&mut self, slot: SlotKey) -> u64 {
        let revision = self.next_revision();
        match self.find_version(slot) {
            Some(index) => self.slot_versions[index].1 = revision,
            None => self.slot_versions.push((slot, revision)),
        }
        self.notify_wake();
        revision
    }

    fn notify(&mut self, change: &BlackboardChange) {
        for entry in &mut self.listeners {
            if entry.filter.as_ref().is_none_or(|filter| filter(change)) {
                (entry.callback)(change);
            }
        }
    }

    fn add_listener(
        &mut self,
        filter: Option<ListenerFilter>,
        callback: Listener,
    ) -> BlackboardListenerId {
        self.next_listener_id += 1;
        let id = BlackboardListenerId(self.next_listener_id);
        self.listeners.push(ListenerEntry {
            id,
            filter,
            callback,
        });
        id
    }

    /// Registers a listener invoked after every mutation of this blackboard.
    ///
    /// Listeners run in registration order and only observe changes made after
    /// registration. The callback receives metadata only; it cannot access the
    /// blackboard directly (which would conflict with the active mutation). On
    /// a [`crate::SharedBlackboard`] the callback runs while the exclusive
    /// write lock is held, so it must be non-blocking and must not wait on a
    /// thread that may need the same board.
    pub fn on_change(
        &mut self,
        listener: impl FnMut(&BlackboardChange) + Send + Sync + 'static,
    ) -> BlackboardListenerId {
        self.add_listener(None, Box::new(listener))
    }

    /// Registers a listener invoked only when the mutation matches `filter`.
    ///
    /// The filter runs synchronously with the same metadata as the callback and
    /// only matching mutations invoke the callback. `BlackboardChange::Cleared`
    /// is delivered to predicates that accept it.
    pub fn on_change_where(
        &mut self,
        filter: impl Fn(&BlackboardChange) -> bool + Send + Sync + 'static,
        listener: impl FnMut(&BlackboardChange) + Send + Sync + 'static,
    ) -> BlackboardListenerId {
        self.add_listener(Some(Box::new(filter)), Box::new(listener))
    }

    /// Registers a listener invoked only for mutations of the typed `key`.
    ///
    /// `Set` and `Removed` events match only when both the key name and value
    /// type match; `Cleared` is delivered because it affects the key as well.
    pub fn on_change_key<T: Send + Sync + 'static>(
        &mut self,
        key: &Key<T>,
        listener: impl FnMut(&BlackboardChange) + Send + Sync + 'static,
    ) -> BlackboardListenerId {
        let key_name = key.name;
        let type_name = type_name::<T>();
        self.on_change_where(
            move |change| match change {
                BlackboardChange::Set {
                    key: changed_key,
                    type_name: changed_type,
                }
                | BlackboardChange::Removed {
                    key: changed_key,
                    type_name: changed_type,
                } => *changed_key == key_name && *changed_type == type_name,
                BlackboardChange::Cleared => true,
            },
            listener,
        )
    }

    /// Removes a listener previously registered with [`Blackboard::on_change`],
    /// [`Blackboard::on_change_where`], or [`Blackboard::on_change_key`].
    ///
    /// Returns whether the listener existed.
    pub fn remove_listener(&mut self, id: BlackboardListenerId) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|entry| entry.id != id);
        self.listeners.len() != before
    }

    /// The global mutation revision of the blackboard.
    ///
    /// Starts at zero and increases on every set, removal, or non-empty clear.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The version of a single key's slot.
    ///
    /// The version increases whenever the key is written, removed, or the whole
    /// blackboard is cleared. Reading it does not allocate and does not require
    /// cloning the stored value, which makes it suitable for change detection
    /// in long-lived nodes.
    #[must_use]
    pub fn key_version<T: Send + Sync + 'static>(&self, key: &Key<T>) -> u64 {
        let slot = (key.name, TypeId::of::<T>());
        self.find_version(slot)
            .map_or(self.clear_revision, |index| self.slot_versions[index].1)
    }

    #[cfg(feature = "blackboard-serde")]
    pub(crate) fn clear_revision(&self) -> u64 {
        self.clear_revision
    }

    #[cfg(feature = "blackboard-serde")]
    pub(crate) fn restore_key_version<T: Send + Sync + 'static>(
        &mut self,
        key: &Key<T>,
        version: u64,
    ) {
        let slot = (key.name, TypeId::of::<T>());
        match self.find_version(slot) {
            Some(index) => self.slot_versions[index].1 = version,
            None => self.slot_versions.push((slot, version)),
        }
        if self.revision < version {
            self.revision = version;
        }
    }

    #[cfg(feature = "blackboard-serde")]
    pub(crate) fn restore_versioning(&mut self, revision: u64, clear_revision: u64) {
        self.revision = self.revision.max(revision).max(clear_revision);
        self.clear_revision = self.clear_revision.max(clear_revision);
    }

    /// Write a value, returning the old value if any.
    pub fn set<T: Send + Sync + 'static>(&mut self, key: &Key<T>, value: T) -> Option<T> {
        let slot = (key.name, TypeId::of::<T>());
        let old = if let Some(index) = self.find_slot(slot) {
            let current = self.slots[index]
                .value
                .downcast_mut::<T>()
                .expect("playact blackboard slot type invariant violated");
            Some(core::mem::replace(current, value))
        } else {
            self.slots.push(Slot {
                key: slot,
                type_name: type_name::<T>(),
                value: Box::new(value),
            });
            None
        };
        self.bump(slot);
        self.notify(&BlackboardChange::Set {
            key: key.name,
            type_name: type_name::<T>(),
        });
        old
    }

    /// Read a value.
    #[must_use]
    pub fn get<T: Send + Sync + 'static>(&self, key: &Key<T>) -> Option<&T> {
        let index = self.find_slot((key.name, TypeId::of::<T>()))?;
        Some(
            self.slots[index]
                .value
                .downcast_ref::<T>()
                .expect("playact blackboard slot type invariant violated"),
        )
    }

    /// Read a value mutably.
    ///
    /// In-place mutations through this reference do not bump
    /// [`Blackboard::key_version`] and do not notify listeners. If observer
    /// nodes or listeners must see the change, use [`Blackboard::modify`] or
    /// call [`Blackboard::set`] afterwards.
    #[must_use]
    pub fn get_mut<T: Send + Sync + 'static>(&mut self, key: &Key<T>) -> Option<&mut T> {
        let index = self.find_slot((key.name, TypeId::of::<T>()))?;
        Some(
            self.slots[index]
                .value
                .downcast_mut::<T>()
                .expect("playact blackboard slot type invariant violated"),
        )
    }

    /// Mutates a present value in place and records the change.
    ///
    /// Returns `None` without touching the board when the key is absent. On
    /// success the key's version advances and listeners/wake notifiers run, just
    /// as with [`Blackboard::set`].
    pub fn modify<T: Send + Sync + 'static, R>(
        &mut self,
        key: &Key<T>,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        let slot = (key.name, TypeId::of::<T>());
        let index = self.find_slot(slot)?;
        let value = self.slots[index]
            .value
            .downcast_mut::<T>()
            .expect("playact blackboard slot type invariant violated");
        let result = f(value);
        self.bump(slot);
        self.notify(&BlackboardChange::Set {
            key: key.name,
            type_name: type_name::<T>(),
        });
        Some(result)
    }

    /// Read a value or insert one.
    ///
    /// An insertion mutates the board and notifies listeners; returning an
    /// already-present slot does not. Mutating the returned reference in place
    /// is also untracked: use [`Blackboard::modify`] or [`Blackboard::set`]
    /// when observers must see the change.
    pub fn get_or_insert_with<T: Send + Sync + 'static>(
        &mut self,
        key: &Key<T>,
        f: impl FnOnce() -> T,
    ) -> &mut T {
        let slot = (key.name, TypeId::of::<T>());
        let index = match self.find_slot(slot) {
            Some(index) => index,
            None => {
                self.slots.push(Slot {
                    key: slot,
                    type_name: type_name::<T>(),
                    value: Box::new(f()),
                });
                self.bump(slot);
                self.notify(&BlackboardChange::Set {
                    key: key.name,
                    type_name: type_name::<T>(),
                });
                self.slots.len() - 1
            }
        };
        self.slots[index]
            .value
            .downcast_mut::<T>()
            .expect("playact blackboard slot type invariant violated")
    }

    /// Whether the key exists.
    #[must_use]
    pub fn contains<T: Send + Sync + 'static>(&self, key: &Key<T>) -> bool {
        self.find_slot((key.name, TypeId::of::<T>())).is_some()
    }

    /// Remove and return a value.
    pub fn remove<T: Send + Sync + 'static>(&mut self, key: &Key<T>) -> Option<T> {
        let slot = (key.name, TypeId::of::<T>());
        let index = self.find_slot(slot)?;
        let entry = self.slots.remove(index);
        let removed = entry.value.downcast::<T>().ok().map(|value| *value);
        self.bump(slot);
        self.notify(&BlackboardChange::Removed {
            key: key.name,
            type_name: type_name::<T>(),
        });
        removed
    }

    /// Remove the given key, discarding any old value.
    pub fn clear_key<T: Send + Sync + 'static>(&mut self, key: &Key<T>) {
        let slot = (key.name, TypeId::of::<T>());
        if let Some(index) = self.find_slot(slot) {
            self.slots.remove(index);
            self.bump(slot);
            self.notify(&BlackboardChange::Removed {
                key: key.name,
                type_name: type_name::<T>(),
            });
        }
    }

    /// Clear all slots.
    pub fn clear(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        self.slots.clear();
        self.revision = self.next_revision();
        self.clear_revision = self.revision;
        self.slot_versions.clear();
        self.notify_wake();
        self.notify(&BlackboardChange::Cleared);
    }

    /// Registers a `Debug` formatter for values of type `T`.
    ///
    /// Used by [`Blackboard::entries`] (and the inspector) to display custom
    /// blackboard values. Common primitive types, strings, and `Duration` are
    /// formatted automatically.
    pub fn register_debug<T: fmt::Debug + Send + 'static>(&mut self) {
        let type_id = TypeId::of::<T>();
        if !self
            .debug_formatters
            .iter()
            .any(|(registered, _)| *registered == type_id)
        {
            self.debug_formatters.push((type_id, format_debug::<T>));
        }
    }

    /// Returns diagnostic snapshots of every slot in insertion order.
    ///
    /// Values of common primitive/string types and types registered with
    /// [`Blackboard::register_debug`] are formatted; other values have
    /// `value: None` while still reporting their key and type name.
    #[must_use]
    pub fn entries(&self) -> Vec<BlackboardEntry> {
        self.slots
            .iter()
            .map(|slot| BlackboardEntry {
                key: slot.key.0,
                type_name: slot.type_name,
                value: self.format_slot_value(&*slot.value, slot.key.1),
            })
            .collect()
    }

    fn format_slot_value(&self, value: &dyn Any, type_id: TypeId) -> Option<String> {
        for (registered, formatter) in &self.debug_formatters {
            if *registered == type_id {
                return formatter(value);
            }
        }
        if let Some(value) = value.downcast_ref::<bool>() {
            return Some(format!("{value}"));
        }
        macro_rules! format_int {
            ($($ty:ty),* $(,)?) => {
                $(
                    if let Some(value) = value.downcast_ref::<$ty>() {
                        return Some(format!("{value}"));
                    }
                )*
            };
        }
        format_int!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
        if let Some(value) = value.downcast_ref::<f32>() {
            return Some(format!("{value}"));
        }
        if let Some(value) = value.downcast_ref::<f64>() {
            return Some(format!("{value}"));
        }
        if let Some(value) = value.downcast_ref::<String>() {
            return Some(format!("{value:?}"));
        }
        if let Some(value) = value.downcast_ref::<&'static str>() {
            return Some(format!("{value:?}"));
        }
        if let Some(value) = value.downcast_ref::<core::time::Duration>() {
            return Some(format!("{value:?}"));
        }
        None
    }

    /// Installs (or removes) a callback invoked when an event is published or a
    /// slot changes.
    ///
    /// Event keys and blackboard mutations call [`Blackboard::notify_wake`];
    /// drivers can install a wake signal so event and key-change waits do not
    /// require polling. On a [`crate::SharedBlackboard`] the notifier runs while
    /// the exclusive write lock is held; it must be non-blocking and must not
    /// re-enter the board or wait on a thread that may need it.
    pub fn set_wake_notifier(&mut self, notifier: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.wake_notifier = notifier;
    }

    /// Returns a clone of the installed wake notifier, if any.
    ///
    /// Async tasks can capture the notifier with [`crate::Context::wake_notifier`]
    /// and call it from a worker thread when work completes, allowing an
    /// event-driven driver to wake without polling.
    #[must_use]
    pub fn wake_notifier(&self) -> Option<Arc<dyn Fn() + Send + Sync>> {
        self.wake_notifier.clone()
    }

    /// Invokes the installed wake notifier, if any.
    ///
    /// On a [`crate::SharedBlackboard`] this is called while the exclusive
    /// write lock is held, so the notifier must be non-blocking and must not
    /// re-enter the board or wait on a thread that may need it.
    pub fn notify_wake(&self) {
        if let Some(notifier) = &self.wake_notifier {
            notifier();
        }
    }

    /// Number of slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether the blackboard is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

impl fmt::Debug for Blackboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blackboard")
            .field("len", &self.slots.len())
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static A: Key<u32> = Key::new("test.a");
    static A_ALIAS: Key<u32> = Key::new("test.a");
    static B: Key<u64> = Key::new("test.a");

    #[test]
    fn typed_roundtrip_and_aliases() {
        let mut bb = Blackboard::new();
        assert!(!bb.contains(&A));
        assert_eq!(bb.set(&A, 7), None);

        assert_eq!(bb.get(&A), Some(&7));
        assert_eq!(bb.get(&A_ALIAS), Some(&7));
        assert_eq!(bb.get(&B), None);
        assert!(bb.contains(&A));
        assert!(!bb.contains(&B));

        assert_eq!(bb.set(&A, 9), Some(7));
        assert_eq!(bb.get(&A), Some(&9));
    }

    #[test]
    fn different_types_use_different_slots() {
        let mut bb = Blackboard::new();
        bb.set(&A, 1_u32);
        bb.set(&B, 2_u64);

        assert_eq!(bb.get(&A), Some(&1));
        assert_eq!(bb.get(&B), Some(&2));
        assert_eq!(bb.len(), 2);
    }

    #[test]
    fn get_or_insert_and_remove() {
        let mut bb = Blackboard::new();
        assert_eq!(*bb.get_or_insert_with(&A, || 5), 5);
        assert_eq!(*bb.get_or_insert_with(&A, || 99), 5);
        assert_eq!(bb.remove(&A), Some(5));
        assert_eq!(bb.remove(&A), None);
    }

    #[test]
    fn clear_and_clear_key() {
        let mut bb = Blackboard::new();
        bb.set(&A, 1_u32);
        bb.set(&B, 2_u64);

        bb.clear_key(&A);
        assert_eq!(bb.get(&A), None);
        assert_eq!(bb.get(&B), Some(&2));

        bb.clear();
        assert!(bb.is_empty());
    }

    #[test]
    fn board_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Blackboard>();
    }
}
