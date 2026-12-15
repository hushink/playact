# playact-macros

[playact](../playact/README.zh-CN.md) 的 proc-macro 辅助 crate：`bt!` 树 DSL、
`#[derive(BtNode)]` 的 `Node` 契约实现，以及 `#[derive(BlackboardState)]`
类型化黑板 key 生成。

[English](README.md) | 简体中文

## 安装

多数应用通过 `playact` 启用宏：

```toml
[dependencies]
playact = { version = "0.5", features = ["macros"] }
```

本 crate 以 `playact::bt`、`playact::BtNode` 与 `playact::BlackboardState`
重新导出；只有需要脱离父 crate 单独使用宏时才直接依赖 `playact-macros`。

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
  `random_selector(seed)`、`random_sequence(seed)`、
  `weighted_random_selector(children, seed)`、
  `weighted_random_sequence(children, seed)`、`utility_selector(children)`、
  `parallel(success, failure)`、`mem_parallel(success, failure)`、`race`、`after`、
  `simple_parallel(main, background)`、
  `if_then_else(condition) { then_child, else_child }`（恰好两个子节点）、
  `expr_if_then_else(expr) { then_child, else_child }`、
  `switch(name, key, branches)`、
  `switch_with_default(name, key, branches, default)`。
- 装饰节点：`inverter`、`always_succeed`、`always_fail`、`repeat(n)`、
  `retry(n)`、`until_success`、`until_failure`、`probability(chance, seed)`、
  `cooldown(duration)`、`cooldown_on_failure(duration)`、
  `cooldown_on_any(duration)`、`cooldown_with_trigger(duration, trigger)`、
  `entry_action(closure)`、`exit_action(closure)`、
  `status_map(success, failure, running)`、`timeout(duration)`、`limiter(n)`、
  `throttle(window, max)`、`guard(condition)`、`expr_guard(expr)`、
  `while_do(condition)`、`expr_while_do(expr)`、`on_change(key)`、
  `on_condition_change(condition)`、`on_event(key)`、`on_broadcast_event(key)`、
  `on_any_broadcast_event(keys)`、`delay(duration)`、
  `retry_backoff(attempts, initial, max)`、`run_once`、`scoped(...)`、
  `contract(...)`、`identified(id)`、`precondition(expr)`、`failure_if(cond)`、
  `success_if(cond)`、`skip_if(cond)`、`while_true(cond)`、`only_if(cond)`、
  `on_start(closure)`。装饰器块必须且只能包含一个子节点。
- 叶子节点：`action(name, closure)`、`condition(name, closure)`、
  `try_action(name, closure)`、`async_action(name, closure)`、
  `async_sequence(steps)`、`async_fallback(steps)`、`async_parallel(steps)`、
  `async_parallel_with_thresholds(success, failure, steps)`、`async_race(steps)`、
  `async_timeout(duration, step)`、`wait(duration)`、
  `wait_until(name, predicate)`、`wait_for_event(key)`、
  `wait_for_any_event(keys)`、`wait_for_broadcast_event(key)`、
  `wait_for_any_broadcast_event(keys)`、`wait_for_key_change(key)`、
  `emit_event(name, key, event)`、`emit_command(name, key, command)`、
  `emit_command_with(name, key, closure)`、
  `publish_broadcast_event(name, key, event)`、`set_value(name, key, value)`、
  `compare(name, key, op, value)`、`compare_keys(name, left, right, op)`、
  `expr_condition(name, expr)`、`expr_wait_until(name, expr)`、
  `expr_set_value(name, key, expr)`、`expr_script(name, script)`、
  `log(name, message)`、`log_with_level(name, level, message)`、`succeed`、`fail`、
  `always_running`、`noop`、`subtree(factory)`、`raw(expression)`。

未知节点名会提示最接近的已知关键字（`did you mean ...?`），子节点数量错误会报告实际
数量。完整签名与示例见 [API 指南](../playact/docs/api.zh-CN.md)。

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

结构体必须提供与 `Node::tick` 签名一致的同名固有方法。若固有方法缺失，生成的委托会
产生编译期歧义错误，而不是运行时递归。可选固有方法通过结构体标记启用：
`#[bt(world = Type, name = "...", kind = "...", abort, reset, own_state, state)]`。
每个标记把同名 `Node` 方法（`abort`、`reset`、`save_own_state`/`load_own_state`、
`save_state`/`load_state`）委托给固有方法；`#[bt(id)]` 接受 `NodeId` 或
`Option<NodeId>`，`#[bt(children)]` 生成 `children` / `children_mut`。完整 `Node`
契约见 [crate 指南](../playact/README.zh-CN.md)。

## `#[derive(BlackboardState)]`

为命名字段结构体生成类型化黑板 key 与读写辅助方法：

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

每个字段生成 `SCREAMING_SNAKE_CASE` 关联常量 `Key<T>`。
`#[blackboard(prefix = "...")]` 设置 key 前缀；未设置时默认命名空间为
`module_path!()::StructName`。`write_to` 与 `read_from` 要求字段类型实现 `Clone`。

## 文档

- [playact 指南](../playact/README.zh-CN.md)
- [API 指南](../playact/docs/api.zh-CN.md)
- [配置参考](../playact/docs/config.zh-CN.md)
- [迁移指南](../playact/docs/migration.zh-CN.md)
- [API 参考](https://docs.rs/playact)
- [示例](../playact/examples)

## License

Apache-2.0，见 [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE)。
