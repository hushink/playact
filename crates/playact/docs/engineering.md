# Engineering notes and assessments

[简体中文](engineering.zh-CN.md)

This document records versioning/stability expectations, MSRV policy, and
engineering assessments that do not fit in the user guide.

## Versioning and stability

- The project uses pre-1.0 semantic versioning (`0.x`): minor releases may
  contain breaking changes, patch releases are reserved for fixes and
  compatible additions. Breaking changes must be called out in the changelog.
- Feature flags keep the core small: `playact` with default features has zero
  third-party dependencies and builds on `no_std + alloc` without `std`.
- Serialized formats are versioned and checked on load: `TreeSpec` has a
  top-level `version` plus `ConfigMigrator`; `TreeSnapshot`,
  `NodeIdSnapshot`, and blackboard payloads carry explicit version numbers;
  signed snapshots wrap the exact payload bytes.
- `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, and clippy with
  `-D warnings` are part of CI on every supported platform.
- MSRV policy: the workspace `rust-version` is 1.95, intentionally kept
  aggressive (close to current stable) so the codebase can use edition 2024,
  let-chains, and recent standard-library APIs without compatibility shims.
  Raising it is treated as a minor-release note, not a silent change; CI pins
  the MSRV toolchain so changes are visible.

## MSRV evaluation

The workspace was checked against Rust 1.92 with the locked dependency set and
compiles, but the project deliberately keeps **Rust 1.95** as its MSRV. The
more aggressive floor avoids carrying compatibility shims and allows newer
language/library features; projects on older toolchains should pin a Playact
release that matches their toolchain. Dependency updates may still raise the
practical minimum; CI pins the MSRV toolchain so such changes fail visibly.

## Shared blackboard concurrency

`SharedBlackboard` wraps `Arc<RwLock<Blackboard>>`. A tree tick no longer holds
the board lock for the whole tick. Instead, local boards keep the lock-free
`&mut Blackboard` fast path (`ctx.blackboard()` / `ctx.blackboard_ref()`), while
shared boards require node access through `ctx.with_blackboard` (shared read
lock) and `ctx.with_blackboard_mut` (exclusive write lock). Lock duration is the
closure duration, so non-board work and read closures from multiple trees run
concurrently; write closures serialize as atomic multi-key transactions. Raw
`ctx.blackboard()` / `ctx.blackboard_ref()` panic in shared mode instead of
silently bypassing the lock.

Trade-offs of this design:

- The shared lock is still board-wide (not per-key), so writers to unrelated
  keys serialize; it targets long-tick and read-heavy overlap rather than
  fully sharded write scaling.
- Blackboard values must be `Send + Sync` (and listeners `Send + Sync`) so
  `Blackboard` is `Sync` for concurrent readers; this is a breaking API change.
- Nodes must keep board closures short, never tick children inside them, and
  never re-enter the same shared board from an active closure or guard;
  reentrant access panics via a thread-local guard instead of deadlocking.
- Built-in blackboard nodes, events, scoped subtrees, contracts, `SubtreeSlot`,
  config expressions, services, and abort paths use the closure API. Custom
  node closures running on a shared board must migrate to it.
- `ParallelRunner` remains the choice for fully independent trees with separate
  blackboards; `SharedBlackboard::tick` can run trees concurrently without an
  outer whole-tick lock.

Impact and migration for custom nodes:

```rust
// Before (valid on local boards only; panics on SharedBlackboard):
let hp = ctx.blackboard_ref().get(&HP).copied().unwrap_or(0);
ctx.blackboard().set(&HP, hp - 10);

// After (works on both local and shared boards):
let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
ctx.with_blackboard_mut(|board| {
    board.set(&HP, (hp - 10).max(0));
});
```

`SharedBlackboard::read_lock` / `try_read_lock` return `SharedReadGuard`
(dereferencing to `Blackboard`); `lock` / `try_lock` return `SharedWriteGuard`
(dereferencing mutably). `BehaviorTree::tick_with_shared_blackboard` and
`abort_with_shared_blackboard` are the underlying entry points used by
`SharedBlackboard::tick` / `abort`. See the
[migration guide](migration.md) for the full checklist and guard examples.

## Engine / ECS integration assessment

The engine is already shaped for ECS integration: trees are plain values generic
over `W`, `tick` is synchronous, `CommandBuffer` separates decisions from world
mutation, `TickSchedule`/`TickScheduler` provide LOD and staggered updates, and
`ParallelRunner` ticks independent `(tree, world)` pairs. A full Bevy/Godot/
Unity plugin crate would couple the release cadence to an engine version and
encode one storage convention; the recommended path is to keep the generic
integration seam and add a thin dedicated integration crate only when a concrete
engine target is chosen.

## Asynchronous and wake-driven driving

`BehaviorTree::wake_hint()` reports whether the last tick needs immediate
polling, an absolute timer deadline, or event wakeup. `Wait`, `WaitUntil`,
`WaitForEvent`, `WaitForAnyEvent`, `WaitForBroadcastEvent`,
`WaitForAnyBroadcastEvent`, `WaitForKeyChange`, `Delay`, `RetryBackoff`, and
`AsyncTimeout` register timing/event hints as appropriate; unknown custom nodes
that return `Running` conservatively force polling.

`AsyncTask::is_event_driven()` lets a task opt out of forced polling:
`AsyncAction` and async composites call `Context::wake_on_event()` when all
still-running tasks are event-driven. `Context::wake_notifier()` exposes the
blackboard's installed notifier so `ThreadTask::spawn_with_wake` and
`TokioTask::spawn_with_wake` can wake `WakeSignal`/`WakeDriver` on completion.
Tasks returning `false` (the default) keep polling semantics.

`WakeSignal` can be installed on the blackboard so event publishes notify a
blocking or async driver. This lets timer/event-driven trees avoid per-frame
polling without changing the synchronous `Node::tick` contract. Entry/exit hook
nodes built from real nodes emit trace events with
`trace::ENTRY_HOOK_PATH_INDEX` / `trace::EXIT_HOOK_PATH_INDEX` so their paths do
not collide with the wrapped child; configured `PreconditionedNode` `on_start`
hooks similarly use `trace::PRECONDITION_HOOK_PATH_INDEX`.

## Observability notes

- `StatsTracer` keeps both path-keyed and `NodeId`-aggregated statistics, so
  hot reloads that move nodes still aggregate by stable identity.
- `SampledTracer` forwards every Nth event for low-overhead logging;
  sampling can drop `Enter`/`Exit` pairs, so it is intended for coarse tracing
  rather than precise timing.
- `AsyncStatsTracer` sends owned events through a bounded channel to a
  background worker; `AsyncStatsHandle::flush` drains queued events before a
  snapshot and `dropped_events` reports overflow.
- Service and scoped-subtree traces use `trace::SERVICE_PATH_PREFIX` followed
  by the service index. Scoped subtrees keep the parent node's path prefix.

## LSP / editor extension assessment

Building a full LSP or graphical editor is high cost for the current team
size: it requires an AST, incremental diagnostics, bidirectional config
formatting, and a rendering layer, while the repository already ships JSON
Schema generation (`NodeRegistry::json_schema`), Markdown catalogs, and CLI
lint/fmt/graph/diff/run/replay. Recommendation: keep JSON Schema + CLI as the
primary editor integration and revisit an LSP only after the deferred
format/editor interoperability work (Groot2/Behavior3 formats, live
debugging) is prioritized.

## FFI / multi-language binding assessment

A C ABI exposes an engine generic over `W`; a usable binding needs an opaque
world/command protocol, error mapping, and snapshot ownership rules. The
maintenance cost (ABI stability, per-language wrappers, CI matrices) is high
relative to demand. Recommendation: defer until there is concrete engine
integration demand; prefer a thin C ABI over config-driven trees plus command
callbacks rather than exposing the full generic Rust API.

## Benchmark comparison and performance gates

`benches/engine.rs` provides zero-dependency microbenchmarks for tick,
composite, blackboard, build, and describe paths. `bench-compare/` is a
standalone workspace (excluded from the main workspace so the core keeps zero
dependencies) that runs identical reactive sequence/selector workloads against
`bonsai-bt 0.14.0`, prints ns/tick and the Playact/bonsai-bt ratio, and supports
`--quick` for CI smoke runs. Comparing against BehaviorTree.CPP, py_trees, or
Behavior3 would require separate toolchain-specific harnesses; the current
harness is a reproducible Rust-to-Rust reference, not a cross-language claim.

CI enforces deterministic structural performance gates today:

- `tests/blackboard_alloc.rs` asserts overwrites reuse storage without
  allocation and `with_capacity` preallocates.
- `tests/tick_alloc.rs` asserts a tree tick without a tracer performs zero
  allocations.
- CI builds and runs the microbenchmark suite and the cross-engine comparison
  smoke so harness regressions fail the build.

Absolute latency thresholds are intentionally not enforced on shared hosted
runners because of hardware variance; a self-hosted runner with a stored
baseline is the recommended place for numeric regression budgets.
