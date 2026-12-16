# playact

**面向游戏 AI 与自动化的类型安全、可扩展行为树引擎。**

[English](README.md) | 简体中文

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

## 快速开始

添加依赖：

```toml
[dependencies]
playact = "0.5"
```

构建一棵树、tick 一次并打印结果：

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
    let status = tree.tick(&mut world, Time::ZERO);
    println!("{status:?}");
    assert_eq!(status, Status::Success);
    Ok(())
}
```

预期输出：

```text
Success
```

按需启用可选集成：

```toml
[dependencies]
playact = { version = "0.5", features = ["config", "hot-reload", "macros"] }
```

使用 `no_std + alloc` 核心时关闭默认 feature。最低 Rust 版本：**1.95**
（edition 2024）。完整矩阵见 [Feature 矩阵](#feature-矩阵)。

更多文档：[入门指南](crates/playact/docs/guide.zh-CN.md) ·
[API 指南](crates/playact/docs/api.zh-CN.md) ·
[配置参考](crates/playact/docs/config.zh-CN.md) ·
[迁移指南](crates/playact/docs/migration.zh-CN.md)（破坏性变更与共享黑板改造）·
[工程说明](crates/playact/docs/engineering.zh-CN.md)。

## 核心特性

- **唯一节点契约。** 所有节点实现 `tick(&mut Context<W>) -> Status`；控制节点
  负责编排，叶子节点真正干活。任意嵌套、替换与复用都自然成立。
- **类型安全。** `Key<T>` 黑板槽与构建期反序列化的配置参数；公共 API 不暴露
  `Any`，也不做字符串查表。
- **编译期树形校验。** typestate 构建器在编译期拒绝非法的根节点/装饰器子节点数量。
- **可预测、可中断的 tick。** tick 内不 sleep、不引入 async runtime、不隐藏线程；
  长动作返回 `Running`，所有节点共享 step budget，循环节点不会无限展开。被抢占的
  子树先 `abort` 清理，再 `reset`。
- **可选集成。** 配置格式、热重载、远程配置、Tokio 任务、tracing、快照、共享
  黑板、HTML inspector 与 proc-macro DSL。
- **可移植核心。** 默认 `std` 构建零第三方依赖；关闭默认 feature 后使用
  `no_std + alloc`。

## 能力概览

| 领域 | 内容 |
|---|---|
| 核心 | `Status`（`Success`/`Failure`/`Running`/`Skipped`）、`Node`、`NodeId`、`Context`、类型安全 `Blackboard`、`Time`、`Kind`、`Preconditions` |
| 组合节点 | `Sequence`、`ReactiveSequence`、`Selector`、`ReactiveSelector`、`RandomSelector`、`WeightedRandomSelector`、`RandomSequence`、`WeightedRandomSequence`、`UtilitySelector`（曲线/权重）、`Parallel`、`MemParallel`、`Race`、`After`、`SimpleParallel`、`IfThenElse`、`Switch`、`Compare`、`CompareKeys` |
| 装饰节点 | `Inverter`、`AlwaysSucceed`、`AlwaysFail`、`Repeat`、`Retry`、`RetryBackoff`、`UntilSuccess`、`UntilFailure`、`While`、`Probability`、`Cooldown`（`Success`/`Failure`/`Any` 触发）、`EntryAction`、`ExitAction`、`StatusMap`、`PreconditionedNode`（BehaviorTree.CPP 4.x precondition）、`Timeout`、`Limiter`、`Throttle`、`Guard`、`OnChange`、`OnConditionChange`、`OnEvent`、`OnBroadcastEvent`、`OnAnyBroadcastEvent`、`Delay`、`RunOnce` |
| 叶子节点 | `Action`、`Condition`、`Wait`、`WaitUntil`、`WaitForEvent`、`WaitForAnyEvent`、`WaitForBroadcastEvent`、`WaitForAnyBroadcastEvent`、`WaitForKeyChange`、`EmitEvent`、`EmitCommand`、`EmitCommandWith`、`PublishBroadcastEvent`、`SetValue`、`ExprSetValue`、`ExprScript`、`TryAction`、`AsyncAction`、`Log`、`Succeed`、`Fail`、`AlwaysRunning`、`Noop` |
| 组合复用 | typestate 构建器、`SubtreeFactory`、`SubtreeSlot`、`SubtreeContract`、带端口重映射的 `ScopedSubtree`、嵌套 `BehaviorTree`、可调度服务 |
| 事件与状态 | 黑板变更监听（支持按 key/谓词过滤）与版本、广播事件通道、类型化事件/命令叶子、`OnChange`/`OnConditionChange`/`OnAnyBroadcastEvent`、可写入与脚本化的内联表达式引擎、检查点、快照差异、场景回放 |
| 可观测性 | `Tracer`、`MultiTracer`、`StatsTracer`（路径与 `NodeId`）、`SampledTracer`、`AsyncStatsTracer`、Prometheus 文本导出、带状态树、错误事件、`last_status`、ASCII/DOT/Mermaid `describe`、结构化 `TreeDiff`、HTML inspector |
| 持久化 | 带版本的结构快照与按 `NodeId` 的快照、闭包/任务状态钩子、原子检查点、可选 typed 黑板序列化 |
| 运行时控制 | `WakeHint`/`WakeSignal`/`WakeDriver` 事件驱动 tick、确定性 reseed、`TickSchedule`/`TickScheduler` LOD 调度、`ParallelRunner` 并行独立树 |
| 共享状态 | 跨树/线程 `SharedBlackboard`；独立树使用 `ParallelRunner` |
| 配置 | `TreeSpec` + `NodeRegistry`、JSON/TOML/YAML/RON、typed 参数、include、key 别名、声明式比较/表达式（含数值内置函数）、异步任务注册、子树端口、应用提供与声明式版本迁移、注册表感知 JSON Schema（含描述、参数与 key 值）、Markdown 节点目录、校验、热重载、远程加载 |
| 异步 | 运行时无关 `AsyncTask`、`AsyncSequence`/`AsyncFallback`/`AsyncParallel`（阈值）/`AsyncRace`/`AsyncTimeout`、`ThreadTask`、可选 `TokioTask`、运行中任务状态快照、事件驱动完成唤醒 |
| 可移植性 | `no_std + alloc` 核心；可选集成按 feature 门控 |
| 开发体验 | 覆盖全部内置节点并带拼写建议的 `bt!` DSL、带编译期检查的 `BtNode`/`BlackboardState` derive、可运行示例、CLI `run`/`replay` 工具、基准、确定性性能门禁与压力测试 |

## 工作区结构

| 路径 | 用途 |
|---|---|
| [`crates/playact`](crates/playact) | 引擎库：节点、构建器、黑板、配置、重载、异步适配器、快照。见 [crate 指南](crates/playact/README.zh-CN.md) |
| [`crates/playact-cli`](crates/playact-cli) | 配置 CLI：lint、fmt、convert、bundle、graph、diff、migrate、run、replay。见 [CLI 文档](crates/playact-cli/README.zh-CN.md) |
| [`crates/playact-macros`](crates/playact-macros) | `bt!` proc-macro DSL 与 `BtNode` derive。见 [macros 文档](crates/playact-macros/README.zh-CN.md) |
| [`crates/playact/examples`](crates/playact/examples) | 可运行的入门、战斗、配置、重载、inspector 与存档示例 |
| [`crates/playact/tests`](crates/playact/tests) | 公共 API、解析边界与确定性压力测试 |
| [`crates/playact/benches`](crates/playact/benches) | 零第三方依赖微基准 |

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

## CLI

工作区包含 `playact-cli`（二进制 `playact`，不发布），用于配置工作：

```text
cargo run -p playact-cli -- lint --schema schema.json config/*.toml
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- fmt --recursive config/root.json
cargo run -p playact-cli -- convert --recursive --format yaml config/root.json dist/config
cargo run -p playact-cli -- migrate --manifest migrations.json config/root.json
```

全部命令、schema 与节点目录生成、迁移清单，以及原子写入和校验保证见
[CLI 文档](crates/playact-cli/README.zh-CN.md)
（[English](crates/playact-cli/README.md)）。

## Feature 矩阵

| Feature | 内容 |
|---|---|
| 默认 | `std`；纯标准库，零第三方依赖 |
| `std` | 标准库集成；关闭后核心切换为 `no_std + alloc` |
| `config` | `TreeSpec`、`NodeRegistry`、JSON、typed 参数、include、版本迁移（依赖 `std`） |
| `schema` | `TreeSpec` 与已填充 `NodeRegistry` 的 JSON Schema 生成，支持可选描述、参数 schema、key 值 schema 与 Markdown 节点目录（依赖 `config`） |
| `blackboard-serde` | 可选的 typed 黑板序列化（依赖 `std`） |
| `snapshot-serde` | `TreeSnapshot` / `NodeIdSnapshot` 的 JSON 序列化（依赖 `std`） |
| `trace-record` | 结构化 trace 录制与 replay 对比（依赖 `std`） |
| `trace-serde` | `TraceRecorder` 的 JSON 导出/导入（依赖 `trace-record`） |
| `test-util` | 确定性虚拟时间 `TestDriver`（依赖 `std` 与 `trace-record`） |
| `inspector` | 自包含 HTML 报告与零依赖调试 HTTP 服务（依赖 `std`） |
| `diff-serde` | `TreeDiff` 与 `DiffHistory` 的 JSON 序列化与解析（依赖 `std`） |
| `toml` | TOML 解析器 |
| `yaml` | YAML 解析器（`serde_yaml_ng`） |
| `ron` | RON 解析器 |
| `tracing` | `TracingTracer` |
| `hot-reload` | `TreeWatcher` 文件监听 |
| `remote-config` | HTTP `RemoteTreeLoader` |
| `tokio` | `TokioTask` 适配器 |
| `macros` | `playact-macros` 的 `bt!` DSL 与 `BtNode` derive |
| `full` | 以上全部 |

检查嵌入式核心：

```text
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

## 文档

- [入门指南](crates/playact/docs/guide.zh-CN.md)
  （[English](crates/playact/docs/guide.md)）
- [crate 指南与语义](crates/playact/README.zh-CN.md)
  （[English](crates/playact/README.md)）
- [API 指南](crates/playact/docs/api.zh-CN.md)
  （[English](crates/playact/docs/api.md)）
- [配置参考](crates/playact/docs/config.zh-CN.md)
  （[English](crates/playact/docs/config.md)）
- [docs.rs API 文档](https://docs.rs/playact)
- [安全策略](SECURITY.md)

## 开发

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo test --workspace --all-features --examples
cargo bench -p playact
cargo doc --workspace --all-features --no-deps
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

测试与基准布局见 [crate 指南](crates/playact/README.zh-CN.md#测试与基准)。CI 在
Linux、Windows 与 macOS 上覆盖 stable 和 MSRV 1.95，并检查嵌入式 `no_std` 目标与各
feature 组合。

## License

Apache-2.0，见 [LICENSE](LICENSE)。
