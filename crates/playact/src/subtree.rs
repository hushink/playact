//! A subtree factory for repeatable instantiation.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::{Any, TypeId};

use crate::blackboard::Key;
use crate::context::Context;
use crate::node::{BoxedNode, Kind, Node};
use crate::snapshot::state;
use crate::status::Status;
use crate::time::Time;
use crate::trace::AbortReason;
use crate::tree::{abort_terminal_children, normalize_time_tree};

/// A cloneable subtree factory that produces repeatable instances.
///
/// Each call to [`SubtreeFactory::instantiate`] invokes the factory once,
/// creating fresh node state; the same blueprint can therefore be attached to
/// multiple behavior trees or branches without sharing internal state such as
/// Running status, timers, or blackboard writes.
///
/// ```ignore
/// let goblin = SubtreeFactory::new(|| build_goblin_root());
/// let root = SubtreeFactory::new(|| build_patrol_root());
///
/// let tree = BehaviorTreeBuilder::<World>::new("pair")
///     .sequence(|b| b.subtree(&goblin).subtree(&root))
///     .build()?;
/// ```
pub struct SubtreeFactory<W: 'static> {
    factory: Arc<dyn Fn() -> BoxedNode<W> + Send + Sync>,
}

impl<W: 'static> SubtreeFactory<W> {
    /// Constructs from a factory closure.
    pub fn new<F>(factory: F) -> Self
    where
        F: Fn() -> BoxedNode<W> + Send + Sync + 'static,
    {
        Self {
            factory: Arc::new(factory),
        }
    }

    /// Creates a new subtree root node.
    #[must_use]
    pub fn instantiate(&self) -> BoxedNode<W> {
        (self.factory)()
    }
}

impl<W: 'static> Clone for SubtreeFactory<W> {
    fn clone(&self) -> Self {
        Self {
            factory: Arc::clone(&self.factory),
        }
    }
}

impl<W: 'static> core::fmt::Debug for SubtreeFactory<W> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SubtreeFactory")
    }
}

type SlotFactory<W, K> = Box<dyn Fn(&K) -> BoxedNode<W> + Send>;
type KeyEncoder<K> = Arc<dyn Fn(&K) -> Vec<u8> + Send + Sync>;
type KeyDecoder<K> = Arc<dyn Fn(&[u8]) -> Option<K> + Send + Sync>;

const SUBTREE_SLOT_STATE_VERSION: u8 = 1;
const DEFAULT_SLOT_CACHE_CAPACITY: usize = 4;

fn encode_builtin_key<K: 'static>(key: &K) -> Option<Vec<u8>> {
    let any: &dyn Any = key;
    if let Some(value) = any.downcast_ref::<u8>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<u16>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<u32>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<u64>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<usize>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<bool>() {
        return Some(state::encode(value));
    }
    if let Some(value) = any.downcast_ref::<String>() {
        return Some(state::encode(value));
    }
    None
}

fn decode_builtin_key<K: 'static>(bytes: &[u8]) -> Option<K> {
    fn cast<T: Send + 'static, K: 'static>(value: T) -> Option<K> {
        let boxed: Box<dyn Any + Send> = Box::new(value);
        boxed.downcast::<K>().ok().map(|value| *value)
    }

    if TypeId::of::<K>() == TypeId::of::<u8>() {
        return cast::<u8, K>(state::decode::<u8>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<u16>() {
        return cast::<u16, K>(state::decode::<u16>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<u32>() {
        return cast::<u32, K>(state::decode::<u32>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<u64>() {
        return cast::<u64, K>(state::decode::<u64>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<usize>() {
        return cast::<usize, K>(state::decode::<usize>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<bool>() {
        return cast::<bool, K>(state::decode::<bool>(bytes)?);
    }
    if TypeId::of::<K>() == TypeId::of::<String>() {
        return cast::<String, K>(state::decode::<String>(bytes)?);
    }
    None
}

/// A node that switches subtrees dynamically based on a typed blackboard key.
///
/// Reads `Key<K>` on every tick:
/// - key unchanged: keeps ticking the existing subtree, preserving its internal
///   state;
/// - key changed: `abort → reset` the old subtree, then build a new one with
///   the factory (or reuse a previously cached, reset subtree for that key);
/// - key missing: drops the existing subtree and returns `Failure`.
///
/// The factory receives the current key and can return different subtrees
/// accordingly, which suits runtime switching such as boss phases or quest
/// stages. `reset()` discards the current subtree and the cache; the next tick
/// instantiates a new one.
///
/// Inactive subtrees are cached (up to a bounded number, default 4) so switching
/// back and forth does not rebuild the same subtree repeatedly. Cached subtrees
/// are reset before reuse; their runtime state is not preserved across a
/// switch. Use [`SubtreeSlot::with_cache_capacity`] to change or disable the
/// cache.
///
/// Snapshots include the active subtree's key, running flag, and child state.
/// Common key types (`u8`/`u16`/`u32`/`u64`/`usize`/`bool`/`String`) are encoded
/// automatically; other key types can implement a codec with
/// [`SubtreeSlot::with_key_codec`]. Without a codec, an active slot using an
/// unsupported key type reports no snapshot state.
pub struct SubtreeSlot<W, K: Send + Sync + 'static> {
    name: String,
    key: Key<K>,
    factory: SlotFactory<W, K>,
    active: Option<(K, BoxedNode<W>)>,
    running: bool,
    cache: Vec<(K, BoxedNode<W>)>,
    cache_capacity: usize,
    key_codec: Option<(KeyEncoder<K>, KeyDecoder<K>)>,
    reseed_seed: Option<u64>,
}

impl<W, K> SubtreeSlot<W, K>
where
    K: Clone + PartialEq + Send + Sync + 'static,
{
    /// Constructs from a display name, a key, and a factory.
    pub fn new(
        name: impl Into<String>,
        key: &Key<K>,
        factory: impl Fn(&K) -> BoxedNode<W> + Send + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            key: *key,
            factory: Box::new(factory),
            active: None,
            running: false,
            cache: Vec::new(),
            cache_capacity: DEFAULT_SLOT_CACHE_CAPACITY,
            key_codec: None,
            reseed_seed: None,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets how many inactive subtrees are retained for reuse; zero disables
    /// caching.
    #[must_use]
    pub fn with_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache_capacity = capacity;
        if capacity == 0 {
            for (_, mut child) in self.cache.drain(..) {
                child.reset();
            }
        } else if self.cache.len() > capacity {
            while self.cache.len() > capacity {
                let (_, mut child) = self.cache.remove(0);
                child.reset();
            }
        }
        self
    }

    /// Provides encode/decode functions for snapshotting the active key.
    ///
    /// The built-in codec covers basic integer types, `bool`, `usize`, and
    /// `String`; use this for custom key types.
    #[must_use]
    pub fn with_key_codec<E, D>(mut self, encode: E, decode: D) -> Self
    where
        E: Fn(&K) -> Vec<u8> + Send + Sync + 'static,
        D: Fn(&[u8]) -> Option<K> + Send + Sync + 'static,
    {
        self.key_codec = Some((Arc::new(encode), Arc::new(decode)));
        self
    }

    fn encode_key(&self, key: &K) -> Option<Vec<u8>> {
        match &self.key_codec {
            Some((encode, _)) => Some(encode(key)),
            None => encode_builtin_key(key),
        }
    }

    fn decode_key(&self, bytes: &[u8]) -> Option<K> {
        match &self.key_codec {
            Some((_, decode)) => decode(bytes),
            None => decode_builtin_key(bytes),
        }
    }

    fn store_cached(&mut self, key: K, child: BoxedNode<W>) {
        if self.cache_capacity == 0 {
            return;
        }
        if self.cache.iter().any(|(cached, _)| *cached == key) {
            return;
        }
        while self.cache.len() >= self.cache_capacity {
            if self.cache.is_empty() {
                break;
            }
            let (_, mut old) = self.cache.remove(0);
            old.reset();
        }
        self.cache.push((key, child));
    }

    fn take_cached(&mut self, key: &K) -> Option<BoxedNode<W>> {
        let index = self.cache.iter().position(|(cached, _)| cached == key)?;
        Some(self.cache.remove(index).1)
    }

    fn drop_active(&mut self, ctx: &mut Context<'_, W>) {
        let running = self.running;
        self.running = false;
        if let Some((key, mut child)) = self.active.take() {
            if running {
                ctx.abort_child(0, &mut child, AbortReason::Preempted);
            } else {
                child.reset();
            }
            self.store_cached(key, child);
        }
    }

    fn clear_local_state(&mut self) {
        self.running = false;
        if let Some((_, mut child)) = self.active.take() {
            child.reset();
        }
        for (_, mut child) in self.cache.drain(..) {
            child.reset();
        }
    }

    fn encode_slot_state(&self) -> Option<Vec<u8>> {
        match &self.active {
            Some((key, child)) => {
                let key_bytes = self.encode_key(key)?;
                let child_state = child.save_state();
                Some(state::encode(&(
                    SUBTREE_SLOT_STATE_VERSION,
                    Some(key_bytes),
                    self.running,
                    child_state,
                )))
            }
            None => Some(state::encode(&(
                SUBTREE_SLOT_STATE_VERSION,
                None::<Vec<u8>>,
                false,
                None::<Vec<u8>>,
            ))),
        }
    }

    fn decode_slot_state(&mut self, bytes: &[u8]) -> bool {
        let Some((version, key_bytes, running, child_state)) =
            state::decode::<(u8, Option<Vec<u8>>, bool, Option<Vec<u8>>)>(bytes)
        else {
            return false;
        };
        if version != SUBTREE_SLOT_STATE_VERSION {
            return false;
        }

        let restored = match key_bytes {
            None => {
                if running || child_state.is_some() {
                    return false;
                }
                None
            }
            Some(key_bytes) => {
                let Some(key) = self.decode_key(&key_bytes) else {
                    return false;
                };
                let mut child = (self.factory)(&key);
                if let Some(child_state) = child_state
                    && !child.load_state(&child_state)
                {
                    return false;
                }
                Some((key, child))
            }
        };
        self.clear_local_state();
        match restored {
            Some((key, child)) => {
                self.active = Some((key, child));
                self.running = running;
            }
            None => {
                self.active = None;
                self.running = false;
            }
        }
        true
    }
}

impl<W, K> Node<W> for SubtreeSlot<W, K>
where
    K: Clone + PartialEq + Send + Sync + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let Some(desired) = ctx.with_blackboard(|board| board.get(&self.key).cloned()) else {
            self.drop_active(ctx);
            return Status::Failure;
        };

        let matches = self
            .active
            .as_ref()
            .is_some_and(|(active, _)| *active == desired);

        if !matches {
            self.drop_active(ctx);
            let mut child = match self.take_cached(&desired) {
                Some(child) => child,
                None => (self.factory)(&desired),
            };
            if let Some(seed) = self.reseed_seed {
                child.reseed(crate::random::derive_seed(seed, 0));
            }
            self.active = Some((desired, child));
            self.running = false;
        }

        match self.active.as_mut() {
            Some((_, child)) => {
                let status = ctx.tick_child(0, child);
                self.running = status.is_running();
                status
            }
            None => Status::Failure,
        }
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        self.drop_active(ctx);
    }

    fn abort_terminal(&mut self, ctx: &mut Context<'_, W>) {
        if let Some((_, child)) = &mut self.active {
            abort_terminal_children(child, ctx);
        }
        for (_, child) in &mut self.cache {
            abort_terminal_children(child, ctx);
        }
    }

    fn normalize_time(&mut self, now: Time) {
        if let Some((_, child)) = &mut self.active {
            normalize_time_tree(child, now);
        }
        for (_, child) in &mut self.cache {
            normalize_time_tree(child, now);
        }
    }

    fn reset(&mut self) {
        self.running = false;
        if let Some((_, mut child)) = self.active.take() {
            child.reset();
        }
        for (_, mut child) in self.cache.drain(..) {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::SubtreeSlot
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![(String::from("key"), String::from(self.key.name()))]
    }

    fn reseed_self(&mut self, seed: u64) {
        self.reseed_seed = Some(seed);
        let derived = crate::random::derive_seed(seed, 0);
        if let Some((_, child)) = &mut self.active {
            child.reseed(derived);
        }
        for (_, child) in &mut self.cache {
            child.reseed(derived);
        }
    }

    fn children(&self) -> &[BoxedNode<W>] {
        match &self.active {
            Some((_, child)) => core::slice::from_ref(child),
            None => &[],
        }
    }

    fn save_own_state(&self) -> Option<Vec<u8>> {
        self.encode_slot_state()
    }

    fn load_own_state(&mut self, bytes: &[u8]) -> bool {
        self.decode_slot_state(bytes)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.encode_slot_state()
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        self.decode_slot_state(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::blackboard::Blackboard;
    use crate::context::Context;
    use crate::leaf::Action;
    use crate::status::Status;
    use crate::time::Time;

    use super::*;

    #[test]
    fn switching_after_terminal_does_not_abort_the_finished_subtree() {
        static PHASE: Key<u32> = Key::new("test.subtree.terminal_phase");
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_child = Arc::clone(&aborts);
        let mut node = SubtreeSlot::<(), u32>::new("slot", &PHASE, move |_| {
            let aborts = Arc::clone(&aborts_in_child);
            Box::new(
                Action::<()>::new("done", |_| Status::Success).with_abort(move |_| {
                    aborts.fetch_add(1, Ordering::Relaxed);
                }),
            )
        });

        let mut world = ();
        let mut board = Blackboard::new();
        board.set(&PHASE, 1_u32);
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);

        assert_eq!(node.tick(&mut ctx), Status::Success);
        ctx.blackboard().set(&PHASE, 2_u32);
        assert_eq!(node.tick(&mut ctx), Status::Success);
        assert_eq!(
            aborts.load(Ordering::Relaxed),
            0,
            "a subtree that already finished must not receive abort"
        );
    }

    #[test]
    fn instances_have_independent_state() {
        let counters: Arc<Mutex<Vec<Arc<AtomicU32>>>> = Arc::new(Mutex::new(Vec::new()));
        let counters_for_factory = Arc::clone(&counters);

        let factory = SubtreeFactory::<()>::new(move || {
            let counter = Arc::new(AtomicU32::new(0));
            counters_for_factory
                .lock()
                .expect("counters lock")
                .push(Arc::clone(&counter));

            Box::new(Action::<()>::new("count", move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                Status::Success
            })) as BoxedNode<()>
        });

        let mut first = factory.instantiate();
        let mut second = factory.instantiate();

        let mut world_a = ();
        let mut world_b = ();
        let mut board_a = Blackboard::new();
        let mut board_b = Blackboard::new();
        let mut ctx_a = Context::new(&mut world_a, &mut board_a, Time::ZERO);
        let mut ctx_b = Context::new(&mut world_b, &mut board_b, Time::ZERO);

        assert_eq!(first.tick(&mut ctx_a), Status::Success);
        assert_eq!(first.tick(&mut ctx_a), Status::Success);
        assert_eq!(second.tick(&mut ctx_b), Status::Success);

        let counters = counters.lock().expect("counters lock");
        assert_eq!(counters.len(), 2);
        assert_eq!(counters[0].load(Ordering::Relaxed), 2);
        assert_eq!(counters[1].load(Ordering::Relaxed), 1);
    }

    #[test]
    fn clone_can_create_more_instances() {
        let counters: Arc<Mutex<Vec<Arc<AtomicU32>>>> = Arc::new(Mutex::new(Vec::new()));
        let counters_for_factory = Arc::clone(&counters);

        let factory = SubtreeFactory::<()>::new(move || {
            let counter = Arc::new(AtomicU32::new(0));
            counters_for_factory
                .lock()
                .expect("counters lock")
                .push(Arc::clone(&counter));
            Box::new(Action::<()>::new("count", move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                Status::Success
            })) as BoxedNode<()>
        });

        let cloned = factory.clone();
        let _third = cloned.instantiate();
        assert_eq!(counters.lock().expect("counters lock").len(), 1);
    }

    #[test]
    fn slot_switches_on_key_change() {
        static KEY: Key<u8> = Key::new("test.slot_key");

        let one_calls = Arc::new(AtomicU32::new(0));
        let one_for_factory = Arc::clone(&one_calls);
        let two_calls = Arc::new(AtomicU32::new(0));
        let two_for_factory = Arc::clone(&two_calls);

        let mut slot = SubtreeSlot::new("slot", &KEY, move |key: &u8| -> BoxedNode<()> {
            match *key {
                1 => {
                    let calls = Arc::clone(&one_for_factory);
                    Box::new(Action::new("one", move |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    }))
                }
                _ => {
                    let calls = Arc::clone(&two_for_factory);
                    Box::new(Action::new("two", move |_| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Status::Success
                    }))
                }
            }
        });

        let mut world = ();
        let mut board = Blackboard::new();
        board.set(&KEY, 1);

        {
            let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
            assert_eq!(slot.tick(&mut ctx), Status::Success);
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
        assert_eq!(one_calls.load(Ordering::Relaxed), 2);
        assert_eq!(two_calls.load(Ordering::Relaxed), 0);

        board.set(&KEY, 2);
        {
            let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
        assert_eq!(one_calls.load(Ordering::Relaxed), 2);
        assert_eq!(two_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn slot_aborts_running_child_when_key_changes() {
        static KEY: Key<u8> = Key::new("test.slot_abort_key");

        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_for_factory = Arc::clone(&aborts);

        let mut slot = SubtreeSlot::new("slot", &KEY, move |key: &u8| -> BoxedNode<()> {
            match *key {
                1 => {
                    let aborts = Arc::clone(&aborts_for_factory);
                    Box::new(
                        Action::new("hold", |_| Status::Running).with_abort(move |_| {
                            aborts.fetch_add(1, Ordering::Relaxed);
                        }),
                    )
                }
                _ => Box::new(Action::new("next", |_| Status::Success)),
            }
        });

        let mut world = ();
        let mut board = Blackboard::new();
        board.set(&KEY, 1);

        {
            let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
            assert_eq!(slot.tick(&mut ctx), Status::Running);
        }
        assert_eq!(aborts.load(Ordering::Relaxed), 0);

        board.set(&KEY, 2);
        {
            let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn slot_missing_key_fails_and_recreates_later() {
        static KEY: Key<u8> = Key::new("test.slot_missing_key");

        let mut slot = SubtreeSlot::new("slot", &KEY, |_key: &u8| -> BoxedNode<()> {
            Box::new(Action::new("ok", |_| Status::Success))
        });

        let mut world = ();
        let mut board = Blackboard::new();
        board.set(&KEY, 1);

        {
            let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }

        board.remove(&KEY);
        {
            let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
            assert_eq!(slot.tick(&mut ctx), Status::Failure);
        }

        board.set(&KEY, 1);
        {
            let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(32, 16));
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
    }

    #[test]
    fn slot_keeps_subtree_while_key_is_stable() {
        static KEY: Key<u8> = Key::new("test.slot_stable_key");

        let builds = Arc::new(AtomicU32::new(0));
        let builds_for_factory = Arc::clone(&builds);

        let mut slot = SubtreeSlot::new("slot", &KEY, move |_key: &u8| -> BoxedNode<()> {
            builds_for_factory.fetch_add(1, Ordering::Relaxed);
            Box::new(Action::new("ok", |_| Status::Success))
        });

        let mut world = ();
        let mut board = Blackboard::new();
        board.set(&KEY, 7);

        {
            let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);
            assert_eq!(slot.tick(&mut ctx), Status::Success);
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
        assert_eq!(builds.load(Ordering::Relaxed), 1);

        slot.reset();
        {
            let mut ctx = Context::new(&mut world, &mut board, Time::from_millis(16, 16));
            assert_eq!(slot.tick(&mut ctx), Status::Success);
        }
        assert_eq!(builds.load(Ordering::Relaxed), 2);
    }
}
