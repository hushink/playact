//! Scoped blackboard execution for subtrees.
//!
//! [`ScopedSubtree`] ticks its child with a private [`Blackboard`]. Selected
//! inputs are copied in when the subtree activates; selected outputs are copied
//! back when it reaches a terminal status. Keys created inside the subtree do
//! not leak into the parent blackboard.

use alloc::string::String;
use alloc::vec::Vec;
use core::any::TypeId;

use crate::blackboard::{Blackboard, Key};
use crate::context::Context;
use crate::error::BuildError;
use crate::node::{BoxedNode, Kind, Node};
use crate::status::Status;
use crate::trace::AbortReason;

/// A copyable key declaration for a [`ScopedSubtree`].
///
/// Only `Key<T>` values with `T: Clone` can participate in a scope.
pub trait ScopedKeySpec: Send + Sync {
    /// The key's static name.
    fn name(&self) -> &'static str;
    /// The concrete value type carried by this key.
    fn value_type_id(&self) -> TypeId;
    /// Copies the value from one blackboard to another, if present.
    fn copy(&self, from: &Blackboard, to: &mut Blackboard);
    /// Copies the value from `from` into `to` under `target`'s key name.
    ///
    /// Implementations ignore a target whose value type differs; callers are
    /// expected to check [`ScopedKeySpec::value_type_id`] first.
    fn copy_to(&self, from: &Blackboard, to: &mut Blackboard, target: &dyn ScopedKeySpec);
    /// Removes the key from a blackboard.
    fn remove(&self, board: &mut Blackboard);
}

impl<T: Clone + Send + Sync + 'static> ScopedKeySpec for Key<T> {
    fn name(&self) -> &'static str {
        Key::name(*self)
    }

    fn value_type_id(&self) -> TypeId {
        TypeId::of::<T>()
    }

    fn copy(&self, from: &Blackboard, to: &mut Blackboard) {
        if let Some(value) = from.get(self) {
            to.set(self, value.clone());
        }
    }

    fn copy_to(&self, from: &Blackboard, to: &mut Blackboard, target: &dyn ScopedKeySpec) {
        if self.value_type_id() != target.value_type_id() {
            return;
        }
        if let Some(value) = from.get(self) {
            let target_key: Key<T> = Key::new(target.name());
            to.set(&target_key, value.clone());
        }
    }

    fn remove(&self, board: &mut Blackboard) {
        board.clear_key(self);
    }
}

struct ScopedMapping {
    source: &'static dyn ScopedKeySpec,
    target: &'static dyn ScopedKeySpec,
}

impl ScopedMapping {
    fn same(key: &'static dyn ScopedKeySpec) -> Self {
        Self {
            source: key,
            target: key,
        }
    }

    fn checked(
        source: &'static dyn ScopedKeySpec,
        target: &'static dyn ScopedKeySpec,
    ) -> Result<Self, BuildError> {
        if source.value_type_id() != target.value_type_id() {
            return Err(BuildError::KeyTypeMismatch {
                source: source.name(),
                target: target.name(),
            });
        }
        Ok(Self { source, target })
    }
}

/// Executes a child with a private blackboard.
///
/// On activation, the declared inputs are copied from the parent into a fresh
/// scoped board, and declared outputs are removed from the parent. When the
/// child reaches a terminal status, declared outputs are copied back. Aborting
/// the node aborts the child on the scoped board and clears the parent outputs.
///
/// Inputs and outputs normally use the same key name on both sides. The
/// `input_mapped` and `output_mapped` builders copy between keys with
/// different names (with matching value types), which acts as a port mapping
/// between the parent and the scoped subtree.
///
/// Inputs are snapshotted at activation: later changes to the parent blackboard
/// are not seen by the child until the next activation. Keys that the child
/// creates but does not declare as outputs never reach the parent.
///
/// # Tracer and snapshots
///
/// The scoped child shares the parent's tracer and emits `Enter`/`Exit`/`Abort`
/// events under the parent's node path; the `ScopedSubtree` node itself also
/// appears in the parent trace. The scoped board is runtime-only: snapshots
/// restore the child node state, but declared inputs are copied again on the
/// next tick after a restore.
pub struct ScopedSubtree<W> {
    name: String,
    inputs: Vec<ScopedMapping>,
    outputs: Vec<ScopedMapping>,
    child: BoxedNode<W>,
    board: Blackboard,
    active: bool,
    restored_running: bool,
}

impl<W> ScopedSubtree<W> {
    /// Creates a scoped subtree around a child.
    #[must_use]
    pub fn new(name: impl Into<String>, child: BoxedNode<W>) -> Self {
        Self {
            name: name.into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            child,
            board: Blackboard::new(),
            active: false,
            restored_running: false,
        }
    }

    /// Copies this key into the scoped board on activation.
    #[must_use]
    pub fn input(mut self, key: &'static dyn ScopedKeySpec) -> Self {
        self.inputs.push(ScopedMapping::same(key));
        self
    }

    /// Copies `parent_key` into the scoped board under `child_key`'s name.
    ///
    /// Returns [`BuildError::KeyTypeMismatch`] when the two keys carry
    /// different value types.
    pub fn input_mapped(
        mut self,
        parent_key: &'static dyn ScopedKeySpec,
        child_key: &'static dyn ScopedKeySpec,
    ) -> Result<Self, BuildError> {
        self.inputs
            .push(ScopedMapping::checked(parent_key, child_key)?);
        Ok(self)
    }

    /// Copies this key back to the parent when the child terminates.
    #[must_use]
    pub fn output(mut self, key: &'static dyn ScopedKeySpec) -> Self {
        self.outputs.push(ScopedMapping::same(key));
        self
    }

    /// Copies `child_key` from the scoped board into `parent_key`'s name when
    /// the child terminates.
    ///
    /// Returns [`BuildError::KeyTypeMismatch`] when the two keys carry
    /// different value types.
    pub fn output_mapped(
        mut self,
        child_key: &'static dyn ScopedKeySpec,
        parent_key: &'static dyn ScopedKeySpec,
    ) -> Result<Self, BuildError> {
        self.outputs
            .push(ScopedMapping::checked(child_key, parent_key)?);
        Ok(self)
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    fn activate(&mut self, parent: &mut Blackboard) {
        self.board.clear();
        for mapping in &self.inputs {
            mapping
                .source
                .copy_to(parent, &mut self.board, mapping.target);
        }
        for mapping in &self.outputs {
            mapping.target.remove(parent);
        }
        self.active = true;
    }

    fn copy_outputs(&self, parent: &mut Blackboard) {
        for mapping in &self.outputs {
            mapping.source.copy_to(&self.board, parent, mapping.target);
        }
    }

    fn clear_outputs(parent: &mut Blackboard, outputs: &[ScopedMapping]) {
        for mapping in outputs {
            mapping.target.remove(parent);
        }
    }
}

impl<W> Node<W> for ScopedSubtree<W> {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        if !self.active {
            ctx.with_blackboard_mut(|board| self.activate(board));
            self.restored_running = false;
        }

        let status = {
            let mut scoped = ctx.scoped_context(&mut self.board);
            scoped.tick_child(0, &mut self.child)
        };

        if !status.is_running() {
            ctx.with_blackboard_mut(|board| self.copy_outputs(board));
            self.active = false;
            self.restored_running = false;
        }
        status
    }

    fn abort(&mut self, ctx: &mut Context<'_, W>) {
        if self.active || self.restored_running {
            {
                let mut scoped = ctx.scoped_context(&mut self.board);
                scoped.abort_child(0, &mut self.child, AbortReason::Preempted);
            }
            self.active = false;
            self.restored_running = false;
            // Only clear outputs when this activation is actually being
            // abandoned. A node that already reached a terminal status owns no
            // outputs of a live activation, so abort must not destroy values
            // that another node may have written meanwhile.
            ctx.with_blackboard_mut(|board| Self::clear_outputs(board, &self.outputs));
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.restored_running = false;
        self.board.clear();
        self.child.reset();
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::ScopedSubtree
    }

    fn details(&self) -> Vec<(String, String)> {
        let names = |mappings: &[ScopedMapping]| {
            mappings
                .iter()
                .map(|mapping| mapping.target.name())
                .collect::<Vec<_>>()
                .join(",")
        };
        alloc::vec![
            (String::from("inputs"), names(&self.inputs)),
            (String::from("outputs"), names(&self.outputs)),
        ]
    }

    fn children(&self) -> &[BoxedNode<W>] {
        core::slice::from_ref(&self.child)
    }

    fn children_mut(&mut self) -> &mut [BoxedNode<W>] {
        core::slice::from_mut(&mut self.child)
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(crate::snapshot::state::encode(&(
            self.active || self.restored_running,
            self.child.save_state(),
        )))
    }

    fn load_state(&mut self, bytes: &[u8]) -> bool {
        let (was_active, child_state) = if let Some(parsed) =
            crate::snapshot::state::decode::<(bool, Option<Vec<u8>>)>(bytes)
        {
            parsed
        } else if let Some(child_state) = crate::snapshot::state::decode::<Option<Vec<u8>>>(bytes) {
            (false, child_state)
        } else {
            return false;
        };
        if let Some(child_state) = child_state
            && !self.child.load_state(&child_state)
        {
            return false;
        }
        self.active = false;
        self.restored_running = was_active;
        self.board.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::blackboard::Key;
    use crate::builder::BehaviorTreeBuilder;
    use crate::leaf::Action;
    use crate::time::Time;

    use super::*;

    static INPUT: Key<u32> = Key::new("test.scope.input");
    static OUTPUT: Key<u32> = Key::new("test.scope.output");
    static PRIVATE: Key<u32> = Key::new("test.scope.private");

    #[test]
    fn inputs_and_outputs_cross_the_boundary() {
        let mut tree = BehaviorTreeBuilder::<()>::new("scope")
            .raw(Box::new(
                ScopedSubtree::new(
                    "scoped",
                    Box::new(Action::new("child", |ctx| {
                        let input = ctx.blackboard_ref().get(&INPUT).copied().unwrap_or(0);
                        ctx.blackboard().set(&OUTPUT, input + 1);
                        ctx.blackboard().set(&PRIVATE, 99_u32);
                        Status::Success
                    })),
                )
                .input(&INPUT)
                .output(&OUTPUT),
            ))
            .build()
            .expect("tree");

        tree.blackboard_mut().set(&INPUT, 5_u32);
        tree.blackboard_mut().set(&OUTPUT, 99_u32);
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);

        assert_eq!(tree.blackboard().get(&INPUT), Some(&5));
        assert_eq!(tree.blackboard().get(&OUTPUT), Some(&6));
        assert_eq!(tree.blackboard().get(&PRIVATE), None);
    }

    #[test]
    fn restore_reactivates_inputs_on_the_next_tick() {
        let mut tree = BehaviorTreeBuilder::<()>::new("scope")
            .scoped("skill", [&INPUT], [&OUTPUT], |b| {
                b.limiter(core::num::NonZeroUsize::new(10).unwrap(), |b| {
                    b.action("copy", |ctx| {
                        match ctx.blackboard_ref().get(&INPUT).copied() {
                            Some(value) => {
                                ctx.blackboard().set(&OUTPUT, value);
                                Status::Success
                            }
                            None => Status::Failure,
                        }
                    })
                })
            })
            .build()
            .expect("tree");

        tree.blackboard_mut().set(&INPUT, 1_u32);
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
        assert_eq!(tree.blackboard().get(&OUTPUT), Some(&1));

        let snapshot = tree.snapshot();
        tree.blackboard_mut().set(&INPUT, 2_u32);
        tree.restore(&snapshot).expect("restore");
        assert_eq!(
            tree.tick(&mut world, Time::from_millis(10, 10)),
            Status::Success
        );
        assert_eq!(tree.blackboard().get(&OUTPUT), Some(&2));
    }

    #[test]
    fn abort_clears_parent_outputs_and_aborts_child() {
        let aborts = Arc::new(AtomicU32::new(0));
        let aborts_in_child = Arc::clone(&aborts);
        let mut tree = BehaviorTreeBuilder::<()>::new("scope")
            .raw(Box::new(
                ScopedSubtree::new(
                    "scoped",
                    Box::new(
                        Action::new("child", |ctx| {
                            ctx.blackboard().set(&OUTPUT, 7_u32);
                            Status::Running
                        })
                        .with_abort(move |_| {
                            aborts_in_child.fetch_add(1, Ordering::Relaxed);
                        }),
                    ),
                )
                .output(&OUTPUT),
            ))
            .build()
            .expect("tree");

        tree.blackboard_mut().set(&OUTPUT, 99_u32);
        let mut world = ();
        assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Running);
        assert_eq!(tree.blackboard().get(&OUTPUT), None);

        tree.abort(&mut world, Time::ZERO);
        assert_eq!(aborts.load(Ordering::Relaxed), 1);
        assert_eq!(tree.blackboard().get(&OUTPUT), None);
    }

    #[test]
    fn abort_without_activation_keeps_parent_output() {
        let mut node = ScopedSubtree::<()>::new(
            "scoped",
            Box::new(Action::new("child", |_| Status::Success)),
        )
        .output(&OUTPUT);

        let mut world = ();
        let mut board = crate::blackboard::Blackboard::new();
        board.set(&OUTPUT, 99_u32);
        let mut ctx = Context::new(&mut world, &mut board, Time::ZERO);

        node.abort(&mut ctx);

        assert_eq!(
            ctx.blackboard().get(&OUTPUT),
            Some(&99),
            "aborting a never-activated scope must not clear parent outputs"
        );
    }
}
