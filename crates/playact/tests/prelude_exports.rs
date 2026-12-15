//! Ensures newer public runtime types are reachable through the prelude.

#![cfg(all(
    feature = "std",
    feature = "blackboard-serde",
    feature = "trace-record"
))]

use core::mem::size_of;

use playact::prelude::*;

#[test]
fn prelude_exports_runtime_extensions() {
    let _ = size_of::<ParallelRunner>();
    let _ = size_of::<AsyncStatsTracer>();
    let _ = size_of::<AsyncStatsHandle>();
    let _ = size_of::<WakeSignal>();
    let _ = size_of::<WakeDriver>();
    let _ = size_of::<WakeOutcome>();
    let _ = size_of::<SharedReadGuard<'static>>();
    let _ = size_of::<SharedWriteGuard<'static>>();
    let _ = size_of::<Checkpoint>();
    let _ = size_of::<CheckpointError>();
    let _ = size_of::<Scenario<u32>>();
    let _ = size_of::<ReplayMismatch>();
}
