# playact

**面向游戏自动化的类型安全、可扩展行为树引擎。**

[English](README.md) | 简体中文 · [指南](docs/guide.zh-CN.md) · [API 指南](docs/api.zh-CN.md) · [API guide](docs/api.md) · [配置参考](docs/config.zh-CN.md) · [迁移指南](docs/migration.zh-CN.md) · [工程说明](docs/engineering.zh-CN.md)

[![Crates.io](https://img.shields.io/crates/v/playact.svg)](https://crates.io/crates/playact)
[![Docs.rs](https://img.shields.io/docsrs/playact)](https://docs.rs/playact)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue)](Cargo.toml)
[![CI](https://github.com/hushink/playact/actions/workflows/ci.yml/badge.svg)](https://github.com/hushink/playact/actions/workflows/ci.yml)

`playact` 是行为树**引擎库**，不是游戏框架。它只认识 `Status`、`Node`、
`Context<W>`、`Blackboard`、`Time` 与 `Tracer`；世界、命令和配置参数类型都由
使用方提供，业务与引擎的边界始终清晰。

> [!IMPORTANT]
> 本库不定义任何业务类型。`W`（世界）、`C`（命令）、`P`（配置参数）均由应用
> 提供。公共 API 不暴露 `Any`，也不做字符串查表。

## 为什么选择 playact

- **唯一契约。** 所有节点实现 `tick(&mut Context<W>) -> Status`。控制节点只编排
  `Status` 流转，叶子节点真正干活；任意嵌套、替换与复用都自然成立。
- **类型安全。** `Key<T>` 让黑板类型错误变成编译错误；配置参数在构建期反序列化
  成具体类型。
- **编译期树形校验。** typestate 构建器在编译期拒绝“根节点多个子节点”和
  “装饰器子节点数量不对”。
- **可预测的 tick。** tick 内不 sleep、不引入 async runtime、不隐藏线程；长动作
  返回 `Running`，下一帧继续。
- **可中断。** Running 子树被抢占时先 `abort` 做外部清理，再 `reset` 清内部状态。
- **可选能力齐全。** 类型化配置、热重载、远程配置、Tokio 任务、tracing、快照、
  HTML inspector 与 proc-macro DSL 都按 feature 提供。
- **核心足够小。** 默认构建是纯 `std`、零第三方依赖；关闭默认 feature 后以
  `no_std + alloc` 编译。

## 安装

```toml
[dependencies]
playact = "0.5"
```

最低 Rust 版本：**1.95**（edition 2024）。

初次使用？请先读[入门指南](docs/guide.zh-CN.md)：从第一棵树开始，覆盖配置、
热重载、远程配置、快照与迁移。

## 快速开始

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

## 核心模型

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

`Status` 是节点之间唯一的控制流协议。业务错误由动作映射成 `Failure`；诊断信息
交给 `Tracer`。

- `Skipped` 表示节点既没有产生 `Success` 也没有产生 `Failure`，例如被 precondition
  跳过，或 `while_true` 在 abort 运行中的子节点后返回它。它既不是成功也不是失败：
  `is_completed()` 仅对 `Success`/`Failure` 为真，而 `is_terminal()` 对成功、失败
  与跳过都为真。
- `Idle` 是生命周期状态（尚未启动或已 halt），由 `Option<Status>` / 节点内部状态
  表示，`tick()` 永远不会返回 `Idle`。
- `Skipped` 在组合节点中的语义：
  - `Sequence` / `ReactiveSequence`：跳过当前子节点继续；所有子节点都跳过时返回
    `Skipped`。
  - `Selector` / `ReactiveSelector`：跳过当前分支并尝试下一个；全部分支跳过返回
    `Skipped`，否则返回 `Failure`。
  - `Parallel` / `MemParallel` / `AsyncParallel`：跳过的结果不计为失败；全部跳过
    返回 `Skipped`；`Threshold::All` 下跳过的子节点视为已满足的成功槽位。
  - `After`：跳过的子节点不阻塞后续有序成功；全部跳过返回 `Skipped`。
  - `SimpleParallel`、`Race`、异步变体及随机/加权选择器按 API 指南传播 `Skipped`。
- 装饰器：`Inverter` 原样传播 `Skipped`；`Repeat`/`Retry`/`Until*` 原样传播且不计
  次数；`RunOnce` 不缓存 `Skipped`；`Limiter`、`Throttle` 与 `Cooldown` 不因
  `Skipped` 消耗配额或触发冷却；`StatusMap` 通过 `map_skipped` 映射（builder
  `.status_map_with_skipped`、配置 `"skipped"`）。
- `Condition` 仍返回 `Success`/`Failure`；`Guard` 与 `While` 保持原有失败/成功语义。
  需要“跳过”语义时请使用 precondition。

### Precondition 前置条件

`Preconditions` + `PreconditionedNode` 实现 BehaviorTree.CPP 4.x 风格的前置条件，
在节点 tick 之前求值：

| 谓词 | 行为 |
|---|---|
| `failure_if` | 为真时立即返回 `Failure` |
| `success_if` | 为真时立即返回 `Success` |
| `skip_if` | 为真时返回 `Skipped` |
| `while_true` | 启动前为假返回 `Skipped`；运行中（或 `on_start` 钩子重试中）变为假时以 `AbortReason::Precondition` abort 子节点或钩子并返回 `Skipped` |
| `only_if` | 为假时返回 `Skipped` |
| `on_start` | 每次激活首次 tick 子节点前运行钩子（`Success` 继续，`Running` 重试，`Failure`/`Skipped` 终止） |

求值顺序如上。除 `while_true` 外，其他前置条件只在节点处于 idle/skipped 时求值；
`while_true` 在 `on_start` 钩子重试期间也会重新求值。包装层对 `describe()`、
trace 路径、children 与 id 保持透明。快照还会保存包装层的激活状态，因此恢复时
要求相同的 precondition 包装层结构；带包装与不带包装的快照不能互换。配置生成的
`on_start` 节点钩子使用 `trace::PRECONDITION_HOOK_PATH_INDEX` 生成追踪事件。

```rust
let mut tree = BehaviorTreeBuilder::<World>::new("attack")
    .precondition(
        Preconditions::new()
            .failure_if(|ctx| ctx.world_ref().stunned)
            .while_true(|ctx| ctx.world_ref().target_visible),
        |b| b.action("strike", |_| Status::Success),
    )
    .build()?;

// 单个谓词也有便捷方法：
let tree = BehaviorTreeBuilder::<World>::new("patrol")
    .skip_if(|ctx| ctx.world_ref().in_combat, |b| {
        b.action("patrol", |_| Status::Success)
    })
    .build()?;
```

配置使用 `preconditioned` 包装节点；谓词字段可接受内联布尔表达式字符串或
`{ "condition": "name", "params": ... }`，`on_start` 可接受表达式脚本字符串或
`{ "action": "name", "params": ... }`：

```json
{
  "type": "preconditioned",
  "skip_if": "combat.hp < 30",
  "while_true": {"condition": "target_visible", "params": {"range": 10}},
  "on_start": {"action": "play_alert"},
  "child": {"type": "action", "name": "attack"}
}
```

表达式 precondition 求值出错时会通过 tracer 上报并 fail-closed 返回 `Failure`，
不会静默变成 `Skipped`。

### Node

```rust
pub trait Node<W>: Send {
    fn tick(&mut self, ctx: &mut Context<'_, W>) -> Status;

    fn abort(&mut self, _ctx: &mut Context<'_, W>) {}
    fn reset(&mut self) {}

    fn name(&self) -> &str;
    fn kind(&self) -> Kind;
    fn children(&self) -> &[BoxedNode<W>];

    // Optional snapshot hooks
    fn save_state(&self) -> Option<Vec<u8>> { None }
    fn load_state(&mut self, _state: &[u8]) -> bool { false }
}
```

- `abort` 在 Running 子树被放弃时释放外部副作用。
- `reset` 清除内部记忆；两个钩子都必须幂等。
- `Kind` 是内建节点的固定枚举，外加 `Kind::Custom(&'static str)`。
- 节点是 `Send`，行为树可以移到其他线程或线程池。

### Context 与时间

```rust
let mut ctx = Context::new(&mut world, &mut blackboard, Time::from_millis(1000, 250));
let _world: &mut World = ctx.world();
let _board: &mut Blackboard = ctx.blackboard();
let _time: Time = ctx.time();
```

`Time { now, dt }` 完全由驱动方提供。`Cooldown`、`Timeout`、`Wait` 和 `Throttle`
只依赖它，因此测试可以用虚拟时间确定性地推进。`now` 必须单调递增；驱动方重置
时钟时应先 reset 整棵树。

### 类型安全黑板

```rust
use playact::prelude::*;

static TARGET: Key<usize> = playact::key!("target");

let mut board = Blackboard::new();
board.set(&TARGET, 42_usize);

assert_eq!(board.get(&TARGET), Some(&42));
// board.get::<u64>(&TARGET); // compile error
```

Key 携带值类型，黑市值必须满足 `Send + Sync + 'static`，因为 `Blackboard` 可以在
`SharedBlackboard` 背后共享。不提供 `DynKey` 或运行时字符串查表；typed `entries()`
提供诊断快照。

### 决策/执行分离

动作读取世界并写命令；驱动方在 tick 外 drain 后交给执行器：

```rust
static COMMANDS: Key<CommandBuffer<BattleCommand>> = playact::key!("commands");

// inside an action
ctx.blackboard()
    .get_or_insert_with(&COMMANDS, CommandBuffer::new)
    .push(BattleCommand::Attack);

// driver side
let commands: Vec<_> = tree
    .blackboard_mut()
    .get_mut(&COMMANDS)
    .map(|buffer| buffer.drain().collect())
    .unwrap_or_default();
```

引擎本身不解释 `BattleCommand`。

固定命令可以直接使用声明式 `EmitCommand` / `EmitCommandWith` 叶子，无需手写闭包：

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

## 构建器

`BehaviorTreeBuilder` 使用闭包作用域与 typestate：

- 根节点必须恰好一个子节点；
- 装饰器闭包必须恰好一个子节点；
- 组合节点允许为空（空 `Sequence`/`Parallel` 成功，空 `Selector` 失败）；
- `build()` 会拒绝根子树中重复的稳定 `NodeId`，并报告第二次出现的结构路径。

不需要 `.end()`，也不会因为闭合顺序错误在运行时 panic。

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

## 节点

### 组合节点

| 节点 | 语义 |
|---|---|
| `Sequence` | 记忆式：成功后前进，Running 停留，Failure 整体失败 |
| `ReactiveSequence` | 每 tick 从头评估；旧的 Running 子节点被抢占时 abort |
| `Selector` | 记忆式：失败后尝试下一个，Running 停留 |
| `ReactiveSelector` | 每 tick 从头评估；高优先级 Success/Running 抢占低优先级分支 |
| `RandomSelector` | 带记忆；每次激活只打乱一次，同一激活内不重试已失败分支 |
| `WeightedRandomSelector` | 按权重无放回抽样；0 权重永不选择；Running 分支续跑 |
| `RandomSequence` | 每次激活用确定性种子打乱子节点并保持记忆 |
| `WeightedRandomSequence` | 加权随机顺序 sequence；0 权重跳过该子节点 |
| `UtilitySelector` | 每 tick 重新评分并选最高分；支持曲线、权重与 hysteresis |
| `Parallel` | 所有子节点 tick 后按成功/失败阈值汇总；失败优先；单 tick 汇总 |
| `MemParallel` | 跨 tick 记住终态，直到阈值满足 |
| `Race` | 所有子节点并行推进；第一个终态获胜，其余 Running 被 abort |
| `After` | 子节点并行 tick，但必须按子节点顺序成功；靠后先成功则失败并 abort 其余节点 |
| `SimpleParallel` | 主节点决定结果；可选后台子节点在主节点 Running 期间运行 |
| `IfThenElse` | 条件为真执行 then，否则 else；条件翻转时 abort 旧的 Running 分支 |
| `Switch` | 按 typed 黑板 key 选择子节点；可选 default 分支处理缺失或无匹配，未配置时返回 Failure |

关键细节：

- `Parallel` 阈值支持 `All`、`Any`、`AtLeast(n)`；`AtLeast(n)` 在构建期校验。
  阈值只针对单个 tick，不跨 tick 累计。
- `MemParallel` 在一次激活内累计终态，结论确定后复位；适合不同子节点在不同 tick
  完成的情况。
- `RandomSelector` 与 `WeightedRandomSelector` 在相同 seed、相同 tick 序列下可复现；
  `reset()` 恢复初始 RNG。
- `UtilitySelector` 的评分闭包只读 `Context`；`NaN` 视为最低分，同分取靠前分支。
  分支支持 `UtilityCurve`（linear、quadratic、cubic、inverse_quadratic、smooth_step）
  与独立权重。
- `Race` 同一 tick 多个终态时按子节点顺序取第一个。
- `After` 从第一个尚未成功的子节点开始 tick；靠后的子节点先成功会使节点失败并 abort
  仍在运行的子节点。
- 空 `After` / `SimpleParallel` 行为与空 `Parallel` 一致；`SimpleParallel` 由主节点与
  可选后台节点组成，主节点结束时 abort 后台节点。
- `Switch` 用 typed 分支构造，并通过 `.raw(Box::new(...))` 挂载：
  ```rust
  let switch = Switch::new("phase", &PHASE, vec![
      (1, phase_one),
      (2, phase_two),
  ])
  .with_default(fallback);
  ```
  key 改变时会先 abort 仍 Running 的旧分支，再 tick 新分支。
  `Switch::try_new` 会拒绝重复 key；配置构建同样拒绝，并报告重复分支的下标。

### 装饰节点

`Inverter`、`AlwaysSucceed`、`AlwaysFail`、`Repeat`、`Retry`、`RetryBackoff`、
`UntilSuccess`、`UntilFailure`、`While`、`Probability`、`Cooldown`、`CooldownTrigger`、
`Timeout`、`Limiter`、`Throttle`、`Guard`、`Delay`、`EntryAction`、`ExitAction`、
`StatusMap`、`RunOnce`、`OnChange`、`OnConditionChange`、`OnEvent`、
`OnBroadcastEvent`、`OnAnyBroadcastEvent`。

- `Cooldown` 默认在子节点成功后开始计时；`CooldownTrigger::Failure` / `Any`
  （builder `.cooldown_on_failure` / `.cooldown_on_any` 或配置 `trigger`）可选择
  其他完成状态触发。`Any` 只匹配 `Success`/`Failure`，`Skipped` 不触发冷却。
- `Inverter` 原样传播 `Skipped`；`AlwaysSucceed`/`AlwaysFail` 分别把 `Skipped`
  映射为 `Success`/`Failure`。
- `Repeat`、`Retry` 与 `RetryBackoff` 立即传播 `Skipped` 且不计尝试次数，并 reset
  子节点；`UntilSuccess`/`UntilFailure` 也会传播 `Skipped`。
- `Timeout` 只对 Running 计时；`duration = 0` 时首次 tick 直接失败，不 tick 子节点。
- `Delay` 在子节点首次 tick 前等待虚拟时间；`RetryBackoff` 按指数虚拟时间退避重试；
  `RunOnce` 缓存终态结果直到 reset（但绝不缓存 `Skipped`）。
- `EntryAction` 每次激活首次 tick 子节点前运行钩子（`Running` 重试钩子，
  `Failure`/`Skipped` 跳过子节点）；`ExitAction` 在子节点终态或 abort 时运行钩子
  （忽略其返回状态）。由真实节点构建的钩子会以 `trace::ENTRY_HOOK_PATH_INDEX` /
  `trace::EXIT_HOOK_PATH_INDEX` 产生追踪事件；配置生成的 `PreconditionedNode` 的
  `on_start` 钩子使用 `trace::PRECONDITION_HOOK_PATH_INDEX`。
- `StatusMap` 将 Success/Failure/Running/Skipped 映射为指定状态；Running 映射到
  终态（含 `Skipped`）时会先 abort 并 reset 子节点。可选用
  `.status_map_with_skipped(...)` / `.map_skipped(...)` 或配置 `"skipped"`。
- `OnChange`、`OnConditionChange`、`OnEvent`、`OnBroadcastEvent` 与
  `OnAnyBroadcastEvent` 在监听源变化时 abort 运行中的子节点。
- `Retry`、`UntilSuccess`、`UntilFailure` 每 tick 最多尝试一次。
- `Repeat` 单 tick 最多推进 `MAX_REPEAT_STEPS_PER_TICK` 次，同时消耗整棵树共享的
  tick step budget（`BehaviorTree::with_step_budget`）；嵌套 `Repeat` 共享同一上限，
  不会相乘。
- `Limiter` 是“每次激活”的配额；全局 reset 或 `abort → reset` 后清零。
  `Skipped` 不消耗配额。
- `Throttle` 按时间窗口限制完成次数；`Running` 与 `Skipped` 不消耗配额。
- `Cooldown` 与 `Throttle` 的状态是 per-activation 的：引擎抢占时的
  `abort → reset` 会清除它，与 `Limiter` 一致。若需要跨抢占保留，请把时间戳或
  窗口状态放进黑板槽位。
- `Guard` 条件为假时直接失败，并 abort 之前 Running 的子节点；它是反应式
  `condition → child` 的直接形式。
- `While` 每个 tick 最多执行一次子节点；子节点成功后返回 `Running`，条件为假时
  返回 `Success`，并先 abort 仍为 Running 的子节点。
- `Probability` 每次激活用确定性种子掷一次概率；子节点 Running 期间保持同一决定，
  下次激活重新掷骰。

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

### 叶子节点

`Action`、`Condition`、`Wait`、`WaitUntil`、`WaitForEvent`、`WaitForAnyEvent`、
`WaitForBroadcastEvent`、`WaitForAnyBroadcastEvent`、`WaitForKeyChange`、
`EmitEvent`、`EmitCommand`、`EmitCommandWith`、`PublishBroadcastEvent`、`SetValue`、
`ExprSetValue`、`ExprScript`、`Compare`、`CompareKeys`、`Log`、`Succeed`、`Fail`、
`AlwaysRunning`、`Noop`、`TryAction`、`AsyncAction`。

```rust
let action = Action::new("hold_key", |_| Status::Running)
    .with_abort(|_ctx| { /* 释放按键 */ })
    .with_reset(|| { /* 清理内部状态 */ });
```

- `WaitUntil` 在谓词为真前返回 `Running`。
- `WaitForEvent` 从 `EventKey` 对应的 `EventQueue` 消费 typed 事件；
  `WaitForAnyEvent` 在一组 `EventKey<T>` 中消费第一个非空队列。
- 广播变体在一个或多个 `BroadcastEventKey<T>` 通道上等待事件，不会与其他订阅者
  竞争消费。
- `EmitEvent` / `PublishBroadcastEvent` 发送固定值；`EmitCommand` /
  `EmitCommandWith` 向 typed `Key<CommandBuffer<C>>` 推入克隆或生成的命令。
- `Log` 在启用 `tracing` 时输出日志；`Succeed` / `Fail` / `AlwaysRunning` / `Noop`
  是常量状态叶子。
- `TryAction` 返回 `Result<Status, E>`；失败时通过 Tracer 记录 `Error` 事件并返回
  `Failure`。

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

表达式脚本在单个黑板事务中顺序执行赋值，支持内置函数（`abs`、`min`、`max`、
`clamp`、`floor`、`ceil`、`round`）、`if`/`else` 与 `while`，并受整树 step budget
约束：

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

`SetValue<T>` 每次 tick 写入 typed key 并返回 `Success`：

```rust
let leaf = SetValue::<World, u32>::new("set_hp", &HP, 100);
// or builder.set_value("set_hp", &HP, 100)
```

## 组合与复用

### 整棵树作为节点

`BehaviorTree<W>` 实现了 `Node<W>`，可以直接嵌套：

```rust
let mut outer = BehaviorTreeBuilder::<World>::new("outer")
    .sequence(|b| b.raw(Box::new(inner_tree)))
    .build()?;
```

嵌套树共享外层的 world / time / 黑板 / Tracer；它自带的黑板与 Tracer 不参与。
`abort → reset` 会传播到它的根节点。

### 可复用子树

`SubtreeFactory` 是可克隆的蓝图；每次 `instantiate()` 都创建全新节点状态：

```rust
let goblin = SubtreeFactory::new(|| build_goblin_root());
let tree = BehaviorTreeBuilder::<World>::new("pair")
    .sequence(|b| b.subtree(&goblin).subtree(&goblin))
    .build()?;
```

### 子树契约

`SubtreeContract` 为子树声明必需输入与输出 key：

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

- 缺少必需 key 时通过 Tracer 报错并返回 `Failure`
- 每次新激活开始时清理声明的输出 key
- abort 契约会 abort Running 子节点并清理输出
- 终态后输出保留，父节点可以读取
- 它是校验/生命周期边界，不是独立的黑板命名空间

### 作用域黑板

`ScopedSubtree` 让子树在私有 `Blackboard` 上运行：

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

- 激活时，声明的输入被复制到全新的作用域黑板，声明的输出从父黑板移除。
- 子树进入终态时，声明的输出复制回父黑板。
- 子节点写入但未声明为输出的 key 不会泄漏到父黑板。
- 输入在激活时快照；若要让子节点看到新值，请在下次激活前修改父黑板。
- 作用域子树不接收 Tracer，因此内部 `Enter`/`Exit` 事件不会产生；
  `ScopedSubtree` 节点本身仍会出现在父级 trace 中。
- 快照会恢复子节点状态，但作用域黑板只存在于运行时；恢复后的下一次 tick
  会重新复制输入。

### 运行时子树槽

`SubtreeSlot` 根据 typed key 切换子树：

```rust
static PHASE: Key<u32> = playact::key!("phase");

let slot = SubtreeSlot::new("phase_slot", &PHASE, |phase| match phase {
    1 => build_phase_one(),
    _ => build_phase_two(),
});
```

- key 不变：现有子树保留内部状态。
- key 改变：旧子树 `abort → reset`，工厂创建新子树。
- key 缺失：放弃当前子树并返回 `Failure`。
- `reset()` 丢弃子树；下一次 tick 重新实例化。

### 服务节点

服务在每个 tick 的根节点之前运行，共享 world/time/黑板；返回值被忽略：

```rust
let mut tree = BehaviorTreeBuilder::<World>::new("player")
    .selector(|b| { /* ... */ })
    .build()?;
tree.add_service(Box::new(sense_enemies));
```

服务适合感知、缓存和外部状态维护。服务子树不产生 Tracer 事件，也不影响
`last_status`。整棵树 `abort` 时，仍为 Running 的服务会被 abort，所有服务随后
reset；嵌套树同样运行自己的服务。

## 共享黑板

> [!WARNING]
> **破坏性变更。** `SharedBlackboard` 不再整 tick 持有黑板锁，且
> `ctx.blackboard()` / `ctx.blackboard_ref()` 在共享模式下会 panic。可能运行在共享
> 黑板上的节点必须使用 `ctx.with_blackboard` / `ctx.with_blackboard_mut`：
>
> ```rust
> // 改造前（仅适用于本地黑板）：
> let hp = ctx.blackboard_ref().get(&HP).copied().unwrap_or(0);
> ctx.blackboard().set(&HP, hp - 10);
>
> // 改造后（本地与共享黑板都适用）：
> let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
> ctx.with_blackboard_mut(|board| {
>     board.set(&HP, (hp - 10).max(0));
> });
> ```
>
> 黑板闭包应保持简短，不要在闭包内 tick 子节点或重入同一共享黑板（重入会 panic），
> 并确保黑板值与监听器捕获都满足 `Send + Sync`。完整改造清单与 guard 示例见
> [迁移指南](docs/migration.zh-CN.md)。

`SharedBlackboard` 基于 `Arc<RwLock<Blackboard>>`，用于多树/多线程共享。tick 只在
节点执行黑板闭包期间加锁，而不是持有整个 tick，因此多棵树可以并行执行非黑板逻辑
与只读闭包：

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
> 运行在共享黑板上的节点必须使用 `ctx.with_blackboard(|board| ...)` 与
> `ctx.with_blackboard_mut(|board| ...)`；裸 `ctx.blackboard()` /
> `ctx.blackboard_ref()` 仅用于本地黑板，在共享模式下会 panic。黑板闭包应保持
> 简短，不要在闭包内 tick 子节点，也不要在已进入的闭包/guard 中再次访问同一
> 共享黑板（重入会 panic）。所有黑板值必须满足 `Send + Sync`。

`with()` 获取共享读锁（允许多个并发读者）；`with_mut()` 获取独占写锁，使一次闭包
内的多 key 修改构成原子事务。`lock()` / `read_lock()` 及其 `try_*` 版本返回
`SharedWriteGuard` / `SharedReadGuard`；唯一持有时 `into_inner()` 可取回黑板。
锁中毒会自动取回内部数据。

## 可观测性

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

- `Tracer` 接收 `Enter` / `Exit` / `Abort` / `Error` 事件，携带子索引路径与可选的
  稳定 `NodeId`。
- `MultiTracer` 将事件按注册顺序广播。
- `StatsTracer` 按路径统计 tick、终态、abort、错误、最后状态与 wall-clock 耗时，
  需要 `std`；可用 `node_by_id` 按稳定 ID 查询，或用 `render_prometheus()` 导出
  可抓取的 Prometheus 文本。
- `last_status()` / `is_running()` 暴露上一次顶层结果。
- `describe()` 输出 ASCII 树、Graphviz DOT 或 Mermaid `graph TD`；builder/配置中的
  `NodeId` 会出现在 `TreeDescription::id` 和图中。
- `StatsTracer::render_tree(&tree)` 输出带每个节点最后状态的 ASCII 树。

### HTML inspector

启用 `inspector` feature 后，可以生成自包含 HTML 报告，并通过本地 HTTP 端点实时查看：

```rust
use playact::inspector::{Inspector, InspectorServer};

// static report (add .with_diff(&diff) or .with_diff_history(&history) after a reload)
Inspector::new(&tree)
    .with_stats(&stats)
    .write_to("tree.html")?;

// live report: poll once per frame, then open http://127.0.0.1:7878/
let mut server = InspectorServer::bind("127.0.0.1:7878")?;
server.poll(&tree, Some(&stats))?;
// after a reload: server.poll_with_diff(&tree, Some(&stats), watcher.last_diff())?;
// full history: server.poll_with_history(&tree, Some(&stats), watcher.diff_history())?;
// 附带恢复审计信息：
// server.poll_with_report(&tree, Some(&stats), watcher.diff_history(), watcher.last_reload())?;
```

页面展示树结构、各节点最后状态、计数与耗时、服务节点、带结构路径的 `NodeId` 审计
表、可选重载差异与 Mermaid 源码，仅使用内联 CSS。搭配 `poll_with_history` /
`with_diff_history` 时，页面会以可折叠的 `Reload history` 列表展示全部保留的差异，
最新一条默认展开；条目使用永不复用的单调 revision 编号，并在记录了时间戳时显示
UTC 时间。`poll_with_report` / `with_reload_report` 还会增加 `Restored` 卡片与状态
恢复错误面板。`/metrics`、`/tree`、`/health` 分别提供 Prometheus 文本、ASCII 状态树
与就绪探针；`/status.json` 返回机器可读摘要（根状态、节点与统计计数、历史长度、
最旧与最新 revision、最新时间戳与恢复元数据）。启用 `diff-serde` 后，
`/diff.json` 返回最近一次差异的 JSON，`/diffs.json` 返回整个 `DiffHistory`
的 `{"revision", "diff"}` 条目数组（由旧到新）；追加 `?since=N` 可只取 revision
大于 N 的条目。服务器会按 loopback/绑定地址白名单校验 `Host` 头（阻止 DNS
rebinding 读取）；HTTP/1.1 请求必须携带 `Host`，HTTP/1.0 无 `Host` 请求仍被
接受；不完整的请求头会被拒绝。可通过 `InspectorServer::with_auth_token` 启用
Bearer token（`Authorization: Bearer <token>` 或 `?token=<token>`）。响应会带上
CSP 等安全头，读写都有超时。服务器没有 TLS；请只绑定 loopback，并仅在 debug
构建中使用。

### 树差异

`TreeDiff::between(&old, &new)` 按稳定 `NodeId` 比较两棵树：

```rust
let diff = TreeDiff::between(&old_tree, &new_tree);
println!("{diff}");
```

- `added` / `removed` 报告 `NodeId`、名称、类型与 `NodePath`
- `moved` 报告旧路径与新路径
- `renamed` 报告新旧名称与类型；若节点同时移动，它会同时出现在 `moved` 与
  `renamed` 中
- 主树与配置中的 services 共享同一个 ID 命名空间
- 无 ID 节点只参与路径计算，不进入报告

启用 `diff-serde` 可输出并解析紧凑 JSON：

```rust
let json = diff.to_json();
let parsed = TreeDiff::from_json(&json)?;
```

该 feature 同样支持 `DiffHistory::to_json()` / `DiffHistory::from_json()`。解析出的
历史条目保留原 revision，下一次 push 会从最大 revision 之后继续，因此跨进程日志
仍然可比。自定义节点类型可以序列化为名称，但无法反序列化：`Kind::Custom` 保存的是
`'static` 名称，`TreeDiff::from_json` 会拒绝包含自定义类型的载荷。

热重载与远程刷新通过 `last_diff()` 暴露最近一次差异，并可通过
`with_diff_history(n)` 保留有界 `DiffHistory`。每个存储的差异都会获得从 1 开始的
单调 revision；即使因上限淘汰、`pop_latest` 或 `clear` 也不会复用，可通过
`latest_entry()` / `entries()` 读取。`push_at(diff, unix_ms)` 可记录墙钟时间戳，
`push_now` 使用系统时钟，热重载与远程刷新会自动使用它。历史序列化为由旧到新的
`{"revision", "diff"}` 条目数组（有时间戳时增加 `"timestamp"`），配合
`InspectorServer::poll_with_history` 提供给 `/diffs.json`。增量轮询
可使用 `entries_since(rev)` / `to_json_since(rev)` 只取 revision 大于 `rev` 的条目，
HTTP 侧对应 `/diffs.json?since=rev`。`oldest_revision()` 给出保留下限：若客户端游标
低于它，说明部分未读条目已被上限淘汰。watcher 还直接提供 `last_revision()` 与
`last_timestamp()`。

`AbortReason` 取值为 `Preempted`、`Timeout`、`ParallelDone`、`RaceDone`、
`TreeAbort`、`Changed`、`Mapped`；它只出现在 trace 事件中，不进入 `Node::abort` 签名。

## 快照

`BehaviorTree::snapshot()` 保存内建节点状态，用于长时挂机或重启恢复：

```rust
let snapshot = tree.snapshot();
// persist snapshot.version / snapshot.root / snapshot.services

let mut rebuilt = build_same_tree();
rebuilt.restore(&snapshot)?;
```

覆盖 Sequence、Selector、随机/加权/效用选择、Parallel/Race 进度、装饰器、`Wait`、
嵌套树与服务。格式带 `SNAPSHOT_VERSION`；数据损坏、结构变化或服务数量不一致会
返回 `RestoreError`。

启用 `snapshot-serde` 后，两种快照都支持紧凑 JSON：

```rust
let json = snapshot.to_json();
let snapshot = TreeSnapshot::from_json(&json)?;

let id_json = id_snapshot.to_json(); // NodeIdSnapshot：ID 作为对象 key
```

自定义节点可实现 `Node::save_state` / `load_state`；自定义组合节点需要递归编码
子树状态。

> [!WARNING]
如果树结构可能变化，可为节点分配 ID 并使用与顺序无关的快照：

```rust
let snapshot = tree.snapshot_by_id()?; // NodeIdSnapshot
let mut rebuilt = build_reordered_tree();
rebuilt.restore_by_id(&snapshot)?;
```

内建的有状态节点实现了 `save_own_state` / `load_own_state` 与 `children_mut`，
因此即使子节点重排，也会按 ID 恢复自身进度。自定义节点需要实现相同方法才能参与。
ID 快照不会遍历 `SubtreeSlot` 的动态子节点或嵌套树的 services。

如果新树可能改名或删除 ID，使用 `restore_by_id_matching`：它只应用仍存在 ID 的
条目，忽略其余条目，并返回恢复的节点数量。builder 与 `TreeSpec` 构建都会自动拒绝重复 ID；通过 `BehaviorTree::new` 手工组装的
树可用 `BehaviorTree::duplicate_node_id()` 或 `duplicate_node_id_path()` 检查，
后者返回类似 `root.children[1]` 的 `NodePath`。

> 节点快照不包含 world、黑板值、闭包捕获状态、`SubtreeSlot` 动态子树或 Tracer
> 状态，这些需要单独持久化。任务实现 `AsyncTask::save_state` / `load_state` 时，
> `AsyncAction` 与异步组合会保留运行中任务进度。时间型节点保存的是绝对 `Time.now`，
> 应在同一时间轴上恢复，或 reset 后重新建立。

不应用快照也可以比较两个快照：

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

可选 `blackboard-serde` feature 提供 `BlackboardCodec`，只序列化显式注册的 typed
key：

```rust
use playact::BlackboardCodec;

let mut codec = BlackboardCodec::new();
codec.register(&TARGET)?;
codec.register(&COMMANDS)?;

let node_state = tree.snapshot();
let board_state = codec.encode(tree.blackboard())?;
// later: tree.restore(&node_state)?; codec.decode(tree.blackboard_mut(), &board_state)?;
```

未知 key、重复注册、版本不支持和值类型错误都会返回错误；codec 不会做字符串 key
查找或公开 `Any`。

## 测试驱动

可选 `test-util` feature 提供确定性测试驱动：

```rust
use playact::TestDriver;

let mut driver = TestDriver::new(tree, world).with_step(Duration::from_millis(16));
assert_eq!(driver.tick(), Status::Running);
driver.advance(Duration::from_secs(1));
assert_eq!(driver.run_until_terminal(10), Some((1, Status::Success)));
```

`TestDriver` 持有树和 world，暴露黑板与最后状态，不读系统时钟也不 sleep。

### Trace 录制与 replay 对比

`trace-record` feature 保存 owned trace 事件，并报告两次运行的首个差异：

```rust
use playact::TraceRecorder;

let mut driver = TestDriver::new(tree, world);
let recorder = driver.install_trace_recorder();
let _ = driver.tick_n(100);
let expected = recorder.records();

// later, rerun the same deterministic world scenario:
let mut driver = TestDriver::new(build_tree(), same_world);
let recorder = driver.install_trace_recorder();
let _ = driver.tick_n(100);
if let Some(diff) = recorder.diff(&expected) {
    eprintln!("behavior diverged at event {}: {diff:?}", diff.index);
}
```

它记录的是树的可见行为，不是 world。复现时需要提供相同的 world 输入，并用节点
快照 / `BlackboardCodec` 处理有状态数据。事件是 owned 的，可保存用于回归测试。

启用 `trace-serde` 后，可以跨进程保存并加载基线：

```rust
let json = recorder.to_json();
let baseline = TraceRecorder::from_json(&json)?;
if let Some(diff) = recorder.diff(&baseline.records()) {
    eprintln!("diverged at {}", diff.index);
}
```

## 配置驱动

可选 `config` feature 从数据构建行为树，同时保持参数类型安全。所有节点与字段见
[配置参考](docs/config.zh-CN.md)：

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

- JSON、TOML、YAML、RON 解析器随对应 feature 提供。
- 配置拒绝未知字段；错误路径形如 `root.children[0]`。
- 支持 sequence、selector、随机/加权/效用选择、race、parallel、mem_parallel、
  `switch`、`if_then_else`、装饰器（含 `guard`、`while`、throttle 与 probability）、
  wait、`wait_until`、`wait_for_event`、`set_value`、action、condition、
  `try_action`、`async_action`、custom 工厂，以及 `scoped` / `contract` 子树边界。
- `subtree` 配置节点引用通过 `registry.subtree(name, factory)` 注册的
  `SubtreeFactory`，让复杂的代码构建子树可以在 JSON/TOML/YAML/RON 中按名称复用。
  `registry.subtree_with_params::<P>(...)` 会先把节点的 `params` 反序列化为 `P`，
  再创建模板。
- `try_action` 注册返回可失败的 tick 闭包；错误通过 tracer 上报并转为 `Failure`。
  `async_action` 注册返回 `AsyncTask` 启动器，可接线程、Tokio 或自定义远程任务。
- `condition` 注册同时提供 `guard`、`while`、`if_then_else`、`wait_until` 可用的
  谓词；如果谓词不需要作为 condition 叶子出现，可用 `registry.predicate` 注册。
  谓词参数与 action 参数一样在构建期反序列化为具体类型。
- `switch`、`set_value`、`wait_for_event` 配置引用
  `registry.switch_key` / `set_value_key` / `event_key` 注册的 typed key；配置值在
  构建期反序列化为 key 的 value 或 event 类型。
- `contract` 与 `scoped` 配置引用 `registry.contract_key` /
  `registry.scoped_key` 注册的 key。Contract key 要求 `Send + Sync + 'static`；scoped key
  还要求值类型实现 `Clone`。配置中的 key 名称在构建期解析，未知名称会报告路径。
- `utility_selector` 的分支引用 `registry.score` 注册的评分函数；评分函数接收
  类型化参数，并在每个 tick 重新计算。
- 构建出的根节点与服务中存在重复 `NodeId` 时，构建会直接失败，并给出第二次出现的
  配置路径。

`TreeSpec.services` 声明在每个 tick 的根节点之前运行的服务节点：

```json
{
  "root": {"type": "sequence", "children": []},
  "services": [{"type": "action", "name": "sense_enemies"}]
}
```

服务共享 world、黑板与时间，返回值被忽略。热重载与远程刷新会连同根节点一起重建
服务；启用 `with_state_preservation` 后，ID 匹配的服务节点状态也会恢复。
- `TreeSpec::validate(&ValidationLimits)` 可在构建前校验版本、最大深度与节点数，
  适合远程配置或用户提交的配置。
- 可选 `schema` feature 提供 `TreeSpec::json_schema()`，用于编辑器补全与外部校验。
  `NodeRegistry::json_schema()` 还会把已注册的 action、condition、predicate、score、
  key、custom 与 subtree 名称注入为 `enum` 约束，使补全内容与实际可构建内容一致。
  `NodeRegistry::describe` 添加悬停描述，`NodeRegistry::describe_params::<P>`
  添加派生参数 schema，包含字段描述与校验关键字；`describe_switch_key` 与
  `describe_set_value_key` 还会为 key 值提供类型，`markdown_catalog()` 可把元数据
  渲染为 Markdown 节点目录。测试套件会用注册表生成的 schema 校验仓库示例配置。
- [`examples/schema_export.rs`](examples/schema_export.rs) 可把该 schema 写到
  `target/playact-schema.json`；[配置参考](docs/config.zh-CN.md#编辑器补全) 给出
  VS Code 映射示例。工作区 `playact-cli` crate 还提供 `schema`、`catalog`、
  `lint`、`convert`、`bundle`、`graph`、`fmt`、`check`、`migrate` 与 `diff`
  命令，可读取注册表感知的 schema 文件。
- 用 `identified` 包装配置节点可指定稳定 `NodeId`：
  ```json
  {"type":"identified","id":"root","child":{"type":"sequence","children":[]}}
  ```
- 完整树示例见 [`examples/battle_ai.json`](examples/battle_ai.json)。

### 版本迁移

旧版文档可在 `TreeSpec` 反序列化前升级。迁移是应用提供、处理原始
`serde_json::Value` 的闭包；每个闭包把版本 `N` 升级到 `N + 1`，管线会写入下一版本：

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

- `parse_json_str`、`parse_json_slice`、`parse_toml_str`、`parse_yaml_str` 与
  `parse_ron_str` 一次完成解析、迁移与反序列化；`parse_str`、`parse_path` 与
  `parse_value` 分别覆盖显式格式、扩展名选择与已解析文档。
- 顶层 `version` 缺失时默认为 `CURRENT_VERSION`，因此旧版文档必须显式声明版本。
  未来或格式错误的版本、缺少迁移步骤、非对象返回值以及最终 `TreeSpec` 错误都会带
  配置路径报告。
- include 文件通过 `FsIncludeResolver::with_migrator` / `auto_with_migrator` 分别
  迁移。
- `TreeWatcher::with_migrator` / `with_migrator_and_resolver` 与
  `RemoteTreeLoader::with_migrator` / `with_migrator_and_resolver` 会在每次重载或
  刷新时重新执行迁移。
- `playact migrate --manifest migrations.json CONFIG...` 按声明式
  `rename_field`、`remove_field`、`set_field`、`rename_value`、`map_values` 与
  `scale` 规则迁移根配置及其 include，校验结果后原地写入，或用 `--output DIR`
  暂存完整 include 图（include 字符串保持不变）；`--check` 可用于 dry run，
  `--diff` 输出字段级预览，`--patch` 输出 unified diff（`--json` 包含变更、逐操作
  `matched`/`changed` 计数、相对来源清单路径与逐文件 `file_operations`；`--patch`
  与 `--json` 互斥；`--output` 只接受一个根且不能与 `--check` 组合）。`--strict`
  在写入前要求每条已执行操作至少匹配并修改一个对象，否则失败；`--strict-files`
  按文件应用零匹配检查。否则这类操作只在人类可读输出中产生警告。
  `--manifest-schema`、`--report-schema` 与 `--plan-schema` 分别输出清单、报告与计划
  JSON Schema，`--schemas DIR` 一次写入三者，`--init PATH` 写入 starter 清单。清单可通过
  `include` 复用片段；同一版本的操作先合并片段再执行本地操作，片段路径必须位于根清单
  所在目录内。`--explain [--json] --manifest migrations.json` 不读取配置，直接以人类
  可读或 JSON 形式输出片段来源与合并后的操作计划。任意复杂迁移仍应在应用内使用
  `ConfigMigrator` 闭包。
- 完整示例见 [`examples/config_migration.rs`](examples/config_migration.rs)：迁移
  v0 根配置与 include，构建并 tick。

### Include

`include` 用于拆分大型配置：

```rust
use playact::config::FsIncludeResolver;

let resolver = FsIncludeResolver::auto("ai/")?;
let tree = spec.build_with_resolver(&registry, &resolver)?;
```

```json
{ "root": { "type": "include", "path": "patrol.json", "name": "patrol" } }
```

`FsIncludeResolver` 把路径限制在基准目录内，拒绝 `..`、绝对路径与符号链接逃逸；
`auto` 按每个文件的扩展名选择 JSON/TOML/YAML/RON（JSON 始终可用，TOML/YAML/RON
需要对应 feature）；`json`/`toml`/`yaml`/`ron` 构造器则对所有 include 使用同一解析器。
`with_migrator` / `auto_with_migrator` 会对每个被包含文件应用版本迁移。
构建期检测循环与过深嵌套；并记录解析过的文件，供热重载监视。闭包
`Fn(&str) -> Result<TreeSpec, ConfigError>` 也自动实现 `IncludeResolver`，可接
文件、HTTP 或内存来源；需要热重载时可手动实现 `watched_paths()`。

### 热重载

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

成功重建会替换旧树（根节点与配置中的服务）、保留黑板数据并重置节点状态。启用
`with_state_preservation(true)` 后，还会按稳定的 `NodeId` 为仍然存在的节点恢复
自身状态；被改名或删除的 ID 从 reset 状态开始。`last_restored()` 报告最近一次成功
重载实际恢复了多少节点状态；`last_restore_error()` 报告被拒绝的恢复（此时新树会被
reset）。`last_reload()` 用 `ReloadReport` 一次返回 diff、revision、时间戳、恢复
节点数与恢复错误。`last_diff()` 按 `NodeId` 与 `NodePath` 报告新增、
删除、移动和改名的节点；`with_diff_history(n)` 可通过 `diff_history()` 保留最近多次
差异。解析/构建失败保留旧树并返回错误。默认 200ms
去抖。include 使用 `json_with_resolver` / `with_parser_and_resolver`；版本迁移使用
`with_migrator` / `with_migrator_and_resolver`。

监听器同时轮询根文件与 resolver 报告的 include 路径，因此被 include 的文件单独
变化也会触发重载。`FsIncludeResolver` 会记录它解析过的每个文件；自定义 resolver
可实现 `watched_paths()` / `reset_watched_paths()` 报告自己的本地文件，
`include_paths()` 可查看当前监视列表。`tick()` 与 `reload_now_with_world()` 会在
替换前 abort 仍在 Running 的旧树，释放按住的按键等外部副作用；`poll()` /
`reload_now()` 没有 world/time，无法执行 abort 回调。

### 远程配置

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

`RemoteTreeLoader` 使用 `reqwest::blocking`，支持 ETag / Last-Modified，刷新失败
保留旧树。成功刷新会重建根节点与配置中的服务、保留黑板并重置节点状态；
`with_state_preservation(true)` 还会按稳定 `NodeId` 恢复仍存在节点的状态，与热重载
行为一致。`last_diff()` 提供与热重载相同的 `TreeDiff`，列出新增、删除、移动和
改名的节点；`last_restored()` 报告最近一次刷新恢复了多少节点状态；
`last_restore_error()` 报告被拒绝的恢复；`last_reload()` 以 `ReloadReport` 返回
同样的元数据；`with_diff_history(n)` 可保留有界历史。请求在调用线程同步执行；高延迟
环境请放到工作线程或设置 Client 超时。include 使用 `json_with_resolver` /
`with_client_and_resolver`；版本迁移使用 `with_migrator` /
`with_migrator_and_resolver`。`tick()` 与 `refresh_now_with_world()` 会在替换前
abort 仍在 Running 的旧树；`poll()` / `refresh_now()` 没有 world/time，无法执行
abort 回调。

响应体限制为 `MAX_REMOTE_CONFIG_BYTES`（1 MiB），必须是 UTF-8，并在构建前通过
`TreeSpec::validate`（默认 `ValidationLimits`）校验；过大或结构过深的配置会被拒绝。
响应体读取有总 deadline（`DEFAULT_BODY_TIMEOUT`，30 秒；`with_body_timeout` 可调整后续
刷新），慢速滴流不会无限阻塞调用方。

默认 `Client` 只接受 `http`/`https` URL，`https` URL 会启用 `https_only`，最多跟随
5 次重定向，且每次重定向必须保持同一 host、禁止 `https` 降级到 `http`。需要不同策略时
可通过 `with_client` 传入自定义 `Client`，此时由 verifier 负责校验最终 URL。

可以用 `ResponseVerifier` 在解析前执行签名、MAC 或 allowlist 校验：

```rust
struct SignatureVerifier;

impl playact::ResponseVerifier for SignatureVerifier {
    fn verify(
        &self,
        headers: &playact::remote_config::reqwest::header::HeaderMap,
        body: &[u8],
    ) -> Result<(), String> {
        // verify the Ed25519/HMAC signature over the body from the headers
        Ok(())
    }
}

let mut loader =
    RemoteTreeLoader::<World>::json_with_verifier(url, registry, SignatureVerifier)?;
```

首次请求与每次刷新都会执行校验；未通过校验的 payload 不会进入解析。可覆盖
`verify_with_context` 把签名绑定到重定向后的最终 URL 与响应状态；304 响应没有 body
并复用上次已校验的配置，可覆盖 `verify_not_modified` 校验其新鲜度。

## 异步动作

`AsyncTask` 是运行时无关的句柄：

```rust
pub trait AsyncTask: Send {
    fn poll(&mut self) -> Status;
    fn cancel(&mut self);

    // 可选：任务完成时会通知 wake notifier 时返回 true。
    fn is_event_driven(&self) -> bool { false }
}
```

`AsyncTask::poll()` 可以返回 `Skipped`；异步组合遵循与同步组合相同的
sequence/fallback/parallel/race 语义，并在所有任务都跳过时传播 `Skipped`。
`Skipped` 结果也会保存在异步组合快照中。

`AsyncAction` 每个 tick poll 一次，被抢占时 cancel。内置两种适配器：

```rust
// standard-library thread; cooperative cancellation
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
// requires the tokio feature
let action = AsyncAction::<World>::new("fetch", |_| {
    Box::new(TokioTask::spawn(async move {
        // let result = client.call().await;
        Status::Success
    })) as Box<dyn AsyncTask>
});
```

- `TokioTask::spawn` 使用当前 runtime；不在 runtime 内时返回立即失败的任务，不会
  panic。
- `TokioTask::spawn_on(&handle, future)` 指定 runtime handle。
- cancel/drop 在 await 点 abort 任务。
- 业务错误由 future/闭包自行映射为 `Status`。

使用 `AsyncTaskStarter` 与异步组合节点组合任务：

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

`AsyncSequence`、`AsyncFallback`、`AsyncParallel`（默认全成功/任一失败，或自定义
阈值）、`AsyncRace` 与 `AsyncTimeout` 在任务实现 `save_state` / `load_state` 时都会
参与快照。

事件驱动唤醒可以让 `WakeDriver` 在任务运行期间休眠：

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

启用 `macros` 后可用 `bt!` 编写类型安全的行为树：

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

DSL 支持 sequence、selector、随机/加权/效用选择、`parallel`、`mem_parallel`、`race`、
`after`、`simple_parallel`、`if_then_else`、`switch`、装饰器（含观察者、过滤、冷却、
延迟、钩子、状态映射与 guard）、precondition（`precondition`、`failure_if`、
`success_if`、`skip_if`、`while_true`、`only_if`、`on_start`）、`action`、
`condition`、`try_action`、`async_*` 节点、表达式节点、事件、命令、`wait*`、
`set_value`、`subtree` 与 `raw(expression)`。
未知节点名会提示最接近的关键字；子节点数量错误会报告实际数量。宏展开仍走 typestate
构建器，子节点数量错误依旧是编译错误。

### 派生黑板状态

`#[derive(BlackboardState)]` 为命名字段结构体生成类型化 key 与读写辅助方法：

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

每个字段生成 `SCREAMING_SNAKE_CASE` 关联常量 `Key<T>`（`HP`、`MAX_HP`）。
`#[blackboard(prefix = "...")]` 设置 key 前缀；未设置时默认使用
`module_path!()::StructName` 命名空间。`write_to` / `read_from` 要求字段类型实现
`Clone`。

### 派生自定义节点

`#[derive(BtNode)]` 为自定义结构体生成 `Node` 样板代码。结构体提供一个同名
`tick` 方法：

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

- `world = Type` 必填，可以是具体类型或结构体泛型参数
- `name` / `kind` 覆盖默认值（结构体名）
- `#[bt(id)]` 接受 `NodeId` 或 `Option<NodeId>`
- `#[bt(children)]` 生成 `children` / `children_mut`
- 结构体级 flag `abort`、`reset`、`own_state`、`state` 会委托给同名 inherent
  方法

## no_std

关闭默认 feature 后，核心使用 `alloc`：

```toml
[dependencies]
playact = { version = "0.5", default-features = false }
```

核心可用：节点、`BehaviorTree`（含 services 与快照）、builder、`Blackboard`
（内部 `BTreeMap`）、组合/装饰/叶子、`CommandBuffer`、`SubtreeFactory`、
`SubtreeSlot`、`SubtreeContract`、`ScopedSubtree`、`EventQueue` / `EventKey`、
`WaitUntil` / `WaitForEvent` / `TryAction`、`MultiTracer` 与 `describe`。

需要 `std`：`SharedBlackboard`、`AsyncAction` / `ThreadTask` / `TokioTask`、
`StatsTracer`、配置层、黑板序列化、热重载、远程配置、`TracingTracer`。

`SubtreeFactory` 使用 `alloc::sync::Arc`，no_std 目标需支持原子指针；`macros`
feature 可在 no_std 中使用。

```text
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

## Feature 矩阵

| Feature | 内容 |
|---|---|
| 默认 | `std`；纯标准库，零第三方依赖 |
| `std` | 标准库集成；关闭后核心切换为 `no_std + alloc` |
| `config` | `TreeSpec`、`NodeRegistry`、JSON、typed 参数、include、版本迁移（依赖 `std`） |
| `schema` | `TreeSpec::json_schema()`、`NodeRegistry::json_schema()` 与 `NodeRegistry::markdown_catalog()`，以及描述、参数与 key 值元数据（依赖 `config`） |
| `blackboard-serde` | `BlackboardCodec` typed 黑板序列化（依赖 `std`） |
| `snapshot-serde` | `TreeSnapshot` / `NodeIdSnapshot` 的 JSON 序列化（依赖 `std`） |
| `trace-record` | owned `TraceRecord` / `TraceRecorder` 与 trace 对比（依赖 `std`） |
| `trace-serde` | `TraceRecorder` 的 JSON 导出/导入（依赖 `trace-record`） |
| `test-util` | 虚拟时间与 run-until 辅助的 `TestDriver`（依赖 `std` + `trace-record`） |
| `inspector` | 带实时状态/耗时的 HTML 报告与零依赖调试 HTTP 服务（依赖 `std`） |
| `diff-serde` | `TreeDiff::to_json()` 序列化（依赖 `std`） |
| `toml` | TOML 解析器 |
| `yaml` | YAML 解析器（`serde_yaml_ng`） |
| `ron` | RON 解析器 |
| `tracing` | `TracingTracer` |
| `hot-reload` | `TreeWatcher` + `notify` 文件监听 |
| `remote-config` | `RemoteTreeLoader` + `reqwest::blocking` |
| `tokio` | `TokioTask` 适配器 |
| `macros` | `playact-macros` 的 `bt!` DSL 与 `BtNode` / `BlackboardState` derive |
| `full` | 以上全部 |

## 线程模型

- `Node<W>: Send`、`BehaviorTree<W>: Send`；不要求 `Sync`。
- `W` 不必 `Send`/`Sync`；树只在 tick 期间借用 `&mut W`。
- 黑板值要求 `Send + Sync + 'static`，保证 `Blackboard` 可安全共享；本地黑板保持
  无锁快路径。
- `SharedBlackboard` 只围绕每次 `with_blackboard` / `with_blackboard_mut` 闭包
  加读写锁，不持有整个 tick。
- 热重载回调只在后台线程发送事件；重建与 tick 在调用线程执行。
- 远程配置请求在调用线程同步执行。
- 异步任务在 tick 线程 poll；线程/远程取消是协作式的（Tokio 任务会被 abort）。
- 每个 AI 通常持有自己的树与黑板；多 AI 用工厂分别构建。

## 示例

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

- `first_tree`：入门指南中的最小完整树：治疗、攻击、待机的 ReactiveSelector。
- `skip_and_guard`：对比 `Status::Skipped` 与 `Guard`、`While`、`Condition`、
  `only_if`、`while_true`、`on_start` 以及 `StatusMap` 跳过映射的示例。
- `battle_ai`：确定性的 1D 玩家 vs 三只哥布林战斗，展示 ReactiveSelector 打断、
  Cooldown、Timeout、Inverter、Tracer、abort 清理与 CommandBuffer/Executor 分离。
- `battle_ai_config`：同一套思路的 JSON 配置驱动版本，展示 typed 参数与 custom
  节点工厂。
- `battle_ai_showcase`：完全配置驱动的 AI，覆盖 services、`utility_selector`、
  `guard`、`try_action`、事件、配置级 `scoped`/`contract` 边界、状态保持热重载与
  结构化重载差异。
- `live_inspector`：在 `http://127.0.0.1:7878/` 提供实时状态、耗时、`/metrics`
  与 `/tree` 端点的演示树。
- `reload_audit`：嵌套 include 热重载、状态保持、revision 与时间戳历史、
  `/status.json` 以及增量 `/diffs.json?since=` 的端到端演示。设置
  `PLAYACT_AUDIT_SERVE=1` 可在持续修改配置时保留 inspector 服务。
- `save_game`：把有状态树与 typed 黑板保存为 JSON，重建树后恢复两者，并验证
  行为从保存进度继续、已完成的步骤不会重跑。
- `schema_export`：导出注册表感知的 JSON Schema，供编辑器补全 action、condition、
  predicate、key、custom 与 subtree 名称，并演示描述、派生参数 schema、key 值类型与
  Markdown 节点目录。
- `config_migration`：注册 v0 -> v1 迁移，升级根配置及其 include，构建迁移后的树并
  tick 至完成。
- `config_lint`：先用注册表 schema 校验 JSON/TOML/YAML/RON 配置，再构建树；错误带
  字段路径，支持多文件与 `--json` 报告，任一文件失败时非零退出。

## 测试与基准

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --all-features --examples
cargo bench -p playact
cargo doc --workspace --all-features --no-deps
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

- 单元测试覆盖所有节点、构建器、配置层、重载、远程加载、快照与异步适配器。
- 公共 API 集成测试与 doctest 以用户视角验证 crate。
- `tests/stress.rs` 用固定 seed 生成随机树（含 services、加权/效用选择、race、
  guard 与快照恢复），验证 tick / abort / reset / describe / Send 不变量。
- `tests/docs_links.rs` 校验 README 与 `docs/` 中的相对 Markdown 链接，跳过外链与
  代码块。
- `benches/engine.rs` 是零第三方依赖的微基准，覆盖 tick、黑板、构建与 describe。
- CI 覆盖 stable 与 MSRV 1.95、Linux、Windows 与 macOS、嵌入式 no_std 检查，以及各
  feature 组合的零警告构建。

## License

Apache-2.0，见 [LICENSE](https://github.com/hushink/playact/blob/main/LICENSE)。
