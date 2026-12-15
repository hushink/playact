# Migration guide: shared blackboard and 0.5+ changes

[简体中文](migration.zh-CN.md)

This guide covers breaking changes introduced in `playact` 0.5 and the current
development line, with before/after examples. For the complete
change list see the root [CHANGELOG](../../../CHANGELOG.md); for node and API
details see the [API guide](api.md) and the [configuration reference](config.md).

## 1. `SharedBlackboard`: per-access lock instead of whole-tick lock

### What changed

`SharedBlackboard` now wraps `Arc<RwLock<Blackboard>>`. Ticking a tree no longer
holds the board lock for the whole tick:

- `Context::with_blackboard(|board| ...)` takes a shared read lock.
- `Context::with_blackboard_mut(|board| ...)` takes an exclusive write lock, so
  all mutations inside one closure form one atomic transaction.
- `Context::blackboard()` / `Context::blackboard_ref()` remain the lock-free
  local-board fast path and **panic** when the context runs on a shared board.
- Reentering the same shared board while a closure or guard is active also
  **panics** (thread-local detection) instead of deadlocking.
- `BehaviorTree::tick_with_shared_blackboard` and
  `abort_with_shared_blackboard` are available; `SharedBlackboard::tick` /
  `abort` delegate to them.
- `SharedBlackboard::lock` / `try_lock` return `SharedWriteGuard`;
  `read_lock` / `try_read_lock` return `SharedReadGuard`.

### Before / after: a custom action

Before (direct access, no longer valid on a shared board):

```rust
use playact::prelude::*;

static HP: Key<i32> = Key::new("combat.hp");
static LAST_DAMAGE: Key<i32> = Key::new("combat.last_damage");
static TARGET_VISIBLE: Key<bool> = Key::new("combat.target_visible");

let old_tree = BehaviorTreeBuilder::<()>::new("hit")
    .action("hit", |ctx| {
        let hp = ctx.blackboard_ref().get(&HP).copied().unwrap_or(0);
        ctx.blackboard().set(&HP, hp - 10);
        Status::Success
    })
    .build()?;
```

After (works on both local and shared boards):

```rust
use playact::prelude::*;

static HP: Key<i32> = Key::new("combat.hp");

let new_tree = BehaviorTreeBuilder::<()>::new("hit")
    .action("hit", |ctx| {
        let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
        ctx.with_blackboard_mut(|board| {
            board.set(&HP, hp - 10);
        });
        Status::Success
    })
    .build()?;
```

Prefer one write closure when a read-modify-write must be atomic:

```rust
ctx.with_blackboard_mut(|board| {
    let hp = board.get(&HP).copied().unwrap_or(0);
    board.set(&HP, (hp - 10).max(0));
    board.set(&LAST_DAMAGE, 10_i32);
});
```

Do not call `ctx.with_blackboard` / `ctx.with_blackboard_mut` inside another
board closure, and do not tick children inside a closure:

```rust
// Panics on a shared board: reentrant access.
ctx.with_blackboard_mut(|board| {
    ctx.with_blackboard(|inner| {
        let _ = inner.get(&HP);
    });
});
```

When a node only needs read access, use the read-lock variant so multiple trees
can run it concurrently:

```rust
let visible = ctx.with_blackboard(|board| {
    board.get(&TARGET_VISIBLE).copied().unwrap_or(false)
});
```

### Direct `SharedBlackboard` access

```rust
let shared = SharedBlackboard::new();
shared.with_mut(|board| {
    board.set(&HP, 100);
});

let hp = shared.with(|board| board.get(&HP).copied());
assert_eq!(hp, Some(100));

let guard = shared.read_lock();
assert_eq!(guard.get(&HP), Some(&100));
drop(guard);

let mut write = shared.lock();
write.set(&HP, 80);
```

`SharedBlackboard::into_inner` recovers the board when no other clone exists.
Poisoned locks are recovered by taking the inner value, and `try_lock` /
`try_read_lock` return `None` under contention (including same-thread reentry).

### Blackboard values and listeners are `Send + Sync`

This is a breaking API change required for `Blackboard: Sync`:

- `Key<T>` and blackboard methods require `T: Send + Sync + 'static`.
- `Blackboard::set` / `get` / `remove` / `on_change` / `on_change_key` /
  `on_change_where` value and listener bounds are `Send + Sync + 'static`.
- Values such as `Rc<T>`, `RefCell<T>`, and `Cell<T>` no longer compile as
  blackboard values; use `Arc<Mutex<T>>` / `Arc<RwLock<T>>` or pass mutable state
  through the world `W`.

`Blackboard::on_change` listeners also must be `Send + Sync`:

```rust
use std::sync::{Arc, atomic::{AtomicU32, Ordering}};

let counter = Arc::new(AtomicU32::new(0));
let counter_in = Arc::clone(&counter);
let id = board.on_change_key(&HP, move |_change| {
    counter_in.fetch_add(1, Ordering::Relaxed);
});
```

### Migration checklist

1. Replace every `ctx.blackboard()` / `ctx.blackboard_ref()` in nodes that may
   run on a `SharedBlackboard` with `ctx.with_blackboard_mut` /
   `ctx.with_blackboard`.
2. Keep read closures short; merge related writes into one
   `with_blackboard_mut` closure.
3. Do not tick children or re-enter the same blackboard inside a closure.
4. Change non-`Send + Sync` blackboard values and listener captures to
   thread-safe equivalents (`Arc<Mutex<_>>`, atomics, owned channels, etc.).
5. Replace raw `SharedBlackboard::lock` assumptions with guard usage if you
   match on the return value; `lock()` and `try_lock()` now return
   `SharedWriteGuard`.
6. For custom wrappers around `SharedBlackboard::tick`, prefer
   `BehaviorTree::tick_with_shared_blackboard` / `abort_with_shared_blackboard`
   or keep calling `SharedBlackboard::tick` / `abort`.

## 2. 0.5+ behavior and API additions to review

These are additive or behavior clarifications worth checking during an upgrade:

- **`AbortReason` gained `Changed` and `Mapped`**. Exhaustive `match` statements
  over `AbortReason` need new arms (or a wildcard).
- **`EntryAction` / `ExitAction` real-node hooks are traced**. Their events use
  `trace::ENTRY_HOOK_PATH_INDEX` and `trace::EXIT_HOOK_PATH_INDEX` so they do not
  collide with the wrapped child path.
- **`Context::wake_notifier` and `AsyncTask::is_event_driven`** allow
  event-driven drivers to sleep while async work runs. Tasks default to
  `false`, preserving polling behavior; `ThreadTask::spawn_with_wake` /
  `TokioTask::spawn_with_wake` notify the captured notifier on completion.
- **Async composites and `AsyncAction` snapshots** persist per-task state when
  the task implements `AsyncTask::save_state` / `load_state`; snapshot bytes
  from older unreleased builds of `AsyncParallel` are rejected by the new
  versioned state format.
- **Config build errors** (`ConfigBuildErrorKind`) and `BuildError` are
  non-exhaustive; match with a wildcard when adding new node/build error cases.
- **Blackboard listener filtering** adds `on_change_where` and `on_change_key`;
  existing `on_change` keeps receiving all mutations.
- **Expression scripts** now accept `if` / `else if` / `else` and `while` with
  step-budget enforcement. Existing assignment-only scripts remain valid.

## 3. 0.6: `Status::Skipped` and preconditions

### What changed

- **`Status` gained `Skipped` and is now `#[non_exhaustive]`.** Update every
  exhaustive `match` over `Status` (with `Status::Skipped` and/or `_`).
- **`Status::is_terminal()` now means "not `Running`"**, so it is true for
  `Success`, `Failure`, and `Skipped`. Use the new `Status::is_completed()` for
  "terminal outcome" (`Success` or `Failure` only). `Status::is_skipped()` was
  added.
- **`Status::Idle` was intentionally not added.** Idle/halted stays tree
  lifecycle state; `tick` never returns `Idle`.
- **`AbortReason` gained `Precondition`**, used when `while_true` turns false
  while the wrapped child is `Running`.
- **`StatusMap` gained a `skipped` mapping** with
  `StatusMap::map_skipped` / `Builder::status_map_with_skipped` and config field
  `skipped`. The existing four-argument `status_map(success, failure, running,
  ..)` keeps `Skipped` unchanged.
- **Snapshot state format changed** for `Sequence`, `Selector`, `After`,
  `RandomSequence`, `WeightedRandomSequence`, and the async composite/race
  nodes. `SNAPSHOT_VERSION` and `NODE_ID_SNAPSHOT_VERSION` were bumped to `2`,
  so snapshots written by 0.5 are rejected at restore with `UnsupportedVersion`;
  re-create them or keep to a matching version. `PreconditionedNode` also stores
  its activation state in snapshots, so restore requires the same preconditioned
  wrapper structure (wrapped and unwrapped snapshots are not interchangeable).
- **`NodeStats` gained a public `skipped` field**, breaking struct literals and
  exhaustive destructuring; use `NodeStats` fields through methods or add the
  new field.
- **`StatusSpec` gained `Skipped`** for configuration status mappings; add a
  wildcard arm to exhaustive matches in application code.
- **Skipped is neutral in composites, not a failure.** `Sequence` and
  `ReactiveSequence` skip the child and continue; if every child is skipped the
  composite returns `Skipped`. `Selector` / `ReactiveSelector` try the next
  child and return `Skipped` only when all children skip. Parallel nodes do not
  count skipped children as failures, and `Threshold::All` counts skipped
  children toward completion. Random/weighted selectors propagate a skipped
  chosen branch; random/weighted sequences continue past skipped children.
  `After` lets skipped children not block later ordered successes. In decorators,
  `Inverter` propagates `Skipped`, `AlwaysSucceed`/`AlwaysFail` map it to
  `Success`/`Failure`, repetition/retry/until/while/backoff loops propagate it
  without consuming attempts, `RunOnce` does not cache it, `Limiter`/`Throttle`
  do not spend quota on it, and `CooldownTrigger::Any` matches only completed
  statuses. Async composites follow the same conventions.
- **Existing `Guard`, `While`, and `Condition` semantics are unchanged.** Their
  false result still fails (or leaves the loop) rather than silently becoming
  `Skipped`. Use the new precondition API or skip-aware preconditions when you
  want `Skipped`.

### Before / after: exhaustive status handling

```rust
// Before: exhaustive match on three variants.
match status {
    Status::Success => {}
    Status::Failure => {}
    Status::Running => {}
}

// After: Status is non_exhaustive and has Skipped.
match status {
    Status::Success => {}
    Status::Failure => {}
    Status::Running => {}
    Status::Skipped => {}
    _ => {}
}
```

### Using preconditions

Builder API:

```rust
use playact::prelude::*;

let pre = Preconditions::<World>::new()
    .failure_if(|ctx| ctx.world_ref().stunned)
    .only_if(|ctx| ctx.world_ref().has_target)
    .while_true(|ctx| ctx.world_ref().target_alive)
    .on_start(|_| Status::Success);

let mut tree = BehaviorTreeBuilder::<World>::new("attack")
    .precondition(pre, |b| b.action("swing", |_| Status::Success))
    .build()?;
```

Evaluation order is `failure_if → success_if → skip_if → while_true → only_if →
on_start`. `while_true` is re-evaluated for a running child or a retrying
`on_start` hook: when it becomes false the child or hook is aborted with
`AbortReason::Precondition` and the wrapper returns `Skipped`. `on_start`
returns `Success` to proceed, `Running` to retry the hook next tick, and
`Failure`/`Skipped` to end the activation. The wrapper is transparent for
names, kinds, IDs, children, descriptions, and traces; snapshots include the
wrapper's activation state and require the same wrapper structure on restore.

Config `preconditioned` nodes accept inline expression strings or registered
predicates/actions; build errors carry the field path and expression evaluation
errors are reported and fail closed as `Failure` (never `Skipped`).

### Migration checklist

1. Add `Status::Skipped` or `_` to every exhaustive `Status` match.
2. Replace `is_terminal()` checks that meant "Success or Failure" with
   `is_completed()`; keep `is_terminal()` only where `Skipped` counts as done.
3. Add `AbortReason::Precondition` to exhaustive `AbortReason` matches.
4. Review `StatusMap`/config `status_map` users; opt into `map_skipped` or the
   `skipped` field if skipped children should not pass through unchanged.
5. Re-create 0.5 snapshots and checkpoints: `SNAPSHOT_VERSION` and
   `NODE_ID_SNAPSHOT_VERSION` are now `2` and restore rejects version `1`.
6. Keep `PreconditionedNode` wrapper structure stable across snapshot restore
   and hot reload state preservation; wrapped and unwrapped snapshots are not
   interchangeable.
7. Prefer preconditions for skip/fail/succeed guards instead of overloading
   `Guard`/`While`, whose failure semantics did not change.

## 4. Quick migration example: shared combat state

```rust
use playact::prelude::*;

#[derive(Clone, Debug, PartialEq, playact::BlackboardState)]
#[blackboard(prefix = "combat")]
struct CombatState {
    hp: i32,
    #[blackboard(rename = "max_hp")]
    max_hp: i32,
}

fn main() -> Result<(), BuildError> {
    static STATE_TARGET: Key<u32> = Key::new("combat.target");

    let mut tree = BehaviorTreeBuilder::<()>::new("attack")
        .sequence(|b| {
            b.action("spend_hp", |ctx| {
                ctx.with_blackboard_mut(|board| {
                    let hp = board.get(&CombatState::HP).copied().unwrap_or(0);
                    board.set(&CombatState::HP, (hp - 5).max(0));
                });
                Status::Success
            })
            .action("publish", |ctx| {
                ctx.with_blackboard_mut(|board| {
                    board.set(&STATE_TARGET, 42_u32);
                });
                Status::Success
            })
        })
        .build()?;

    let shared = SharedBlackboard::new();
    shared.with_mut(|board| {
        CombatState { hp: 20, max_hp: 20 }.write_to(board);
    });

    let mut world = ();
    let status = shared.tick(&mut tree, &mut world, Time::ZERO);
    assert_eq!(status, Status::Success);
    assert_eq!(
        shared.with(|board| board.get(&CombatState::HP).copied()),
        Some(15)
    );
    Ok(())
}
```

For feature usage examples (scripts, async composites, observers, command
leaves, snapshot diffs) see the [API guide](api.md#16-runtime-extensions) and
the [onboarding guide](guide.md).
