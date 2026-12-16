# 工程说明与评估

[English](engineering.md)

本文记录版本与稳定性约定、MSRV 策略，以及不适合放进用户指南的工程评估。

## 版本与稳定性

- 项目采用 1.0 之前的语义化版本（`0.x`）：minor 版本可能包含破坏性变更，
  patch 版本用于修复与兼容性新增。破坏性变更必须在变更日志中明确说明。
- 通过 feature 保持核心精简：使用默认 feature 的 `playact` 没有第三方依赖，
  关闭 `std` 后可在 `no_std + alloc` 上构建。
- 序列化格式带有显式版本并在加载时校验：`TreeSpec` 顶层有 `version` 与
  `ConfigMigrator`；`TreeSnapshot`、`NodeIdSnapshot` 与黑板载荷都有版本；
  签名快照对原始载荷字节签名。
- `#![forbid(unsafe_code)]`、`#![deny(missing_docs)]` 与 `-D warnings` 的
  clippy 是每个支持平台 CI 的一部分。
- MSRV 策略：工作区 `rust-version` 为 1.95，有意保持激进（贴近当前 stable），
  以便直接使用 edition 2024、let-chains 与较新的标准库 API，而不维护兼容垫片。
  提高 MSRV 需要在 minor 发布说明中标注，不能静默变更；CI 固定 MSRV 工具链使这类
  变化可见。

## MSRV 评估

工作区在锁定依赖集下用 Rust 1.92 也能通过构建，但项目有意保持 **Rust 1.95**
作为 MSRV：更激进的下限可避免维护兼容垫片，并允许使用更新的语言/标准库特性；
仍停留在旧工具链的项目应固定到匹配其工具链的 Playact 版本。后续依赖升级仍可能
抬高实际最低版本；CI 固定 MSRV 工具链使这类变化可见。

## SharedBlackboard 并发

`SharedBlackboard` 包装 `Arc<RwLock<Blackboard>>`。树 tick 不再持有整 tick 的
黑板锁。本地黑板保留无锁的 `&mut Blackboard` 快路径（`ctx.blackboard()` /
`ctx.blackboard_ref()`）；共享黑板要求节点通过 `ctx.with_blackboard`（共享读锁）
与 `ctx.with_blackboard_mut`（独占写锁）访问。锁只覆盖闭包执行期间，因此多棵树
的非黑板逻辑与只读闭包可以并发执行；写闭包串行化并构成多 key 原子事务。在共享
模式下裸调用 `ctx.blackboard()` / `ctx.blackboard_ref()` 会 panic，而不是绕过锁。

该设计的权衡：

- 共享锁仍是黑板级而不是 per-key，因此写不同 key 仍会串行；优化重点是长 tick
  与读多写少场景的并发重叠，而不是完全分片的写扩展。
- 黑板值必须满足 `Send + Sync`（监听器也需 `Send + Sync`），使 `Blackboard` 可
  作为 `Sync` 类型被并发读取；这是破坏性 API 变更。
- 节点内的黑板闭包应保持简短，不能在闭包内 tick 子节点，也不能在活跃闭包/guard
  中重入同一共享黑板；线程本地检测会 panic 而不是死锁。
- 内置黑板节点、事件、scoped 子树、contract、`SubtreeSlot`、配置表达式、服务与
  abort 路径均已迁移到闭包 API；运行在共享黑板上的自定义节点闭包需要同步迁移。
- 完全独立黑板的多树仍使用 `ParallelRunner`；`SharedBlackboard::tick` 本身可以在
  无外层整 tick 锁的情况下并发运行。

自定义节点的迁移影响：

```rust
// 改造前（仅适用于本地黑板；在 SharedBlackboard 上会 panic）：
let hp = ctx.blackboard_ref().get(&HP).copied().unwrap_or(0);
ctx.blackboard().set(&HP, hp - 10);

// 改造后（本地与共享黑板都适用）：
let hp = ctx.with_blackboard(|board| board.get(&HP).copied().unwrap_or(0));
ctx.with_blackboard_mut(|board| {
    board.set(&HP, (hp - 10).max(0));
});
```

`SharedBlackboard::read_lock` / `try_read_lock` 返回 `SharedReadGuard`（可解引用为
`Blackboard`）；`lock` / `try_lock` 返回 `SharedWriteGuard`（可变解引用）。
`BehaviorTree::tick_with_shared_blackboard` 与 `abort_with_shared_blackboard` 是
`SharedBlackboard::tick` / `abort` 底层调用的入口。完整检查清单与 guard 示例见
[迁移指南](migration.zh-CN.md)。

## 引擎 / ECS 集成评估

引擎本身已经适合 ECS 集成：树是泛型于 `W` 的普通值，`tick` 是同步的，
`CommandBuffer` 把决策与世界修改分离，`TickSchedule`/`TickScheduler` 提供 LOD
与错峰更新，`ParallelRunner` 可并行 tick 相互独立的 `(tree, world)`。完整的
Bevy/Godot/Unity 插件 crate 会把发布节奏绑定到引擎版本并固化某一种存储约定；
建议保留通用集成接缝，在确定具体引擎目标后再补充薄的专用集成 crate。

## 异步与唤醒驱动

`BehaviorTree::wake_hint()` 报告上一次 tick 是需要立即轮询、绝对时间 deadline，
还是事件唤醒。`Wait`、`WaitUntil`、`WaitForEvent`、`WaitForAnyEvent`、
`WaitForBroadcastEvent`、`WaitForAnyBroadcastEvent`、`WaitForKeyChange`、`Delay`、
`RetryBackoff` 与 `AsyncTimeout` 会按需登记定时/事件 hint；返回 `Running` 的未知
自定义节点会保守地要求轮询。

`AsyncTask::is_event_driven()` 允许任务退出强制轮询语义：当所有仍在运行的任务都是
事件驱动时，`AsyncAction` 与异步组合会调用 `Context::wake_on_event()`。
`Context::wake_notifier()` 暴露黑板安装的唤醒通知器，使
`ThreadTask::spawn_with_wake` 与 `TokioTask::spawn_with_wake` 能在完成时唤醒
`WakeSignal`/`WakeDriver`。返回 `false`（默认）的任务保持轮询语义。

可以在黑板上安装 `WakeSignal`，事件发布时通知阻塞或异步 driver。这样定时/事件驱动
的树不必每帧轮询，同时保持同步的 `Node::tick` 契约不变。由真实节点构建的
entry/exit 钩子会产生 trace 事件，路径使用 `trace::ENTRY_HOOK_PATH_INDEX` /
`trace::EXIT_HOOK_PATH_INDEX`，不会与被包装子节点冲突；配置生成的
`PreconditionedNode` 的 `on_start` 钩子同样使用
`trace::PRECONDITION_HOOK_PATH_INDEX`。

## 可观测性说明

- `StatsTracer` 同时保留按路径与按 `NodeId` 聚合的统计，热重载移动节点后仍可
  按稳定身份聚合。
- `SampledTracer` 每 N 个事件转发一次，适合低开销日志；采样可能丢失成对的
  `Enter`/`Exit`，因此不适合精确计时。
- `AsyncStatsTracer` 通过有界 channel 把 owned 事件交给后台线程聚合；
  `AsyncStatsHandle::flush` 用于读取完整快照前排空队列，`dropped_events` 报告
  溢出丢弃数量。
- Service 与 scoped 子树 trace 使用 `trace::SERVICE_PATH_PREFIX` 加服务索引；
  scoped 子树保留父节点路径前缀。

## LSP / 编辑器扩展评估

当前团队规模下构建完整 LSP 或图形编辑器成本很高：需要 AST、增量诊断、双向
配置格式化与渲染层；而仓库已经提供 JSON Schema 生成
（`NodeRegistry::json_schema`）、Markdown 节点目录，以及 CLI 的
lint/fmt/graph/diff/run/replay。建议：以 JSON Schema + CLI 作为编辑器集成主路径，
等延后的格式/编辑器互操作（Groot2/Behavior3 格式与实时调试）提上日程后再考虑
LSP。

## FFI / 多语言绑定评估

C ABI 需要为泛型于 `W` 的引擎设计不透明 world/命令协议、错误映射与快照所有权
规则，还要承担 ABI 稳定性、各语言包装与 CI 矩阵的维护成本，投入产出比偏低。
建议：等待明确引擎集成需求；优先提供面向配置驱动树 + 命令回调的薄 C ABI，
而不是暴露完整泛型 Rust API。

## 基准对比与性能门禁

`benches/engine.rs` 提供零依赖微基准，覆盖 tick、组合节点、黑板、构建与 describe
路径。`bench-compare/` 是独立工作区（从主 workspace 排除，保持核心零依赖），用
相同的 reactive sequence/selector 负载对比 `bonsai-bt 0.14.0`，输出 ns/tick 与
Playact/bonsai-bt 比值，并支持 `--quick` 供 CI 冒烟运行。与 BehaviorTree.CPP、
py_trees 或 Behavior3 的对比需要各自工具链的独立 harness；当前 harness 是 Rust
到 Rust 的可复现参考，不是跨语言结论。

CI 目前执行确定性结构性能门禁：

- `tests/blackboard_alloc.rs` 断言覆盖已有槽位不分配且 `with_capacity` 预分配。
- `tests/tick_alloc.rs` 断言未安装 tracer 时树 tick 零分配。
- CI 构建并运行微基准套件与跨引擎对比冒烟，保证 harness 自身回归会导致构建失败。

由于共享托管 runner 的硬件差异，不在其上强制绝对延迟阈值；数值回归预算建议
放在带基线文件的自托管 runner 上。
