# Changelog

All notable changes to `playact` are documented here. The project follows
pre-1.0 semantic versioning: while the major version is `0`, minor releases may
contain breaking changes, and patch releases contain fixes and compatible
additions. Release automation (`release-plz`) also prepares crate changelogs on
release branches.

## [Unreleased]

### Added

- **`Status::Skipped` and BehaviorTree.CPP 4.x preconditions**
  - `Status` gains `Skipped` and is now `#[non_exhaustive]`; `is_skipped()` and
    `is_completed()` added, `is_terminal()` now covers every non-`Running`
    status, and `Status::Idle` is intentionally absent.
  - Skip-neutral semantics across composites (`Sequence`, `ReactiveSequence`,
    `Selector`, `ReactiveSelector`, random/weighted selectors and sequences,
    `Parallel`, `MemParallel`, `After`, `Race`), decorators (`Inverter`,
    `AlwaysSucceed`/`AlwaysFail`, repeat/retry/until/while/backoff, `RunOnce`,
    `Limiter`, `Throttle`, `CooldownTrigger`, `EntryAction`, `StatusMap`), and
    async nodes (`AsyncAction`, `AsyncSequence`, `AsyncFallback`,
    `AsyncParallel`, `AsyncRace`, `AsyncTimeout`).
  - `Preconditions`, `PreconditionedNode`, builder methods `precondition`,
    `failure_if`, `success_if`, `skip_if`, `while_true`, `only_if`, `on_start`;
    order is `failure_if → success_if → skip_if → while_true → only_if → on_start`,
    with `while_true` aborting running children via `AbortReason::Precondition`.
  - Config `preconditioned` node (inline expressions or registered predicates /
    `on_start` actions), `status_map.skipped` and `StatusSpec::Skipped`,
    `Builder::status_map_with_skipped`.
  - `bt!` keywords `precondition`, `failure_if`, `success_if`, `skip_if`,
    `while_true`, `only_if`, `on_start`.
  - `StatsTracer` records skipped counts (`NodeStats::skipped`) and exports
    `playact_node_skipped_total`; inspector shows skipped nodes and counts.
  - Configured `on_start` hook nodes emit trace events under
    `trace::PRECONDITION_HOOK_PATH_INDEX`.
  - `Guard`, `While`, and `Condition` keep their existing `Failure` semantics.

### Changed

- Snapshot state encodings for `Sequence`, `Selector`, `After`,
  `RandomSequence`, `WeightedRandomSequence`, and async composites/race changed
  to track skipped children; `SNAPSHOT_VERSION` and `NODE_ID_SNAPSHOT_VERSION`
  were bumped to `2` and 0.5 snapshots are rejected with `UnsupportedVersion`.
  `PreconditionedNode` snapshots include wrapper activation state and require the
  same wrapper structure to restore.

### Fixed

- Reset `Repeat`, `Retry`, and `RetryBackoff` progress counters when a skipped
  child ends a partially completed activation.
- Re-evaluate `while_true` while a precondition `on_start` hook is retrying and
  abort the hook with `Skipped` when the condition turns false.
- Trace configured `on_start` node hooks through the hook trace path instead of
  ticking them invisibly.

## [0.5.0](https://github.com/hushink/playact/compare/playact-v0.4.0...playact-v0.5.0) - 2026-12-15

### Added

- **Configuration expressiveness**
  - `Compare` node (`compare` config type, `NodeRegistry::compare_key`,
    builder `.compare`) for typed blackboard comparisons.
  - `CompareKeys` node for comparing two typed blackboard keys, with config
    `compare_keys` registration through `compare_key`.
  - Zero-dependency expression engine (`playact::expr`) with static type
    checking and config nodes `expr_condition`, `expr_guard`, `expr_while`,
    `expr_wait_until`, `expr_if_then_else`, and `expr_set_value`; register
    typed keys with `NodeRegistry::expr_key`. `ExprSetValue` writes expression
    results back to typed keys (with checked numeric conversions and an atomic
    shared-board read-modify-write). Builder helpers `expr_condition`,
    `expr_wait_until`, `expr_guard`, `expr_while_do`, `expr_if_then_else`, and
    `expr_set_value` mirror the config nodes.
  - `NodeRegistry::key_alias` for short configuration key names, resolved
    across switch/set-value/compare/event/scoped/contract/expression keys.
  - Scoped-subtree port remapping (`ScopedSubtree::input_mapped`,
    `output_mapped`, config `input_mappings`/`output_mappings`) and
    `subtree` config nodes with scoped port passing.
- **Events and blackboard**
  - Blackboard change listeners (`Blackboard::on_change`, `remove_listener`),
    per-key versions (`key_version`), `entries()` snapshots, and
    `register_debug`. Blackboard mutations now notify the wake notifier.
  - Broadcast event channel (`BroadcastEventKey`, `EventSubscription`,
    `WaitForBroadcastEvent`, config `wait_for_broadcast_event`) with multiple
    independent subscribers.
  - `OnChange` decorator (config `on_change`) that aborts a running child when
    a watched key changes.
  - Declarative event leaves `EmitEvent` / `PublishBroadcastEvent` (`emit_event`
    / `publish_broadcast_event` config and builder/macro entries).
  - `WaitForKeyChange` leaf driven by key versions and wake hints.
  - Scheduled services with interval and initial delay
    (`add_service_scheduled`, `add_service_with_interval`, config
    `service_timings`).
- **Expanded node library**
  - Composites: `RandomSequence`, `WeightedRandomSequence`, and
    `SimpleParallel` (main child + optional background child).
  - Decorators: `OnConditionChange`, `OnEvent`, `OnBroadcastEvent`, `Delay`,
    `RetryBackoff` (exponential virtual-time backoff), and `RunOnce`.
  - Leaves: `Log` / `LogLevel`, constant status leaves `Succeed`, `Fail`,
    `AlwaysRunning`, `Noop`.
  - Utility AI: `UtilityCurve` (linear, quadratic, cubic, inverse quadratic,
    smoothstep) and per-branch weights on `UtilityChild`, plus config
    `curve`/`weight` fields on `utility_selector` branches.
  - `bt!` macro covers `compare`, `compare_keys`, event/expr/log/constant
    leaves, random sequences, batch-2 observers/decorators, and
    `simple_parallel`.
  - Batch 3 nodes: `After` (parallel children succeeding in child order),
    `EntryAction` / `ExitAction` hooks, `StatusMap` status remapping,
    `CooldownTrigger` (`Success`/`Failure`/`Any`) variants, `WaitForAnyEvent`,
    `EmitCommand` with `NodeRegistry::command_key`, and `ExprScript` /
    `CompiledScript` for ordered `key = expression;` scripts in one blackboard
    transaction. Async composites `AsyncSequence`, `AsyncFallback`, and
    `AsyncParallel` compose `AsyncTaskStarter`s and participate in snapshots.
  - Batch 4 enhancements: `NodeRegistry::async_task` and configuration nodes
    `async_sequence` / `async_fallback` / `async_parallel` with typed task
    params; `WaitForAnyBroadcastEvent`; closure-driven `EmitCommandWith`; and
    expression builtins `abs`, `min`, `max`, `clamp`, `floor`, `ceil`, `round`.
  - Async completion wake integration: `Blackboard::wake_notifier` /
    `Context::wake_notifier`, `AsyncTask::is_event_driven`,
    `ThreadTask::spawn_with_wake` / `spawn_in_with_wake`, and Tokio
    `spawn_with_wake` / `spawn_on_with_wake`; event-driven task wake hints flow
    through `AsyncAction` and async composites. Real-node `EntryAction` /
    `ExitAction` hooks now emit trace events using
    `trace::ENTRY_HOOK_PATH_INDEX` / `trace::EXIT_HOOK_PATH_INDEX`.
  - Script control flow: `if` / `else if` / `else` and `while` with step-budget
    enforcement (`CompiledScript::execute_with_budget`), plus parser property
    tests. Snapshot comparison helpers `TreeSnapshot::diff` /
    `NodeIdSnapshot::diff` return `TreeSnapshotDiff` / `NodeIdSnapshotDiff`.
  - Batch 7 runtime/tooling: `AsyncParallel::try_new` thresholds and
    `async_parallel_with_thresholds`, `AsyncRace`, `AsyncTimeout`,
    `OnAnyBroadcastEvent`, filtered blackboard listeners
    (`Blackboard::on_change_where` / `on_change_key`), `#[derive(BlackboardState)]`
    typed blackboard keys with `write_to` / `read_from`, and `bt!` unknown-node
    typo suggestions with richer child-count diagnostics.
- **Dynamicity, state, and replay**
  - `SubtreeSlot` caches inactive subtrees and snapshots its active key, state,
    and child state (built-in key codec plus `with_key_codec`).
  - `BehaviorTree::replace_subtree` replaces nodes by stable `NodeId` with
    abort/reset cleanup.
  - Public `snapshot::state` codec helpers; `Action`/`TryAction`/`AsyncAction`
    `with_state` hooks for closure state.
  - `Checkpoint` / `checkpoint` APIs combine tree snapshots and blackboard
    codecs atomically.
  - `Scenario` input recording, checked replay, trace capture, and JSON
    serialization; `ReplayMismatch`.
- **Wake hints and deterministic randomness**
  - `WakeHint` on `BehaviorTree::wake_hint()` so `Wait` and event waits do not
    require per-frame polling; `WakeSignal` and blackboard wake notifier hook
    event pushes into driver wakeups.
  - `BehaviorTree::reseed` / `with_seed`, `Node::reseed`, and
    `random::derive_seed` for unified RNG injection and per-instance seeds.
- **Scheduling and parallelism**
  - `TickSchedule` / `TickScheduler` for LOD and staggered multi-tree ticking.
  - `ParallelRunner` / `tick_many` for parallel ticking of independent trees.
- **Observability**
  - Service and scoped-subtree nodes now emit trace events
    (`trace::SERVICE_PATH_PREFIX` marks service paths).
  - Inspector shows blackboard contents and per-node parameter details.
  - `StatsTracer` aggregates statistics by `NodeId` (`nodes_by_id`).
  - `SampledTracer` wrapper for tracer sampling.
  - `AsyncStatsTracer` / `AsyncStatsHandle` aggregate statistics on a
    background worker with a bounded queue, dropped-event counter, and flush.
- **Async task snapshots and drivers**
  - `AsyncTask::save_state` / `load_state` hooks let `AsyncAction` snapshots
    preserve in-flight task progress across tree snapshots/restores.
  - `WakeDriver` / `WakeOutcome` build an event/timer-driven wait loop on top
    of `WakeHint` and `WakeSignal` without losing notifications between ticks.
  - Builder `action_with_state`, `try_action_with_state`, and
    `async_action_with_state` expose closure state hooks directly.
- **API consistency and tooling**
  - Builder `.switch`, `.switch_with_default`, `.contract`, `.identified`.
  - `bt!` macro covers the remaining built-in nodes.
  - `#[derive(BtNode)]` reports missing inherent methods at compile time.
  - CLI `run` (headless virtual-clock ticking) and `replay` (trace comparison).
  - Prelude re-exports `ParallelRunner`, `tick_many`, `AsyncStatsTracer`,
    `AsyncStatsHandle`, `WakeSignal`/`WakeDriver`/`WakeOutcome`, `Checkpoint`,
    `Scenario`, and related types, plus the newly added node and utility types.
  - Standalone `bench-compare/` harness compares Playact with `bonsai-bt` on
    matching reactive sequence/selector workloads; CI runs a `--quick` smoke.
  - Configuration and API guides document comparison/expression nodes,
    key aliases, subtree ports, observers, broadcast events, scheduling/wake,
    checkpoints, and scenario replay.

### Changed

- **Breaking: `SharedBlackboard` no longer holds a lock for the whole tick.**
  It now wraps `Arc<RwLock<Blackboard>>`; nodes running on a shared board must
  use the new `Context::with_blackboard(|board| ...)` (shared read lock) and
  `Context::with_blackboard_mut(|board| ...)` (exclusive write transaction)
  closures. Raw `ctx.blackboard()` / `ctx.blackboard_ref()` remain the
  lock-free local-board fast path and panic in shared mode. Read closures run
  concurrently, write closures are atomic per call, and reentrant access to the
  same board panics instead of deadlocking. Built-in nodes, events, scoped
  subtrees, contracts, `SubtreeSlot`, config expressions, services, and abort
  paths were migrated. `SharedBlackboard::tick`/`abort` no longer take the board
  lock around the tick; `BehaviorTree::tick_with_shared_blackboard` /
  `abort_with_shared_blackboard` were added, `lock`/`try_lock` now return
  `SharedWriteGuard`, and `read_lock`/`try_read_lock` return `SharedReadGuard`.
- **Breaking: blackboard values and listeners are now `Send + Sync`.** `Key<T>`
  and `Blackboard` methods require `T: Send + Sync + 'static`, and
  `Blackboard::on_change` requires `FnMut(...) + Send + Sync`. This makes
  `Blackboard: Sync` for concurrent shared reads. Migration for custom nodes on
  a shared board: replace `ctx.blackboard()` / `ctx.blackboard_ref()` with
  `ctx.with_blackboard_mut` / `ctx.with_blackboard`, keep closures short, and do
  not tick children or re-enter the board inside a closure.
- Blackboard hot path uses contiguous storage and reuses value boxes on
  overwrite, avoiding allocations when updating existing keys; `with_capacity`
  now preallocates.
- Hot reload retries transient parse failures while a configuration file is
  being rewritten, avoiding intermittent errors during continuous writes.
- MSRV kept at Rust 1.95 (edition 2024); Rust 1.92 was evaluated and passes,
  but the project deliberately retains the more aggressive 1.95 floor.

### Security

- Inherited from the security-audit branch: signed snapshots, snapshot error
  rollback, path/symlink confinement for CLI writes, bounded remote/inspector
  inputs.

## [0.4.0](https://github.com/hushink/playact/compare/playact-v0.3.0...playact-v0.4.0) - 2026-12-09

### Added

- *(snapshot)* add restore_at to normalize absolute timestamps
- *(snapshot)* add application-signed snapshot wrapper

### Fixed

- *(engine)* roll back a failed snapshot restore
- *(snapshot)* tag tree snapshot root and service state with the kind
- *(snapshot)* tag ID-keyed state with the node kind
- *(persistence)* validate all blackboard values before writing
- *(inspector)* rate-limit peers and bound per-peer state
- *(security)* reject plaintext HTTP to non-loopback config hosts
- *(engine)* pool ThreadTask work on bounded workers
- *(engine)* wake ThreadTask cancellation waiters
- *(engine)* stop nested tree services when aborting a terminal root
- *(engine)* detect SharedBlackboard reentry instead of deadlocking
- *(security)* redact credentials and query tokens from remote-config errors
- *(security)* harden snapshots, hot reload, and CLI output
- *(security)* close remaining lifecycle and output-injection gaps
- *(security)* harden inspector, remote config, events, and CLI limits
- *(security)* harden untrusted input and lifecycle semantics
