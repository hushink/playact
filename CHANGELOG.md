# Changelog

All notable changes to `playact` are documented here. The project follows
pre-1.0 semantic versioning: while the major version is `0`, minor releases may
contain breaking changes, and patch releases contain fixes and compatible
additions. Release automation (`release-plz`) also prepares crate changelogs on
release branches.

## [Unreleased]

### Added

- **Configuration expressiveness**
  - `Compare` node (`compare` config type, `NodeRegistry::compare_key`,
    builder `.compare`) for typed blackboard comparisons.
  - Zero-dependency expression engine (`playact::expr`) with static type
    checking and config nodes `expr_condition`, `expr_guard`, `expr_while`,
    `expr_wait_until`, `expr_if_then_else`; register typed keys with
    `NodeRegistry::expr_key`.
  - `NodeRegistry::key_alias` for short configuration key names, resolved
    across switch/set-value/compare/event/scoped/contract/expression keys.
  - Scoped-subtree port remapping (`ScopedSubtree::input_mapped`,
    `output_mapped`, config `input_mappings`/`output_mappings`) and
    `subtree` config nodes with scoped port passing.
- **Events and blackboard**
  - Blackboard change listeners (`Blackboard::on_change`, `remove_listener`),
    per-key versions (`key_version`), `entries()` snapshots, and
    `register_debug`.
  - Broadcast event channel (`BroadcastEventKey`, `EventSubscription`,
    `WaitForBroadcastEvent`, config `wait_for_broadcast_event`) with multiple
    independent subscribers.
  - `OnChange` decorator (config `on_change`) that aborts a running child when
    a watched key changes.
  - Scheduled services with interval and initial delay
    (`add_service_scheduled`, `add_service_with_interval`, config
    `service_timings`).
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
    `Scenario`, and related types.
  - Standalone `bench-compare/` harness compares Playact with `bonsai-bt` on
    matching reactive sequence/selector workloads; CI runs a `--quick` smoke.
  - Configuration and API guides document comparison/expression nodes,
    key aliases, subtree ports, observers, broadcast events, scheduling/wake,
    checkpoints, and scenario replay.

### Changed

- Blackboard hot path uses contiguous storage and reuses value boxes on
  overwrite, avoiding allocations when updating existing keys; `with_capacity`
  now preallocates.
- MSRV kept at Rust 1.95 (edition 2024); Rust 1.92 was evaluated and passes,
  but the project deliberately retains the more aggressive 1.95 floor.

### Security

- Inherited from the security-audit branch: signed snapshots, snapshot error
  rollback, path/symlink confinement for CLI writes, bounded remote/inspector
  inputs.
