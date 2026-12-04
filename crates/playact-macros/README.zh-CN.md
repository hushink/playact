# playact-macros

[playact](../playact/README.zh-CN.md) 的 proc-macro 辅助 crate：`bt!` 树 DSL 与
`#[derive(BtNode)]` 的 `Node` 契约实现。

[English](README.md) | 简体中文

## 安装

多数应用通过 `playact` 启用宏：

```toml
[dependencies]
playact = { version = "0.2", features = ["macros"] }
```

本 crate 以 `playact::bt` 与 `playact::BtNode` 重新导出；只有需要脱离父 crate
单独使用宏时才直接依赖 `playact-macros`。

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

宏展开为 `BehaviorTreeBuilder` 调用，返回
`Result<BehaviorTree<W>, BuildError>`。

语法：

- 组合节点：`sequence`、`reactive_sequence`、`selector`、`reactive_selector`、
  `random_selector(seed)`、`parallel(success, failure)`、
  `mem_parallel(success, failure)`、`race`。
- 装饰节点：`inverter`、`always_succeed`、`always_fail`、`repeat(n)`、
  `retry(n)`、`until_success`、`until_failure`、`cooldown(duration)`、
  `timeout(duration)`、`limiter(n)`、`throttle(window, max)`、
  `guard(condition)`。装饰器块必须且只能包含一个子节点。
- 叶子节点：`action(name, closure)`、`condition(name, closure)`、
  `wait(duration)`、`set_value(name, key, value)`、`raw(expression)`。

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

结构体必须提供与 `Node::tick` 签名一致的同名固有方法。若固有方法缺失，生成的实现
会调用自身并递归至栈溢出；Rust 的 `unconditional_recursion` lint 不会在
proc-macro 展开中报告。请把固有方法放在结构体旁边。

可通过 `#[bt(abort, reset)]` 等选项启用可选固有方法与状态钩子；完整 `Node` 契约见
[crate 指南](../playact/README.zh-CN.md)。

## 文档

- [playact 指南](../playact/README.zh-CN.md)
- [API 参考](https://docs.rs/playact)
- [示例](../playact/examples)

## License

Apache-2.0，见 [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE)。
