# playact 指南：从第一棵树到可配置 AI

本文是[API 指南](api.zh-CN.md)与[配置参考](config.zh-CN.md)的叙事版，按实际接入
顺序说明 tick 模型、状态、抢占清理、可观测性、配置、持久化与迁移。
破坏性升级的改造步骤见[迁移指南](migration.zh-CN.md)。

文中的完整程序都在 [`examples/`](../examples) 下；用
`cargo run -p playact --example <name>` 加上对应 feature 即可运行。

## 1. 安装

```toml
[dependencies]
playact = "0.5"
```

按需启用集成：

```toml
[dependencies]
playact = { version = "0.5", features = ["config", "hot-reload", "macros"] }
```

默认构建使用 `std`，零第三方依赖。需要 `no_std + alloc` 核心时关闭默认 feature：

```toml
[dependencies]
playact = { version = "0.5", default-features = false }
```

最低 Rust 版本为 **1.95**（edition 2024）。完整 feature 列表及其控制的模块见
[crate README](../README.zh-CN.md#feature-矩阵)。

## 2. tick 模型

掌握五个概念即可覆盖大部分用法：

| 概念 | 作用 |
|---|---|
| `Status` | `Success`、`Failure`、`Running`、`Skipped`：节点之间唯一的控制流协议 |
| `Node<W>` | 一个行为；实现 `tick(&mut Context<W>) -> Status` |
| `Context<W>` | 当前 world、黑板、时间、tracer 与 step budget |
| `World`（`W`） | 应用状态；由调用方提供，树从不持有 |
| `Blackboard` | 每棵树私有的 typed 槽位，用于目标、缓存与命令 |

驱动方每个逻辑帧调用一次 `tree.tick(&mut world, time)`。tick 内不能 sleep、
阻塞或启动隐藏线程：

- 做一步有界工作并返回 `Success` / `Failure`；或者
- 返回 `Running`，表示后续帧继续。

`Running` 同时意味着“这棵子树可以被中断”。更高优先级分支抢占时，引擎可能对它
调用 `abort`，随后调用 `reset`。

`Skipped` 表示“既不是成功也不是失败”：precondition 或感知跳过的节点可以不 tick
该节点直接返回它，`while_true` 也会在 abort 运行中的子节点后返回它。它与
`Failure` 不同：组合节点把被跳过的子节点视为中性结果并继续，而不是让分支失败。
`Status::is_completed()` 仅在 `Success`/`Failure` 时为真，
`Status::is_terminal()` 对所有非 `Running` 状态为真。Precondition 等感知跳过的
节点产生 `Skipped`，而 `Guard`、`While`、`Condition` 保持原有的 `Failure` 语义。

## 3. 第一棵树

完整程序见 [`examples/first_tree.rs`](../examples/first_tree.rs)：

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

为什么用 `ReactiveSelector`？它每帧都从第一个子节点重新评估，因此低血量治疗可以
打断进行中的攻击。每个优先级由一个 `Sequence` 组成：先条件，后动作。

- **Sequence** 是记忆式的：停留在 `Running` 子节点，不重跑已成功的步骤。
- **Selector** 是记忆式的：`Failure` 时尝试下一个，`Running` 时停留。
- **ReactiveSequence / ReactiveSelector** 每帧重新检查高优先级；高优先级变为
  可执行时，抢占旧的 `Running` 分支。

空复合节点合法但通常是配置错误：空 `Sequence` 返回 `Success`，空 `Selector`
返回 `Failure`，空 `Parallel` 返回 `Success`。

## 4. Running、抢占与清理

引擎明确区分“放弃”和“重置”：

- `abort(ctx)` 释放外部资源：订阅、已持有的通道、打开的菜单、命令缓冲条目。
- `reset()` 清除内部进度，使节点可以从头再次运行。

`Running` 分支被抢占时，内置复合节点调用 `Context::abort_child`：发出 `Abort`
trace 事件，依次调用 `abort` 和 `reset`。`BehaviorTree::abort(&mut world, time)`
对整棵 Running 树及其 services 做同样的事；终态树只做 `reset`，因为不存在
Running 子树。

自定义叶子可以挂接两个回调：

```rust
let channel = Action::new("wait_for_buyer", |_| Status::Running)
    .with_abort(|_| {
        // 关闭交易窗口、释放托管物品……
    })
    .with_reset(|| {
        // 清理计数，让下一次激活从头开始
    });
```

由此得到几条规则：

1. 只有确实能恢复时才返回 `Running`，并保证中断安全。
2. 不要因为节点被重新 tick 就重复执行副作用。
3. 应用生命周期状态放 world；每棵树的临时状态放黑板或节点字段。
4. 装饰器状态若必须跨抢占保留，请存到节点外（例如黑板槽位）。`Cooldown`、
   `Throttle`、`Limiter` 按设计都是“每次激活”语义。

### Step budget

单次 tick 不能执行无界循环。`Repeat` 受 `MAX_REPEAT_STEPS_PER_TICK` 限制，整棵树
还共享每 tick 的 step budget：

```rust
let mut tree = BehaviorTree::new(root).with_step_budget(4_096);
```

`Repeat` 每次迭代消耗一步，预算耗尽时返回 `Running`，剩余工作下一帧继续。自定义
循环节点应在每次迭代前调用 `ctx.consume_step()`，返回 `false` 时返回 `Running`。
默认预算为 `DEFAULT_STEP_BUDGET`（65,536）。

## 5. World 与黑板

两者都存数据，但生命周期和所有权不同：

- **World**：游戏状态，由驱动方持有，每个 tick 以 `&mut W` 传入；树不保存它。
- **Blackboard**：每棵树私有的 typed 槽位，跨 tick 保留。适合目标、冷却、查询缓存
  和命令缓冲。

声明一次 key，让编译器检查值类型：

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

`Key` 是 `Copy + Send + Sync + 'static`，黑板值必须满足 `Send + Sync`，运行时
不用字符串查找。同名同类型的 key 共享槽位；用 `key!` 宏按模块路径加命名空间：

```rust
static TARGET: Key<u32> = playact::key!("target");
```

多棵树或跨线程共享状态时，使用 `SharedBlackboard`；每棵树仍保留自己的节点状态。
在共享黑板上 tick 的树应通过 `ctx.with_blackboard` / `ctx.with_blackboard_mut`
访问黑板：

```rust
use playact::prelude::*;

static HP: Key<i32> = Key::new("combat.hp");

let mut tree = BehaviorTreeBuilder::<()>::new("spend_hp")
    .action("spend", |ctx| {
        // 本地与共享黑板都可运行。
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
> 裸调用 `ctx.blackboard()` / `ctx.blackboard_ref()` 仅适用于本地黑板，在
> `SharedBlackboard` 上会 **panic**。黑板闭包应保持简短，不要在闭包内 tick 子节点
> 或重入同一黑板，并确保黑板值与监听器捕获都满足 `Send + Sync`。改造前后对照与
> guard API 见[迁移指南](migration.zh-CN.md)。

命名字段可以使用 `#[derive(BlackboardState)]` 自动生成类型化 key 与
`write_to` / `read_from` 辅助方法：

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

## 6. 时间与有状态节点

`Time` 由驱动方提供，引擎从不读取系统时钟。`Wait`、`WaitUntil` 都基于传入时间，
因此测试和回放是确定性的：

```rust
tree.tick(&mut world, Time::from_millis(1_000, 16));
```

常用有状态装饰器：

- `Cooldown`：默认子节点成功后阻止再次执行；可用 `CooldownTrigger::Failure` / `Any`
  （builder `cooldown_on_failure` / `cooldown_on_any`）在其他完成状态（`Success`/
  `Failure`；`Skipped` 不触发）触发。
- `Throttle`：按时间窗口限制终态次数。
- `Limiter`：每次激活限制终态次数。
- `Repeat`：要求子节点成功固定次数。
- `Timeout`：Running 超时后失败并 abort 子节点。
- `Delay`、`RetryBackoff`、`RunOnce`、`EntryAction`、`ExitAction`、`StatusMap`：
  延迟启动、指数退避、只执行一次缓存、进入/退出钩子与状态映射。

`Cooldown`、`Throttle`、`Limiter` 的状态按激活计算；抢占时的 `abort → reset`
会清除它。若必须在分支切换后保留，请把时间戳或配额存到黑板槽位。这些节点都
实现了 `Node::save_state`，进度会进入快照。

### Precondition（BehaviorTree.CPP 4.x 语义）

可以用 precondition 包装任意子节点。子节点启动前按以下顺序求值：
`failure_if → success_if → skip_if → while_true → only_if → on_start`。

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

- `failure_if(true)` 返回 `Failure`；`success_if(true)` 返回 `Success`。
- `skip_if(true)` / `only_if(false)` / `while_true(false)` 返回 `Skipped`。
- `while_true` 在子节点 `Running` 或 `on_start` 钩子重试期间也会重新求值；变为
  false 时 abort 运行中的子节点或钩子（`AbortReason::Precondition`）并返回
  `Skipped`。
- `on_start` 每次激活中、子节点首次 tick 前执行一次。`Success` 继续执行子节点，
  `Running` 下一帧重试钩子，`Failure`/`Skipped` 结束本次激活。
- precondition 包装层对 `name`、`kind`、`id`、`children`、`describe` 与 trace
  透明。快照还会保存包装层的激活状态，因此快照只能恢复到具有相同 precondition
  包装层结构的树中；带包装与不带包装的快照不能互换。

`bt!` 宏提供 `precondition <expr>` 以及 `failure_if`、`success_if`、`skip_if`、
`while_true`、`only_if`、`on_start` 简写装饰器，例如
`skip_if(cond) { action("child", |_| Status::Success) }`。

### `Skipped` 与 `Guard`、`While`、`Condition`、`skip_if` 的对比示例

这些门控看起来相似，但条件不满足时返回的状态不同：

| 节点 / 前置条件 | 条件为假时 | 在 `Sequence` 中的效果 |
|---|---|---|
| `Guard` | `Failure` | 中止序列，后续子节点不执行 |
| `Condition` | `Failure` | 中止序列，后续子节点不执行 |
| `While` | `Success`（并 abort 运行中的子节点） | 装饰器成功结束 |
| `skip_if(true)` / `only_if(false)` / `while_true(false)` | `Skipped` | 序列跳过它并继续；全部子节点跳过时返回 `Skipped` |

对比 `Guard` 与 `skip_if`：

```rust
use playact::prelude::*;

let mut world = ();

// Guard 为假 -> Failure；Sequence 在 patrol 前中止。
let mut guarded = BehaviorTreeBuilder::<()>::new("guarded")
    .sequence(|b| {
        b.guard(|_| false, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(guarded.tick(&mut world, Time::ZERO), Status::Failure);

// skip_if 为真 -> attack 返回 Skipped；Sequence 仍继续执行 patrol。
let mut skipped = BehaviorTreeBuilder::<()>::new("skipped")
    .sequence(|b| {
        b.skip_if(|_| true, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(skipped.tick(&mut world, Time::ZERO), Status::Success);

// 所有子节点都被跳过 -> Sequence 返回 Skipped，而不是 Failure。
let mut all_skipped = BehaviorTreeBuilder::<()>::new("all_skipped")
    .sequence(|b| {
        b.skip_if(|_| true, |b| b.action("attack", |_| Status::Success))
            .only_if(|_| false, |b| b.action("patrol", |_| Status::Success))
    })
    .build()?;
assert_eq!(all_skipped.tick(&mut world, Time::ZERO), Status::Skipped);
```

对比 `Condition` 与 `only_if`：

```rust
let mut world = ();

// Condition 为假 -> Failure。
let mut condition = BehaviorTreeBuilder::<()>::new("condition")
    .sequence(|b| {
        b.condition("ready", |_| false)
            .action("attack", |_| Status::Success)
    })
    .build()?;
assert_eq!(condition.tick(&mut world, Time::ZERO), Status::Failure);

// only_if 为假 -> Skipped；Sequence 继续执行 patrol。
let mut only_if = BehaviorTreeBuilder::<()>::new("only_if")
    .sequence(|b| {
        b.only_if(|_| false, |b| b.action("attack", |_| Status::Success))
            .action("patrol", |_| Status::Success)
    })
    .build()?;
assert_eq!(only_if.tick(&mut world, Time::ZERO), Status::Success);
```

子节点处于 `Running` 时对比 `While` 与 `while_true`：

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

let mut world = ();

// While：条件变假时 abort 子节点并返回 Success。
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

// while_true：条件变假时 abort 子节点并返回 Skipped。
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

precondition 按顺序短路，必要时也可以用 `StatusMap` 转换跳过结果：

```rust
let mut world = ();
let never_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
let never_runs_in = std::sync::Arc::clone(&never_runs);

// failure_if 先于 skip_if 求值；子节点不会 tick。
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

// 需要把跳过视为成功时，可用 StatusMap 映射 Skipped。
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

完整可运行程序见 [`examples/skip_and_guard.rs`](../examples/skip_and_guard.rs)。

### 新节点用法示例

```rust
use playact::prelude::*;

// 状态映射 + entry/exit 钩子。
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
// 声明式事件与动态命令。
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
// 带内置函数与控制流的表达式脚本。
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
// 异步组合：阈值、竞速与超时。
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

更多签名、配置字段与完整示例见 [API 指南 §16](api.zh-CN.md#16-运行时扩展)。

## 7. 调试与可观测性

`Tracer` 接收结构化的 `Enter`、`Exit`、`Abort`、`Error` 事件。内置
`StatsTracer` 聚合每个节点的 tick、错误与 abort，可输出 Prometheus 文本或状态树：

```rust
use playact::prelude::*;

let stats = StatsTracer::new();
tree.set_tracer(Some(Box::new(stats.clone())));
tree.tick(&mut world, Time::ZERO);

println!("{}", stats.render_prometheus());
println!("{}", stats.render_tree(&tree));
```

`tree.describe()` 返回结构化 `TreeDescription`，支持 ASCII、Graphviz DOT 与
Mermaid。需要实时视图时，启用 `inspector` feature，服务 `/`、`/metrics`、
`/tree`、`/status.json`、健康检查与 diff 端点：

```rust
let mut server = InspectorServer::bind("127.0.0.1:7878")?
    .with_allowed_hosts(["localhost"])
    .with_auth_token("dev-token");
server.poll(&tree, Some(&stats))?;
```

完整循环见 [`examples/live_inspector.rs`](../examples/live_inspector.rs)。Inspector
没有 TLS，会校验 `Host`，HTTP/1.1 必须携带 `Host`；请只绑定 loopback 并仅用于
debug 构建。若本机其他用户可能访问该端口，请设置 token。

## 8. 配置驱动

`config` feature 通过 `NodeRegistry` 把序列化的 `TreeSpec` 构建成
`BehaviorTree`。只注册应用真正支持的叶子；未知名称会产生带配置路径的类型化
构建错误。

### 8.1 Registry 与 typed 参数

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

条件、可失败动作、异步动作、谓词、switch key、set-value key、event key、
utility 评分、自定义工厂与子树模板都按同样方式注册。
`NodeRegistry::json_schema()` 会注入已注册名称与派生参数 schema，让编辑器补全
真实可用的配置。

### 8.2 Spec、include 与限制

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

- `TreeSpec::from_toml_str`、`from_yaml_str`、`from_ron_str` 由对应 feature 提供。
- include 相对 resolver 的基准目录解析，不能逃逸该目录。
- 循环通过规范文件身份检测。
- `BuildLimits` 限制总节点数、include 数量与深度、结构深度。默认值有意保持有限；
  处理不可信配置时应进一步收紧。
- YAML alias 在反序列化前被拒绝，防止 alias bomb。

处理不可信文档时，先校验再构建，并限制输入大小：

```rust
use playact::config::ValidationLimits;

spec.validate(&ValidationLimits::default())?;
spec.build_with_limits(&registry, BuildLimits::default())?;
```

### 8.3 热重载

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
    // 应用重载后的树；必要时 abort 旧的 Running 树。
    let status = watcher.tick(&mut world, time)?;
    // ... 使用 status ...
}
```

- `poll()` 只报告是否应用了重载，不会 abort 旧的 Running 树。实时循环中优先使用
  `tick` 或 `reload_now_with_world`。
- `with_state_preservation(true)` 按稳定 `NodeId` 恢复状态；消失或结构变化的 ID
  保持 reset 状态，并通过 reload report 报告。
- 黑板会迁移到新树；world 不受影响。
- include 文件会被监听，并通过同一套 build limits 重建。

[`examples/reload_audit.rs`](../examples/reload_audit.rs) 演示嵌套 include、
diff 与保留状态的重载。

### 8.4 远程配置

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

加载器只接受 HTTP(S) URL，限制同 host 重定向，设置响应体读取总 deadline，并限制
响应大小。可用 `ResponseVerifier` 在应用前校验内容哈希或签名。
`refresh_now_with_world` 立即刷新并 abort 旧的 Running 树；普通 `refresh_now`
不会。

### 8.5 CLI

工作区提供 `playact-cli`：

```text
cargo run -p playact-cli -- lint --schema schema.json config/*.toml
cargo run -p playact-cli -- convert --recursive --format yaml config/root.json dist/config
cargo run -p playact-cli -- fmt config/*.toml
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- diff config/old.json config/new.json
cargo run -p playact-cli -- migrate --manifest migrations.json config/root.json
```

`lint` 支持 JSON、TOML、YAML、RON 并跟随 include；`convert`、`fmt`、`migrate`
写入前都会校验，并以原子替换更新文件。所有配置节点与字段见
[配置参考](config.zh-CN.md)。

## 9. 快照与持久化

快照只包含节点内部状态，不包含 world、黑板值或闭包捕获。有两种形式：

- `snapshot_by_id()` / `restore_by_id()`：按稳定 `NodeId`，容忍子节点重排。配置
  驱动的树优先使用。
- `snapshot()` / `restore()`：按结构形状（包括 service 数量）。仅在结构保证不变
  时使用。

```rust
use playact::prelude::*;

let snapshot = tree.snapshot_by_id()?;
let json = snapshot.to_json();

// 之后重建同一棵树：
let snapshot = NodeIdSnapshot::from_json(&json)?;
restored.restore_by_id(&snapshot)?;
```

在 builder 中用 `.id("...")`，或在配置中使用 `identified` 节点分配 ID；只有带 ID
的节点参与 ID 快照。

typed 黑板持久化使用 `blackboard-serde`：

```rust
let mut codec = BlackboardCodec::new();
codec.register(&SCORE)?;
let bytes = codec.encode(tree.blackboard())?;
// ...
codec.decode(restored.blackboard_mut(), &bytes)?;
```

恢复前的预检查会拒绝不支持的版本、树内重复 ID、未知 ID（`restore_by_id`）以及
形状不匹配，失败时不会先 reset 树。某个节点拒绝自己的状态时，树可能处于部分恢复
状态，因此应把快照视为不可信输入并在进程边界校验。
[`examples/save_game.rs`](../examples/save_game.rs) 演示完整保存与恢复，并断言
已完成的步骤不会重跑。

## 10. 迁移

### 10.1 配置 schema 版本

`TreeSpec` 带 `version`。为旧文档注册迁移，并在解析前运行；include 文件独立迁移：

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

完整示例见 [`examples/config_migration.rs`](../examples/config_migration.rs)。CLI
可以不写代码直接执行声明式迁移：重命名字段、映射值、删除字段、设置默认值和数值
换算，并支持 `--check`、`--diff`、`--patch`、`--strict` 与 include 感知暂存。
规则格式与清单 schema 见[配置参考](config.zh-CN.md#版本迁移)。

### 10.2 快照版本

`TreeSnapshot` 与 `NodeIdSnapshot` 带显式版本号（`SNAPSHOT_VERSION`、
`NODE_ID_SNAPSHOT_VERSION`），恢复会在触碰树之前拒绝不支持的版本。若修改节点的
状态编码，请提升版本或在 `Node::load_state` 中拒绝旧字节，不要静默重新解释。

不应用快照也能比较两个快照：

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

`TreeSnapshot::diff` 返回 `TreeSnapshotDiff`；`NodeIdSnapshot::diff` 返回
`NodeIdSnapshotDiff`，其中 `added` / `removed` / `changed` ID 按排序给出。

### 10.3 升级 playact

- 升级 major/minor 前先读 [CHANGELOG](../CHANGELOG.md) 与[迁移指南](migration.zh-CN.md)，
  其中记录了 `SharedBlackboard` 按访问加锁、黑板值与监听器的 `Send + Sync` 约束、
  `RandomSelector` 激活语义、`Switch` 默认分支、tick step budget、Inspector
  Host 处理等行为变化。
- `SharedBlackboard` 迁移：把共享黑板节点里的 `ctx.blackboard()` /
  `ctx.blackboard_ref()` 替换为 `ctx.with_blackboard` / `ctx.with_blackboard_mut`；
  不要在黑板闭包内 tick 子节点或重入同一黑板；同步修改非 `Send + Sync` 的值类型。
- Cargo feature 是加法式的；删除 feature flag 会在编译期移除对应类型与方法，
  不会留下运行时分支。
- MSRV 在 `Cargo.toml` 中声明并由 CI 验证；固定工具链的项目升级前请先确认。

## 11. 常见陷阱

| 现象 | 原因与修复 |
|---|---|
| 中断后某一步执行两次 | 节点在返回 `Success` 时仍有未完成工作，或先做副作用再检查状态。让终态转换保持原子。 |
| `Running` 永远不结束 | 节点在等外部数据却从未轮询。每帧轮询一次，完成后返回 `Success`/`Failure`。 |
| Cooldown/配额意外清零 | 抢占会执行 `abort → reset`，按激活的状态被清除。需要跨抢占保留时存到黑板。 |
| `RandomSelector` 不重试失败分支 | 设计如此：一次激活内不重试已失败分支。让 selector 返回终态后再次激活。 |
| `Switch` 没有走默认分支 | 配置 `default` 或调用 `.with_default(...)`；否则缺失/无匹配值返回 `Failure`。 |
| 快照恢复拒绝所有节点 | ID 缺失、重复，或树结构变化。重命名场景用 `restore_by_id_matching`；`restore` 只用于完全相同的结构。 |
| 加载配置后进程卡死 | 用 `ValidationLimits`/`BuildLimits` 解析不可信配置，限制文件大小，并设置 tick step budget。 |
| Inspector 暴露到网络 | 绑定 loopback，保留 Host 白名单，并设置 `with_auth_token`；Inspector 没有 TLS。 |
| tick 成本随时间增长 | 节点持续累积命令或黑板条目却从不清空；驱动方应在所有 agent tick 后 drain 缓冲。 |

## 12. 下一步

- [API 指南](api.zh-CN.md)：方法表、场景配方与 feature 用法。
- [配置参考](config.zh-CN.md)：每个节点、字段、默认值与迁移规则。
- [`examples/`](../examples)：战斗、配置、热重载、Inspector、存档、schema 导出、
  迁移与 lint。
- [CHANGELOG](../CHANGELOG.md) 与[安全策略](../../../SECURITY.md)。
