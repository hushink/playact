//! Core build errors.

use core::fmt;
use core::num::NonZeroUsize;

use crate::node::NodeId;
use crate::tree::NodePath;

/// Configuration errors found while building a behavior tree.
///
/// The typestate builder already uses the type system to rule out problems such
/// as an empty root or a decorator with the wrong number of children; this
/// covers only semantic errors that still need runtime validation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildError {
    /// The `Parallel` success threshold exceeds the child count and can never
    /// be met.
    InvalidSuccessThreshold {
        /// The configured `AtLeast` value.
        at_least: NonZeroUsize,
        /// The actual child count.
        children: usize,
    },
    /// The `Parallel` failure threshold exceeds the child count and can never
    /// be met.
    InvalidFailureThreshold {
        /// The configured `AtLeast` value.
        at_least: NonZeroUsize,
        /// The actual child count.
        children: usize,
    },
    /// The same stable `NodeId` appears more than once in the root subtree.
    DuplicateNodeId {
        /// Duplicate identity.
        id: NodeId,
        /// Structural path of the second occurrence.
        path: NodePath,
    },
    /// Internal build state is inconsistent. Should not occur in normal use.
    InvalidTree {
        /// Error description.
        message: &'static str,
    },
    /// A `Switch` has more than one branch for the same key.
    ///
    /// New variants are appended so the numeric discriminants of existing
    /// variants stay stable for downstream code that casts them.
    DuplicateSwitchKey {
        /// Index of the duplicate branch.
        index: usize,
    },
    /// Two blackboard keys mapped to each other hold different value types.
    KeyTypeMismatch {
        /// Source key name.
        source: &'static str,
        /// Target key name.
        target: &'static str,
    },
    /// An expression node's result type does not match its destination key.
    ExpressionTypeMismatch {
        /// Expected expression type name.
        expected: &'static str,
        /// Actual expression type name.
        found: &'static str,
    },
    /// An expression node targets a key that cannot be assigned from expressions.
    ExpressionNotAssignable {
        /// Destination key name.
        key: &'static str,
    },
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSuccessThreshold { at_least, children } => write!(
                f,
                "parallel success threshold AtLeast({at_least}) exceeds child count {children}"
            ),
            Self::InvalidFailureThreshold { at_least, children } => write!(
                f,
                "parallel failure threshold AtLeast({at_least}) exceeds child count {children}"
            ),
            Self::DuplicateNodeId { id, path } => {
                write!(f, "duplicate node id `{id}` at {path}")
            }
            Self::DuplicateSwitchKey { index } => {
                write!(f, "duplicate switch key at branch {index}")
            }
            Self::KeyTypeMismatch { source, target } => write!(
                f,
                "blackboard key `{source}` and `{target}` have different value types"
            ),
            Self::ExpressionTypeMismatch { expected, found } => {
                write!(f, "expression returns {found}, expected {expected}")
            }
            Self::ExpressionNotAssignable { key } => {
                write!(
                    f,
                    "blackboard key `{key}` does not support expression assignment"
                )
            }
            Self::InvalidTree { message } => f.write_str(message),
        }
    }
}

impl core::error::Error for BuildError {}
