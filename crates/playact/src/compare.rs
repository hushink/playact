//! Typed blackboard comparison nodes.
//!
//! A [`Compare`] node reads a typed [`Key`] from the blackboard and compares it
//! with a fixed expected value. It returns `Success` when the comparison holds
//! and `Failure` when it does not or when the key is absent.

use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use crate::blackboard::Key;
use crate::context::Context;
use crate::node::{Kind, Node};
use crate::status::Status;

/// Comparison operator used by [`Compare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
pub enum CompareOp {
    /// `actual == expected`
    Eq,
    /// `actual != expected`
    Ne,
    /// `actual < expected`
    Lt,
    /// `actual <= expected`
    Le,
    /// `actual > expected`
    Gt,
    /// `actual >= expected`
    Ge,
}

impl CompareOp {
    /// Returns the snake_case name used in configuration files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
            Self::Lt => "lt",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
        }
    }

    /// Parses an operator name produced by [`CompareOp::as_str`].
    ///
    /// Common symbolic spellings (`==`, `!=`, `<`, `<=`, `>`, `>=`) are also
    /// accepted.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "eq" | "==" => Self::Eq,
            "ne" | "!=" => Self::Ne,
            "lt" | "<" => Self::Lt,
            "le" | "<=" => Self::Le,
            "gt" | ">" => Self::Gt,
            "ge" | ">=" => Self::Ge,
            _ => return None,
        })
    }

    /// Applies the operator to two values.
    #[must_use]
    pub fn matches<T: PartialOrd>(self, actual: &T, expected: &T) -> bool {
        match self {
            Self::Eq => actual == expected,
            Self::Ne => actual != expected,
            Self::Lt => actual < expected,
            Self::Le => actual <= expected,
            Self::Gt => actual > expected,
            Self::Ge => actual >= expected,
        }
    }
}

/// Leaf node that compares a typed blackboard value with a fixed value.
///
/// The node never mutates the blackboard. A missing key is treated as a failed
/// comparison (`Failure`).
pub struct Compare<W, T: Send + Sync + 'static> {
    name: String,
    key: Key<T>,
    op: CompareOp,
    expected: T,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> Compare<W, T> {
    /// Creates a comparison node; the default display name is `Compare`.
    #[must_use]
    pub fn new(name: impl Into<String>, key: &Key<T>, op: CompareOp, expected: T) -> Self {
        Self {
            name: name.into(),
            key: *key,
            op,
            expected,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The blackboard key inspected by this node.
    #[must_use]
    pub fn key(&self) -> &Key<T> {
        &self.key
    }

    /// The comparison operator.
    #[must_use]
    pub fn op(&self) -> CompareOp {
        self.op
    }

    /// The fixed right-hand side of the comparison.
    #[must_use]
    pub fn expected(&self) -> &T {
        &self.expected
    }
}

impl<W, T> Node<W> for Compare<W, T>
where
    T: PartialOrd + Send + Sync + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let matched = ctx.with_blackboard(|board| {
            board
                .get(&self.key)
                .is_some_and(|actual| self.op.matches(actual, &self.expected))
        });
        if matched {
            Status::Success
        } else {
            Status::Failure
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::Compare
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("key"), String::from(self.key.name())),
            (String::from("op"), String::from(self.op.as_str())),
        ]
    }
}

/// Leaf node that compares two typed blackboard values.
///
/// The node never mutates the blackboard. If either key is absent the
/// comparison fails (`Failure`).
pub struct CompareKeys<W, T: Send + Sync + 'static> {
    name: String,
    left: Key<T>,
    right: Key<T>,
    op: CompareOp,
    _marker: PhantomData<fn() -> W>,
}

impl<W, T: Send + Sync + 'static> CompareKeys<W, T> {
    /// Creates a key-to-key comparison node; the default name is `CompareKeys`.
    #[must_use]
    pub fn new(name: impl Into<String>, left: &Key<T>, right: &Key<T>, op: CompareOp) -> Self {
        Self {
            name: name.into(),
            left: *left,
            right: *right,
            op,
            _marker: PhantomData,
        }
    }

    /// Overrides the display name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// The left-hand blackboard key.
    #[must_use]
    pub fn left(&self) -> &Key<T> {
        &self.left
    }

    /// The right-hand blackboard key.
    #[must_use]
    pub fn right(&self) -> &Key<T> {
        &self.right
    }

    /// The comparison operator.
    #[must_use]
    pub fn op(&self) -> CompareOp {
        self.op
    }
}

impl<W, T> Node<W> for CompareKeys<W, T>
where
    T: PartialOrd + Send + Sync + 'static,
{
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status {
        let matched =
            ctx.with_blackboard(
                |board| match (board.get(&self.left), board.get(&self.right)) {
                    (Some(left), Some(right)) => self.op.matches(left, right),
                    _ => false,
                },
            );
        if matched {
            Status::Success
        } else {
            Status::Failure
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> Kind {
        Kind::CompareKeys
    }

    fn details(&self) -> Vec<(String, String)> {
        alloc::vec![
            (String::from("left"), String::from(self.left.name())),
            (String::from("right"), String::from(self.right.name())),
            (String::from("op"), String::from(self.op.as_str())),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blackboard::Blackboard;
    use crate::time::Time;

    static VALUE: Key<i32> = Key::new("test.compare.value");
    static TEXT: Key<String> = Key::new("test.compare.text");

    fn status(node: &mut impl Node<()>, board: &mut Blackboard) -> Status {
        let mut world = ();
        let mut ctx = Context::new(&mut world, board, Time::ZERO);
        node.tick(&mut ctx)
    }

    #[test]
    fn operators_match_typed_values() {
        let mut board = Blackboard::new();
        board.set(&VALUE, 10);

        for (op, expected, success) in [
            (CompareOp::Eq, 10, true),
            (CompareOp::Eq, 11, false),
            (CompareOp::Ne, 11, true),
            (CompareOp::Ne, 10, false),
            (CompareOp::Lt, 11, true),
            (CompareOp::Lt, 10, false),
            (CompareOp::Le, 10, true),
            (CompareOp::Gt, 9, true),
            (CompareOp::Gt, 10, false),
            (CompareOp::Ge, 10, true),
        ] {
            let mut node = Compare::<(), i32>::new("check", &VALUE, op, expected);
            assert_eq!(
                status(&mut node, &mut board),
                if success {
                    Status::Success
                } else {
                    Status::Failure
                },
                "{op:?} {expected}"
            );
        }
    }

    #[test]
    fn strings_compare_and_missing_key_fails() {
        let mut board = Blackboard::new();
        let mut node =
            Compare::<(), String>::new("target", &TEXT, CompareOp::Eq, String::from("goblin"));
        assert_eq!(status(&mut node, &mut board), Status::Failure);

        board.set(&TEXT, String::from("goblin"));
        assert_eq!(status(&mut node, &mut board), Status::Success);
    }

    #[test]
    fn exposes_metadata_and_kind() {
        let node = Compare::<(), i32>::new("hp", &VALUE, CompareOp::Lt, 5);
        assert_eq!(node.name(), "hp");
        assert_eq!(node.kind(), Kind::Compare);
        assert_eq!(node.op(), CompareOp::Lt);
        assert_eq!(node.expected(), &5);
        assert_eq!(node.key().name(), VALUE.name());
        assert_eq!(CompareOp::from_name("lt"), Some(CompareOp::Lt));
        assert_eq!(CompareOp::from_name("<="), Some(CompareOp::Le));
        assert_eq!(CompareOp::from_name("??"), None);
        assert_eq!(CompareOp::Ge.as_str(), "ge");
    }
}
