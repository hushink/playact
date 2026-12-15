# 迁移指南：共享黑板与 0.5+ 变更

[English](migration.md)

本文说明迁移到 `playact` 0.5 以及当前开发线时需要处理的破坏性变更，并给出改造前后
示例。完整变更列表见根目录 [CHANGELOG](../../../CHANGELOG.md)；节点与 API 细节见
[API 指南](api.zh-CN.md) 与[配置参考](config.zh-CN.md)。

## 1. `SharedBlackboard`：按访问加锁，不再整 tick 持锁

### 变更内容

`SharedBlackboard` 现在包装 `Arc<RwLock<Blackboard>>`。树 tick 不再持有整 tick 的
黑板锁：

- `Context::with_blackboard(|board| ...)` 获取共享读锁。
- `Context::with_blackboard_mut(|board| ...)` 获取独占写锁，闭包内所有修改构成一个
  原子事务。
- `Context::blackboard()` / `Context::blackboard_ref()` 仍是无锁本地黑板快路径；
  在共享黑板上调用会 **panic**。
- 在活跃闭包或 guard 中重入同一共享黑板同样会 **panic**（线程本地检测），而不是
  死锁。
- 新增 `BehaviorTree::tick_with_shared_blackboard` 与
  `abort_with_shared_blackboard`；`SharedBlackboard::tick` / `abort` 会委托给它们。
- `SharedBlackboard::lock` / `try_lock` 返回 `SharedWriteGuard`；
  `read_lock` / `try_read_lock` 返回 `SharedReadGuard`。

### 改造前后：自定义 action

改造前（直接访问，在共享黑板上不再有效）：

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

改造后（本地与共享黑板都能工作）：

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

读改写需要原子性时，请放进同一个写闭包：

```rust
ctx.with_blackboard_mut(|board| {
    let hp = board.get(&HP).copied().unwrap_or(0);
    board.set(&HP, (hp - 10).max(0));
    board.set(&LAST_DAMAGE, 10_i32);
});
```

不要在另一个黑板闭包内调用 `ctx.with_blackboard` / `ctx.with_blackboard_mut`，也不要
在闭包内 tick 子节点：

```rust
// 共享黑板上会 panic：重入访问。
ctx.with_blackboard_mut(|board| {
    ctx.with_blackboard(|inner| {
        let _ = inner.get(&HP);
    });
});
```

只需要读取时使用读锁版本，使多棵树能够并发执行：

```rust
let visible = ctx.with_blackboard(|board| {
    board.get(&TARGET_VISIBLE).copied().unwrap_or(false)
});
```

### 直接访问 `SharedBlackboard`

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

没有其他 clone 时，`SharedBlackboard::into_inner` 可恢复黑板。中毒锁会恢复内部数据；
`try_lock` / `try_read_lock` 在竞争（含同线程重入）时返回 `None`。

### 黑板值与监听器必须 `Send + Sync`

为了让 `Blackboard: Sync`，这是破坏性 API 变更：

- `Key<T>` 与黑板方法要求 `T: Send + Sync + 'static`。
- `Blackboard::set` / `get` / `remove` / `on_change` / `on_change_key` /
  `on_change_where` 的值与监听器约束为 `Send + Sync + 'static`。
- `Rc<T>`、`RefCell<T>`、`Cell<T>` 等不再能作为黑板值；请改用
  `Arc<Mutex<T>>` / `Arc<RwLock<T>>`，或通过 world `W` 传递可变状态。

`Blackboard::on_change` 监听器闭包也需要 `Send + Sync`：

```rust
use std::sync::{Arc, atomic::{AtomicU32, Ordering}};

let counter = Arc::new(AtomicU32::new(0));
let counter_in = Arc::clone(&counter);
let id = board.on_change_key(&HP, move |_change| {
    counter_in.fetch_add(1, Ordering::Relaxed);
});
```

### 迁移检查清单

1. 对可能运行在 `SharedBlackboard` 上的节点，把所有 `ctx.blackboard()` /
   `ctx.blackboard_ref()` 替换为 `ctx.with_blackboard_mut` / `ctx.with_blackboard`。
2. 读闭包保持简短；相关写操作合并进一个 `with_blackboard_mut` 闭包。
3. 不要在闭包内 tick 子节点或重入同一黑板。
4. 把非 `Send + Sync` 的黑板值/监听器捕获改为线程安全类型（`Arc<Mutex<_>>`、原子
   类型、owned channel 等）。
5. 如果代码匹配 `SharedBlackboard::lock` 的返回值，改用 guard API：`lock()` 与
   `try_lock()` 现在返回 `SharedWriteGuard`。
6. 自定义包装 `SharedBlackboard::tick` 时，优先使用
   `BehaviorTree::tick_with_shared_blackboard` / `abort_with_shared_blackboard`，
   或继续调用 `SharedBlackboard::tick` / `abort`。

## 2. 0.5+ 需要留意的行为与 API 新增

以下变更是增量或行为澄清，但升级时值得检查：

- **`AbortReason` 新增 `Changed` 与 `Mapped`**。对 `AbortReason` 的穷尽 `match`
  需要增加分支（或通配符）。
- **`EntryAction` / `ExitAction` 真实节点钩子会进入追踪**。事件路径结尾使用
  `trace::ENTRY_HOOK_PATH_INDEX` 与 `trace::EXIT_HOOK_PATH_INDEX`，不会与被包装
  子节点路径冲突。
- **`Context::wake_notifier` 与 `AsyncTask::is_event_driven`** 支持事件驱动 driver
  在异步任务运行期间休眠。任务默认返回 `false` 保持轮询语义；
  `ThreadTask::spawn_with_wake` / `TokioTask::spawn_with_wake` 会在完成时调用捕获的
  notifier。
- **异步组合与 `AsyncAction` 快照**在任务实现 `AsyncTask::save_state` /
  `load_state` 时保留任务进度；旧未发布版本 `AsyncParallel` 的快照字节会被新的带版本
  状态格式拒绝。
- **配置构建错误**（`ConfigBuildErrorKind`）与 `BuildError` 为 non-exhaustive；
  匹配时使用通配符以兼容新增错误类型。
- **黑板监听过滤**新增 `on_change_where` 与 `on_change_key`；原 `on_change` 仍接收
  全部变更。
- **表达式脚本**新增 `if` / `else if` / `else` 与 `while`，并受 step budget 约束；
  原有纯赋值脚本继续有效。

## 3. 0.6：`Status::Skipped` 与 precondition

### 变更内容

- **`Status` 新增 `Skipped`，并变为 `#[non_exhaustive]`。** 所有对 `Status` 的穷尽
  `match` 都需要补上 `Status::Skipped` 和/或 `_`。
- **`Status::is_terminal()` 现在表示“非 `Running`”**，即对 `Success`、`Failure`、
  `Skipped` 都为 true。表示“完成结果”请使用新增的 `Status::is_completed()`（仅
  `Success`/`Failure`）。同时新增 `Status::is_skipped()`。
- **刻意不增加 `Status::Idle`。** 空闲/停止仍是树的生命周期状态，`tick` 不返回
  `Idle`。
- **`AbortReason` 新增 `Precondition`**：当包装子节点处于 `Running` 且
  `while_true` 变为 false 时，abort 使用该原因。
- **`StatusMap` 新增 `skipped` 映射**：`StatusMap::map_skipped`、builder
  `status_map_with_skipped` 与配置字段 `skipped`。原四参数
  `status_map(success, failure, running, ..)` 保持 `Skipped` 原样透传。
- **部分节点快照状态格式变更**：`Sequence`、`Selector`、`After`、
  `RandomSequence`、`WeightedRandomSequence` 以及异步组合/竞速节点。
  `SNAPSHOT_VERSION` 与 `NODE_ID_SNAPSHOT_VERSION` 已提升为 `2`，0.5 写入的快照会
  在恢复时以 `UnsupportedVersion` 被拒绝；请重新创建或保持版本匹配。
  `PreconditionedNode` 也会在快照中保存自身激活状态，因此恢复时要求相同的
  precondition 包装层结构（带包装与不带包装的快照不能互换）。
- **`NodeStats` 新增公开字段 `skipped`**，会破坏结构体字面量构造与穷尽解构；请通过
  方法访问 `NodeStats` 字段或补上新字段。
- **`StatusSpec` 新增 `Skipped`** 用于配置状态映射；应用代码中的穷尽 `match` 需要
  补上分支或通配符。
- **`Skipped` 在组合节点中是中性结果，不是失败。** `Sequence` /
  `ReactiveSequence` 跳过该子节点并继续，全部子节点都跳过时返回 `Skipped`；
  `Selector` / `ReactiveSelector` 尝试下一个子节点，仅全部跳过时返回 `Skipped`。
  并行节点不把跳过的子节点计为失败，`Threshold::All` 会把跳过的子节点计入完成；
  随机/加权选择器选中分支被跳过时直接传播，随机/加权序列跳过并继续；`After`
  中被跳过的子节点不会阻塞后续有序成功。装饰节点方面：`Inverter` 透传
  `Skipped`，`AlwaysSucceed`/`AlwaysFail` 将其分别映射为 `Success`/`Failure`，
  重复/重试/until/while/backoff 传播 `Skipped` 且不消耗次数，`RunOnce` 不缓存它，
  `Limiter`/`Throttle` 不消耗配额，`CooldownTrigger::Any` 仅匹配 completed
  状态。异步组合遵循同样约定。
- **现有 `Guard`、`While`、`Condition` 语义不变。** 条件为假仍然失败（或结束
  循环），不会偷偷变成 `Skipped`。需要 `Skipped` 时请使用新的 precondition API。

### 改造前后：穷尽状态处理

```rust
// 改造前：对三个变体做穷尽 match。
match status {
    Status::Success => {}
    Status::Failure => {}
    Status::Running => {}
}

// 改造后：Status 为 non_exhaustive 且新增 Skipped。
match status {
    Status::Success => {}
    Status::Failure => {}
    Status::Running => {}
    Status::Skipped => {}
    _ => {}
}
```

### 使用 precondition

Builder API：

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

求值顺序为 `failure_if → success_if → skip_if → while_true → only_if →
on_start`。`while_true` 在子节点 `Running` 或 `on_start` 钩子重试期间会重新求值；
变为 false 时以 `AbortReason::Precondition` abort 子节点或钩子并返回 `Skipped`。
`on_start` 返回 `Success` 继续，返回 `Running` 下一帧重试钩子，返回
`Failure`/`Skipped` 结束本次激活。包装层对名称、kind、ID、子节点、描述与 trace
透明；快照会保存包装层的激活状态，恢复时要求相同的包装层结构。

配置 `preconditioned` 节点支持内联表达式字符串或已注册的谓词/action；构建错误带
字段路径，表达式求值错误会先上报再按 `Failure` fail-closed，绝不会变成 `Skipped`。

### 迁移检查清单

1. 所有穷尽的 `Status` match 补上 `Status::Skipped` 或 `_`。
2. 原本表示“Success 或 Failure”的 `is_terminal()` 检查改用 `is_completed()`；
   仅在确实要把 `Skipped` 视为结束时保留 `is_terminal()`。
3. 穷尽的 `AbortReason` match 补上 `AbortReason::Precondition`。
4. 检查 `StatusMap` / 配置 `status_map`；需要拦截跳过结果时配置 `map_skipped` 或
   `skipped` 字段。
5. 重新生成 0.5 生成的快照与 checkpoint：`SNAPSHOT_VERSION` 与
   `NODE_ID_SNAPSHOT_VERSION` 现为 `2`，恢复会拒绝版本 `1`。
6. 快照恢复与热重载状态保留期间保持 `PreconditionedNode` 包装层结构一致；带包装
   与不带包装的快照不能互换。
7. 需要跳过/失败/成功门控时优先使用 precondition，不要复用语义未变的
   `Guard`/`While`。

## 4. 快速迁移示例：共享战斗状态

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

脚本、异步组合、观察者、命令叶子与快照差异等更多用法示例见
[API 指南](api.zh-CN.md#16-运行时扩展) 与[入门指南](guide.zh-CN.md)。
