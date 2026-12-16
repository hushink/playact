//! Node status: the only control-flow communication protocol in the behavior tree.

use core::fmt;

/// The result of a single tick of a node.
///
/// `Success` / `Failure` / `Running` / `Skipped` is the protocol between control
/// nodes and execution nodes: composites orchestrate control flow solely from
/// it and do not care about the concrete business logic.
///
/// `Skipped` means the node produced neither `Success` nor `Failure`, for
/// example because a precondition skipped it. It is neither a success nor a
/// failure; composites decide how it propagates. A `while_true` precondition can
/// also abort a `Running` child and return `Skipped`. `Idle` is a lifecycle
/// state (a node has not been started or has been halted), not a tick return
/// value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[cfg_attr(
    feature = "trace-serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum Status {
    /// This execution completed successfully.
    Success,
    /// This execution completed with failure.
    Failure,
    /// Not finished; continue on the next tick. The node should keep whatever
    /// internal state it needs.
    Running,
    /// The node was skipped without running (for example a failed precondition).
    Skipped,
}

impl Status {
    /// Convert a boolean into a status: `true` → `Success`, `false` → `Failure`.
    #[must_use]
    pub const fn from_bool(ok: bool) -> Self {
        if ok { Self::Success } else { Self::Failure }
    }

    /// Whether this is a success.
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Success)
    }

    /// Whether this is a failure.
    #[must_use]
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::Failure)
    }

    /// Whether this is still running.
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(self, Self::Running)
    }

    /// Whether the node was skipped.
    #[must_use]
    pub const fn is_skipped(self) -> bool {
        matches!(self, Self::Skipped)
    }

    /// Whether the node actually completed with success or failure.
    ///
    /// `Skipped` is not completed: the node did not execute.
    #[must_use]
    pub const fn is_completed(self) -> bool {
        matches!(self, Self::Success | Self::Failure)
    }

    /// Whether this tick has ended (success, failure, or skipped).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !self.is_running()
    }
}

impl From<bool> for Status {
    fn from(value: bool) -> Self {
        Self::from_bool(value)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Success => "Success",
            Self::Failure => "Failure",
            Self::Running => "Running",
            Self::Skipped => "Skipped",
        })
    }
}

pub(crate) fn status_to_state_byte(status: Status) -> u8 {
    match status {
        Status::Success => 0,
        Status::Failure => 1,
        Status::Running => 2,
        Status::Skipped => 3,
    }
}

pub(crate) fn status_from_state_byte(value: u8) -> Option<Status> {
    match value {
        0 => Some(Status::Success),
        1 => Some(Status::Failure),
        2 => Some(Status::Running),
        3 => Some(Status::Skipped),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bool_conversion() {
        assert_eq!(Status::from_bool(true), Status::Success);
        assert_eq!(Status::from_bool(false), Status::Failure);
        assert_eq!(Status::from(true), Status::Success);
    }

    #[test]
    fn predicates() {
        assert!(Status::Success.is_success());
        assert!(Status::Success.is_terminal());
        assert!(Status::Failure.is_failure());
        assert!(Status::Running.is_running());
        assert!(!Status::Running.is_terminal());
    }

    #[test]
    fn skipped_predicates() {
        assert!(Status::Skipped.is_skipped());
        assert!(!Status::Skipped.is_completed());
        assert!(Status::Skipped.is_terminal());
        assert!(Status::Success.is_completed());
        assert!(Status::Failure.is_completed());
        assert!(!Status::Running.is_completed());
    }
}
