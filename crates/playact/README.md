# playact

**A type-safe, extensible behavior-tree engine for game automation.**

English | [简体中文](README.zh-CN.md) · [Guide](docs/guide.md) · [API guide](docs/api.md) · [API 指南](docs/api.zh-CN.md) · [Config reference](docs/config.md) · [Migration guide](docs/migration.md) · [Engineering notes](docs/engineering.md)

[![Crates.io](https://img.shields.io/crates/v/playact.svg)](https://crates.io/crates/playact)
[![Docs.rs](https://img.shields.io/docsrs/playact)](https://docs.rs/playact)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue)](Cargo.toml)
[![CI](https://github.com/hushink/playact/actions/workflows/ci.yml/badge.svg)](https://github.com/hushink/playact/actions/workflows/ci.yml)

`playact` is a behavior-tree **engine library**, not a game framework. It knows only
`Status`, `Node`, `Context<W>`, `Blackboard`, `Time`, and `Tracer`. Your world,
commands, and configuration parameter types stay on your side of the boundary.

> [!IMPORTANT]
> The engine defines no business types. `W` (world), `C` (command), and `P`
> (config parameters) are supplied by the application. The public API never
> exposes `Any` or string-keyed blackboard lookups.

## Why playact

- **One contract.** Every node implements `tick(&mut Context<W>) -> Status`.
  Control nodes orchestrate `Status`; leaves perform work. Arbitrary nesting,
  replacement, and reuse come for free.
- **Type-safe state.** `Key<T>` makes blackboard mismatches compile errors.
  Configuration parameters are deserialized into concrete types at build time.
- **Compile-time tree shape.** The typestate builder rejects a root with
  multiple children and decorators with the wrong child count at compile time.
- **Predictable ticks.** No sleeping, no async runtime inside `tick`, no hidden
  threads. Long work returns `Running` and resumes next frame.
- **Interruptible.** A preempted `Running` subtree receives `abort` for external
  cleanup, then `reset` for internal state.
- **Batteries included, optionally.** Typed config, hot reload, remote config,
  Tokio tasks, tracing, snapshots, an HTML inspector, and a proc-macro DSL are
  opt-in features.
- **Small core.** The default build is pure `std` with zero third-party
  dependencies; the default-features-off core builds with `no_std + alloc`.

## Installation

```toml
[dependencies]
playact = "0.5"
```

MSRV: **Rust 1.95** (edition 2024).

New to `playact`? The [onboarding guide](docs/guide.md) builds a first tree, then
covers configuration, hot reload, remote config, snapshots, and migrations.

## Quick start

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
    assert_eq!(tree.tick(&mut world, Time::ZERO), Status::Success);
    Ok(())
}
```

## Core model

### Status

```rust
#[non_exhaustive]
pub enum Status {
    Success,
    Failure,
    Running,
    Skipped,
}
```

`Status` is the only control-flow protocol between nodes. Business errors are
mapped to `Failure` by the action; diagnostics belong in a `Tracer`.

- `Skipped` means a node produced neither `Success` nor `Failure`, for example
  when a precondition skipped it or `while_true` aborted a `Running` child. It is
  neither success nor failure: `is_completed()` is true only for
  `Success`/`Failure`, while `is_terminal()` is true for success, failure, and
  skipped.
- `Idle` is a lifecycle state (not started or halted), represented by
  `Option<Status>` / node state; `tick()` never returns `Idle`.
- Composite semantics for `Skipped`:
  - `Sequence` / `ReactiveSequence`: skip the child and continue; all children
    skipped returns `Skipped`.
  - `Selector` / `ReactiveSelector`: skip the branch and try the next one; all
    branches skipped returns `Skipped`, otherwise `Failure`.
  - `Parallel` / `MemParallel` / `AsyncParallel`: skipped results do not count as
    failures; all skipped returns `Skipped`; with `Threshold::All`, skipped
    children count as satisfied success slots.
  - `After`: skipped children do not block later ordered successes; all skipped
    returns `Skipped`.
  - `SimpleParallel`, `Race`, async variants, random selectors, and weighted
    selectors propagate `Skipped` as documented in the API guide.
- Decorators: `Inverter` propagates `Skipped`; `Repeat`/`Retry`/`Until*` propagate
  it without counting an attempt; `RunOnce` does not cache it; `Limiter`,
  `Throttle`, and `Cooldown` do not consume quota or trigger on it; `StatusMap`
  maps it through `map_skipped` (builder `.status_map_with_skipped`, config
  `"skipped"`).
- `Condition` still returns `Success`/`Failure`; `Guard` and `While` keep their
  existing failure/success semantics. Use preconditions when skip semantics are
  intended.

### Preconditions

`Preconditions` + `PreconditionedNode` implement BehaviorTree.CPP 4.x-style
preconditions before a node ticks:

| Predicate | Behaviour |
|---|---|
| `failure_if` | return `Failure` immediately when true |
| `success_if` | return `Success` immediately when true |
| `skip_if` | return `Skipped` when true |
| `while_true` | `Skipped` when false before start; aborts a Running child (or retrying `on_start` hook) with `AbortReason::Precondition` and returns `Skipped` when it turns false |
| `only_if` | return `Skipped` when false |
| `on_start` | run a hook before the first child tick of each activation (`Success` proceeds, `Running` retries, `Failure`/`Skipped` stop) |

Preconditions are evaluated in that order. Except for `while_true`, they are only
evaluated when the node is idle/skipped; `while_true` is also re-evaluated while
an `on_start` hook is retrying. The wrapper is transparent to `describe()`, trace
paths, children, and ids. Snapshots also store the wrapper's activation state, so
restoring requires the same preconditioned structure; wrapped and unwrapped
snapshots are not interchangeable. Configured `on_start` node hooks are traced
under `trace::PRECONDITION_HOOK_PATH_INDEX`.

```rust
let mut tree = BehaviorTreeBuilder::<World>::new("attack")
    .precondition(
        Preconditions::new()
            .failure_if(|ctx| ctx.world_ref().stunned)
            .while_true(|ctx| ctx.world_ref().target_visible),
        |b| b.action("strike", |_| Status::Success),
    )
    .build()?;

// Convenience methods exist for a single predicate:
let tree = BehaviorTreeBuilder::<World>::new("patrol")
    .skip_if(|ctx| ctx.world_ref().in_combat, |b| {
        b.action("patrol", |_| Status::Success)
    })
    .build()?;
```

Configuration uses a `preconditioned` wrapper whose predicate fields accept
either an inline boolean expression string or `{ "condition": "name", "params": ... }`;
`on_start` accepts an expression script string or `{ "action": "name", "params": ... }`:

```json
{
  "type": "preconditioned",
  "skip_if": "combat.hp < 30",
  "while_true": {"condition": "target_visible", "params": {"range": 10}},
  "on_start": {"action": "play_alert"},
  "child": {"type": "action", "name": "attack"}
}
```

Expression precondition evaluation errors are reported through the tracer and
fail closed to `Failure`; they never silently become `Skipped`.

### Node

```rust
pub trait Node<W>: Send {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status;

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {}
    fn reset(&mut self) {}

    fn name(&self) -> &str;
    fn kind(&self) -> Kind;
    fn children(&self) -> &[BoxedNode<W>];

    // optional snapshot hooks
    fn save_state(&self) -> Option<Vec<u8>> { None }
    fn load_state(&mut self, _state: &[u8]) -> bool { false }
}
```

- `abort` releases external effects when a `Running` subtree is abandoned.
- `reset` clears internal memory; both hooks must be idempotent.
- `Kind` is a fixed enum for built-ins plus `Kind::Custom(&'static str)`.
- Nodes are `Send`; trees can move across threads or into worker pools.

### Context and time

```rust
let mut ctx = Context::new(&mut world, &mut blackboard, Time::from_millis(1000, 250));
let _world: &mut World = ctx.world();
let _board: &mut Blackboard = ctx.blackboard();
let _time: Time = ctx.time();
```

`Time { now, dt }` is supplied by the driver. `Cooldown`, `Timeout`, `Wait`, and
`Throttle` use it exclusively, so tests are fully deterministic with virtual time.
`now` must be monotonic; reset the tree when the driver's clock restarts.

### Typed blackboard

```rust
use playact::prelude::*;

static TARGET: Key<usize> = playact::key!("target");

let mut board = Blackboard::new();
board.set(&TARGET, 42_usize);

assert_eq!(board.get(&TARGET), Some(&42));
// board.get::<u64>(&TARGET); // compile error
```

Keys carry their value type. A blackboard value must be `Send + Sync + 'static`
because a `Blackboard` can be shared behind a `SharedBlackboard`. There is no
`DynKey` or runtime string lookup; typed `entries()` returns diagnostic snapshots
for tooling.

### Decision/execution separation

Actions read the world and write commands; the driver drains commands outside the
tick and hands them to an executor:

```rust
static COMMANDS: Key<CommandBuffer<BattleCommand>> = playact::key!("commands");

// action
ctx.blackboard()
    .get_or_insert_with(&COMMANDS, CommandBuffer::new)
    .push(BattleCommand::Attack);

// driver
let commands: Vec<_> = tree
    .blackboard_mut()
    .get_mut(&COMMANDS)
    .map(|buffer| buffer.drain().collect())
    .unwrap_or_default();
```

The engine never interprets `BattleCommand`.

For fixed commands, the declarative `EmitCommand` / `EmitCommandWith` leaves
push directly without writing a custom closure:

```rust
let tree = BehaviorTreeBuilder::<World>::new("commands")
    .sequence(|b| {
        b.emit_command("attack", &COMMANDS, BattleCommand::Attack)
            .emit_command_with("move", &COMMANDS, |ctx| {
                BattleCommand::Move(ctx.world().target)
            })
    })
    .build()?;
```

## Builder

`BehaviorTreeBuilder` uses closure scopes and typestate:

- the root must produce exactly one child;
- a decorator closure must produce exactly one child;
- composites may be empty (empty `Sequence`/`Parallel` succeed, empty `Selector` fails);
- `build()` rejects duplicate stable `NodeId` values and reports the structural path
  of the second occurrence.

There is no `.end()` and no runtime panic from mismatched closing order.

```rust
let tree = BehaviorTreeBuilder::<World>::new("player")
    .reactive_selector(|b| {
        b.sequence(|b| {
            b.condition("low_hp", |ctx| ctx.world_ref().hp < 0.3)
                .action("heal", |_| Status::Success)
        })
        .action("patrol", |_| Status::Running)
    })
    .build()?;
```

## Nodes

### Composites

| Node | Semantics |
|---|---|
| `Sequence` | Memory-based: advance on success, stay on Running, fail the whole sequence on Failure |
| `ReactiveSequence` | Re-evaluates from the first child every tick; aborts an old Running child when preempted |
| `Selector` | Memory-based: try the next child on Failure, stay on Running |
| `ReactiveSelector` | Re-evaluates from the first child every tick; higher-priority Success/Running preempts lower branches |
| `RandomSelector` | Memory-based; shuffles once per activation and never retries a failed branch in that activation |
| `WeightedRandomSelector` | Weighted sampling without replacement; zero weight is never selected; Running branches stay sticky |
| `RandomSequence` | Shuffles children once per activation with a deterministic seed and memory |
| `WeightedRandomSequence` | Weighted shuffled sequence; zero weight skips the child |
| `UtilitySelector` | Scores children every tick and picks the highest; optional curves, weights, and hysteresis |
| `Parallel` | Ticks all children, then applies success/failure thresholds; failure priority; single-tick summary |
| `MemParallel` | Remembers terminal children across ticks until a threshold is met |
| `Race` | All children run in parallel; the first terminal result wins and the rest are aborted |
| `After` | Children tick in parallel but must succeed in child order; out-of-order success fails and aborts the rest |
| `SimpleParallel` | Main child drives status; an optional background child runs while the main child is Running |
| `IfThenElse` | Runs `then` or `else`; aborts the old branch if it was Running when the condition flips |
| `Switch` | Selects a child by a typed blackboard key; an optional default branch handles missing/unmatched keys, otherwise Failure |

Key details:

- `Parallel` thresholds are `All`, `Any`, or `AtLeast(n)`. `AtLeast(n)` is validated
  against the child count at build time. Thresholds apply to one tick, not across ticks.
- `MemParallel` accumulates terminal state within one activation and resets after the
  result is decided. Use it when different children may finish on different ticks.
- `RandomSelector` and `WeightedRandomSelector` are reproducible for the same seed and
  tick sequence; `reset()` restores the initial RNG.
- `UtilitySelector` evaluates read-only score closures; `NaN` is treated as the lowest
  score and ties go to the earliest child. Branches support `UtilityCurve` (linear,
  quadratic, cubic, inverse quadratic, smoothstep) and per-branch weights.
- `Race` picks the first terminal child in child order if several finish in the same tick.
- `After` ticks children from the first not-yet-succeeded index; a later child succeeding
  before an earlier one fails the node and aborts running children.
- Empty `After`/`SimpleParallel` behave like empty `Parallel`; `SimpleParallel` accepts a
  main child plus an optional background child aborted when main finishes.
- `Switch` is constructed from typed branches and attached with `.raw(Box::new(...))`:
  ```rust
  let switch = Switch::new("phase", &PHASE, vec![
      (1, phase_one),
      (2, phase_two),
  ])
  .with_default(fallback);
  ```
  Changing the key aborts a Running old branch before ticking the new one.
  `Switch::try_new` rejects duplicate keys; configuration builds do the same and
  report the duplicate branch index.

### Decorators

`Inverter`, `AlwaysSucceed`, `AlwaysFail`, `Repeat`, `Retry`, `RetryBackoff`,
`UntilSuccess`, `UntilFailure`, `While`, `Probability`, `Cooldown`, `CooldownTrigger`,
`Timeout`, `Limiter`, `Throttle`, `Guard`, `Delay`, `EntryAction`, `ExitAction`,
`StatusMap`, `RunOnce`, `OnChange`, `OnConditionChange`, `OnEvent`,
`OnBroadcastEvent`, `OnAnyBroadcastEvent`.

- `Cooldown` starts after the child succeeds by default; `CooldownTrigger::Failure` /
  `Any` (builder `.cooldown_on_failure` / `.cooldown_on_any` or config `trigger`)
  selects other completed triggers. `Any` matches only `Success`/`Failure`;
  `Skipped` does not trigger cooldown.
- `Inverter` passes `Skipped` through unchanged; `AlwaysSucceed`/`AlwaysFail` map
  `Skipped` to `Success`/`Failure` respectively.
- `Repeat`, `Retry`, and `RetryBackoff` propagate `Skipped` immediately without
  counting an attempt and reset the child; `UntilSuccess`/`UntilFailure` also
  propagate `Skipped`.
- `Timeout` times only Running children; `duration = 0` fails on the first tick without
  ticking the child.
- `Delay` waits virtual time before the child's first tick; `RetryBackoff` retries with
  exponential virtual-time backoff; `RunOnce` caches the terminal result until reset
  (but never caches `Skipped`).
- `EntryAction` runs a hook before the child's first tick per activation (`Running`
  retries the hook, `Failure`/`Skipped` skips the child); `ExitAction` runs its hook when the child
  terminates or is aborted (its status is ignored). Hooks built from real nodes are traced
  with `trace::ENTRY_HOOK_PATH_INDEX` / `trace::EXIT_HOOK_PATH_INDEX`; configured
  `PreconditionedNode` `on_start` hooks use `trace::PRECONDITION_HOOK_PATH_INDEX`.
- `StatusMap` remaps Success/Failure/Running/Skipped to configured statuses; mapping a
  Running child to a terminal status (including `Skipped`) aborts and resets the child
  first. Use `.status_map_with_skipped(...)` / `.map_skipped(...)` or config `"skipped"`.
- `OnChange`, `OnConditionChange`, `OnEvent`, `OnBroadcastEvent`, and
  `OnAnyBroadcastEvent` abort a Running child when their watched source changes.
- `Retry`, `UntilSuccess`, and `UntilFailure` make at most one attempt per tick.
- `Repeat` advances at most `MAX_REPEAT_STEPS_PER_TICK` times per tick and also
  consumes the tree-wide tick step budget (`BehaviorTree::with_step_budget`);
  nested `Repeat` nodes therefore share one bound instead of multiplying.
- `Limiter` is a per-activation quota; it resets on global reset and on `abort → reset`.
  `Skipped` results do not consume quota.
- `Throttle` limits completed results per time window; `Running` and `Skipped` do not
  consume quota.
- `Cooldown` and `Throttle` state is per activation: the engine's
  `abort → reset` on preemption clears it, like `Limiter`. Keep the timestamp or
  window in a blackboard slot if it must survive preemption.
- `Guard` fails immediately when its condition is false and aborts a previously Running
  child. It is the direct form of a reactive `condition → child` sequence.
- `While` performs at most one child step per tick; it returns `Running` after a
  successful step and `Success` once its condition is false (aborting a still-Running
  child first).
- `Probability` rolls once per activation with a deterministic seed; a `Running` child
  keeps the same decision, and the next activation rolls again.

```rust
let mapped = BehaviorTreeBuilder::<World>::new("mapped")
    .status_map(Status::Success, Status::Success, Status::Running, |b| {
        b.entry_action(
            |ctx| {
                ctx.world().entered = true;
                Status::Success
            },
            |b| {
                b.exit_action(
                    |ctx| {
                        ctx.world().entered = false;
                        Status::Success
                    },
                    |b| b.action("work", |_| Status::Success),
                )
            },
        )
    })
    .build()?;
```

### Leaves

`Action`, `Condition`, `Wait`, `WaitUntil`, `WaitForEvent`, `WaitForAnyEvent`,
`WaitForBroadcastEvent`, `WaitForAnyBroadcastEvent`, `WaitForKeyChange`, `EmitEvent`,
`EmitCommand`, `EmitCommandWith`, `PublishBroadcastEvent`, `SetValue`, `ExprSetValue`,
`ExprScript`, `Compare`, `CompareKeys`, `Log`, `Succeed`, `Fail`, `AlwaysRunning`,
`Noop`, `TryAction`, `AsyncAction`.

```rust
let action = Action::new("hold_key", |_| Status::Running)
    .with_abort(|_ctx| { /* release key */ })
    .with_reset(|| { /* clear internal state */ });
```

- `WaitUntil` returns `Running` until a predicate becomes true.
- `WaitForEvent` consumes typed events from an `EventQueue`, created with an `EventKey`;
  `WaitForAnyEvent` consumes the first non-empty queue from a list of `EventKey<T>`.
- Broadcast variants wait for events on one or several `BroadcastEventKey<T>` channels
  without competing with other subscribers.
- `EmitEvent` / `PublishBroadcastEvent` emit fixed values; `EmitCommand` /
  `EmitCommandWith` push clones or generated commands into a typed
  `Key<CommandBuffer<C>>`.
- `Log` emits through `tracing` when enabled; `Succeed` / `Fail` / `AlwaysRunning` /
  `Noop` are constant status leaves.
- `TryAction` returns `Result<Status, E>`; on error it reports an `Error` trace event and
  returns `Failure`.

```rust
static EVENTS_A: EventKey<u32> = playact::event_key!("events_a");
static EVENTS_B: EventKey<u32> = playact::event_key!("events_b");
static BUS: BroadcastEventKey<u32> = BroadcastEventKey::new("react.bus");

let mut tree = BehaviorTreeBuilder::<World>::new("react")
    .sequence(|b| {
        b.publish_broadcast_event("signal", BUS, 7_u32)
            .wait_for_any_event(vec![EVENTS_A, EVENTS_B])
            .on_any_broadcast_event(vec![BUS], |b| {
                b.action("interruptible", |_| Status::Running)
            })
    })
    .build()?;
```

Expression scripts execute ordered assignments with builtins (`abs`, `min`, `max`,
`clamp`, `floor`, `ceil`, `round`), `if`/`else`, and `while` in one blackboard
transaction, bounded by the tree step budget:

```rust
use std::sync::Arc;
use playact::expr::{ExprKeySpec, compile_script};

static HP: Key<i32> = Key::new("combat.hp");
static LOW: Key<bool> = Key::new("combat.low");

let keys: Vec<Arc<dyn ExprKeySpec>> = vec![Arc::new(HP), Arc::new(LOW)];
let script = compile_script(
    r#"
    if (combat.hp < 30) {
        combat.hp = clamp(combat.hp + 20, 0, 100);
        combat.low = true;
    } else {
        combat.low = false;
    }
    "#,
    &keys,
)?;
let mut tree = BehaviorTreeBuilder::<World>::new("heal_script")
    .expr_script("heal", script)
    .build()?;
```

```rust
static DAMAGE: EventKey<u32> = playact::event_key!("damage");

let tree = BehaviorTreeBuilder::<World>::new("react")
    .sequence(|b| {
        b.action("emit", |ctx| {
            DAMAGE.push(ctx, 10);
            Status::Success
        })
        .wait_for_event(DAMAGE)
    })
    .build()?;

let fallible = BehaviorTreeBuilder::<World>::new("fallible")
    .try_action("fetch", |_ctx| {
        Err::<Status, &str>("network unavailable")
    })
    .build()?;
```

`SetValue<T>` writes a typed key every tick and returns `Success`:

```rust
let leaf = SetValue::<World, u32>::new("set_hp", &HP, 100);
// or builder.set_value("set_hp", &HP, 100)
```

## Composition and reuse

### A tree as a node

`BehaviorTree<W>` implements `Node<W>`, so an entire tree can be nested:

```rust
let mut outer = BehaviorTreeBuilder::<World>::new("outer")
    .sequence(|b| b.raw(Box::new(inner_tree)))
    .build()?;
```

The nested tree shares the outer world, time, blackboard, and Tracer. Its own
blackboard and Tracer are ignored. `abort → reset` propagates to its root.

### Reusable subtrees

`SubtreeFactory` is a cloneable blueprint; every `instantiate()` returns fresh node state:

```rust
let goblin = SubtreeFactory::new(|| build_goblin_root());
let tree = BehaviorTreeBuilder::<World>::new("pair")
    .sequence(|b| b.subtree(&goblin).subtree(&goblin))
    .build()?;
```

### Subtree contracts

`SubtreeContract` declares required input keys and output keys for a subtree:

```rust
static TARGET: Key<u32> = playact::key!("target");
static RESULT: Key<u32> = playact::key!("result");

let contract = SubtreeContract::new("scan", subtree_root)
    .require(&TARGET)
    .provide(&RESULT);

let tree = BehaviorTreeBuilder::<World>::new("ai")
    .raw(Box::new(contract))
    .build()?;
```

- Missing required keys report an error through the tracer and return `Failure`.
- Declared outputs are cleared when a new activation starts.
- Aborting the contract aborts a Running child and clears outputs.
- Outputs remain after a terminal result so the parent can read them.
- It is a validation/lifecycle boundary, not a separate blackboard namespace.

### Scoped blackboards

`ScopedSubtree` runs a child against a private `Blackboard`:

```rust
static PLAN: Key<u32> = playact::key!("plan");
static RESULT: Key<u32> = playact::key!("result");

let tree = BehaviorTreeBuilder::<World>::new("ai")
    .scoped("planning", [&PLAN], [&RESULT], |b| {
        b.sequence(|b| {
            b.action("prepare", |ctx| {
                let plan = ctx.blackboard_ref().get(&PLAN).copied().unwrap_or(0);
                ctx.blackboard().set(&RESULT, plan + 1);
                Status::Success
            })
            .action("finish", |_| Status::Success)
        })
    })
    .build()?;
```

- On activation, declared inputs are copied into a fresh scoped board and
  declared outputs are removed from the parent.
- When the child reaches a terminal status, declared outputs are copied back.
- Undeclared keys written inside the subtree never reach the parent.
- Inputs are snapshotted at activation; change them in the parent before the
  next activation to affect the child.
- The scoped child runs without a Tracer, so internal `Enter`/`Exit` events are
  not emitted; the `ScopedSubtree` node itself is still visible in the parent
  trace.
- Snapshots restore child node state, but the scoped board is runtime-only;
  inputs are copied again on the next tick after a restore.

### Runtime subtree slots

`SubtreeSlot` switches subtrees from a typed blackboard key:

```rust
static PHASE: Key<u32> = playact::key!("phase");

let slot = SubtreeSlot::new("phase_slot", &PHASE, |phase| match phase {
    1 => build_phase_one(),
    _ => build_phase_two(),
});
```

- Same key: the existing subtree keeps its internal state.
- Key changed: the old subtree gets `abort → reset`, then the factory builds a new one.
- Missing key: the slot aborts the current subtree and returns `Failure`.
- `reset()` discards the subtree; the next tick instantiates it again.

### Services

Services run before the root every tick and share world/time/blackboard. Their return
values are ignored:

```rust
let mut tree = BehaviorTreeBuilder::<World>::new("player")
    .selector(|b| { /* ... */ })
    .build()?;
tree.add_service(Box::new(sense_enemies));
```

Services are useful for sensing and cache maintenance. They do not emit Tracer events
and do not affect `last_status`. Tree `abort` cleans Running services and resets all
services; nested trees run their own services.

## Shared blackboard

> [!WARNING]
> **Breaking change.** `SharedBlackboard` no longer holds a board lock for the
> whole tick, and `ctx.blackboard()` / `ctx.blackboard_ref()` now panic in shared
> mode. Use `ctx.with_blackboard` / `ctx.with_blackboard_mut` in nodes that may
> run on a shared board:
>
> ```rust
> // Before (local boards only):
> let hp = ctx.blackboard_ref().get(&HP).copied().unwrap_or(0);
> ctx.blackboard().set(&HP, hp - 10);
>
> // After (works on both local and shared boards):
> let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
> ctx.with_blackboard_mut(|board| {
>     board.set(&HP, (hp - 10).max(0));
> });
> ```
>
> Keep board closures short, never tick children or re-enter the same shared
> board inside a closure (reentry panics), and make blackboard values/listener
> captures `Send + Sync`. See the [migration guide](docs/migration.md) for the
> complete checklist and guard examples.

`SharedBlackboard` is `Arc<RwLock<Blackboard>>` for multiple trees or threads.
Ticks acquire the lock only around each node's board closure, not for the whole
tick, so multiple trees can execute non-board work and read closures
concurrently:

```rust
let shared = SharedBlackboard::new();
let writer = BehaviorTree::new(Box::new(Action::<()>::new("write", |ctx| {
    ctx.with_blackboard_mut(|board| {
        board.set(&TARGET, 7);
    });
    Status::Success
})));
shared.tick(&mut writer, &mut world, time);

shared.with(|board| board.get(&TARGET).copied());
shared.with_mut(|board| board.set(&TARGET, 7));
```

> [!IMPORTANT]
> Nodes running on a shared board must use `ctx.with_blackboard(|board| ...)`
> and `ctx.with_blackboard_mut(|board| ...)`; raw `ctx.blackboard()` /
> `ctx.blackboard_ref()` are local-board-only and panic in shared mode. Keep
> board closures short, do not tick children inside them, and never re-enter the
> same shared board from an active closure or guard (reentrant access panics).
> All blackboard values must be `Send + Sync`.

`with()` takes a shared read lock (concurrent readers are allowed); `with_mut()`
takes the exclusive write lock and makes all mutations in one closure an atomic
transaction. `lock()` / `read_lock()` and their `try_*` variants return
`SharedWriteGuard` / `SharedReadGuard`; `into_inner()` recovers the board when
it is uniquely owned. Poisoned locks are recovered.

## Observability

```rust
let stats = StatsTracer::new();
let mut multi = MultiTracer::new();
multi.push(Box::new(stats.clone()));
multi.push(Box::new(MyTracer));
tree.set_tracer(Some(Box::new(multi)));

// tick...

for (path, node) in stats.nodes() {
    println!("{path:?} {} ticks={} max={:?}", node.name, node.ticks, node.max_time);
}

tree.last_status(); // Option<Status>
```

- `Tracer` receives `Enter` / `Exit` / `Abort` / `Error` events with a child-index path
  and the node's optional stable `NodeId`.
- `MultiTracer` fans events out to multiple tracers.
- `StatsTracer` tracks per-path tick counts, status counts, aborts, reported errors,
  last status, and wall-clock time (requires `std`); query a specific node with
  `node_by_id`, or export scrapable text with `render_prometheus()`.
- `last_status()` and `is_running()` expose the last top-level result.
- `describe()` renders an ASCII tree, Graphviz DOT, or Mermaid `graph TD`;
  builder/app-config IDs appear in `TreeDescription::id` and diagram labels.
- `StatsTracer::render_tree(&tree)` renders an ASCII tree with each node's last status.

### HTML inspector

Enable the `inspector` feature to render a self-contained HTML report and serve it
over a local HTTP endpoint:

```rust
use playact::inspector::{Inspector, InspectorServer};

// Static report (add .with_diff(&diff) or .with_diff_history(&history) after a reload)
Inspector::new(&tree)
    .with_stats(&stats)
    .write_to("tree.html")?;

// Live report: poll once per frame, then open http://127.0.0.1:7878/
let mut server = InspectorServer::bind("127.0.0.1:7878")?;
server.poll(&tree, Some(&stats))?;
// After a reload, use server.poll_with_diff(&tree, Some(&stats), watcher.last_diff())?;
// To show every kept diff, use server.poll_with_history(&tree, Some(&stats), watcher.diff_history())?;
// To include restore audit metadata:
// server.poll_with_report(&tree, Some(&stats), watcher.diff_history(), watcher.last_reload())?;
```

The page shows the tree with last statuses, per-node counters and timings, services,
a `NodeId` audit table with structural paths, an optional reload diff, and Mermaid
source, using inline CSS only. With `poll_with_history` / `with_diff_history`, the
report renders every stored diff as a collapsible `Reload history` list with the
newest entry expanded; entries are labeled by a monotonic revision that is never
reused, plus their UTC timestamp when one was recorded. `poll_with_report` /
`with_reload_report` add a `Restored` card and a state-restore error panel.
`/metrics`, `/tree`, and `/health` serve Prometheus text, the ASCII status tree,
and a readiness probe; `/status.json` returns a machine-readable summary with the
root status, node and statistics counts, history length, the oldest and latest
revisions, the latest timestamp, and restore metadata. With
`diff-serde`, `/diff.json` returns the latest diff and `/diffs.json` the whole
`DiffHistory` as an array of `{"revision", "diff"}` entries (oldest first); append
`?since=N` to fetch only revisions after `N`. The server validates the `Host`
header against a loopback/bound-address allowlist (blocking DNS-rebinding reads),
requires `Host` for HTTP/1.1, accepts HTTP/1.0 requests without it, rejects
incomplete request heads, and supports an optional bearer token through
`InspectorServer::with_auth_token` (`Authorization: Bearer <token>` or
`?token=<token>`). Responses set CSP and related security headers, and reads and
writes have timeouts. There is no TLS; bind it to loopback and use it only in
debug builds.

### Tree diffs

`TreeDiff::between(&old, &new)` compares nodes by stable `NodeId`:

```rust
let diff = TreeDiff::between(&old_tree, &new_tree);
println!("{diff}");
```

- `added` / `removed` report `NodeId`, name, kind, and `NodePath`
- `moved` reports the old and new structural paths
- `renamed` reports old/new name and kind; a node that also moved appears in both
  `moved` and `renamed`
- the main tree and configured services share one ID namespace
- nodes without IDs are traversed for path accuracy but not reported

Enable `diff-serde` for compact JSON output and parsing:

```rust
let json = diff.to_json();
let parsed = TreeDiff::from_json(&json)?;
```

The same feature supports `DiffHistory::to_json()` / `DiffHistory::from_json()`.
Parsed history entries keep their revisions, and the next push continues after the
largest restored revision, so logs from an earlier process stay comparable. Custom
node kinds serialize to their name but cannot be deserialized: `Kind::Custom` stores a
`'static` name, so `TreeDiff::from_json` rejects payloads that contain one.

Hot reload and remote refresh expose their latest diff through `last_diff()` and keep a
bounded `DiffHistory` when configured with `with_diff_history(n)`. Every stored diff
gets a monotonic revision (starting at 1, never reused across eviction, `pop_latest`,
or `clear`) exposed by `latest_entry()` / `entries()`. `push_at(diff, unix_ms)` also
records a wall-clock timestamp; `push_now` reads the system clock, and the hot-reload
and remote watchers use it automatically. The history serializes to a JSON array of
`{"revision", "diff"}` entries (plus `"timestamp"` when set), oldest first; combine it
with `InspectorServer::poll_with_history` to serve `/diffs.json`. For incremental polling,
`entries_since(rev)` and `to_json_since(rev)` return only revisions above `rev`, and
`/diffs.json?since=rev` exposes the same filter over HTTP. `oldest_revision()` reports
the retention floor: if a client's cursor is below it, the limit already evicted entries
it has not seen. Watchers also expose `last_revision()` and `last_timestamp()` directly.

`AbortReason` values are `Preempted`, `Timeout`, `ParallelDone`, `RaceDone`,
`TreeAbort`, `Changed`, and `Mapped`; they live in trace events, not in `Node::abort`.

## Snapshots

`BehaviorTree::snapshot()` captures built-in node state so long-running automation can
resume after a restart:

```rust
let snapshot = tree.snapshot();
// persist snapshot.version / snapshot.root / snapshot.services

let mut rebuilt = build_same_tree();
rebuilt.restore(&snapshot)?;
```

Covered state includes sequences, selectors, random/weighted/utility selection, parallel
and race progress, decorators, `Wait`, nested trees, and services. The format is
versioned with `SNAPSHOT_VERSION`; malformed data, changed structure, or a service-count
mismatch return `RestoreError`.

With `snapshot-serde`, both snapshot types serialize to compact JSON:

```rust
let json = snapshot.to_json();
let snapshot = TreeSnapshot::from_json(&json)?;

let id_json = id_snapshot.to_json(); // NodeIdSnapshot: IDs become object keys
```

Custom nodes can opt in with `Node::save_state` / `Node::load_state`. Composite custom
nodes must encode their children recursively.

> [!WARNING]
For trees whose structure may change, assign IDs and use the order-independent snapshot:

```rust
let snapshot = tree.snapshot_by_id()?; // NodeIdSnapshot
let mut rebuilt = build_reordered_tree();
rebuilt.restore_by_id(&snapshot)?;
```

Built-in stateful nodes implement `save_own_state` / `load_own_state` and
`children_mut`, so their own progress is restored by ID even if children are reordered.
Custom nodes must implement the same methods to participate. Dynamic `SubtreeSlot`
children and nested-tree services are not traversed by ID snapshots.

If the new tree may rename or remove IDs, use `restore_by_id_matching`: it applies
entries whose IDs exist, ignores the rest, and returns the number of nodes restored.
Builder and `TreeSpec` builds reject duplicate IDs automatically. Manually assembled
trees via `BehaviorTree::new` can be checked with `BehaviorTree::duplicate_node_id()`
or `duplicate_node_id_path()`, which returns a `NodePath` such as `root.children[1]`.

> Node snapshots do not include the world, blackboard values, closure captures,
> `SubtreeSlot` dynamic subtrees, or Tracer state. `AsyncAction` and async
> composites preserve in-flight task progress when the task implements
> `AsyncTask::save_state` / `load_state`. Time-based nodes store absolute
> `Time.now` values, so restore on the same time axis or reset and rebuild.

Compare snapshots without applying them:

```rust
let diff = old_tree.snapshot().diff(&new_tree.snapshot());
if !diff.is_empty() {
    println!("root changed: {}", diff.root_changed);
    println!("services changed: {:?}", diff.services_changed);
}
let id_diff = old_tree.snapshot_by_id()?.diff(&new_tree.snapshot_by_id()?);
println!("added/removed/changed IDs: {:?}/{:?}/{:?}",
    id_diff.added, id_diff.removed, id_diff.changed);
```

The optional `blackboard-serde` feature adds `BlackboardCodec`, which serializes only
explicitly registered typed keys:

```rust
use playact::BlackboardCodec;

let mut codec = BlackboardCodec::new();
codec.register(&TARGET)?;
codec.register(&COMMANDS)?;

let node_state = tree.snapshot();
let board_state = codec.encode(tree.blackboard())?;
// later: tree.restore(&node_state)?; codec.decode(tree.blackboard_mut(), &board_state)?;
```

Unknown keys, duplicate registration, unsupported versions, and wrong value types are
reported as errors; the codec never performs string-keyed or `Any` lookups.

## Test driver

The optional `test-util` feature provides a deterministic driver:

```rust
use playact::TestDriver;

let mut driver = TestDriver::new(tree, world).with_step(Duration::from_millis(16));
assert_eq!(driver.tick(), Status::Running);
driver.advance(Duration::from_secs(1));
assert_eq!(driver.run_until_terminal(10), Some((1, Status::Success)));
```

`TestDriver` owns the tree and world, exposes the blackboard and last status, and never
reads the system clock or sleeps.

### Trace recording and replay comparison

The `trace-record` feature stores owned trace events and reports the first divergence
between two runs:

```rust
use playact::TraceRecorder;

let mut driver = TestDriver::new(tree, world);
let recorder = driver.install_trace_recorder();
let _ = driver.tick_n(100);
let expected = recorder.records();

// later, with the same deterministic world scenario:
let mut driver = TestDriver::new(build_tree(), same_world);
let recorder = driver.install_trace_recorder();
let _ = driver.tick_n(100);
if let Some(diff) = recorder.diff(&expected) {
    eprintln!("behavior diverged at event {}: {diff:?}", diff.index);
}
```

This records the tree's observable behavior, not the world. Reproduce the same world
inputs and use node snapshots / `BlackboardCodec` for stateful replay. Trace events are
owned, so they can be stored for regression tests.

With `trace-serde`, export and reload a baseline across processes:

```rust
let json = recorder.to_json();
let baseline = TraceRecorder::from_json(&json)?;
if let Some(diff) = recorder.diff(&baseline.records()) {
    eprintln!("diverged at {}", diff.index);
}
```

## Configuration

The optional `config` feature builds trees from data while keeping parameters typed.
See the [configuration reference](docs/config.md) for every node and field:

```rust
use playact::config::{NodeRegistry, TreeSpec};
use playact::Key;

static PHASE: Key<u32> = playact::key!("phase");

let mut registry = NodeRegistry::<World>::new();
registry.condition::<HpBelow>("hp_below", |params: HpBelow| {
    move |ctx: &Context<'_, World>| ctx.world_ref().hp_ratio() < params.ratio
})?;
registry.action::<()>("wait", |_params: ()| {
    move |_: &mut Context<'_, World>| Status::Running
})?;
registry.switch_key(PHASE)?;

let spec = TreeSpec::from_json_str(JSON)?;
let mut tree = spec.build(&registry)?;
```

- JSON, TOML, YAML, and RON parsers are available behind format features.
- Unknown fields are rejected; errors carry paths such as `root.children[0]`.
- Supported node types include sequences, selectors, random/weighted/utility selection,
  race, parallel, mem-parallel, `switch`, `if_then_else`, decorators (including
  `guard`, `while`, throttle, and probability), waits, `wait_until`,
  `wait_for_event`, `set_value`, actions, conditions, `try_action`, `async_action`,
  `custom` factories, and `scoped` / `contract` subtree boundaries.
- `subtree` configuration nodes reference a `SubtreeFactory` registered with
  `registry.subtree(name, factory)`, so complex code-built subtrees can be reused
  by name from JSON/TOML/YAML/RON. `registry.subtree_with_params::<P>(...)`
  deserializes the node's `params` into `P` before creating the template.
- `try_action` registrations return fallible tick closures; errors are reported
  through the tracer and become `Failure`. `async_action` registrations return
  `AsyncTask` starters for thread, Tokio, or custom remote tasks.
- `condition` registrations also provide predicates for `guard`, `while`,
  `if_then_else`, and `wait_until`; use `registry.predicate` for predicates that are
  not condition leaves. Predicate parameters are typed like action parameters.
- `switch`, `set_value`, and `wait_for_event` configurations reference typed keys
  registered with `registry.switch_key` / `set_value_key` / `event_key`; configured
  values deserialize into the key's value or event type at build time.
- `contract` and `scoped` configurations reference keys registered with
  `registry.contract_key` / `registry.scoped_key`. Contract keys require
  `Send + Sync + 'static`; scoped keys also require the value to be `Clone`. Key names in
  the config are resolved at build time, and unknown names report a path.
- `utility_selector` branches reference score functions registered with
  `registry.score`; scores receive typed parameters and are re-evaluated every tick.
- A duplicate `NodeId` across the built root and services is rejected at build time;
  the error includes the config path of the second occurrence.

`TreeSpec.services` declares nodes that run before the root on every tick:

```json
{
  "root": {"type": "sequence", "children": []},
  "services": [{"type": "action", "name": "sense_enemies"}]
}
```

Services share the world, blackboard, and time; their return values are ignored. They
are rebuilt with the tree on hot reload and remote refresh, and
`with_state_preservation` restores service state by ID when IDs match.
- `TreeSpec::validate(&ValidationLimits)` checks version, maximum depth, and node count
  before building. This is useful for remote or user-supplied configuration.
- The optional `schema` feature exposes `TreeSpec::json_schema()` for editor completion
  and external validation. `NodeRegistry::json_schema()` additionally injects the
  registered action, condition, predicate, score, key, custom, and subtree names as
  `enum` constraints, so completion matches what the application can build.
  `NodeRegistry::describe` adds hover descriptions, and
  `NodeRegistry::describe_params::<P>` adds a derived params schema with field
  descriptions and validation keywords. `describe_switch_key` and
  `describe_set_value_key` also type key values, and `markdown_catalog()`
  renders the metadata as a Markdown node catalog. The test suite validates the
  shipped example configurations against a registry-generated schema.
- [`examples/schema_export.rs`](examples/schema_export.rs) writes that schema to
  `target/playact-schema.json`; the
  [configuration reference](docs/config.md#editor-completion) shows a VS Code mapping.
  The workspace `playact-cli` crate also provides `schema`, `catalog`, `lint`,
  `convert`, `bundle`, `graph`, `fmt`, `check`, `migrate`, and `diff` commands
  that accept a registry-aware schema file where applicable.
- Wrap a configuration node in `identified` to assign a stable `NodeId`:
  ```json
  {"type":"identified","id":"root","child":{"type":"sequence","children":[]}}
  ```
- See [`examples/battle_ai.json`](examples/battle_ai.json) for a complete tree.

### Version migration

Legacy documents can be upgraded before `TreeSpec` deserialization. Migrations
are application-supplied closures over raw `serde_json::Value`; each upgrades
version `N` to `N + 1`, and the pipeline stamps the next `version`:

```rust
use serde_json::Value;
use playact::config::{ConfigError, ConfigFormat, ConfigMigrator, FsIncludeResolver};
use playact::hot_reload::TreeWatcher;

let migrator = ConfigMigrator::new().with_migration(0, |mut document: Value| {
    let object = document
        .as_object_mut()
        .ok_or_else(|| ConfigError::new("legacy document must be an object"))?;
    let tree = object
        .remove("tree")
        .ok_or_else(|| ConfigError::with_path("tree", "missing tree"))?;
    object.insert(String::from("root"), tree);
    Ok(document)
})?;

let spec = migrator.parse_json_str(legacy_json)?;
let resolver = FsIncludeResolver::auto_with_migrator("ai/", migrator.clone())?;
let mut tree = spec.build_with_resolver(&registry, &resolver)?;

let watcher =
    TreeWatcher::with_migrator("ai.json", registry, migrator.clone(), ConfigFormat::Json)?;
```
- `parse_json_str`, `parse_json_slice`, `parse_toml_str`, `parse_yaml_str`, and
  `parse_ron_str` parse, migrate, and deserialize in one call. `parse_str`,
  `parse_path`, and `parse_value` cover explicit formats, extensions, and
  already parsed documents.
- A missing `version` defaults to `CURRENT_VERSION`, so legacy documents must
  declare it. Future or malformed versions, missing migration steps, non-object
  results, and final `TreeSpec` errors all report configuration paths.
- Includes are migrated independently through
  `FsIncludeResolver::with_migrator` / `auto_with_migrator`.
- `TreeWatcher::with_migrator` / `with_migrator_and_resolver` and
  `RemoteTreeLoader::with_migrator` / `with_migrator_and_resolver` re-run the
  pipeline on every reload or refresh.
- `playact migrate --manifest migrations.json CONFIG...` applies declarative
  `rename_field`, `remove_field`, `set_field`, `rename_value`, `map_values`, and
  `scale` rules to a root and its includes, validates the migrated result, and
  writes files in place, or stages the full include graph with `--output DIR`
  while preserving include strings. Use `--check` for a dry run, `--diff` for
  field-level previews, and `--patch` for unified diffs (`--json` includes
  changes, per-operation `matched`/`changed` counts, relative source manifest
  paths, and per-file `file_operations`; `--patch` and `--json` are mutually
  exclusive; `--output` takes one root and cannot be combined with `--check`).
  `--strict` fails before writing when an executed operation matches no objects or
  changes none; `--strict-files` applies the no-match check per file. Otherwise
  those operations are warnings in human output.
  `--manifest-schema`, `--report-schema`, and `--plan-schema` print the manifest,
  report, and plan JSON Schemas, `--schemas DIR` writes all three, and
  `--init PATH` writes a starter manifest. Manifests can include reusable
  fragments through `include`; operations for the same version merge from fragments before
  local operations, and fragment paths stay inside the root manifest's directory.
  `--explain [--json] --manifest migrations.json` prints a human-readable or JSON
  plan of the resolved fragment sources and merged operations without
  configuration files. Arbitrary migrations still belong in a `ConfigMigrator`
  closure inside the application.
- See [`examples/config_migration.rs`](examples/config_migration.rs) for a v0
  root and include that are migrated, built, and ticked.

### Includes

Split large configurations with `include`:

```rust
use playact::config::FsIncludeResolver;

let resolver = FsIncludeResolver::auto("ai/")?;
let tree = spec.build_with_resolver(&registry, &resolver)?;
```

```json
{ "root": { "type": "include", "path": "patrol.json", "name": "patrol" } }
```

`FsIncludeResolver` confines paths to its base directory and rejects `..`, absolute
paths, and symlink escapes. `auto` selects JSON/TOML/YAML/RON from each file's
extension (JSON always; TOML/YAML/RON need their features); the `json`/`toml`/
`yaml`/`ron` constructors keep one parser for every include.
`with_migrator` / `auto_with_migrator` apply a version migration pipeline to
each included file. Cycles and excessive
nesting are detected during build, and the resolver records every resolved file
so hot reload can watch it. A closure
`Fn(&str) -> Result<TreeSpec, ConfigError>` also implements `IncludeResolver` for custom
file, HTTP, or in-memory sources; implement `watched_paths()` when those sources should
trigger reloads.

### Hot reload

```rust
use playact::hot_reload::TreeWatcher;

let mut watcher = TreeWatcher::<World>::json("ai.json", registry)?;
watcher.tree_mut().tick(&mut world, time);

if watcher.poll()? {
    println!("reloaded: {}", watcher.tree().describe());
    if let Some(diff) = watcher.last_diff() {
        println!("{diff}");
    }
}
```

A successful rebuild replaces the tree (root and configured services), preserves
blackboard data, and resets node state. Enable `with_state_preservation(true)` to also
restore own state by stable `NodeId` for nodes that still exist; renamed or removed IDs
start from their reset state. `last_restored()` reports how many nodes actually loaded
state in the most recent successful reload; `last_restore_error()` reports a rejected
restore (the new tree is reset in that case). `last_reload()` bundles the diff, revision,
timestamp, restored count, and restore error into one `ReloadReport`.
`last_diff()` reports added, removed, moved,
and renamed nodes by `NodeId` and `NodePath`; `with_diff_history(n)` keeps recent diffs
in `diff_history()`. Parse/build failures keep the old tree and return an error. Edits are
debounced (200 ms by default). Use `json_with_resolver` / `with_parser_and_resolver`
for includes, and `with_migrator` / `with_migrator_and_resolver` for version
migrations.

The watcher polls both the root file and the include paths reported by the resolver, so
editing an included file on its own triggers a reload. `FsIncludeResolver` records every
file it resolves; custom resolvers can implement `watched_paths()` and
`reset_watched_paths()` to report their own local files. `include_paths()` exposes the
current watch list. `tick()` and `reload_now_with_world()` abort a Running old tree
before replacing it, so held keys and other external side effects are released;
`poll()` and `reload_now()` have no world/time and cannot run abort callbacks.

### Remote configuration

```rust
use playact::remote_config::RemoteTreeLoader;

let mut loader = RemoteTreeLoader::<World>::json(
    "https://example.com/ai.json",
    registry,
)?
.with_refresh_interval(Duration::from_secs(30));

loader.poll()?; // conditional request; 304 does not rebuild
loader.tree_mut().tick(&mut world, time);
```

`RemoteTreeLoader` uses `reqwest::blocking`, supports ETag / Last-Modified, and keeps
the old tree on refresh errors. A successful refresh rebuilds the root and configured
services, preserves the blackboard, and resets node state; `with_state_preservation(true)`
also restores node state by stable `NodeId`, matching the hot-reload behavior.
`last_diff()` exposes the same added/removed/moved/renamed `TreeDiff` as hot reload;
`last_restored()` reports how many nodes loaded state in the latest refresh;
`last_restore_error()` reports a rejected restore; `last_reload()` bundles the same
metadata as a `ReloadReport`; `with_diff_history(n)` keeps a bounded history. Requests
happen on the calling thread;
use a worker thread or a custom `Client` timeout in high-latency environments. Includes
are available through `json_with_resolver` / `with_client_and_resolver`; version
migrations use `with_migrator` / `with_migrator_and_resolver`. `tick()` and
`refresh_now_with_world()` abort a Running old tree before replacing it; `poll()` and
`refresh_now()` have no world/time and cannot run abort callbacks.

Response bodies are limited to `MAX_REMOTE_CONFIG_BYTES` (1 MiB), must be UTF-8, and
are checked with `TreeSpec::validate` using `ValidationLimits::default()` before build.
Oversized or structurally excessive configurations are rejected. Body reads have a
total deadline (`DEFAULT_BODY_TIMEOUT`, 30 s; `with_body_timeout` changes it for
refreshes), so a slow trickle cannot block the caller indefinitely.

The default `Client` accepts only `http`/`https` URLs, enables `https_only` for
`https` URLs, follows at most five redirects, and requires every redirect to stay on
the same host without downgrading `https` to `http`. Pass a custom `Client` to
`with_client` to use a different policy; the verifier can then enforce the final URL.

Install a `ResponseVerifier` to enforce signatures, MACs, or allowlists before parsing:

```rust
struct SignatureVerifier;

impl playact::ResponseVerifier for SignatureVerifier {
    fn verify(
        &self,
        headers: &playact::remote_config::reqwest::header::HeaderMap,
        body: &[u8],
    ) -> Result<(), String> {
        // verify an Ed25519/HMAC signature from a header over `body`
        Ok(())
    }
}

let mut loader =
    RemoteTreeLoader::<World>::json_with_verifier(url, registry, SignatureVerifier)?;
```

The verifier runs on the initial request and every refresh; no unverified payload is
parsed. Override `verify_with_context` to bind a signature to the final URL after
redirects and the response status, or `verify_not_modified` to validate a 304 response
(which has no body and reuses the previously verified configuration).

## Async actions

`AsyncTask` is a runtime-agnostic handle:

```rust
pub trait AsyncTask: Send {
    fn poll(&mut self) -> Status;
    fn cancel(&mut self);

    // Optional: true when this task notifies the wake notifier on completion.
    fn is_event_driven(&self) -> bool { false }
}
```

`AsyncTask::poll()` may return `Skipped`; async composites follow the same
sequence/fallback/parallel/race tables as their synchronous counterparts and
propagate `Skipped` when all tasks are skipped. `Skipped` outcomes are persisted
in async-composite snapshots.

`AsyncAction` polls once per tick and cancels on preemption. Two adapters ship built in:

```rust
// std thread; cooperative cancellation
let action = AsyncAction::<World>::new("fetch", |_| {
    Box::new(ThreadTask::spawn(|cancel| {
        if cancel.is_cancelled() {
            return Status::Failure;
        }
        // blocking call / remote request
        Status::Success
    })) as Box<dyn AsyncTask>
});
```

```rust
// requires the `tokio` feature
let action = AsyncAction::<World>::new("fetch", |_| {
    Box::new(TokioTask::spawn(async move {
        // let result = client.call().await;
        Status::Success
    })) as Box<dyn AsyncTask>
});
```

- `TokioTask::spawn` uses the current runtime; outside a runtime it returns an
  immediately failing task instead of panicking.
- `TokioTask::spawn_on(&handle, future)` targets an explicit runtime handle.
- Cancel/drop aborts the Tokio task at an await point.
- Business errors are mapped to `Status` by the future/closure.

Compose tasks with `AsyncTaskStarter` and async composites:

```rust
use std::time::Duration;
use playact::prelude::*;

struct ReadyTask;
impl AsyncTask for ReadyTask {
    fn poll(&mut self) -> Status {
        Status::Success
    }
    fn cancel(&mut self) {}
}

fn ready() -> AsyncTaskStarter<()> {
    AsyncTaskStarter::new(|_: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
        Box::new(ReadyTask)
    })
}

let parallel = BehaviorTreeBuilder::<()>::new("parallel")
    .async_parallel_with_thresholds(
        Threshold::Any,
        Threshold::Any,
        vec![ready(), ready()],
    )
    .build()?;
let race = BehaviorTreeBuilder::<()>::new("race")
    .async_race(vec![ready(), ready()])
    .build()?;
let timeout = BehaviorTreeBuilder::<()>::new("timeout")
    .async_timeout(Duration::from_millis(500), ready())
    .build()?;
```

`AsyncSequence`, `AsyncFallback`, `AsyncParallel` (default all-success/any-failure
or custom thresholds), `AsyncRace`, and `AsyncTimeout` all participate in
snapshots when tasks implement `save_state` / `load_state`.

Event-driven wakeups let a `WakeDriver` sleep while tasks run:

```rust
let mut tree = BehaviorTreeBuilder::<()>::new("wake")
    .async_action("work", |ctx| {
        let wake = ctx.wake_notifier();
        Box::new(ThreadTask::spawn_with_wake(
            move |cancel| {
                if cancel.is_cancelled() {
                    Status::Failure
                } else {
                    Status::Success
                }
            },
            wake,
        ))
    })
    .build()?;
let driver = WakeDriver::new();
driver.install(tree.blackboard_mut());
let generation = driver.generation();
tree.tick(&mut world, Time::ZERO);
let outcome = driver.wait(tree.wake_hint(), Duration::ZERO, generation);
```

## Proc-macro DSL

Enable `macros` to write type-safe trees with `bt!`:

```rust
use playact::prelude::*;

let tree = playact::bt!(World, "player", reactive_selector {
    sequence {
        condition("low_hp", |ctx: &Context<'_, World>| ctx.world_ref().hp < 0.3),
        action("heal", |_| Status::Success),
    },
    action("patrol", |_| Status::Running),
})?;
```

The DSL covers sequences, selectors, random/weighted/utility selection, `parallel`,
`mem_parallel`, `race`, `after`, `simple_parallel`, `if_then_else`, `switch`,
decorators (including observers, filters, cooldowns, delays, hooks, status maps, and
guards), preconditions (`precondition`, `failure_if`, `success_if`, `skip_if`,
`while_true`, `only_if`, `on_start`), `action`, `condition`, `try_action`,
`async_*` nodes, expression nodes, events, commands, `wait*`, `set_value`, `subtree`,
and `raw(expression)`. Unknown node names report the nearest known keyword; wrong
child counts report the actual count. The macro still goes through the typestate
builder, so child-count mistakes are compile errors.

### Deriving blackboard state

`#[derive(BlackboardState)]` generates typed keys and read/write helpers for a
named-field struct:

```rust
#[derive(Clone, Debug, PartialEq, playact::BlackboardState)]
#[blackboard(prefix = "combat")]
struct CombatState {
    hp: i32,
    #[blackboard(rename = "max_hp")]
    max_hp: i32,
}

let mut board = Blackboard::new();
CombatState { hp: 80, max_hp: 100 }.write_to(&mut board);
assert_eq!(board.get(&CombatState::HP), Some(&80));
let restored = CombatState::read_from(&board);
```

Fields generate `SCREAMING_SNAKE_CASE` associated `Key<T>` constants (`HP`,
`MAX_HP`). Use `#[blackboard(prefix = "...")]` for a key prefix; without it keys are
namespaced by `module_path!()::StructName`. `write_to` / `read_from` require the
field types to be `Clone`.

### Deriving custom nodes

`#[derive(BtNode)]` generates the `Node` boilerplate for a custom struct. The struct
provides an inherent `tick` method:

```rust
#[derive(playact::BtNode)]
#[bt(world = World, name = "scan")]
struct Scan {
    #[bt(id)]
    id: playact::NodeId,
    #[bt(children)]
    children: Vec<playact::BoxedNode<World>>,
}

impl Scan {
    fn tick(&mut self, ctx: &mut playact::Context<'_, World>) -> playact::Status {
        // ...
        playact::Status::Success
    }
}
```

- `world = Type` is required and may be a concrete type or a struct generic
- `name` / `kind` override the defaults (struct name)
- `#[bt(id)]` accepts `NodeId` or `Option<NodeId>`
- `#[bt(children)]` generates `children` / `children_mut`
- Struct flags `abort`, `reset`, `own_state`, `state` generate delegation to
  inherent methods of the same names

## no_std

Disable default features to build the core with `alloc`:

```toml
[dependencies]
playact = { version = "0.5", default-features = false }
```

Available in the core: nodes, `BehaviorTree` (including services and snapshots),
builder, `Blackboard` (backed by `BTreeMap`), composites, decorators, leaves,
`CommandBuffer`, `SubtreeFactory`, `SubtreeSlot`, `SubtreeContract`,
`ScopedSubtree`, `EventQueue` / `EventKey`, `WaitUntil` / `WaitForEvent` /
`TryAction`, `MultiTracer`, and `describe`.

Requires `std`: `SharedBlackboard`, `AsyncAction` / `ThreadTask` / `TokioTask`,
`StatsTracer`, configuration, blackboard serialization, hot reload, remote config, and
`TracingTracer`.

`SubtreeFactory` uses `alloc::sync::Arc`, so no_std targets need atomic pointers.
The `macros` feature is no_std-compatible.

```text
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

## Feature flags

| Feature | Enables |
|---|---|
| default | `std`; pure standard library, zero third-party dependencies |
| `std` | Standard-library integrations; disabling it switches the core to `no_std + alloc` |
| `config` | `TreeSpec`, `NodeRegistry`, JSON parsing, typed parameters, includes, version migrations (requires `std`) |
| `schema` | `TreeSpec::json_schema()`, `NodeRegistry::json_schema()`, and `NodeRegistry::markdown_catalog()`, plus descriptions, params, and key value metadata (requires `config`) |
| `blackboard-serde` | `BlackboardCodec` typed blackboard serialization (requires `std`) |
| `snapshot-serde` | `TreeSnapshot` / `NodeIdSnapshot` JSON serialization (requires `std`) |
| `trace-record` | Owned `TraceRecord` / `TraceRecorder` and trace comparison (requires `std`) |
| `trace-serde` | `TraceRecorder` JSON export/import (requires `trace-record`) |
| `test-util` | `TestDriver` with virtual time and run-until helpers (requires `std` + `trace-record`) |
| `inspector` | HTML report with live statuses/timings and a zero-dependency debug HTTP server (requires `std`) |
| `diff-serde` | `TreeDiff::to_json()` serialization (requires `std`) |
| `toml` | TOML parser |
| `yaml` | YAML parser (`serde_yaml_ng`) |
| `ron` | RON parser |
| `tracing` | `TracingTracer` |
| `hot-reload` | `TreeWatcher` with `notify` file watching |
| `remote-config` | `RemoteTreeLoader` with `reqwest::blocking` |
| `tokio` | `TokioTask` adapter |
| `macros` | `playact-macros` `bt!` proc-macro DSL and `BtNode` / `BlackboardState` derives |
| `full` | All of the above |

## Threading model

- `Node<W>: Send` and `BehaviorTree<W>: Send`; `Sync` is not required.
- `W` does not need to be `Send`/`Sync`; the tree borrows `&mut W` only for a tick.
- Blackboard values must be `Send + Sync + 'static` so `Blackboard` can be
  shared safely; local boards stay lock-free.
- `SharedBlackboard` locks only around each `with_blackboard` /
  `with_blackboard_mut` closure (read/write lock), not for the whole tick.
- Hot-reload callbacks only send events from a background thread; rebuild and tick run
  on the caller's thread.
- Remote configuration requests run synchronously on the calling thread.
- Async tasks are polled on the tick thread; worker/remote cancellation is cooperative
  (Tokio tasks are aborted).
- Each AI usually owns its tree and blackboard; build multiple AIs with factories.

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
- `battle_ai`: deterministic 1D duel between a player and three goblins. Shows
  ReactiveSelector interrupts, Cooldown, Timeout, Inverter, Tracer, abort cleanup,
  and CommandBuffer/Executor separation.
- `battle_ai_config`: the same ideas driven by JSON configuration, typed parameters,
  and custom node factories.
- `battle_ai_showcase`: fully config-driven AI using services, `utility_selector`,
  `guard`, `try_action`, events, config-level `scoped`/`contract` boundaries,
  state-preserving hot reload, and structural reload diffs.
- `live_inspector`: a demo tree served at `http://127.0.0.1:7878/` with live
  statuses, timings, `/metrics`, and `/tree` endpoints.
- `reload_audit`: nested include hot reload with state preservation, revision and
  timestamp history, `/status.json`, and incremental `/diffs.json?since=`. Set
  `PLAYACT_AUDIT_SERVE=1` to keep the inspector running while you edit the config.
- `save_game`: persists a stateful tree and typed blackboard to JSON, rebuilds the
  tree, restores both, and verifies that progress resumes without re-running a
  completed step.
- `schema_export`: writes a registry-aware JSON Schema for editor completion of
  action, condition, predicate, key, custom, and subtree names, with optional
  descriptions, derived parameter schemas, typed key values, and a Markdown
  node catalog.
- `config_migration`: registers a v0 -> v1 migration, upgrades a root document
  and its include, builds the migrated tree, and ticks it through completion.
- `config_lint`: validates JSON, TOML, YAML, or RON configurations against the
  registry schema and then builds them, reporting field paths, accepting
  multiple files, and emitting a JSON report with `--json`. Exits nonzero when
  any file is invalid.

## Testing and benchmarks

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --all-features --examples
cargo bench -p playact
cargo doc --workspace --all-features --no-deps
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

- Unit tests cover every node, builder, config layer, reload, remote loading, snapshots,
  and the async adapters.
- Public-API integration tests and doctests exercise the crate as a user would.
- `tests/stress.rs` generates deterministic random trees (including services, weighted
  and utility selection, race, guard, and snapshot/restore) and checks tick, abort,
  reset, describe, and Send invariants.
- `tests/docs_links.rs` verifies that relative Markdown links in the READMEs and
  `docs/` resolve, skipping external URLs and fenced code.
- `benches/engine.rs` is a dependency-free microbenchmark suite for tick paths,
  blackboard access, construction, and describe output.
- CI runs stable and MSRV 1.95 on Linux, Windows, and macOS, an embedded no_std check,
  and warning-free builds for individual feature combinations.

## License

Apache-2.0. See [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE).
