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

## 3. 快速迁移示例：共享战斗状态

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
