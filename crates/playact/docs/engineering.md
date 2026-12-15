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

`SharedBlackboard::tick` currently holds one mutex for the whole tree tick.
This is a deliberate consequence of the node API: `Context::blackboard()`
returns `&mut Blackboard` and `Blackboard::get` returns references into stored
values, so per-key locking cannot be introduced while keeping those signatures
and `#![forbid(unsafe_code)]`.

Mitigations available today:

- Use `ParallelRunner` for independent trees with per-tree blackboards.
- Keep hot, parallel AI paths off a shared board; synchronize snapshots or
  command buffers between threads instead.

Removing the coarse lock would require a context-level board handle API
(guards instead of `&mut Blackboard`), planned as a breaking change for a
future minor release.

## Asynchronous and wake-driven driving

`BehaviorTree::wake_hint()` reports whether the last tick needs immediate
polling, an absolute timer deadline, or event wakeup. `Wait`,
`WaitForEvent`, and `WaitForBroadcastEvent` register their wait type; unknown
custom nodes that return `Running` conservatively force polling. `WakeSignal`
can be installed on the blackboard so event publishes notify a blocking or
async driver. This lets timer/event-driven trees avoid per-frame polling
without changing the synchronous `Node::tick` contract.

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
composite, blackboard, build, and describe paths. Comparing against other
engines (BehaviorTree.CPP, py_trees, Behavior3) requires a separate workspace
to avoid adding dependencies to the core; the plan is to pin each engine,
run the same workloads (flat sequence, reactive preemption, parallel, weighted
selection, blackboard read/write), report ns/tick and allocations, and record
hardware details.

CI enforces deterministic structural performance gates today:

- `tests/blackboard_alloc.rs` asserts overwrites reuse storage without
  allocation and `with_capacity` preallocates.
- `tests/tick_alloc.rs` asserts a tree tick without a tracer performs zero
  allocations.
- CI builds and runs the microbenchmark suite so harness regressions fail the
  build.

Absolute latency thresholds are intentionally not enforced on shared hosted
runners because of hardware variance; a self-hosted runner with a stored
baseline is the recommended place for numeric regression budgets.
