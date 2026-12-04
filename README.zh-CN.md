# playact

**面向游戏自动化的类型安全、可扩展行为树引擎。**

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

详细 API 文档：**[crates/playact/README.zh-CN.md](crates/playact/README.zh-CN.md)**。
English guide: **[crates/playact/README.md](crates/playact/README.md)**。

## 核心特性

- **唯一节点契约。** 所有节点实现 `tick(&mut Context<W>) -> Status`；控制节点
  负责编排，叶子节点真正干活。任意嵌套、替换与复用都自然成立。
- **类型安全。** `Key<T>` 黑板槽与构建期反序列化的配置参数；公共 API 不暴露
  `Any`，也不做字符串查表。
- **编译期树形校验。** typestate 构建器在编译期拒绝非法的根节点/装饰器子节点数量。
- **可预测的 tick。** tick 内不 sleep、不引入 async runtime、不隐藏线程；长动作
  返回 `Running`，下一帧继续。所有节点共享每 tick 的 step budget，`Repeat`
  这类循环节点不会在一次 tick 内无限展开。
- **可中断。** Running 子树被抢占时先 `abort` 清理，再 `reset`。
- **可选集成。** 配置格式、热重载、远程配置、Tokio 任务、tracing、快照、共享
  黑板、HTML inspector 与 proc-macro DSL。
- **可移植核心。** 默认 `std` 构建零第三方依赖；关闭默认 feature 后使用
  `no_std + alloc`。

## 工作区结构

| 路径 | 用途 |
|---|---|
| [`crates/playact`](crates/playact) | 引擎库：节点、构建器、黑板、配置、重载、异步适配器、快照 |
| [`crates/playact-macros`](crates/playact-macros) | `bt!` proc-macro DSL |
| [`crates/playact/examples`](crates/playact/examples) | 可运行的战斗 AI 示例 |
| [`crates/playact/tests`](crates/playact/tests) | 公共 API 与确定性压力测试 |
| [`crates/playact/benches`](crates/playact/benches) | 零第三方依赖微基准 |

## 安装

```toml
[dependencies]
playact = "0.2"
```

启用可选集成：

```toml
[dependencies]
playact = { version = "0.2", features = ["config", "hot-reload", "macros"] }
```

使用 `no_std` 核心：

```toml
[dependencies]
playact = { version = "0.2", default-features = false }
```

最低 Rust 版本：**1.95**（edition 2024）。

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

## 能力概览

| 领域 | 内容 |
|---|---|
| 核心 | `Status`、`Node`、`NodeId`、`Context`、类型安全 `Blackboard`、`Time`、`Kind` |
| 组合节点 | `Sequence`、`ReactiveSequence`、`Selector`、`ReactiveSelector`、`RandomSelector`、`WeightedRandomSelector`、`UtilitySelector`、`Parallel`、`MemParallel`、`Race`、`IfThenElse`、`Switch` |
| 装饰节点 | `Inverter`、`AlwaysSucceed`、`AlwaysFail`、`Repeat`、`Retry`、`UntilSuccess`、`UntilFailure`、`While`、`Probability`、`Cooldown`、`Timeout`、`Limiter`、`Throttle`、`Guard` |
| 叶子节点 | `Action`、`Condition`、`Wait`、`WaitUntil`、`WaitForEvent`、`SetValue`、`TryAction`、`AsyncAction` |
| 组合复用 | typestate 构建器、`SubtreeFactory`、`SubtreeSlot`、`SubtreeContract`、`ScopedSubtree`、嵌套 `BehaviorTree`、服务 |
| 可观测性 | `Tracer`、`MultiTracer`、`StatsTracer`、Prometheus 文本导出、带状态树、错误事件、`last_status`、ASCII/DOT/Mermaid `describe`、结构化 `TreeDiff`、HTML inspector |
| 持久化 | 带版本的结构快照与按 `NodeId` 的快照，以及可选 typed 黑板序列化 |
| 共享状态 | 跨树/线程 `SharedBlackboard` |
| 配置 | `TreeSpec` + `NodeRegistry`、JSON/TOML/YAML/RON、typed 参数、include、应用提供与声明式版本迁移、注册表感知 JSON Schema（含描述、参数与 key 值）、Markdown 节点目录、校验、热重载、远程加载 |
| 异步 | 运行时无关 `AsyncTask`、`ThreadTask`、可选 `TokioTask` |
| 可移植性 | `no_std + alloc` 核心；可选集成按 feature 门控 |
| 开发体验 | `bt!` DSL、`BtNode` derive、两个完整战斗 AI 示例、基准与确定性压力测试 |

详细语义、注意事项与 API 示例见
[crate 中文文档](crates/playact/README.zh-CN.md)。初次使用请从
[入门指南](crates/playact/docs/guide.zh-CN.md)（[English](crates/playact/docs/guide.md)）
开始：从第一棵树到配置、热重载、远程配置、快照与迁移。方法级用法、方法表与场景
配方见[API 指南](crates/playact/docs/api.zh-CN.md)
（[English](crates/playact/docs/api.md)）。所有配置节点及其字段见
[配置参考](crates/playact/docs/config.zh-CN.md)（[English](crates/playact/docs/config.md)）。

## 示例

```text
cargo run -p playact --example first_tree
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

工作区包含 `playact-cli`（二进制 `playact`，不发布），提供配置工具：

```text
cargo run -p playact-cli -- schema > schema.json
cargo run -p playact-cli -- catalog --schema schema.json
cargo run -p playact-cli -- lint --schema schema.json --json config/*.toml
cargo run -p playact-cli -- lint --watch config/*.toml
cargo run -p playact-cli -- convert config/a.json config/b.yaml
cargo run -p playact-cli -- convert --recursive --format yaml config/root.json dist/config
cargo run -p playact-cli -- bundle config/root.json dist/config
cargo run -p playact-cli -- graph --output graph.mmd config/root.json
cargo run -p playact-cli -- graph --format dot config/root.json
cargo run -p playact-cli -- fmt config/*.toml
cargo run -p playact-cli -- fmt --check config/*.toml
cargo run -p playact-cli -- fmt --recursive config/root.json
cargo run -p playact-cli -- fmt --check --recursive config/root.json
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- check --json config/root.json
cargo run -p playact-cli -- migrate --manifest-schema > migrations.schema.json
cargo run -p playact-cli -- migrate --report-schema > migrations.report.schema.json
cargo run -p playact-cli -- migrate --plan-schema > migrations.plan.schema.json
cargo run -p playact-cli -- migrate --schemas schemas/
cargo run -p playact-cli -- migrate --init migrations.json
cargo run -p playact-cli -- migrate --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --output dist/config --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --diff --patch --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --strict --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --strict-files --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --explain --manifest migrations.json
cargo run -p playact-cli -- migrate --explain --json --manifest migrations.json
cargo run -p playact-cli -- diff config/old.json config/new.json
cargo run -p playact-cli -- diff --json config/old.toml config/new.toml
```

`schema` 输出基础 `TreeSpec` schema。把 `NodeRegistry::json_schema()` 生成的
注册表感知 schema 通过 `--schema` 传入，即可包含注册名称、描述与参数 schema；
`catalog`、`lint`、`convert`、`bundle`、`fmt`、`check`、`migrate` 与 `diff` 均支持
该选项。`lint` 支持 JSON/TOML/YAML/RON，递归解析并校验 `include`（基准目录默认为
根文件父目录，也可用 `--include-base` 指定），支持多文件与 watch，任一文件无效时
非零退出。`convert` 在写入目标格式前先校验输入及其 include；
TOML 无法表示 null，因此转换为 TOML 时会省略取值为 null 的可选字段。不使用
`--recursive` 时 include 路径会被保留而不会复制文件，转换后应保持在相同 include
基准目录内或自行调整路径。`bundle` 在验证根配置及 include 图后，把根文件与所有被
包含文件复制到空输出目录，不重写 include 字符串。输出目录必须位于 include 基准目录
之外；加载 bundle 根文件时以该输出目录作为 include 基准目录。
`convert --recursive --format FORMAT` 可写入新的或空的输出目录，会把 include 图中的
每个文件转换为目标格式，并把 include 路径改写为新扩展名；加载转换后的根文件时以该
输出目录作为 include 基准目录。`graph` 把节点结构与 include 关系渲染为 Mermaid
（默认）或 DOT；缺失或无效的 include 会显示为错误节点。`fmt` 校验输入后按规范格式
重写；被包含文件只做校验，除非显式传入或使用 `--recursive` 格式化整个 include 图。
所有目标都会先在内存中完成校验与格式化，并在写入前对实际写入的字节重新校验；普通
文件通过同目录临时文件 + 原子 rename 替换，写入失败时会恢复已写入的文件。
`fmt --check` 不写文件，存在需要格式化的文件时非零退出。`check` 把 include 感知的
校验与只读格式检查结合：所有通过 lint 的根文件和被包含文件必须已经是规范格式。存在
lint 错误、无法格式化或需要格式化的文件时非零退出；`--json` 同时输出根配置的 lint
报告与逐文件格式状态。`migrate` 按声明式清单对根配置及其 include 图执行字段重命名、
值映射、删除、默认值与数值换算规则，校验迁移结果后原地写入变更文件，或用 `--output
DIR` 暂存完整 include 图。整数换算在系数为整数时使用精确运算；超出范围的结果，以及
对大于 2^53 的整数做小数换算，会被拒绝而不是静默舍入。`--check` 只报告不写文件，
`--diff` 输出字段级变化，
`--patch` 输出 unified diff，`--json` 输出包含变更、逐操作 `matched`/`changed`
计数、相对来源清单路径与逐文件 `file_operations` 计数的逐根报告。`--strict` 在写入前
要求每条已执行操作至少匹配并修改一个对象，否则失败；`--strict-files` 按文件应用
零匹配检查。未启用 `--strict` 时，零效果操作只在人类可读输出中产生警告。
`--manifest-schema`、`--report-schema` 与 `--plan-schema` 分别输出清单、报告与解释计划
的 JSON Schema；`--schemas DIR` 将三者写入新的或空目录。`--init PATH` 按扩展名生成
starter 清单。清单可通过 `include` 复用片段；片段按版本合并操作、每个文件只加载一次，
且必须位于根清单所在目录内。`--explain [--json] --manifest migrations.json` 不读取配置，
直接输出人类可读或 JSON 格式的片段来源与合并操作顺序。声明式规则无法表达任意 Rust
迁移；这类逻辑仍应使用应用内的 `ConfigMigrator`。`diff` 先校验两个配置，再按路径报告
节点、参数与 include 文件集合变化；子节点按 type 与 name/kind/key 匹配，插入与重排会
报告为 moved，而不是后续索引全部变化。相对路径相同的 include 文件会递归比较，其变化
带有 `file` 字段。存在差异时非零退出，并支持 `--json` 供审阅工具使用。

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

```text
cargo check -p playact --no-default-features --target thumbv7em-none-eabihf --lib
```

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

测试覆盖所有节点、构建器、配置层、重载、远程加载、快照、异步适配器、公共 API
集成测试、doctest、compile-fail 检查与确定性随机压力测试。基准零第三方依赖，
覆盖 tick、黑板读写、构建与 `describe`。另有零依赖测试校验 README 与 `docs/`
中的相对 Markdown 链接是否存在。CI 覆盖 stable 与 MSRV 1.95、Linux 与 Windows、
嵌入式 `no_std` 检查，以及各 feature 组合的零警告构建。

## 文档

- [入门指南](crates/playact/docs/guide.zh-CN.md)
- [英文 API 指南](crates/playact/README.md)
- [中文 API 指南](crates/playact/README.zh-CN.md)
- [docs.rs API 参考](https://docs.rs/playact)
- [安全策略](SECURITY.md)
