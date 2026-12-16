# playact

**A type-safe, extensible behavior-tree engine for game AI and automation.**

English | [简体中文](README.zh-CN.md)

[![Crates.io](https://img.shields.io/crates/v/playact.svg)](https://crates.io/crates/playact)
[![Docs.rs](https://img.shields.io/docsrs/playact)](https://docs.rs/playact)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue)](Cargo.toml)
[![CI](https://github.com/hushink/playact/actions/workflows/ci.yml/badge.svg)](https://github.com/hushink/playact/actions/workflows/ci.yml)

`playact` is a behavior-tree **engine library**, not a game framework. It knows
only `Status`, `Node`, `Context<W>`, `Blackboard`, `Time`, and `Tracer`. Your
world, commands, and configuration parameter types stay on your side of the
boundary.

> [!IMPORTANT]
> The engine defines no business types. `W` (world), `C` (command), and `P`
> (config parameters) are supplied by the application. The public API never
> exposes `Any` or string-keyed blackboard lookups.

## Quick start

Add the crate:

```toml
[dependencies]
playact = "0.5"
```

Build a tree, tick it, and print the result:

```rust
use playact::prelude::*;

fn main() -> Result<(), BuildError> {
    let mut tree = BehaviorTreeBuilder::<()>::new("demo")
        .reactive_selector(|b| {
            b.sequence(|b| {
                b.condition("ready", |_| true)
                    .action("work", |_| Status::Success)
            })
            .action("idle", |_| Status::Running)
        })
        .build()?;

    let mut world = ();
    let status = tree.tick(&mut world, Time::ZERO);
    println!("{status:?}");
    assert_eq!(status, Status::Success);
    Ok(())
}
```

Expected output:

```text
Success
```

Enable optional integrations only when needed:

```toml
[dependencies]
playact = { version = "0.5", features = ["config", "hot-reload", "macros"] }
```

Use `default-features = false` for the `no_std + alloc` core. MSRV is **Rust
1.95** (edition 2024). See [Feature flags](#feature-flags) for the full matrix.

More documentation: [onboarding guide](crates/playact/docs/guide.md) ·
[API guide](crates/playact/docs/api.md) ·
[configuration reference](crates/playact/docs/config.md) ·
[migration guide](crates/playact/docs/migration.md) (breaking changes and
shared-blackboard upgrades) · [engineering notes](crates/playact/docs/engineering.md).

## Highlights

- **One node contract.** Every node implements `tick(&mut Context<W>) -> Status`;
  control nodes orchestrate and leaves perform work. Arbitrary nesting,
  replacement, and reuse come for free.
- **Type-safe state.** Typed `Key<T>` blackboard slots and build-time
  deserialized configuration parameters. No public `Any` or string lookup.
- **Compile-time tree shape.** The typestate builder rejects invalid root and
  decorator child counts before the program runs.
- **Predictable, interruptible ticks.** No sleeping, async runtime, or hidden
  threads inside `tick`; long work returns `Running`, and a shared step budget
  bounds loop-heavy nodes. Preempted subtrees receive `abort` for cleanup and
  then `reset`.
- **Optional integrations.** Config formats, hot reload, remote config, Tokio
  tasks, tracing, snapshots, shared blackboards, an HTML inspector, and a
  proc-macro DSL.
- **Portable core.** The default `std` build has zero third-party dependencies;
  disabling default features gives a `no_std + alloc` core.

## Feature overview

| Area | Included |
|---|---|
| Core | `Status` (`Success`/`Failure`/`Running`/`Skipped`), `Node`, `NodeId`, `Context`, typed `Blackboard`, `Time`, `Kind`, `Preconditions` |
| Composites | `Sequence`, `ReactiveSequence`, `Selector`, `ReactiveSelector`, `RandomSelector`, `WeightedRandomSelector`, `RandomSequence`, `WeightedRandomSequence`, `UtilitySelector` (curves/weights), `Parallel`, `MemParallel`, `Race`, `After`, `SimpleParallel`, `IfThenElse`, `Switch`, `Compare`, `CompareKeys` |
| Decorators | `Inverter`, `AlwaysSucceed`, `AlwaysFail`, `Repeat`, `Retry`, `RetryBackoff`, `UntilSuccess`, `UntilFailure`, `While`, `Probability`, `Cooldown` (`Success`/`Failure`/`Any` trigger), `EntryAction`, `ExitAction`, `StatusMap`, `PreconditionedNode` (BehaviorTree.CPP 4.x preconditions), `Timeout`, `Limiter`, `Throttle`, `Guard`, `OnChange`, `OnConditionChange`, `OnEvent`, `OnBroadcastEvent`, `OnAnyBroadcastEvent`, `Delay`, `RunOnce` |
| Leaves | `Action`, `Condition`, `Wait`, `WaitUntil`, `WaitForEvent`, `WaitForAnyEvent`, `WaitForBroadcastEvent`, `WaitForAnyBroadcastEvent`, `WaitForKeyChange`, `EmitEvent`, `EmitCommand`, `EmitCommandWith`, `PublishBroadcastEvent`, `SetValue`, `ExprSetValue`, `ExprScript`, `TryAction`, `AsyncAction`, `Log`, `Succeed`, `Fail`, `AlwaysRunning`, `Noop` |
| Composition | Typestate builder, `SubtreeFactory`, `SubtreeSlot`, `SubtreeContract`, `ScopedSubtree` with port remapping, nested `BehaviorTree`, scheduled services |
| Events & state | Blackboard change listeners (with key/predicate filtering) and versions, broadcast event channels, typed event/command leaves, `OnChange`/`OnConditionChange`/`OnAnyBroadcastEvent`, inline expression engine with writes and scripts, checkpoints, snapshot diffs, scenarios |
| Observability | `Tracer`, `MultiTracer`, `StatsTracer` (path and `NodeId`), `SampledTracer`, `AsyncStatsTracer`, Prometheus text export, live status tree, error events, `last_status`, ASCII/DOT/Mermaid `describe`, structural `TreeDiff`, HTML inspector |
| Persistence | Versioned structural and ID-keyed node snapshots, closure/task state hooks, atomic checkpoints, opt-in typed blackboard serialization |
| Runtime control | `WakeHint`/`WakeSignal`/`WakeDriver` event-driven ticking, deterministic reseeding, `TickSchedule`/`TickScheduler` LOD scheduling, `ParallelRunner` parallel independent trees |
| Shared state | `SharedBlackboard` across trees and threads; `ParallelRunner` for independent trees |
| Configuration | `TreeSpec` + `NodeRegistry`, JSON/TOML/YAML/RON, typed params, includes, key aliases, declarative comparisons/expressions (with numeric builtins), async task registration, subtree ports, application-supplied and declarative version migrations, registry-aware JSON Schema with descriptions, params, and key values, Markdown node catalogs, validation, hot reload, remote loading |
| Async | Runtime-agnostic `AsyncTask`, `AsyncSequence`/`AsyncFallback`/`AsyncParallel` (thresholds)/`AsyncRace`/`AsyncTimeout`, `ThreadTask`, optional `TokioTask`, in-flight task state snapshots, event-driven completion wakeups |
| Portability | `no_std + alloc` core; optional integrations gated by features |
| Developer experience | `bt!` DSL covering all built-in nodes with typo suggestions, `BtNode` and `BlackboardState` derives with compile-time checks, runnable examples, CLI `run`/`replay` tooling, benchmarks, deterministic performance gates and stress tests |

## Workspace layout

| Path | Purpose |
|---|---|
| [`crates/playact`](crates/playact) | The engine library: nodes, builder, blackboard, config, reload, async adapters, snapshots. See the [crate guide](crates/playact/README.md) |
| [`crates/playact-cli`](crates/playact-cli) | Configuration CLI: lint, format, convert, bundle, graph, diff, migrate, run, replay. See the [CLI README](crates/playact-cli/README.md) |
| [`crates/playact-macros`](crates/playact-macros) | `bt!` proc-macro DSL and `BtNode` derive. See the [macros README](crates/playact-macros/README.md) |
| [`crates/playact/examples`](crates/playact/examples) | Runnable onboarding, combat, config, reload, inspector, and save/load examples |
| [`crates/playact/tests`](crates/playact/tests) | Public-API, parser-boundary, and deterministic stress tests |
| [`crates/playact/benches`](crates/playact/benches) | Dependency-free microbenchmarks |

## Examples

```text
cargo run -p playact --example first_tree
cargo run -p playact --example skip_and_guard
cargo run -p playact --example battle_ai
cargo run -p playact --example battle_ai_config --features config
cargo run -p playact --example battle_ai_showcase --features hot-reload
cargo run -p playact --example live_inspector --features inspector
cargo run -p playact --example reload_audit --features hot-reload,inspector,diff-serde
cargo run -p playact --example save_game --features blackboard-serde,snapshot-serde
cargo run -p playact --example schema_export --features config,schema
cargo run -p playact --example config_migration --features config
cargo run -p playact --example config_lint --features config,schema,toml,yaml,ron -- crates/playact/examples/battle_ai.json
```

- `first_tree`: the smallest complete tree from the onboarding guide: a
  ReactiveSelector that heals, attacks, then idles.
- `skip_and_guard`: compares `Status::Skipped` with `Guard`, `While`,
  `Condition`, `only_if`, `while_true`, `on_start`, and `StatusMap` remapping.
- `battle_ai`: deterministic 1D duel between a player and three goblins.
  Demonstrates ReactiveSelector interrupts, Cooldown, Timeout, Inverter, Tracer,
  abort cleanup, and CommandBuffer/Executor separation.
- `battle_ai_config`: the same ideas driven by JSON configuration, typed
  parameters, and custom node factories.
- `battle_ai_showcase`: fully config-driven AI using services,
  `utility_selector`, `guard`, `try_action`, events, config-level
  `scoped`/`contract` boundaries, state-preserving hot reload, and structural
  reload diffs.
- `live_inspector`: a small demo tree served at `http://127.0.0.1:7878/` with
  live statuses, timings, `/metrics`, and `/tree` endpoints.
- `reload_audit`: nested include hot reload with state preservation, revision and
  timestamp history, `/status.json`, and incremental `/diffs.json?since=`. Set
  `PLAYACT_AUDIT_SERVE=1` to keep the inspector running while you edit the config.
- `save_game`: persists a stateful tree and typed blackboard to JSON, rebuilds
  the tree, restores both, and verifies that progress resumes without re-running
  a completed step.
- `schema_export`: writes a registry-aware JSON Schema for editor completion of
  action, condition, predicate, key, custom, and subtree names, with optional
  descriptions, derived parameter schemas, typed key values, and a Markdown node
  catalog.
- `config_migration`: registers a v0 -> v1 migration, upgrades a root document
  and its include, builds the migrated tree, and ticks it through completion.
- `config_lint`: validates JSON, TOML, YAML, or RON configurations against the
  registry schema and then builds them, reporting field paths, accepting
  multiple files, and emitting a JSON report with `--json`. Exits nonzero when
  any file is invalid.

## CLI

The workspace includes `playact-cli` (binary `playact`, not published) for
configuration work:

```text
cargo run -p playact-cli -- lint --schema schema.json config/*.toml
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- fmt --recursive config/root.json
cargo run -p playact-cli -- convert --recursive --format yaml config/root.json dist/config
cargo run -p playact-cli -- migrate --manifest migrations.json config/root.json
```

See the [CLI README](crates/playact-cli/README.md)
([中文](crates/playact-cli/README.zh-CN.md)) for all commands, schema and
catalog generation, migration manifests, and the atomic-write and validation
guarantees.

## Feature flags

| Feature | Enables |
|---|---|
| default | `std`; pure standard library, zero third-party dependencies |
| `std` | Standard-library integrations; disabling it switches the core to `no_std + alloc` |
| `config` | `TreeSpec`, `NodeRegistry`, JSON parsing, typed parameters, includes, version migrations (requires `std`) |
| `schema` | JSON Schema generation for `TreeSpec` and a populated `NodeRegistry`, with optional descriptions, params schemas, key value schemas, and Markdown node catalogs (requires `config`) |
| `blackboard-serde` | Opt-in typed blackboard serialization (requires `std`) |
| `snapshot-serde` | `TreeSnapshot` / `NodeIdSnapshot` JSON serialization (requires `std`) |
| `trace-record` | Owned trace recording and replay comparison (requires `std`) |
| `trace-serde` | `TraceRecorder` JSON export/import (requires `trace-record`) |
| `test-util` | Deterministic `TestDriver` with virtual time (requires `std` and `trace-record`) |
| `inspector` | Self-contained HTML report and zero-dependency debug HTTP server (requires `std`) |
| `diff-serde` | `TreeDiff` and `DiffHistory` JSON serialization and parsing (requires `std`) |
| `toml` | TOML parser |
| `yaml` | YAML parser (`serde_yaml_ng`) |
| `ron` | RON parser |
| `tracing` | `TracingTracer` |
| `hot-reload` | `TreeWatcher` with file watching |
| `remote-config` | `RemoteTreeLoader` over HTTP |
| `tokio` | `TokioTask` adapter |
| `macros` | `playact-macros` `bt!` DSL and `BtNode` derive |
| `full` | All of the above |

Check the embedded core:

```text
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

## Documentation

- [Onboarding guide](crates/playact/docs/guide.md)
  ([中文](crates/playact/docs/guide.zh-CN.md))
- [Crate guide and semantics](crates/playact/README.md)
  ([中文](crates/playact/README.zh-CN.md))
- [API reference](crates/playact/docs/api.md)
  ([中文](crates/playact/docs/api.zh-CN.md))
- [Configuration reference](crates/playact/docs/config.md)
  ([中文](crates/playact/docs/config.zh-CN.md))
- [docs.rs API documentation](https://docs.rs/playact)
- [Security policy](SECURITY.md)

## Development

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --all-features --examples
cargo bench -p playact
cargo doc --workspace --all-features --no-deps
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

See the [crate guide](crates/playact/README.md#testing-and-benchmarks) for the
test and benchmark layout. CI runs these checks on stable and MSRV 1.95 across
Linux, Windows, and macOS, plus the embedded `no_std` target and individual feature
combinations.

## License

Apache-2.0. See [LICENSE](LICENSE).
