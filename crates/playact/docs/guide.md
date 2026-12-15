# playact guide: from your first tree to a configurable AI

This is the narrative companion to the [API guide](api.md) and the
[configuration reference](config.md). It walks through the decisions you make
when adding `playact` to a game or automation tool: the tick model, state,
interruption, observability, configuration, persistence, and migrations.
Breaking-change upgrades are covered in the [migration guide](migration.md).

The complete programs behind the snippets are in
[`examples/`](../examples); every example runs with `cargo run -p playact
--example <name>` and the matching feature flags.

## 1. Install

```toml
[dependencies]
playact = "0.5"
```

Enable only the integrations you need:

```toml
[dependencies]
playact = { version = "0.5", features = ["config", "hot-reload", "macros"] }
```

The default build uses `std` and has no third-party dependencies. Disable
default features for a `no_std + alloc` core:

```toml
[dependencies]
playact = { version = "0.5", default-features = false }
```

MSRV is **Rust 1.95** (edition 2024). The full feature list and the modules each
feature gates are in the [crate README](../README.md#feature-flags).

## 2. The tick model

Five concepts cover almost everything:

| Concept | Role |
|---|---|
| `Status` | `Success`, `Failure`, `Running`, or `Skipped`: the only control-flow protocol |
| `Node<W>` | One behavior; implements `tick(&mut Context<W>) -> Status` |
| `Context<W>` | The current world, blackboard, time, tracer, and step budget |
| `World` (`W`) | Your application state, supplied by you and never owned by the tree |
| `Blackboard` | Per-tree typed slots for targets, caches, and commands |

A driver calls `tree.tick(&mut world, time)` once per logic frame. The tick must
not sleep, block, or start a hidden thread:

- Do one bounded step of work and return `Success` or `Failure`; or
- return `Running` when the work will continue on a later tick.

`Running` also means "this subtree can be interrupted". The engine may call
`abort` and then `reset` on it when a higher-priority branch preempts it.

`Skipped` means "neither success nor failure": a precondition or skip-aware
node may return it without ticking the node, and `while_true` returns it after
aborting a `Running` child. It is distinct from `Failure`: composites treat a
skipped child as neutral and move on rather than failing the branch.
`Status::is_completed()` is true only for `Success` and `Failure`;
`Status::is_terminal()` is true for every non-`Running` status. Preconditions
and other skip-aware nodes produce `Skipped`, while `Guard`, `While`, and
`Condition` keep their original `Failure` semantics.

## 3. Your first tree

The full program is [`examples/first_tree.rs`](../examples/first_tree.rs):

```rust
use playact::prelude::*;

struct World {
    hp: i32,
    enemy_hp: i32,
    potions: u8,
    attacks: u32,
}

fn main() -> Result<(), BuildError> {
    let mut tree = BehaviorTreeBuilder::<World>::new("first_tree")
        .reactive_selector(|b| {
            b.sequence(|b| {
                b.condition("low_hp", |ctx: &Context<'_, World>| {
                    let world = ctx.world_ref();
                    world.hp < 35 && world.potions > 0
                })
                .action("drink_potion", |ctx| {
                    let world = ctx.world();
                    world.potions -= 1;
                    world.hp = (world.hp + 25).min(100);
                    Status::Success
                })
            })
            .sequence(|b| {
                b.condition("enemy_alive", |ctx: &Context<'_, World>| {
                    ctx.world_ref().enemy_hp > 0
                })
                .action("attack", |ctx| {
                    let world = ctx.world();
                    world.enemy_hp = (world.enemy_hp - 20).max(0);
                    world.attacks += 1;
                    Status::Success
                })
            })
            .action("idle", |ctx| {
                ctx.world().hp = (ctx.world().hp + 2).min(100);
                Status::Success
            })
        })
        .build()?;

    let mut world = World { hp: 30, enemy_hp: 60, potions: 1, attacks: 0 };
    for frame in 0..10 {
        let status = tree.tick(&mut world, Time::from_millis(frame * 100, 100));
        println!("{frame}: {status:?}");
    }
    assert_eq!(world.enemy_hp, 0);
    Ok(())
}
```

Why a `ReactiveSelector`? It re-evaluates its children from the top every tick.
That is how emergency healing interrupts an attack in progress. The inner
`Sequence` nodes give each priority a condition followed by an action:

- **Sequence** is memory-based: it stays on a `Running` child and never re-runs
  steps that already succeeded.
- **Selector** is memory-based: it tries the next child on `Failure` and stays on
  a `Running` child.
- **ReactiveSequence / ReactiveSelector** re-check higher priorities every tick
  and preempt a `Running` branch when a higher-priority branch becomes eligible.

Empty composites are valid but usually a configuration mistake: an empty
`Sequence` returns `Success`, an empty `Selector` returns `Failure`, and an empty
`Parallel` returns `Success`.

## 4. Running, interruption, and cleanup

The engine distinguishes abandoning a subtree from resetting it:

- `abort(ctx)` releases external resources: subscriptions, held channels, open
  menus, command-buffer entries.
- `reset()` clears internal progress so the node can run again from the start.

When a `Running` branch is preempted, built-in composites call
`Context::abort_child`, which emits an `Abort` trace event, calls `abort`, and
then calls `reset`. `BehaviorTree::abort(&mut world, time)` does the same for a
whole Running tree and its services; a terminal tree is only reset, because
nothing can be Running.

A custom leaf can hook both steps:

```rust
let channel = Action::new("wait_for_buyer", |_| Status::Running)
    .with_abort(|_| {
        // close the trade window, release the escrow, ...
    })
    .with_reset(|| {
        // clear counters so the next activation starts cleanly
    });
```

A few rules follow from this design:

1. Return `Running` only when the node can resume, and make interruption safe.
2. Do not perform a side effect twice just because a node was re-ticked.
3. Keep application-lifetime state in the world; keep per-tree working state in
   the blackboard or node fields.
4. If a decorator's state must survive preemption, persist it outside the node
   (for example in a blackboard slot). `Cooldown`, `Throttle`, and `Limiter` are
   per-activation by design.

### Step budgets

A single tick must not run unbounded loops. `Repeat` is capped at
`MAX_REPEAT_STEPS_PER_TICK`, and the whole tree shares a tick-wide step budget:

```rust
let mut tree = BehaviorTree::new(root).with_step_budget(4_096);
```

`Repeat` consumes one step per iteration and returns `Running` when the budget
is exhausted, so the rest of the work resumes next frame. Custom loop nodes
should call `ctx.consume_step()` before each iteration and return `Running` when
it returns `false`. The default budget is `DEFAULT_STEP_BUDGET` (65,536).

## 5. World and blackboard

Both store data, but they have different lifetimes and ownership:

- **World**: your game state, owned by the driver and passed as `&mut W` to every
  tick. The tree never stores it.
- **Blackboard**: per-tree typed slots that persist across ticks. Use it for
  targets, cooldowns, cached queries, and command buffers.

Declare keys once and let the compiler enforce the value type:

```rust
use playact::prelude::*;

static TARGET: Key<u32> = Key::new("combat.target");
static COMMANDS: Key<CommandBuffer<Command>> = Key::new("combat.commands");

fn remember_target(ctx: &mut Context<'_, World>, target: u32) {
    ctx.blackboard().set(&TARGET, target);
}

fn push_command(ctx: &mut Context<'_, World>, command: Command) {
    ctx.blackboard()
        .get_or_insert_with(&COMMANDS, CommandBuffer::new)
        .push(command);
}
```

`Key` is `Copy`, `Send`, `Sync`, and `'static`; blackboard values must be
`Send + Sync`. There is no runtime string-keyed lookup. Two keys with the same
name and type share a slot. Wrap names with the `key!` macro to namespace them
by module:

```rust
static TARGET: Key<u32> = playact::key!("target");
```

For state shared by several trees or threads, use `SharedBlackboard`; each tree
keeps its own node state. Trees ticked on a shared board access it through
`ctx.with_blackboard` / `ctx.with_blackboard_mut`:

```rust
use playact::prelude::*;

static HP: Key<i32> = Key::new("combat.hp");

let mut tree = BehaviorTreeBuilder::<()>::new("spend_hp")
    .action("spend", |ctx| {
        // Works on both local and shared blackboards.
        let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
        ctx.with_blackboard_mut(|board| {
            board.set(&HP, (hp - 10).max(0));
        });
        Status::Success
    })
    .build()?;

let shared = SharedBlackboard::new();
shared.with_mut(|board| {
    board.set(&HP, 100);
});
shared.tick(&mut tree, &mut (), Time::ZERO);

assert_eq!(shared.with(|board| board.get(&HP).copied()), Some(90));
```

> [!WARNING]
> Raw `ctx.blackboard()` / `ctx.blackboard_ref()` remain available for local
> boards, but **panic on a `SharedBlackboard`**. Keep board closures short, do
> not tick children or re-enter the same board inside a closure, and ensure all
> blackboard values and listener captures are `Send + Sync`. See the
> [migration guide](migration.md) for before/after conversions and guard APIs.

For named fields, `#[derive(BlackboardState)]` generates typed keys and
`write_to` / `read_from` helpers:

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
assert_eq!(CombatState::read_from(&board).map(|s| s.hp), Some(80));
```

## 6. Time and stateful nodes

`Time` is supplied by the driver; the engine never reads the clock. `Wait` and
`WaitUntil` compare the provided time, which makes tests and replays
deterministic:

```rust
tree.tick(&mut world, Time::from_millis(1_000, 16));
```

Useful stateful decorators:

- `Cooldown`: after a success by default, blocks the child for a duration; use
  `CooldownTrigger::Failure` / `Any` (builder `cooldown_on_failure` /
  `cooldown_on_any`) to trigger on other completed statuses (`Success`/`Failure`;
  `Skipped` does not trigger).
- `Throttle`: limits terminal results to a quota per time window.
- `Limiter`: caps terminal results per activation.
- `Repeat`: runs the child a fixed number of successful times.
- `Timeout`: fails a Running child after a duration and aborts it.
- `Delay`, `RetryBackoff`, `RunOnce`, `EntryAction`, `ExitAction`, `StatusMap`:
  delayed starts, exponential backoff, cached-once execution, entry/exit hooks,
  and status remapping.

`Cooldown`, `Throttle`, and `Limiter` state is per activation; preemption's
`abort → reset` clears it. Store the timestamp or quota in a blackboard slot if
it must survive a branch switch. All of these nodes implement `Node::save_state`,
so their progress is included in snapshots.

### Preconditions (BehaviorTree.CPP 4.x semantics)

Wrap any child with preconditions. They are evaluated in this order before the
child starts: `failure_if → success_if → skip_if → while_true → only_if →
on_start`.

```rust
use playact::prelude::*;

let mut tree = BehaviorTreeBuilder::<World>::new("attack")
    .precondition(
        Preconditions::new()
            .failure_if(|ctx| ctx.world_ref().stunned)
            .only_if(|ctx| ctx.world_ref().has_target)
            .while_true(|ctx| ctx.world_ref().target_alive)
            .on_start(|ctx| {
                ctx.world().attacks += 1;
                Status::Success
            }),
        |b| b.action("swing", |_| Status::Success),
    )
    .build()?;
```

- `failure_if(true)` returns `Failure`; `success_if(true)` returns `Success`.
- `skip_if(true)` / `only_if(false)` / `while_true(false)` return `Skipped`.
- `while_true` is also re-evaluated while the child is `Running` or an `on_start`
  hook is retrying; if it turns false, the running child or hook is aborted
  (`AbortReason::Precondition`) and the wrapper returns `Skipped`.
- `on_start` runs once before the first child tick of each activation. `Success`
  continues to the child, `Running` retries the hook next tick, and
  `Failure`/`Skipped` end the activation.
- Precondition wrappers are transparent to `name`, `kind`, `id`, `children`,
  `describe`, and traces. Snapshots also include the wrapper's activation state,
  so a snapshot can only be restored into a tree with the same preconditioned
  wrapper structure; wrapped and unwrapped snapshots are not interchangeable.

The `bt!` macro provides `precondition <expr>` and the shorthand decorators
`failure_if`, `success_if`, `skip_if`, `while_true`, `only_if`, and `on_start`,
for example `skip_if(cond) { action("child", |_| Status::Success) }`.

### `Skipped` vs `Guard`, `While`, `Condition`, and `skip_if`

These gates look similar but return different statuses:

| Node / precondition | Condition false | Effect in a `Sequence` |
|---|---|---|
| `Guard` | `Failure` | stops the sequence; later children do not run |
| `Condition` | `Failure` | stops the sequence; later children do not run |
| `While` | `Success` (and aborts a running child) | the decorator finishes successfully |
| `skip_if(true)` / `only_if(false)` / `while_true(false)` | `Skipped` | the sequence skips it and continues; all children skipped returns `Skipped` |

Compare `Guard` with `skip_if`:

```rust
use playact::prelude::*;

let mut world = ();

// Guard false -> Failure; the Sequence stops before patrol.
let mut guarded = BehaviorTreeBuilder::<()>::new("guarded")
    .sequence(|b| {
        b.guard(|_| false, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(guarded.tick(&mut world, Time::ZERO), Status::Failure);

// skip_if true -> attack is Skipped; the Sequence still runs patrol.
let mut skipped = BehaviorTreeBuilder::<()>::new("skipped")
    .sequence(|b| {
        b.skip_if(|_| true, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(skipped.tick(&mut world, Time::ZERO), Status::Success);

// Every child skipped -> the Sequence returns Skipped, not Failure.
let mut all_skipped = BehaviorTreeBuilder::<()>::new("all_skipped")
    .sequence(|b| {
        b.skip_if(|_| true, |b| b.action("attack", |_| Status::Success))
            .only_if(|_| false, |b| b.action("patrol", |_| Status::Success))
    })
    .build()?;
assert_eq!(all_skipped.tick(&mut world, Time::ZERO), Status::Skipped);
```

Compare `Condition` with `only_if`:

```rust
let mut world = ();

// Condition false -> Failure.
let mut condition = BehaviorTreeBuilder::<()>::new("condition")
    .sequence(|b| {
        b.condition("ready", |_| false)
            .action("attack", |_| Status::Success)
    })
    .build()?;
assert_eq!(condition.tick(&mut world, Time::ZERO), Status::Failure);

// only_if false -> Skipped; the Sequence continues with patrol.
let mut only_if = BehaviorTreeBuilder::<()>::new("only_if")
    .sequence(|b| {
        b.only_if(|_| false, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(only_if.tick(&mut world, Time::ZERO), Status::Success);
```

Compare `While` with `while_true` while the child is `Running`:

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

let mut world = ();

// While: when the condition turns false, abort the child and return Success.
let active = Arc::new(AtomicBool::new(true));
let check = Arc::clone(&active);
let mut looping = BehaviorTreeBuilder::<()>::new("while")
    .while_do(
        move |_| check.load(Ordering::Relaxed),
        |b| b.action("hold", |_| Status::Running),
    )
    .build()?;
assert_eq!(looping.tick(&mut world, Time::ZERO), Status::Running);
active.store(false, Ordering::Relaxed);
assert_eq!(
    looping.tick(&mut world, Time::from_millis(16, 16)),
    Status::Success
);

// while_true: when the condition turns false, abort the child and return Skipped.
let alive = Arc::new(AtomicBool::new(true));
let check = Arc::clone(&alive);
let mut preconditioned = BehaviorTreeBuilder::<()>::new("while_true")
    .while_true(
        move |_| check.load(Ordering::Relaxed),
        |b| b.action("hold", |_| Status::Running),
    )
    .build()?;
assert_eq!(
    preconditioned.tick(&mut world, Time::ZERO),
    Status::Running
);
alive.store(false, Ordering::Relaxed);
assert_eq!(
    preconditioned.tick(&mut world, Time::from_millis(32, 16)),
    Status::Skipped
);
```

Preconditions short-circuit in order and can transform a skipped result when
needed:

```rust
let mut world = ();
let never_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
let never_runs_in = std::sync::Arc::clone(&never_runs);

// failure_if is checked before skip_if; the child is not ticked.
let mut failure_first = BehaviorTreeBuilder::<()>::new("failure_first")
    .precondition(
        Preconditions::<()>::new()
            .skip_if(|_| true)
            .failure_if(|_| true),
        |b| {
            b.action("never_runs", move |_| {
                never_runs_in.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Status::Success
            })
        },
    )
    .build()?;
assert_eq!(failure_first.tick(&mut world, Time::ZERO), Status::Failure);
assert_eq!(
    never_runs.load(std::sync::atomic::Ordering::Relaxed),
    0
);

// StatusMap can treat Skipped as Success when a skipped branch should count.
let mut mapped = BehaviorTreeBuilder::<()>::new("map_skipped")
    .status_map_with_skipped(
        Status::Success,
        Status::Failure,
        Status::Running,
        Status::Success,
        |b| b.skip_if(|_| true, |b| b.action("optional", |_| Status::Success)),
    )
    .build()?;
assert_eq!(mapped.tick(&mut world, Time::ZERO), Status::Success);
```

See [`examples/skip_and_guard.rs`](../examples/skip_and_guard.rs) for a runnable
program covering all of these cases.

### New node recipes

```rust
use playact::prelude::*;

// Status mapping + entry/exit hooks.
let mut tree = BehaviorTreeBuilder::<()>::new("mapped")
    .status_map(Status::Success, Status::Success, Status::Running, |b| {
        b.entry_action(
            |_| Status::Success,
            |b| {
                b.exit_action(
                    |_| Status::Success,
                    |b| b.action("work", |_| Status::Success),
                )
            },
        )
    })
    .build()?;
```

```rust
// Declarative events and dynamic commands.
let tree = BehaviorTreeBuilder::<World>::new("events")
    .sequence(|b| {
        b.publish_broadcast_event("signal", SIGNAL, 7_u32)
            .wait_for_any_event(vec![EVENT_A, EVENT_B])
            .on_any_broadcast_event(vec![SIGNAL, OTHER_SIGNAL], |b| {
                b.action("interruptible", |_| Status::Running)
            })
            .emit_command_with("attack", &COMMANDS, |ctx| {
                Command::Attack(ctx.world().target)
            })
    })
    .build()?;
```

```rust
// Expression scripts with builtins and control flow.
use playact::expr::{ExprKeySpec, compile_script};
use std::sync::Arc;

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
```

```rust
// Async composites: parallel thresholds, race, and timeout.
use playact::prelude::*;
use std::time::Duration;

struct ReadyTask;
impl AsyncTask for ReadyTask {
    fn poll(&mut self) -> Status {
        Status::Success
    }
    fn cancel(&mut self) {}
}

fn ready_step() -> AsyncTaskStarter<()> {
    AsyncTaskStarter::new(|_: &mut Context<'_, ()>| -> Box<dyn AsyncTask> {
        Box::new(ReadyTask)
    })
}

let parallel = BehaviorTreeBuilder::<()>::new("parallel")
    .async_parallel_with_thresholds(
        Threshold::Any,
        Threshold::Any,
        vec![ready_step(), ready_step()],
    )
    .build()?;
let race = BehaviorTreeBuilder::<()>::new("race")
    .async_race(vec![ready_step(), ready_step()])
    .build()?;
let timeout = BehaviorTreeBuilder::<()>::new("timeout")
    .async_timeout(Duration::from_millis(500), ready_step())
    .build()?;
```

For detailed signatures, config fields, and more complete examples, see
[API guide §16](api.md#16-runtime-extensions).

## 7. Debugging and observability

`Tracer` receives structured `Enter`, `Exit`, `Abort`, and `Error` events. The
built-in `StatsTracer` aggregates per-node ticks, errors, and aborts and can
render Prometheus text or a status tree:

```rust
use playact::prelude::*;

let stats = StatsTracer::new();
tree.set_tracer(Some(Box::new(stats.clone())));
tree.tick(&mut world, Time::ZERO);

println!("{}", stats.render_prometheus());
println!("{}", stats.render_tree(&tree));
```

`tree.describe()` returns a structural `TreeDescription` with ASCII, Graphviz
DOT, and Mermaid renderings. For a live view, the optional `inspector` feature
serves `/`, `/metrics`, `/tree`, `/status.json`, health, and diff endpoints:

```rust
let mut server = InspectorServer::bind("127.0.0.1:7878")?
    .with_allowed_hosts(["localhost"])
    .with_auth_token("dev-token");
server.poll(&tree, Some(&stats))?;
```

See [`examples/live_inspector.rs`](../examples/live_inspector.rs) for a complete
loop. The inspector has no TLS, validates `Host`, requires `Host` for HTTP/1.1,
and should be bound to loopback and used only in debug builds. Set a token when
other local users can reach the port.

## 8. Configuration-driven trees

The `config` feature turns a serialized `TreeSpec` into a `BehaviorTree` through
a `NodeRegistry`. Register only the leaves your application supports; unknown
names become typed build errors with a configuration path.

### 8.1 Registry and typed parameters

```rust
use playact::config::NodeRegistry;
use playact::prelude::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct AttackParams {
    damage: i32,
}

let mut registry = NodeRegistry::<World>::new();
registry.action::<AttackParams>("attack", |params| {
    let damage = params.damage;
    move |ctx: &mut Context<'_, World>| {
        ctx.world().enemy_hp -= damage;
        Status::Success
    }
})?;
```

Register conditions, fallible actions, async actions, predicates, switch keys,
set-value keys, event keys, utility scores, custom factories, and subtree
templates the same way. `NodeRegistry::json_schema()` injects the registered
names and derived parameter schemas so editors can autocomplete real
configurations.

### 8.2 Specs, includes, and limits

```rust
use playact::config::{BuildLimits, FsIncludeResolver, TreeSpec};

let spec = TreeSpec::from_json_str(config_text)?;
let resolver = FsIncludeResolver::json("config/")?;
let tree = spec.build_with_resolver_and_limits(
    &registry,
    &resolver,
    BuildLimits::default(),
)?;
```

- `TreeSpec::from_toml_str`, `from_yaml_str`, and `from_ron_str` are available
  behind their features.
- Includes resolve relative to the resolver's base and cannot escape it.
- Cycles are detected by canonical file identity.
- `BuildLimits` bounds total nodes, include count, include depth, and structural
  depth. The defaults are deliberately finite; lower them further for untrusted
  configuration.
- YAML aliases are rejected before deserialization to prevent alias bombs.

For an untrusted document, validate before building and cap the input size:

```rust
use playact::config::ValidationLimits;

spec.validate(&ValidationLimits::default())?;
spec.build_with_limits(&registry, BuildLimits::default())?;
```

### 8.3 Hot reload

```rust
use std::time::Duration;
use playact::config::{FsIncludeResolver, NodeRegistry};
use playact::hot_reload::TreeWatcher;

let resolver = FsIncludeResolver::json("config/")?;
let mut watcher = TreeWatcher::<World>::json_with_resolver(
    "config/root.json",
    registry,
    resolver,
)?
.with_debounce(Duration::from_millis(100))
.with_state_preservation(true);

loop {
    // Applies a reloaded tree and aborts the old Running tree if needed.
    let status = watcher.tick(&mut world, time)?;
    // ... use status ...
}
```

- `poll()` only reports whether a reload was applied; it does not abort a
  Running old tree. Prefer `tick` or `reload_now_with_world` in a live loop.
- `with_state_preservation(true)` restores state by stable `NodeId`; IDs that
  disappear or change shape are left in their reset state and reported through
  the reload report.
- The blackboard is moved to the new tree; the world is untouched.
- Include files are watched and rebuilt through the same build limits.

[`examples/reload_audit.rs`](../examples/reload_audit.rs) walks through nested
includes, diffs, and a state-preserving reload.

### 8.4 Remote configuration

```rust
use playact::remote_config::RemoteTreeLoader;

let mut loader = RemoteTreeLoader::<World>::json(
    "https://config.example.com/ai.json",
    registry,
)?
.with_refresh_interval(std::time::Duration::from_secs(30))
.with_state_preservation(true);

loader.tick(&mut world, time)?;
```

The loader validates HTTP(S) URLs, restricts redirects to the same host, applies
a body-read deadline, and limits response size. Use `ResponseVerifier` to check
content hashes or signatures before applying a payload. `refresh_now_with_world`
applies a refresh immediately and aborts a Running old tree; plain `refresh_now`
does not.

### 8.5 The CLI

The workspace ships `playact-cli` for configuration work:

```text
cargo run -p playact-cli -- lint --schema schema.json config/*.toml
cargo run -p playact-cli -- convert --recursive --format yaml config/root.json dist/config
cargo run -p playact-cli -- fmt config/*.toml
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- diff config/old.json config/new.json
cargo run -p playact-cli -- migrate --manifest migrations.json config/root.json
```

`lint` accepts JSON, TOML, YAML, and RON and follows includes; `convert`, `fmt`,
and `migrate` validate before writing and replace files atomically. Every
configuration node and field is documented in the
[configuration reference](config.md).

## 9. Snapshots and persistence

A snapshot captures node-internal state, not the world, blackboard values, or
closure captures. Two forms are available:

- `snapshot_by_id()` / `restore_by_id()` use stable `NodeId`s and tolerate child
  reordering. Prefer this form for configuration-driven trees.
- `snapshot()` / `restore()` use the structural shape, including service count.
  Use it only when the tree structure is guaranteed unchanged.

```rust
use playact::prelude::*;

let snapshot = tree.snapshot_by_id()?;
let json = snapshot.to_json();

// Later, after rebuilding the same tree:
let snapshot = NodeIdSnapshot::from_json(&json)?;
restored.restore_by_id(&snapshot)?;
```

Assign IDs in the builder with `.id("...")` or in configuration with the
`identified` node; only nodes with IDs participate in ID-keyed snapshots.

For typed blackboard persistence, use the `blackboard-serde` feature:

```rust
let mut codec = BlackboardCodec::new();
codec.register(&SCORE)?;
let bytes = codec.encode(tree.blackboard())?;
// ...
codec.decode(restored.blackboard_mut(), &bytes)?;
```

Restore prechecks reject unsupported versions, duplicate tree IDs, unknown IDs
(for `restore_by_id`), and shape mismatches before resetting the tree. A node
that rejects its own state can still leave a partially restored tree, so treat
snapshots as untrusted input and validate them at the process boundary.
[`examples/save_game.rs`](../examples/save_game.rs) demonstrates a full save and
resume, including the assertion that a completed step is not re-run.

Compare two snapshots without applying them:

```rust
let diff = old_snapshot.diff(&new_snapshot);
if !diff.is_empty() {
    println!("root changed: {}", diff.root_changed);
    println!("services added/removed/changed: {:?}/{:?}/{:?}",
        diff.services_added, diff.services_removed, diff.services_changed);
}
let id_diff = old_id_snapshot.diff(&new_id_snapshot);
println!("added ids: {:?}", id_diff.added);
```

`TreeSnapshot::diff` returns `TreeSnapshotDiff`; `NodeIdSnapshot::diff` returns
`NodeIdSnapshotDiff` with sorted `added`, `removed`, and `changed` IDs.

## 10. Migrations

### 10.1 Configuration schema versions

`TreeSpec` carries a `version`. Define migrations for older documents and use
the migrator before parsing; included files are migrated independently:

```rust
use playact::config::{ConfigError, ConfigMigrator, FsIncludeResolver};
use serde_json::Value;

let migrator = ConfigMigrator::new()
    .with_migration(0, |mut document: Value| {
        let object = document
            .as_object_mut()
            .ok_or_else(|| ConfigError::new("legacy document must be an object"))?;
        let tree = object
            .remove("tree")
            .ok_or_else(|| ConfigError::with_path("tree", "missing tree"))?;
        object.insert(String::from("root"), tree);
        Ok(document)
    })?;

let spec = migrator.parse_json_str(text)?;
let resolver = FsIncludeResolver::auto_with_migrator("config/", migrator)?;
let tree = spec.build_with_resolver(&registry, &resolver)?;
```

See [`examples/config_migration.rs`](../examples/config_migration.rs). The CLI
can apply declarative migrations without application code: rename fields, map
values, remove fields, set defaults, and scale numbers, with `--check`,
`--diff`, `--patch`, `--strict`, and include-aware staging. The rule format and
the manifest schema are documented in the
[configuration reference](config.md#version-migration).

### 10.2 Snapshot versions

`TreeSnapshot` and `NodeIdSnapshot` carry explicit version numbers
(`SNAPSHOT_VERSION`, `NODE_ID_SNAPSHOT_VERSION`). Restore rejects unsupported
versions before touching the tree. If you change a node's state encoding, bump
its version or reject old bytes in `Node::load_state`; do not silently
reinterpret them.

### 10.3 Upgrading playact

- Read [CHANGELOG.md](../../../CHANGELOG.md) and the
  [migration guide](migration.md) before a major or minor upgrade; they cover the
  per-access shared blackboard lock, `Send + Sync` blackboard/listener bounds, and
  behavior changes such as `RandomSelector` activation semantics, `Switch`
  defaults, the tick step budget, and inspector Host handling.
- `SharedBlackboard` migration: replace `ctx.blackboard()` / `ctx.blackboard_ref()`
  in nodes that may run on a shared board with `ctx.with_blackboard` /
  `ctx.with_blackboard_mut`; do not tick children or re-enter the same board
  inside a board closure; update non-`Send + Sync` value and listener captures.
- Cargo features are additive; removing a feature flag deletes the corresponding
  types and methods at compile time, not at runtime.
- The MSRV is declared in `Cargo.toml` and validated in CI. Check it before
  upgrading in a pinned toolchain environment.

## 11. Common pitfalls

| Symptom | Cause and fix |
|---|---|
| A step runs twice after interruption | The node returned `Success` but had unfinished work, or does side effects before checking state. Make terminal transitions atomic. |
| `Running` never ends | The node waits for external data that is never polled. Poll once per tick and return `Success`/`Failure` when resolved. |
| Cooldown/quota resets unexpectedly | Preemption calls `abort → reset`; per-activation state is cleared. Persist it in a blackboard slot if it must survive. |
| `RandomSelector` does not retry a branch | By design: one activation never retries a failed branch. Re-activate the selector by letting it return terminal. |
| `Switch` misses the default branch | Configure `default` (or `.with_default(...)`); without it missing/unmatched keys return `Failure`. |
| Snapshot restore rejects all nodes | IDs are missing, duplicated, or the tree shape changed. Use `restore_by_id_matching` for renames, or `restore` only for identical shapes. |
| A loaded tree stalls the process | Parse untrusted config with `ValidationLimits`/`BuildLimits`, cap file sizes, and set a tick step budget. |
| Inspector exposed to the network | Bind loopback, keep the Host allowlist, and set `with_auth_token`; the inspector has no TLS. |
| Tick cost grows over time | A node accumulates commands or blackboard entries without draining them; drain buffers in the driver after all agents tick. |

## 12. Where to go next

- [API guide](api.md): method tables, scenarios, and feature recipes.
- [Configuration reference](config.md): every node, field, default, and
  migration rule.
- [`examples/`](../examples): combat, config, hot reload, inspector, save/load,
  schema export, migrations, and linting.
- [CHANGELOG](../CHANGELOG.md) and [security policy](../../../SECURITY.md).
