# playact-macros

Proc-macro helpers for [playact](../playact/README.md): the `bt!` tree DSL,
`#[derive(BtNode)]` for the `Node` contract, and `#[derive(BlackboardState)]`
for typed blackboard keys.

[English](README.md) | [简体中文](README.zh-CN.md)

## Install

Most applications enable the macros through `playact`:

```toml
[dependencies]
playact = { version = "0.5", features = ["macros"] }
```

This crate is re-exported as `playact::bt`, `playact::BtNode`, and
`playact::BlackboardState`; add `playact-macros` directly only when you need the
macros without the parent crate.

## `bt!` DSL

```rust
use playact::prelude::*;

struct World {
    hp: f64,
}

fn build() -> Result<BehaviorTree<World>, BuildError> {
    playact::bt!(World, "player", reactive_selector {
        sequence {
            condition("low_hp", |ctx: &Context<'_, World>| ctx.world_ref().hp < 0.3),
            action("drink", |_| Status::Success),
        },
        action("patrol", |_| Status::Running),
    })
}
```

The macro expands to `BehaviorTreeBuilder` calls and returns
`Result<BehaviorTree<W>, BuildError>`.

Syntax:

- Composites: `sequence`, `reactive_sequence`, `selector`, `reactive_selector`,
  `random_selector(seed)`, `random_sequence(seed)`,
  `weighted_random_selector(children, seed)`,
  `weighted_random_sequence(children, seed)`, `utility_selector(children)`,
  `parallel(success, failure)`, `mem_parallel(success, failure)`, `race`, `after`,
  `simple_parallel(main, background)`,
  `if_then_else(condition) { then_child, else_child }` (exactly two children),
  `expr_if_then_else(expr) { then_child, else_child }`,
  `switch(name, key, branches)`,
  `switch_with_default(name, key, branches, default)`.
- Decorators: `inverter`, `always_succeed`, `always_fail`, `repeat(n)`,
  `retry(n)`, `until_success`, `until_failure`, `probability(chance, seed)`,
  `cooldown(duration)`, `cooldown_on_failure(duration)`,
  `cooldown_on_any(duration)`, `cooldown_with_trigger(duration, trigger)`,
  `entry_action(closure)`, `exit_action(closure)`,
  `status_map(success, failure, running)`, `timeout(duration)`, `limiter(n)`,
  `throttle(window, max)`, `guard(condition)`, `expr_guard(expr)`,
  `while_do(condition)`, `expr_while_do(expr)`, `on_change(key)`,
  `on_condition_change(condition)`, `on_event(key)`,
  `on_broadcast_event(key)`, `on_any_broadcast_event(keys)`, `delay(duration)`,
  `retry_backoff(attempts, initial, max)`, `run_once`, `scoped(...)`,
  `contract(...)`, `identified(id)`, `precondition(expr)`, `failure_if(cond)`,
  `success_if(cond)`, `skip_if(cond)`, `while_true(cond)`, `only_if(cond)`,
  `on_start(closure)`. A decorator block must contain exactly one child.
- Leaves: `action(name, closure)`, `condition(name, closure)`,
  `try_action(name, closure)`, `async_action(name, closure)`,
  `async_sequence(steps)`, `async_fallback(steps)`, `async_parallel(steps)`,
  `async_parallel_with_thresholds(success, failure, steps)`, `async_race(steps)`,
  `async_timeout(duration, step)`, `wait(duration)`, `wait_until(name, predicate)`,
  `wait_for_event(key)`, `wait_for_any_event(keys)`,
  `wait_for_broadcast_event(key)`, `wait_for_any_broadcast_event(keys)`,
  `wait_for_key_change(key)`, `emit_event(name, key, event)`,
  `emit_command(name, key, command)`, `emit_command_with(name, key, closure)`,
  `publish_broadcast_event(name, key, event)`, `set_value(name, key, value)`,
  `compare(name, key, op, value)`, `compare_keys(name, left, right, op)`,
  `expr_condition(name, expr)`, `expr_wait_until(name, expr)`,
  `expr_set_value(name, key, expr)`, `expr_script(name, script)`,
  `log(name, message)`, `log_with_level(name, level, message)`, `succeed`, `fail`,
  `always_running`, `noop`, `subtree(factory)`, `raw(expression)`.

Unknown node names report the nearest known keyword (`did you mean ...?`), and
wrong child counts report the actual number of children. See the
[API guide](../playact/docs/api.md) for complete signatures and examples.

## `#[derive(BtNode)]`

```rust
use playact::{BoxedNode, Context, NodeId, Status};

#[derive(playact::BtNode)]
#[bt(world = (), name = "counter")]
struct Counter {
    #[bt(id)]
    id: NodeId,
    #[bt(children)]
    children: Vec<BoxedNode<()>>,
}

impl Counter {
    fn tick(&mut self, _ctx: &mut Context<'_, ()>) -> Status {
        Status::Success
    }
}
```

The struct must provide an inherent method with the same signature as
`Node::tick`. If the inherent method is missing, the generated delegation is
reported as a compile-time ambiguity error instead of recursing at runtime.
Optional inherent methods can be enabled with struct flags: `#[bt(world = Type,
name = "...", kind = "...", abort, reset, own_state, state)]`. Each flag
delegates the matching `Node` method (`abort`, `reset`, `save_own_state` /
`load_own_state`, `save_state` / `load_state`) to an inherent method of the same
name; `#[bt(id)]` accepts `NodeId` or `Option<NodeId>` and `#[bt(children)]`
generates `children` / `children_mut`. See the [crate guide](../playact/README.md)
for the full `Node` contract.

## `#[derive(BlackboardState)]`

Generate typed blackboard keys and read/write helpers for a named-field struct:

```rust
use playact::prelude::*;

#[derive(Clone, Debug, PartialEq, playact::BlackboardState)]
#[blackboard(prefix = "combat")]
struct CombatState {
    hp: i32,
    #[blackboard(rename = "max_hp")]
    max_hp: i32,
}

fn main() {
    let mut board = Blackboard::new();
    CombatState { hp: 80, max_hp: 100 }.write_to(&mut board);
    assert_eq!(board.get(&CombatState::HP), Some(&80));
    assert_eq!(CombatState::read_from(&board).map(|s| s.hp), Some(80));
}
```

Each field becomes a `SCREAMING_SNAKE_CASE` associated `Key<T>` constant.
`#[blackboard(prefix = "...")]` sets the key prefix; without it keys use
`module_path!()::StructName` as their namespace. `write_to` and `read_from`
require field types to implement `Clone`.

## Documentation

- [playact guide](../playact/README.md)
- [API guide](../playact/docs/api.md)
- [Configuration reference](../playact/docs/config.md)
- [Migration guide](../playact/docs/migration.md)
- [API reference](https://docs.rs/playact)
- [Examples](../playact/examples)

## License

Apache-2.0. See [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE).
