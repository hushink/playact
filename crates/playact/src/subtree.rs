//! A subtree factory for repeatable instantiation.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;

use crate::blackboard::Key;
use crate::context::Context;
use crate::node::{BoxedNode, Kind, Node};
use crate::status::Status;
use crate::trace::AbortReason;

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

/// A node that switches subtrees dynamically based on a typed blackboard key.
///
/// Reads `Key<K>` on every tick:
/// - key unchanged: keeps ticking the existing subtree, preserving its internal
///   state;
/// - key changed: `abort → reset` the old subtree, then build a new one with
///   the factory;
/// - key missing: drops the existing subtree and returns `Failure`.
///
/// The factory receives the current key and can return different subtrees
/// accordingly, which suits runtime switching such as boss phases or quest
/// stages. `reset()` discards the current subtree; the next tick instantiates a
/// new one.
pub struct SubtreeSlot<W, K: Send + 'static> {
    name: String,
    key: Key<K>,
    factory: SlotFactory<W, K>,
    active: Option<(K, BoxedNode<W>)>,
    running: bool,
}

impl<W, K> SubtreeSlot<W, K>
where
    K: Clone + PartialEq + Send + 'static,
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
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn drop_active(&mut self, ctx: &mut Context<'_, W>) {
        let running = self.running;
        self.running = false;
        if let Some((_, mut child)) = self.active.take()
            && running
        {
            ctx.abort_child(0, &mut child, AbortReason::Preempted);
        }
    }
}

impl<W, K> Node<W> for SubtreeSlot<W, K>
where
    K: Clone + PartialEq + Send + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let Some(desired) = ctx.blackboard_ref().get(&self.key).cloned() else {
            self.drop_active(ctx);
            return Status::Failure;
        };

        let matches = self
            .active
            .as_ref()
            .is_some_and(|(active, _)| *active == desired);

        if !matches {
            self.drop_active(ctx);
            let child = (self.factory)(&desired);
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

    fn reset(&mut self) {
        self.running = false;
        if let Some((_, mut child)) = self.active.take() {
            child.reset();
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::SubtreeSlot
    }

    fn children(&self) -> &[BoxedNode<W>] {
        match &self.active {
            Some((_, child)) => core::slice::from_ref(child),
            None => &[],
        }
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
