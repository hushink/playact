# playact-cli

[playact](../playact/README.zh-CN.md) 的配置工具：schema 与节点目录生成、lint、格式化、格式转换、
bundle、graph、diff 与声明式版本迁移。

> [!NOTE]
> 本 crate **不发布**到 crates.io。请在工作区中通过
> `cargo run -p playact-cli -- ...` 运行 `playact` 二进制。

## 要求

- Rust 1.95（工作区 MSRV，edition 2024）。
- 工作区源码。

## 快速开始

```text
cargo run -p playact-cli -- schema > schema.json
cargo run -p playact-cli -- lint --schema schema.json config/*.toml
cargo run -p playact-cli -- fmt --check config/*.toml
cargo run -p playact-cli -- diff config/old.json config/new.json
```

每个命令都支持 `--help` 查看参数与默认值。

## 命令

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
cargo run -p playact-cli -- run --steps 4 --dt-ms 16 config/root.json
cargo run -p playact-cli -- replay expected-trace.json actual-trace.json
```

## Schema 与节点目录

`schema` 输出基础 `TreeSpec` schema。把 `NodeRegistry::json_schema()` 生成的
注册表感知 schema 通过 `--schema` 传入，即可包含注册名称、描述与参数 schema。
`catalog`、`lint`、`convert`、`bundle`、`fmt`、`check`、`migrate` 与 `diff` 均支持
该选项。

`catalog` 从同一份注册表感知 schema 生成 Markdown 节点目录。

## Lint 与校验

`lint` 支持 JSON、TOML、YAML 与 RON。它会递归解析并校验 `include`，基准目录默认
为每个根文件的父目录，也可用 `--include-base` 指定。`lint` 支持多文件与 watch，
`--json` 输出 JSON 报告，任一文件无效时非零退出。

所有配置节点、字段与默认值见[配置参考](../playact/docs/config.zh-CN.md)。

## 转换与 bundle

`convert` 在写入目标格式前先校验输入及其 include。TOML 无法表示 null，因此转换为
TOML 时会省略取值为 null 的可选字段。

- 不使用 `--recursive` 时 include 路径会被保留而不会复制文件；转换后应保持在相同
  include 基准目录内，或自行调整路径。
- `convert --recursive --format FORMAT` 可写入新的或空的输出目录，把 include 图中的
  每个文件转换为目标格式，并把 include 路径改写为新扩展名；加载转换后的根文件时以
  该输出目录作为 include 基准目录。

`bundle` 在验证根配置及 include 图后，把根文件与所有被包含文件复制到空输出目录，
不重写 include 字符串。输出目录必须位于 include 基准目录之外；加载 bundle 根文件
时以该输出目录作为 include 基准目录。

`graph` 把节点结构与 include 关系渲染为 Mermaid（默认）或 DOT；缺失或无效的
include 会显示为错误节点。

## 格式化与检查

`fmt` 校验输入后按规范格式重写。被包含文件只做校验，除非显式传入或使用
`--recursive` 格式化整个 include 图。

`fmt --check` 不写文件，存在需要格式化的文件时非零退出。

`check` 把 include 感知的校验与只读格式检查结合：所有通过 lint 的根文件和被包含
文件必须已经是规范格式。存在 lint 错误、格式化错误或需要格式化的文件时非零退出；
`--json` 同时输出根配置的 lint 报告与逐文件格式状态。

## 迁移

`migrate` 按声明式清单对根配置及其 include 图执行字段重命名、值映射、删除、默认值
与数值换算规则，校验迁移结果后原地写入变更文件，或用 `--output DIR` 暂存完整
include 图。

- 整数换算在系数为整数时使用精确运算；超出范围的结果，以及对大于 2^53 的整数做小数
  换算，会被拒绝而不是静默舍入。
- `--check` 只报告不写文件。
- `--diff` 输出字段级变化；`--patch` 输出 unified diff；`--json` 输出包含变更、
  逐操作 `matched`/`changed` 计数、相对来源清单路径与逐文件 `file_operations`
  计数的逐根报告。
- `--strict` 在写入前要求每条已执行操作至少匹配并修改一个对象，否则失败；
  `--strict-files` 按文件应用零匹配检查。未启用 `--strict` 时，零效果操作只在人类
  可读输出中产生警告。
- `--manifest-schema`、`--report-schema` 与 `--plan-schema` 分别输出清单、报告与
  解释计划的 JSON Schema；`--schemas DIR` 将三者写入新的或空目录。
- `--init PATH` 按扩展名生成 starter 清单。
- 清单可通过 `include` 复用片段；片段按版本合并操作、每个文件只加载一次，且必须
  位于根清单所在目录内。
- `--explain [--json] --manifest migrations.json` 不读取配置，直接输出片段来源与
  合并操作顺序。

声明式规则无法表达任意 Rust 迁移；这类逻辑仍应使用应用内的 `ConfigMigrator`。

## Diff

`diff` 先校验两个配置，再按路径报告节点、参数与 include 文件集合变化。子节点按
type 与 name/kind/key 匹配，插入与重排会报告为 moved，而不是后续索引全部变化。
相对路径相同的 include 文件会递归比较，其变化带有 `file` 字段。存在差异时非零退出，
并支持 `--json` 供审阅工具使用。

## Run 与 replay

`run` 使用空注册表构建纯结构/内置叶子配置（如 `wait`、组合与装饰节点），按虚拟
时钟 tick 指定次数；`--steps`（默认 1）、`--dt-ms`（默认 16）、`--start-ms`
（默认 0）与 `--json` 控制输出。需要已注册 action/condition/key/custom 节点的配置
会在构建期报错。

`replay` 比较两个由 `TraceRecorder::to_json` 生成的 trace 录制文件（应用需启用
`trace-serde`），报告首个分歧事件，并在不一致时非零退出；`--json` 输出结构化
对比报告。

## 安全保证

所有目标都会先在内存中完成校验与格式化，并在写入前对实际写入的字节重新校验。普通
文件通过同目录临时文件、`fsync` 与原子 rename 替换；写入失败时会恢复已写入的文件。
输出路径与输入或 schema 路径指向同一文件时会被拒绝。

## License

Apache-2.0，见 [LICENSE](../../LICENSE)。
