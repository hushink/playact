# playact-macros

Proc-macro helpers for [playact](../playact/README.md): the `bt!` tree DSL and
the `#[derive(BtNode)]` implementation of the `Node` contract.

[English](README.md) | [简体中文](README.zh-CN.md)

## Install

Most applications enable the macros through `playact`:

```toml
[dependencies]
playact = { version = "0.3", features = ["macros"] }
```

This crate is re-exported as `playact::bt` and `playact::BtNode`; add
`playact-macros` directly only when you need the macros without the parent crate.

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
  `random_selector(seed)`, `parallel(success, failure)`,
  `mem_parallel(success, failure)`, `race`.
- Decorators: `inverter`, `always_succeed`, `always_fail`, `repeat(n)`,
  `retry(n)`, `until_success`, `until_failure`, `cooldown(duration)`,
  `timeout(duration)`, `limiter(n)`, `throttle(window, max)`,
  `guard(condition)`. A decorator block must contain exactly one child.
- Leaves: `action(name, closure)`, `condition(name, closure)`, `wait(duration)`,
  `set_value(name, key, value)`, `raw(expression)`.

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
`Node::tick`. If the inherent method is missing, the generated implementation
calls itself and recurses until the stack overflows; Rust's
`unconditional_recursion` lint does not report inside proc-macro expansions.
Keep the inherent method next to the struct.

Optional inherent methods can be enabled with `#[bt(abort, reset)]` and the
state hooks; see the [crate guide](../playact/README.md) for the full `Node`
contract.

## Documentation

- [playact guide](../playact/README.md)
- [API reference](https://docs.rs/playact)
- [Examples](../playact/examples)

## License

Apache-2.0. See [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE).
