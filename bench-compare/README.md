# Cross-engine benchmark comparison

A small standalone harness comparing Playact with
[`bonsai-bt`](https://crates.io/crates/bonsai-bt) (`0.14.0`) on identical tree
shapes. It lives outside the main workspace so `playact` keeps its
zero-third-party-dependency core.

```text
cargo run --manifest-path bench-compare/Cargo.toml --release
cargo run --manifest-path bench-compare/Cargo.toml --release -- --quick
```

`--quick` shortens warmup/measure windows and is what CI runs as a smoke check.

## Workloads

Both engines run each workload with the same per-tick traversal:

- `sequence_16_reactive`: memoryless/reactive sequence of 16 succeeding leaves
  followed by a leaf that stays `Running`, so every tick visits all 17 leaves.
- `selector_8_fallback`: memoryless/reactive selector of 7 failing leaves
  followed by a leaf that stays `Running`, so every tick visits all 8 leaves.

Playact uses `ReactiveSequence` / `ReactiveSelector` with closure leaves;
`bonsai-bt` uses `Sequence(..).memory(false)` / `Select(..).memory(false)` with
copyable action enums and `WaitForever`. Results are ns/tick; `ratio` is
Playact divided by bonsai-bt (below `1.0` means Playact is faster).

## Caveats

This is a smoke-level comparison of two Rust engines, not a controlled
cross-language benchmark of BehaviorTree.CPP or py_trees. Results depend on
compiler version, CPU, and exact tree shape; use the same machine/toolchain when
comparing numbers over time. The CI check only guarantees the harness compiles
and runs — numeric budgets belong on a self-hosted runner with stored
baselines.
