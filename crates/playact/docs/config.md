# playact configuration reference

Reference for the optional `config` feature: `TreeSpec`, every `SpecNode` type,
its fields and defaults, the matching `NodeRegistry` registration, and include,
version migration, validation, and schema behavior. For a task-oriented
walkthrough see the [guide](guide.md); for method-level usage see the
[API guide](api.md); for the big picture see the [README](../README.md).

- JSON, TOML, YAML, and RON use the same structure; examples below are JSON.
- Unknown fields are rejected. Errors carry paths such as `root.children[0]`.
- Configuration contains no closures. Registered names and typed parameters are
  resolved and deserialized once at build time.

## Top-level `TreeSpec`

```json
{
  "version": 1,
  "name": "player ai",
  "root": {"type": "action", "name": "patrol"},
  "services": [
    {"type": "action", "name": "sense"}
  ]
}
```

| Field | Required | Default | Meaning |
|---|---|---|---|
| `version` | no | `1` | Spec version; unsupported values are rejected |
| `name` | no | `"BehaviorTree"` | Tree display name |
| `root` | yes | - | Root node |
| `services` | no | `[]` | Nodes that run before the root on every tick |
| `service_timings` | no | `[]` | Optional per-service schedule (`interval_ms`, `initial_delay_ms`); when non-empty its length must equal `services` |

Services share the world, blackboard, time, and tracer. Their returned status is
recorded for tracing but does not replace the root status.

## Parsing and building

| Method | Feature | Purpose |
|---|---|---|
| `TreeSpec::from_json_str` / `from_json_slice` | `config` | JSON |
| `TreeSpec::from_toml_str` | `toml` | TOML |
| `TreeSpec::from_yaml_str` | `yaml` | YAML |
| `TreeSpec::from_ron_str` | `ron` | RON |
| `spec.build(&registry)` | `config` | build without includes, using default `BuildLimits` |
| `spec.build_with_limits(&registry, limits)` | `config` | build without includes, with explicit limits |
| `spec.build_with_resolver(&registry, &resolver)` | `config` | build with `include`, using default `BuildLimits` |
| `spec.build_with_resolver_and_limits(&registry, &resolver, limits)` | `config` | build with `include`, with explicit limits |
| `spec.validate(&limits)` | `config` | version/depth/node-count check without building |
| `TreeSpec::json_schema()` | `schema` | JSON Schema for editors |

```rust
use playact::config::{NodeRegistry, TreeSpec, ValidationLimits};

let mut registry = NodeRegistry::<World>::new();
registry.action::<()>("patrol", |_| {
    move |_: &mut Context<'_, World>| Status::Running
})?;

let spec = TreeSpec::from_json_str(json)?;
spec.validate(&ValidationLimits::default())?;
let mut tree = spec.build(&registry)?;
```

`ValidationLimits` defaults to `max_depth: 64` and `max_nodes: 10_000`; includes
count as one node and are not expanded by `validate`.

`build` and `build_with_resolver` also apply `BuildLimits::default()`:
`max_depth: 64` per specification, `max_nodes: 10_000` across the root,
services, and every expanded include, `max_includes: 256`, and
`max_include_depth: 32`. This bounds include expansion; a configuration that
would exceed a budget fails with `ConfigBuildErrorKind::LimitExceeded`.

YAML aliases (`*name`) are rejected before deserialization. `serde_yaml_ng`
expands aliases while parsing and its repetition limit does not bound the size
of the resulting tree, so a small YAML document could otherwise materialize an
unbounded configuration. Use `include` for reuse, or quote values that start
with `*`.

## Version migration

`TreeSpec` accepts only `CURRENT_VERSION` (currently 1), but applications can
register migrations that upgrade legacy raw documents before they are
deserialized. Migrations operate on `serde_json::Value`, whatever the source
format, and the engine never interprets business fields.

```rust
use serde_json::Value;
use playact::config::{ConfigError, ConfigMigrator, FsIncludeResolver};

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
let resolver = FsIncludeResolver::auto_with_migrator("config/", migrator)?;
let mut tree = spec.build_with_resolver(&registry, &resolver)?;
```

| API | Purpose |
|---|---|
| `ConfigMigrator::new()` | empty pipeline |
| `register(from, migration)` / `with_migration(from, migration)` | register the step `from -> from + 1`; one step per version |
| `upgrade(Value)` | run the chain and stamp the resulting `version`; leaves current documents unchanged |
| `parse_json_str` / `parse_json_slice` / `parse_toml_str` / `parse_yaml_str` / `parse_ron_str` | parse a format, migrate, then deserialize (TOML/YAML/RON methods require their features) |
| `parse_str(format, text)` / `parse_path(path, text)` | explicit format or extension-selected format |
| `parse_value(Value)` | migrate and deserialize an already parsed document |
| `parser(format)` | owned closure for custom loaders |
| `FsIncludeResolver::with_migrator(base, migrator, format)` / `auto_with_migrator(base, migrator)` | migrate every included file |
| `TreeWatcher::with_migrator` / `with_migrator_and_resolver` | migrate on initial load and every hot reload (`hot-reload`) |
| `RemoteTreeLoader::with_migrator` / `with_migrator_and_resolver` (and `with_client_*` variants) | migrate on initial load and every refresh (`remote-config`) |

Rules and errors:

- A missing top-level `version` defaults to `CURRENT_VERSION`, matching
  `TreeSpec`; legacy documents must declare their version explicitly.
- Versions above `CURRENT_VERSION`, non-integers, and negative values are
  rejected at path `version` before any migration runs.
- A missing step, such as version `0` with no `0 -> 1` migration, is an error.
- Each migration must return a JSON object; the pipeline overwrites its
  `version` with the next version after success. Migration errors keep their
  inner configuration path and gain the source and target version context.
- The final document is parsed as the current `TreeSpec`, so unknown fields,
  invalid parameters, and unsupported names still fail with their usual paths.
- Includes are migrated independently, so every file in an include graph may be
  at any version with a registered path to the current version.

[`examples/config_migration.rs`](../examples/config_migration.rs) migrates a v0
root and include, then builds and ticks the result.

### Declarative manifest

`playact migrate` applies a declarative manifest without writing application
code. The manifest file is parsed by extension like a configuration, so JSON,
TOML, YAML, and RON work:

```json
{
  "version": 1,
  "migrations": [
    {
      "from": 0,
      "operations": [
        {"op": "rename_field", "from": "tree", "to": "root"},
        {"op": "map_values", "field": "type", "map": {"legacy_wait": "wait", "legacy_action": "action"}},
        {"op": "rename_field", "where": {"type": "wait"}, "from": "seconds", "to": "duration_ms"},
        {"op": "scale", "where": {"type": "wait"}, "field": "duration_ms", "multiply": 1000},
        {"op": "remove_field", "where": {"type": "wait"}, "field": "legacy"},
        {"op": "set_field", "at": "/root", "field": "name", "value": "migrated", "overwrite": false}
      ]
    }
  ]
}
```

A manifest may merge reusable fragments:

```json
{
  "version": 1,
  "include": ["migrations/shared.json", "migrations/combat.yaml"],
  "migrations": [
    {"from": 0, "operations": [{"op": "set_field", "at": "/root", "field": "name", "value": "migrated"}]}
  ]
}
```

Fragments use the same shape and may include further fragments. Paths are
relative to the containing manifest and select JSON, TOML, YAML, or RON by
extension.

Generate the manifest, report, and plan schemas (individually or together) and a
starter manifest:

```text
cargo run -p playact-cli -- migrate --manifest-schema > migrations.schema.json
cargo run -p playact-cli -- migrate --report-schema > migrations.report.schema.json
cargo run -p playact-cli -- migrate --plan-schema > migrations.plan.schema.json
cargo run -p playact-cli -- migrate --schemas schemas/
cargo run -p playact-cli -- migrate --init migrations.json
```

`--init` chooses JSON, TOML, YAML, or RON from the extension and refuses to
overwrite an existing file; the starter contains a `0 -> 1` step with no
operations. Associate `migrations.schema.json` with manifest files in the editor,
for example in VS Code:

```json
{
  "json.schemas": [
    {"fileMatch": ["migrations.json"], "url": "./migrations.schema.json"}
  ]
}
```

Inspect the resolved fragment sources and merged operation order without
configuration files:

```text
cargo run -p playact-cli -- migrate --explain --manifest migrations.json
cargo run -p playact-cli -- migrate --explain --json --manifest migrations.json
```

`--explain --json` emits `manifest` (the canonical root path), `sources` with
`path` / `depth`, and `versions` with `from` / `to` / `operations`. Each operation
carries its merged `index`, `op`, relative `source`, `source_index`,
`description`, and a structured `target`: `scope` is `root`, `every_object`,
`at`, or `where`; `at` adds `pointer` and `where` adds `fields`.

- `version` is the manifest format version (`1`), not the configuration version.
- `include` is an optional array of fragment manifests. Paths must be relative,
  stay inside the root manifest's directory, and resolve to files. Fragments are
  loaded depth-first and each canonical file is merged once, so shared and
  diamond-shaped fragments are safe. Absolute paths, escapes, cycles, and nesting
  deeper than `MAX_INCLUDE_DEPTH` are errors.
- Fragments contribute operations to the same version steps. Operations for a
  `from` version merge in load order, with fragment operations before the
  including manifest's own operations; a manifest can therefore extend a shared
  step with local rules. Report `index` values refer to this merged step.
- `from` is the source configuration version. Rules use the same chain and
  stamping semantics as `ConfigMigrator`: versions run until `CURRENT_VERSION`.
- `rename_field` is a no-op when `from` is absent and fails if `to` already
  exists. `remove_field` is a no-op when the field is absent. `set_field`
  inserts a missing field, or overwrites it when `"overwrite": true`.
- `rename_value` replaces the field value only when it equals `from`, and is a
  no-op otherwise. `map_values` maps several string values of `field` in one
  rule; without `at` or `where` it applies to every object recursively, while
  `at` / `where` restrict it. Missing keys and non-string values are unchanged.
- `scale` computes `value * multiply + add` for numeric fields; a missing field
  is a no-op, a non-numeric value is an error, and integer inputs keep an integer
  JSON representation when the result is integral. Operations run in order, so
  rename or map a value or field before scaling the renamed field.
- `rename_field` already moves a field. `copy_field` and `move_field` are not
  separate operations, and field names are not nested paths. Use `at` / `where`
  to select nested objects, or an application `ConfigMigrator` closure for copies
  and arbitrary rewrites.
- Target selection:
  - No `at` or `where`: the root object only.
  - `at`: a JSON Pointer to one object (`""` is the root, `"/root"` the root node,
    and so on).
  - `where`: recursively applies to every object whose listed fields equal the
    supplied values, for example `{"type": "wait"}`. `at` and `where` are
    mutually exclusive.
- Every root and included file is migrated and then validated against the
  schema. Files in the include graph are resolved against their new include
  paths. Nothing is written unless every file is valid; writes are transactional
  and restore already-written files on failure.
- Migrated files are serialized canonically in their source format; files
  already at `CURRENT_VERSION` are left byte-for-byte unchanged.
- `--check` reports files that would change without writing; `--diff` prints
  field-level changes (`+` added, `-` removed, `~` changed, including the stamped
  `version`); `--patch` prints unified diffs for valid pending or applied changes
  and cannot be combined with `--json`; `--json` emits per-root reports with a
  `changes` array whose entries carry `file`, JSON Pointer `path`, `kind`
  (`added`, `removed`, or `changed`), and optional `from` / `to` values. Reports
  also include an `operations` array with each executed operation's `from`,
  one-based `index` in the merged version step, `op`, `source` manifest path
  (relative to the root manifest's directory with `/` separators), one-based
  `source_index` within that source step, `matched`, and `changed` counts.
  `matched` counts the objects selected by `at`, `where`, or the default scope
  across the root graph; `changed` counts selected objects the operation actually
  modified. Reports also include `file_operations`, mapping each file whose
  migration steps ran to its own `operations` array without duplicating shared
  files within one root graph. `--strict` fails before writing when an executed
  operation matched no objects or changed none; `--strict-files` fails when an
  operation matched no objects in a specific file. Without these checks, such
  operations produce warnings in human output with their relative source manifest
  path. Custom Rust transformations still require a `ConfigMigrator` closure in
  the application.
- `--explain [--json] --manifest migrations.json` prints the fragment source tree
  and merged operations with their source positions and target selectors. It reads
  only manifests, accepts no configuration paths, and writes nothing.
- `--manifest-schema`, `--report-schema`, and `--plan-schema` print Draft 2020-12
  schemas for manifests, per-root reports, and explain plans. `--schemas DIR`
  writes `manifest.schema.json`, `report.schema.json`, and `plan.schema.json` into
  a new or empty directory and refuses a non-empty one.
- The schemas do not carry a separate format version. Fields evolve additively,
  using the package version as the producer version; a dedicated format version
  would be added only if a backward-compatible extension becomes impossible.
- `--output DIR` requires exactly one root, cannot be combined with `--check`,
  and stages the complete include graph into a new or empty directory instead of
  modifying sources. Include strings are preserved and must stay lexically
  inside the include base (as with `bundle`); load the staged root with `DIR` as
  the include base. The staged root uses the source root's file name.

## Name, parameters, and IDs

- `name` on composites/decorators/structural nodes is an optional display name.
- Actions, conditions, fallible/async actions, and custom kinds use their
  registry name as the display name.
- `params` is optional for every registered factory. Omitted params deserialize
  from JSON `null`; parameterless registrations use `P = ()`. A parameter struct
  needs an explicit `"params": {...}` object (use `{}` when every field has a
  default).
- Wrap any node in `identified` to attach a stable `NodeId` for snapshots, diff,
  metrics, and state-preserving reloads. Duplicate IDs are rejected at build.

## Composites

| `type` | Required | Optional (default) | Semantics |
|---|---|---|---|
| `sequence` | - | `name`, `children` (`[]`) | memory sequence |
| `reactive_sequence` | - | `name`, `children` (`[]`) | re-evaluates from the first child each tick |
| `selector` | - | `name`, `children` (`[]`) | memory selector |
| `reactive_selector` | - | `name`, `children` (`[]`) | re-evaluates priorities and preempts |
| `random_selector` | `seed` | `name`, `children` (`[]`) | deterministic random choice with memory |
| `weighted_random_selector` | `seed` | `name`, `weights` (`[]`), `children` (`[]`) | weighted choice; weight `0` never selected |
| `parallel` | - | `name`, `success` (`all`), `failure` (`any`), `children` (`[]`) | single-tick threshold aggregation |
| `mem_parallel` | - | `name`, `success` (`all`), `failure` (`any`), `children` (`[]`) | accumulates terminal states across ticks |
| `race` | - | `name`, `children` (`[]`) | first terminal child wins |
| `after` | - | `name`, `children` (`[]`) | children tick in parallel but must succeed in child order |
| `switch` | `key` | `name`, `values` (`[]`), `children` (`[]`), `default` (`null`) | branch by a registered typed key |
| `utility_selector` | - | `name`, `hysteresis` (`0.0`), `branches` (`[]`) | scores branches every tick |
| `if_then_else` | `condition`, `then`, `else` | `name`, `params` (`null`) | predicate-selected branch |
| `compare` | `key`, `op`, `value` | `name` | compares a registered key with a fixed value (`eq`, `ne`, `lt`, `le`, `gt`, `ge`) |
| `compare_keys` | `left`, `right`, `op` | `name` | compares two registered typed keys (both registered with `compare_key`) |
| `expr_if_then_else` | `expr`, `then`, `else` | `name` | branch selected by an inline boolean expression |
| `random_sequence` | `seed` | `name`, `children` (`[]`) | deterministic shuffled sequence with memory |
| `weighted_random_sequence` | `seed` | `name`, `weights` (`[]`), `children` (`[]`) | weighted shuffled sequence; weight `0` skips the child |
| `simple_parallel` | `main` | `name`, `background` (`null`) | main child drives status; optional background child runs while main is `Running` |
| `async_sequence` | - | `name`, `tasks` (`[]`) | runs registered async task starters in order |
| `async_fallback` | - | `name`, `tasks` (`[]`) | tries registered async task starters until one succeeds |
| `async_parallel` | - | `name`, `success` (`all`), `failure` (`any`), `tasks` (`[]`) | runs registered async task starters with accumulating thresholds |
| `async_race` | - | `name`, `tasks` (`[]`) | first terminal task wins; remaining tasks are cancelled |
| `async_timeout` | `duration_ms`, `task` | `name` | runs one registered task with a virtual-time timeout |

Thresholds:

```json
"all"
"any"
{"at_least": 1}
```

`switch` pairs `values[i]` with `children[i]`; both arrays must have the same
length and branch values must be unique (a duplicate is a build error).
`default` optionally supplies the branch used when the key is missing or its
value matches no branch; without it those cases return Failure.
`utility_selector` branches use:

```json
{"score": "heal_urgency", "params": {"threshold": 0.3}, "curve": "quadratic", "weight": 1.5, "child": {...}}
```

`utility_selector` branches accept an optional `curve` (`linear`, `quadratic`,
`cubic`, `inverse_quadratic`, `smooth_step`) applied to the clamped score, and a
`weight` multiplier (default `1.0`).

Async composite `tasks` entries use `{"task": "registered_name", "params": ...}`
where the task is registered with `NodeRegistry::async_task`; `params` defaults
to `null` and is deserialized into the task's parameter type at build time.

Compact examples:

```json
{"type": "sequence", "children": [{"type": "action", "name": "step"}]}
{"type": "reactive_selector", "name": "priority", "children": [{"type": "action", "name": "flee"}]}
{"type": "random_selector", "seed": 7, "children": [{"type": "action", "name": "step"}]}
{"type": "weighted_random_selector", "seed": 7, "weights": [1, 3], "children": [{"type": "action", "name": "step"}, {"type": "action", "name": "step"}]}
{"type": "parallel", "success": "all", "failure": "any", "children": [{"type": "action", "name": "step"}]}
{"type": "mem_parallel", "success": {"at_least": 1}, "children": [{"type": "action", "name": "step"}]}
{"type": "race", "children": [{"type": "action", "name": "step"}]}
{"type": "switch", "key": "combat.phase", "values": [1, 2], "children": [{"type": "action", "name": "step"}, {"type": "action", "name": "step"}], "default": {"type": "action", "name": "step"}}
{"type": "utility_selector", "hysteresis": 0.2, "branches": [{"score": "idle_value", "child": {"type": "action", "name": "step"}}]}
{"type": "if_then_else", "condition": "low_hp", "params": {"ratio": 0.3}, "then": {"type": "action", "name": "heal"}, "else": {"type": "action", "name": "fight"}}
```

## Decorators

| `type` | Required | Optional (default) | Effect |
|---|---|---|---|
| `inverter` | `child` | `name` | swaps Success/Failure |
| `always_succeed` | `child` | `name` | forces Success |
| `always_fail` | `child` | `name` | forces Failure |
| `repeat` | `times` (`> 0`), `child` | `name` | `times` successful runs |
| `retry` | `max_attempts` (`> 0`), `child` | `name` | one attempt per tick |
| `until_success` | `child` | `name` | Running until Success |
| `until_failure` | `child` | `name` | Running until Failure |
| `probability` | `chance` (`0..=1`), `seed`, `child` | `name` | deterministic gate |
| `while` | `condition`, `child` | `name`, `params` (`null`) | repeats while predicate holds |
| `guard` | `condition`, `child` | `name`, `params` (`null`) | blocks/aborts child when false |
| `expr_while` | `expr`, `child` | `name` | repeats child while an inline expression holds |
| `expr_guard` | `expr`, `child` | `name` | blocks/aborts child when an inline expression is false |
| `on_change` | `key`, `child` | `name` | aborts a running child when a registered watched key changes |
| `on_condition_change` | `condition`, `child` | `name`, `params` (`null`) | aborts a running child when a registered predicate's value changes |
| `on_event` | `event`, `child` | `name` | aborts a running child when a registered event queue has an event |
| `on_broadcast_event` | `event`, `child` | `name` | aborts a running child when a broadcast event arrives |
| `on_any_broadcast_event` | `events`, `child` | `name` | aborts a running child when any listed broadcast event arrives |
| `delay` | `duration_ms`, `child` | `name` | waits virtual time before the first child tick of an activation |
| `retry_backoff` | `max_attempts`, `initial_delay_ms`, `child` | `name`, `max_delay_ms` (`initial_delay_ms`) | retries failures with exponential virtual-time backoff |
| `run_once` | `child` | `name` | runs the child once and caches its terminal status until reset |
| `entry_action` | `action`, `child` | `name`, `params` (`null`) | runs a registered action before the child's first tick per activation |
| `exit_action` | `action`, `child` | `name`, `params` (`null`) | runs a registered action when the child terminates or is aborted |
| `status_map` | `child` | `name`, `success`, `failure`, `running`, `skipped` | remaps child statuses (`success`/`failure`/`running`/`skipped`, default identity) |
| `preconditioned` | `child` | `name`, `failure_if`, `success_if`, `skip_if`, `while_true`, `only_if`, `on_start` | BehaviorTree.CPP 4.x preconditions; order is `failure_if → success_if → skip_if → while_true → only_if → on_start` |
| `cooldown` | `duration_ms`, `child` | `name`, `trigger` (`success`; `failure`/`any`) | cooldown after the trigger status |
| `timeout` | `duration_ms`, `child` | `name` | virtual-time timeout |
| `limiter` | `max` (`> 0`), `child` | `name` | terminal-result quota |
| `throttle` | `window_ms`, `max` (`> 0`), `child` | `name` | terminal-result rate limit |

`duration_ms` and `window_ms` are milliseconds of virtual `Time`.

```json
{"type": "inverter", "child": {"type": "condition", "name": "enemy_near"}}
{"type": "always_succeed", "child": {"type": "action", "name": "optional_step"}}
{"type": "always_fail", "child": {"type": "action", "name": "probe"}}
{"type": "repeat", "times": 3, "child": {"type": "action", "name": "combo_step"}}
{"type": "retry", "max_attempts": 5, "child": {"type": "try_action", "name": "interact"}}
{"type": "until_success", "child": {"type": "action", "name": "poll"}}
{"type": "until_failure", "child": {"type": "action", "name": "hold"}}
{"type": "probability", "chance": 0.25, "seed": 11, "child": {"type": "action", "name": "critical_hit"}}
{"type": "while", "condition": "holding_position", "child": {"type": "action", "name": "block"}}
{"type": "guard", "condition": "enemy_near", "child": {"type": "action", "name": "attack"}}
{"type": "cooldown", "duration_ms": 1000, "child": {"type": "action", "name": "attack"}}
{"type": "timeout", "duration_ms": 5000, "child": {"type": "action", "name": "interact"}}
{"type": "limiter", "max": 3, "child": {"type": "action", "name": "use_item"}}
{"type": "throttle", "window_ms": 1000, "max": 2, "child": {"type": "action", "name": "shoot"}}
```

`guard`, `while`, and `if_then_else` accept predicates registered through
`NodeRegistry::predicate` or `NodeRegistry::condition`. They retain their
original semantics (a false guard/while condition fails rather than skips).

`preconditioned` predicate fields (`failure_if`, `success_if`, `skip_if`,
`while_true`, `only_if`) accept either an inline boolean expression string or
`{"condition": "name", "params": {...}}` referencing a registered
`condition`/`predicate`; the expression must have boolean type. `on_start`
accepts an inline expression-script string or
`{"action": "name", "params": {...}}` referencing a registered action. `Running`
from `on_start` retries the hook on the next tick; `Failure`/`Skipped` ends the
activation without ticking the child. `while_true` is also re-evaluated while an
`on_start` hook retries; a false result aborts the hook and returns `Skipped`.
Build errors are reported with the field
path (for example `root.only_if`), and expression evaluation errors are
reported through the context error channel and fail closed as `Failure`, never
as `Skipped`.

```json
{
  "type": "preconditioned",
  "only_if": {"condition": "enemy_near"},
  "while_true": "combat.hp > 0",
  "on_start": "combat.phase = 2;",
  "child": {"type": "action", "name": "attack"}
}
```

## Leaves

| `type` | Required | Optional (default) | Meaning |
|---|---|---|---|
| `action` | `name` | `params` (`null`) | registered action |
| `condition` | `name` | `params` (`null`) | registered read-only condition |
| `try_action` | `name` | `params` (`null`) | fallible action; `Err` -> trace error + Failure |
| `async_action` | `name` | `params` (`null`) | registered async/remote action |
| `wait` | `duration_ms` | `name` | virtual-time wait |
| `wait_until` | `condition` | `name`, `params` (`null`) | waits for a predicate |
| `wait_for_event` | `event` | `name` | consumes the registered event queue FIFO |
| `wait_for_any_event` | `events` | `name` | consumes the first event from any listed registered queue (all same type) |
| `wait_for_broadcast_event` | `event` | `name` | waits for a broadcast event on a registered broadcast key |
| `wait_for_any_broadcast_event` | `events` | `name` | waits for an event on any listed broadcast key (all same type) |
| `wait_for_key_change` | `key` | `name` | waits until a registered watched key version changes (wake-hint friendly) |
| `emit_event` | `event`, `value` | `name` | pushes a typed value to a registered event queue |
| `emit_command` | `key`, `value` | `name` | pushes a cloned command to a registered command buffer |
| `publish_broadcast_event` | `event`, `value` | `name` | publishes a typed value to a registered broadcast channel |
| `expr_condition` | `expr` | `name` | condition leaf driven by an inline boolean expression |
| `expr_wait_until` | `expr` | `name` | waits until an inline boolean expression is true |
| `expr_set_value` | `key`, `expr` | `name` | writes an inline expression result to a registered expression key |
| `expr_script` | `script` | `name` | executes ordered `key = expression;` assignments in one transaction |
| `compare_keys` | `left`, `right`, `op` | `name` | compares two registered compare keys |
| `log` | `message` | `name`, `level` (`info`; `debug`/`info`/`warn`/`error`) | logs a message and returns `Success` |
| `succeed` / `noop` | - | `name` | constant success leaves |
| `fail` | - | `name` | constant failure leaf |
| `always_running` | - | `name` | leaf that always returns `Running` |
| `set_value` | `key`, `value` | `name` | writes a typed blackboard value every tick |

```json
{"type": "action", "name": "sense", "params": {"radius": 10}}
{"type": "condition", "name": "enemy_near"}
{"type": "try_action", "name": "open_chest"}
{"type": "async_action", "name": "fetch_plan"}
{"type": "wait", "duration_ms": 500, "name": "settle"}
{"type": "wait_until", "condition": "target_visible", "name": "acquire"}
{"type": "wait_for_event", "event": "combat.hit"}
{"type": "set_value", "key": "combat.phase", "value": 2}
```

### Modern node examples

```json
{"type": "after", "children": [{"type": "succeed"}, {"type": "succeed"}]}
{"type": "cooldown", "duration_ms": 1000, "trigger": "failure", "child": {"type": "action", "name": "attack"}}
{"type": "entry_action", "action": "enter", "child": {"type": "succeed"}}
{"type": "status_map", "success": "failure", "skipped": "success", "child": {"type": "action", "name": "probe"}}
{"type": "preconditioned", "skip_if": {"condition": "enemy_near"}, "child": {"type": "action", "name": "attack"}}
{"type": "on_any_broadcast_event", "events": ["combat.hit", "combat.stun"], "child": {"type": "always_running"}}
{"type": "wait_for_any_broadcast_event", "events": ["combat.hit", "combat.stun"]}
{"type": "expr_script", "script": "if (combat.hp < 30) { combat.hp = clamp(combat.hp + 20, 0, 100); }"}
{"type": "async_parallel", "success": {"at_least": 1}, "tasks": [{"task": "fetch", "params": {"id": 1}}, {"task": "sense"}]}
{"type": "async_race", "tasks": [{"task": "fetch"}, {"task": "sense"}]}
{"type": "async_timeout", "duration_ms": 500, "task": {"task": "fetch"}}
```

## Structural nodes

| `type` | Required | Optional (default) | Meaning |
|---|---|---|---|
| `identified` | `id`, `child` | - | attaches a stable `NodeId` |
| `include` | `path` | `name` | included spec; resolver required |
| `subtree` | `template` | `name`, `params` (`null`), `inputs`/`outputs` (`[]`), `input_mappings`/`output_mappings` (`[]`) | instantiates a registered `SubtreeFactory`; optional ports wrap it in a scoped boundary |
| `custom` | `kind` | `name`, `params` (`null`), `children` (`[]`) | registered custom factory |
| `scoped` | `child` | `name`, `inputs` (`[]`), `outputs` (`[]`), `input_mappings` (`[]`), `output_mappings` (`[]`) | private blackboard with copied or remapped inputs/outputs |
| `contract` | `child` | `name`, `required` (`[]`), `provided` (`[]`) | required/provided key boundary |

```json
{"type": "identified", "id": "attack", "child": {"type": "action", "name": "attack"}}
{"type": "include", "path": "combat.json", "name": "combat"}
{"type": "subtree", "template": "goblin_patrol", "name": "patrol", "params": {"speed": 3}}
{"type": "custom", "kind": "patrol_route", "params": {"points": 4}, "children": []}
{"type": "scoped", "name": "sandbox", "inputs": ["combat.target"], "outputs": ["combat.plan"], "child": {"type": "action", "name": "plan"}}
{"type": "contract", "name": "strike", "required": ["combat.target"], "provided": ["combat.plan"], "child": {"type": "action", "name": "plan"}}
```

`scoped` copies `inputs` into a private blackboard on activation and copies
`outputs` back on terminal status. `input_mappings` / `output_mappings` remap
keys of the same value type (`{"from": "parent.key", "to": "child.key"}` for
inputs, reversed for outputs). `contract` checks `required` keys before the
child runs and clears `provided` keys on activation and abort. Both require key
names registered with `NodeRegistry::scoped_key` / `NodeRegistry::contract_key`
(remapped keys also need `scoped_key` registration).

Inline expressions support `true`/`false`, integers, floats, quoted strings,
registered key identifiers, unary `!`/`-`, arithmetic `+ - * / %`, comparisons
`== != < <= > >=`, short-circuit `&&`/`||`, parentheses, and built-in numeric
functions `abs(x)`, `min(a, b, ...)`, `max(a, b, ...)`, `clamp(x, lower, upper)`,
`floor(x)`, `ceil(x)`, and `round(x)`. Expressions are type-checked at build
time; missing keys and runtime arithmetic errors make the condition evaluate to
`false`.

`expr_script` accepts assignments of the form `key = expression;` (separated by
`;`; the trailing `;` is optional), `if (condition) { ... } else { ... }`
(including `else if` chains), and `while (condition) { ... }`. Conditions must
be boolean. Assignment targets and expression identifiers must be registered
with `expr_key`, and each right-hand side must match its destination type.
Statements run in order in one blackboard write transaction, so later statements
observe earlier writes; the first evaluation or conversion error returns
`Failure` and stops the script. Loops consume the tree's per-tick step budget
and fail if the budget is exhausted.

## Registry mapping

| Configuration | Registration |
|---|---|
| `action` / `entry_action` / `exit_action` | `registry.action::<P>(name, factory)` |
| `condition` | `registry.condition::<P>(name, factory)`; also a predicate |
| `try_action` | `registry.try_action::<P, E>(name, factory)` |
| `async_action` | `registry.async_action::<P>(name, factory)` |
| async composite step `task` | `registry.async_task::<P>(name, factory)` |
| predicates in `guard` / `while` / `if_then_else` / `wait_until` | `registry.condition` or `registry.predicate::<P>` |
| `utility_selector` branch `score` | `registry.score::<P>(name, factory)` |
| `switch` | `registry.switch_key::<K>(key)` |
| `set_value` | `registry.set_value_key::<T>(key)` |
| `wait_for_event` / `wait_for_any_event` | `registry.event_key::<T>(key)` (requires `Clone + Deserialize`; all queues in `wait_for_any_event` must share `T`) |
| `emit_event` / `on_event` | `registry.event_key::<T>(key)` |
| `emit_command` | `registry.command_key::<C>(key)` (requires `Clone + Deserialize`) |
| `wait_for_broadcast_event` / `wait_for_any_broadcast_event` | `registry.broadcast_event_key::<T>(key)` (requires `Clone + Deserialize`; all queues in `wait_for_any_broadcast_event` must share `T`) |
| `publish_broadcast_event` / `on_broadcast_event` / `on_any_broadcast_event` | `registry.broadcast_event_key::<T>(key)` |
| `compare` | `registry.compare_key::<T>(key)` |
| `compare_keys` | both keys registered with `registry.compare_key::<T>(key)` |
| `on_change` / `wait_for_key_change` | `registry.watch_key::<T>(key)` |
| `expr_*` identifiers | `registry.expr_key::<T>(key)` |
| `expr_set_value` destination | `registry.expr_key::<T>(key)` with an `ExprConvert` type that supports assignment |
| `expr_script` identifiers and targets | `registry.expr_key::<T>(key)` |
| key aliases | `registry.key_alias("short", "full.key.name")` |
| `scoped` | `registry.scoped_key(&KEY)` (value must be `Clone`) |
| `contract` | `registry.contract_key(&KEY)` |
| `subtree` | `registry.subtree(name, factory)` or `registry.subtree_with_params::<P>` |
| `custom` | `registry.custom::<P>(kind, factory)` |

Key aliases are resolved at build time anywhere a key name is accepted (`switch`,
`set_value`, `compare`, `wait_for_event`, `wait_for_any_event`, `emit_command`,
`wait_for_any_broadcast_event`, `on_any_broadcast_event`, broadcast/scheduled
events, `scoped`, `contract`, and expression identifiers). An alias cannot
shadow another key or alias name.

Factories receive typed params once per node and return that node's independent
tick/condition/score closure. `condition` names are also predicates; use
`predicate` when no condition leaf is needed.

Factory parameter rules: omitted `params` deserialize from `null`; `P = ()`
therefore needs no `params`, while struct params need a `"params": {...}` object.

## Includes

```rust
use playact::config::FsIncludeResolver;

let resolver = FsIncludeResolver::auto("config/")?;
let tree = spec.build_with_resolver(&registry, &resolver)?;
```

- `FsIncludeResolver::auto` chooses the parser from each included file's
  extension: `.json` always, and `.toml` / `.yaml` / `.yml` / `.ron` when the
  corresponding feature is enabled. Includes without a supported extension are
  rejected. Use `json` / `toml` / `yaml` / `ron` to force one parser.
- `FsIncludeResolver` confines canonical paths to its base directory: symlink
  escapes and absolute paths outside the base are rejected. Lexical `..` and
  absolute paths that stay inside the base are accepted.
- Include files larger than `DEFAULT_INCLUDE_FILE_BYTES` (8 MiB) are rejected;
  use `FsIncludeResolver::with_max_file_bytes` to change the limit.
- Cycles are detected by canonical file identity when the resolver implements
  `identity()` (`FsIncludeResolver` does), and by raw path otherwise. Nesting
  deeper than `BuildLimits::max_include_depth` (default 32) is rejected.
- Node and include counts are shared across the whole include graph; see
  `BuildLimits`.
- `include` without `build_with_resolver` is a build error.
- The watcher polls resolved include files for hot reload; custom resolvers can
  implement `watched_paths()` / `reset_watched_paths()`.

## Errors and schema

- Parse errors are `ConfigError` with an optional path.
- Build errors are `ConfigBuildError` with a path and a typed
  `ConfigBuildErrorKind` such as `UnknownAction`, `UnknownSwitchKey`,
  `UnknownCommandKey`, `UnknownAsyncTask`, `UnknownSubtreeTemplate`,
  `InvalidParams`, `DuplicateNodeId`, or `DuplicateSwitchValue`.
- `TreeSpec::json_schema()` (feature `schema`) returns a JSON Schema for editor
  completion and external validation.
- `NodeRegistry::json_schema()` (feature `schema`) returns the same schema with
  the registered action, condition, predicate, score, key, custom, and subtree
  names injected as `enum` values, so completion matches what actually builds.
  `describe` adds hover descriptions, `describe_params::<P>` adds the derived
  params schema, and `describe_switch_key` / `describe_set_value_key` add typed
  key values.
- The optional hot-reload and remote-config loaders rebuild through the same
  `TreeSpec` pipeline, so validation and path errors apply there too.

## Editor completion

Export the schema from the same registry that builds the tree, then point the
editor at the generated file. The repository includes a small exporter:

```text
cargo run -p playact --example schema_export --features config,schema
```

The default output is `target/playact-schema.json`; pass a path as the first
argument to write it elsewhere. VS Code can map it in `.vscode/settings.json`:

```json
{
  "json.schemas": [
    {
      "fileMatch": ["config/*.json"],
      "url": "./target/playact-schema.json"
    }
  ]
}
```

With this mapping, `action`, `try_action`, `async_action`, `condition`,
predicate fields, keys, scoped/contract keys, custom kinds, and subtree
templates complete from the registry. Descriptions and parameter schemas are
opt-in:

```rust
use playact::config::NodeCategory;

#[derive(serde::Deserialize, playact::schemars::JsonSchema)]
struct PatrolParams {
    /// Waypoints visited before the loop restarts.
    waypoints: u32,
    speed: f32,
}

// After registering the action factory:
registry.describe_params::<PatrolParams>(
    NodeCategory::Action,
    "patrol",
    "Walk the patrol route and report completion.",
)?;
registry.describe(NodeCategory::Action, "attack", "Strike the current target.")?;
```

`describe` adds hover text; `describe_params::<P>` also derives a schema from
`P` and embeds it under `params`, so field descriptions, types, required fields,
and validation keywords apply in the editor. `playact::schemars` is re-exported
by the `schema` feature, so the derive does not need a separate dependency.
Recursive parameter types are supported: their definitions are moved into the
root schema and references are rewritten. Empty descriptions are ignored.

Key and event fields accept descriptions too, and switch/set-value keys can
carry their value schema:

```rust
registry.describe(NodeCategory::EventKey, "demo.alarm", "Raised when the alarm fires.")?;
registry.describe_switch_key::<String>(MODE, "Current game mode.")?;
registry.describe_set_value_key::<u32>(MORALE, "Written morale value.")?;
```

`describe_switch_key` types the matching `switch.values` items, and
`describe_set_value_key` types the matching `set_value.value`. Scoped and
contract key lists use `describe` with `ScopedKey` / `ContractKey` for
descriptions. Event keys have no configurable payload, so only their
description is injected.

Regenerate the file whenever the registry changes, for example as a build or
pre-commit step. If the schema is committed, relative `url` values resolve
against the workspace folder.

## Node catalog

`NodeRegistry::markdown_catalog()` (feature `schema`) renders the same metadata
as Markdown for team documentation:

```rust
std::fs::write("docs/node-catalog.md", registry.markdown_catalog())?;
```

Entries are grouped by category and sorted by name, so the output is
deterministic and can be generated in CI or reviewed in diffs. Each row contains
the registered name, its `describe` text, and a compact parameter or key-value
summary from `describe_params`, `describe_switch_key`, and
`describe_set_value_key`. Conditions are listed under Conditions only; they
remain usable as predicates without being repeated under Predicates.

[`examples/schema_export.rs`](../examples/schema_export.rs) writes both the
schema and the catalog. The test suite validates the shipped example
configurations against a registry-generated schema with a JSON Schema
validator, so the schema and the parser stay aligned.

## Preflight

[`examples/config_lint.rs`](../examples/config_lint.rs) validates a file against
the registry schema, then parses and builds it so parameter deserialization,
unknown names, includes, and duplicate IDs are checked as well:

```text
cargo run -p playact --example config_lint --features config,schema,toml,yaml,ron -- config/a.json config/b.toml
cargo run -p playact --example config_lint --features config,schema,toml,yaml,ron -- --json config/*
```

The format is selected from the extension: `.json`, `.toml`, `.yaml`/`.yml`, or
`.ron`. The example uses the demo registry from `battle_ai.json`; replace its
`build_registry` function with your own registrations. Schema validation drills
into each node, so errors point at the failing field; build errors include the
precise configuration path. `--json` prints a machine-readable report with
`source`, `path`, and `message` for each issue. It exits nonzero when any file
is invalid, so it can gate a deployment or configuration publish step.

### CLI

The workspace `playact-cli` crate exposes a `playact` binary for configuration
tooling:

```text
cargo run -p playact-cli -- schema > schema.json
cargo run -p playact-cli -- catalog --schema schema.json
cargo run -p playact-cli -- lint --schema schema.json config/a.toml config/b.yaml
cargo run -p playact-cli -- lint --watch --schema schema.json config/*.toml
cargo run -p playact-cli -- convert --schema schema.json config/a.json config/b.yaml
cargo run -p playact-cli -- convert --recursive --format yaml --schema schema.json config/root.json dist/config
cargo run -p playact-cli -- bundle --schema schema.json config/root.json dist/config
cargo run -p playact-cli -- graph --output graph.mmd config/root.json
cargo run -p playact-cli -- fmt --schema schema.json config/*.toml
cargo run -p playact-cli -- fmt --check --schema schema.json config/*.toml
cargo run -p playact-cli -- fmt --recursive --schema schema.json config/root.json
cargo run -p playact-cli -- fmt --check --recursive --schema schema.json config/root.json
cargo run -p playact-cli -- check --schema schema.json config/root.json
cargo run -p playact-cli -- check --json --schema schema.json config/root.json
cargo run -p playact-cli -- migrate --manifest-schema > migrations.schema.json
cargo run -p playact-cli -- migrate --report-schema > migrations.report.schema.json
cargo run -p playact-cli -- migrate --plan-schema > migrations.plan.schema.json
cargo run -p playact-cli -- migrate --schemas schemas/
cargo run -p playact-cli -- migrate --init migrations.json
cargo run -p playact-cli -- migrate --manifest migrations.json --schema schema.json config/root.json
cargo run -p playact-cli -- migrate --output dist/config --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --diff --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --patch --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --strict --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --check --strict-files --manifest migrations.json config/root.json
cargo run -p playact-cli -- migrate --explain --manifest migrations.json
cargo run -p playact-cli -- migrate --explain --json --manifest migrations.json
cargo run -p playact-cli -- diff --schema schema.json config/old.json config/new.json
```

`schema` writes the base `TreeSpec` schema. `catalog`, `lint`, `convert`,
`bundle`, `fmt`, `check`, `migrate`, and `diff` accept a registry-aware schema
generated by `NodeRegistry::json_schema()`; pass it with `--schema` to include
registered names, descriptions, and parameter schemas. Without `--schema` they
use the base schema. `lint` parses and validates limits but cannot build because
it has no application registry; use the `config_lint` example for an
app-integrated preflight. `include` nodes are resolved recursively; paths are
confined to `--include-base`, or to each root file's parent directory when the
option is omitted. Include formats follow their extension and fall back to the
including file's format. Included-file issues carry a `file` field in JSON
reports. `--watch` re-lints when a root, an included file, or the schema changes.
`convert` validates the input and its includes
before writing JSON, TOML, YAML, or RON. TOML has no null representation, so
converting to TOML omits optional fields whose value is null. Without
`--recursive`, include paths are preserved rather than copied, so keep the
output within the same include base or adjust them afterwards.
`convert --recursive --format FORMAT` writes into a new or empty output
directory, converts every file in the include graph, and rewrites include paths
to the target extension; load the converted root with that directory as the
include base. `bundle` validates the root and its includes, then copies the root
and every included file into an empty output directory without rewriting
include strings. The output directory must be outside the include base; use it
as the include base when loading the bundled root. `graph` renders node
structure and include relationships as Mermaid (default) or DOT; missing or
invalid includes appear as error nodes. `fmt` validates each input and rewrites
it in canonical form; included files are validated but not rewritten unless
passed explicitly or `--recursive` is set, which formats the entire include
graph. Every target is validated and formatted in memory before the first write,
and a write failure restores files already written. `--check` writes nothing and
exits nonzero when files would change. `check` combines include-aware validation
with a non-writing formatting check: every lint-valid root and included file
must already be canonical. It exits nonzero on lint errors, formatting errors,
or files that would change; `--json` reports root lint findings plus per-file
formatting status. `migrate` applies a declarative manifest to every root and
included file, validates the migrated graph, and writes in place only when all
files are valid; `--check` reports pending migrations without writing, `--diff`
prints field-level changes, `--patch` prints unified diffs, `--output DIR` stages
the complete graph, and `--json` reports per-root results with changes, operation
match counts, source manifest paths, and per-file counters. `--strict` rejects
executed operations that match no objects or change none before writing;
`--strict-files` applies the no-match check per file. `--manifest-schema`,
`--report-schema`, and `--plan-schema` print the corresponding JSON Schemas,
`--schemas DIR` writes all three, `--init PATH` writes a starter manifest, and
`--explain [--json]` prints the resolved sources and merged operations without
configuration files. RON formatting serializes the parsed spec because RON's
generic map syntax does not deserialize as a `TreeSpec`; other formats preserve
the original field presence. `diff` validates both inputs, then reports path-based
node, parameter, and include-file set changes. Child nodes are matched by type and
name/kind/key, so insertions and reorders report moves instead of shifting every
later index. Included files with matching relative
paths are compared recursively, and their findings include a `file` field. It
exits nonzero when differences exist and supports `--json`; include file sets
use `--include-base`, or each input's parent when omitted.
