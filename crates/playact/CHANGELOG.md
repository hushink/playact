# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0](https://github.com/hushink/playact/compare/playact-v0.5.0...playact-v0.6.0) - 2026-12-16

### Added

- [**breaking**] add Status::Skipped and BehaviorTree.CPP preconditions

### Fixed

- *(test)* gate config-only on_start hook test
- *(ci)* handle platform-specific symlink and watcher races
- address second-round repository audit findings
- address repository audit findings
- address second-round review findings across engine and CLI
- address review findings for skipped semantics and preconditions

### Other

- add skip and guard usage examples

### Added

- *(status)* add `Status::Skipped`, `is_skipped()`, `is_completed()`, and mark `Status` non-exhaustive
- *(precondition)* add BehaviorTree.CPP 4.x `Preconditions` / `PreconditionedNode`, builder and `bt!` macros, config `preconditioned` node, and `AbortReason::Precondition`
- *(nodes)* propagate `Skipped` through composites, decorators, async nodes, `StatusMap`, and config `status_map`
- *(observability)* track skipped counts in `StatsTracer`, `NodeStats::skipped`, and inspector; trace configured `on_start` hooks with `PRECONDITION_HOOK_PATH_INDEX`

### Changed

- *(snapshot)* update state encodings for skip-aware composites and async nodes; bump `SNAPSHOT_VERSION` and `NODE_ID_SNAPSHOT_VERSION` to 2 (0.5 snapshots rejected); `PreconditionedNode` snapshots require the same wrapper structure
- *(status)* `is_terminal()` now includes `Skipped`; use `is_completed()` for `Success`/`Failure` only
- *(nodes)* `Guard`, `While`, and `Condition` retain their existing `Failure` semantics

### Fixed

- *(nodes)* reset `Repeat`, `Retry`, and `RetryBackoff` progress counters when `Skipped` ends a partial activation
- *(precondition)* re-evaluate `while_true` while `on_start` is `Running` and abort the hook with `Skipped` when it turns false

## [0.5.0](https://github.com/hushink/playact/compare/playact-v0.4.0...playact-v0.5.0) - 2026-12-15

### Added

- *(runtime)* add async thresholds/race/timeout, broadcast observers, listener filters, derive, and macro diagnostics
- *(expr)* add script control flow and snapshot diff helpers
- *(async)* add completion wake notifications and trace hook nodes
- *(nodes)* add async task config, any-broadcast waits, dynamic commands, and expression builtins
- *(nodes)* add batch 3 nodes, expression scripts, and async composites
- *(nodes)* add observer/event decorators, delay, retry backoff, run-once, simple parallel, and utility curves
- *(nodes)* add expression writes, key comparisons, event emitters, key-change wait, random sequences, log and constant leaves
- *(shared)* [**breaking**] replace whole-tick SharedBlackboard lock with per-access RwLock and Context board closures
- *(async,state,observability)* async task snapshots, async stats tracer, wake driver, builder state helpers, tick allocation gate; keep MSRV 1.95
- *(observability,api)* trace services/scoped nodes, inspector blackboard and params, ID stats, sampled tracer, builder/bt! parity, BtNode compile errors, CLI run/replay
- *(engine)* add wake hints, event wake signals, and deterministic tree reseeding
- *(state)* public node-state codec, closure state hooks, checkpoints, scenarios, dynamic subtree cache and snapshots
- *(engine)* add blackboard observers, broadcast events, change observer, and service scheduling
- *(config)* add compare, expressions, key aliases, and scoped remapping

### Fixed

- *(ci)* restore cli dependency version and retry transient hot-reload parses
- *(hot-reload)* retry transient parse failures while a file is being rewritten, covering slow writer scheduling

### Other

- add migration guide and expand usage examples
- document batch 1/2 nodes and fix no_std float conversion
- add engine/ECS integration assessment
- document runtime extensions, export runtime types in prelude, add cross-engine benchmark harness
- add changelog and engineering assessments; lower MSRV to 1.92; add CI benchmark smoke
- *(blackboard)* reuse storage on overwrite; feat(schedule): add LOD scheduler and parallel tree runner

## [0.4.0](https://github.com/hushink/playact/compare/playact-v0.3.0...playact-v0.4.0) - 2026-12-09

### Added

- *(snapshot)* add restore_at to normalize absolute timestamps
- *(snapshot)* add application-signed snapshot wrapper

### Fixed

- *(engine)* roll back a failed snapshot restore
- *(snapshot)* tag tree snapshot root and service state with the kind
- *(snapshot)* tag ID-keyed state with the node kind
- *(persistence)* validate all blackboard values before writing
- *(inspector)* rate-limit peers and bound per-peer state
- *(security)* reject plaintext HTTP to non-loopback config hosts
- *(engine)* pool ThreadTask work on bounded workers
- *(engine)* wake ThreadTask cancellation waiters
- *(engine)* stop nested tree services when aborting a terminal root
- *(engine)* detect SharedBlackboard reentry instead of deadlocking
- *(security)* redact credentials and query tokens from remote-config errors
- *(security)* harden snapshots, hot reload, and CLI output
- *(security)* close remaining lifecycle and output-injection gaps
- *(security)* harden inspector, remote config, events, and CLI limits
- *(security)* harden untrusted input and lifecycle semantics

## [0.3.0](https://github.com/hushink/playact/compare/playact-v0.2.0...playact-v0.3.0) - 2026-12-04

### Added

- *(config)* bound untrusted builds and validate switch config
- *(engine)* add tick budget and harden lifecycle semantics

### Fixed

- *(engine)* keep Context Send with the inline step budget
- *(inspector, remote-config)* harden untrusted network input

### Other

- refine READMEs and add package landing pages
- add onboarding guide and first_tree example
- *(engine)* benchmark wide blackboard lookups

### Security

- Bound every configuration build with `BuildLimits`: a shared node budget,
  include count, and include depth across the root, services, and expanded
  includes.
- Validate each included specification against the build limits; cycles are
  detected by canonical file identity when the resolver provides it.
- Reject YAML aliases before deserialization to prevent alias-expansion
  amplification.
- Reject include files larger than `DEFAULT_INCLUDE_FILE_BYTES` (8 MiB).
- Limit hot-reload configuration reads to `DEFAULT_MAX_CONFIG_BYTES` (8 MiB) and
  validate every reload through the build limits.
- Harden the inspector server: validate `Host` against a loopback/bound-address
  allowlist, support an optional bearer token, add response write timeouts, and
  send CSP, `X-Content-Type-Options`, and `X-Frame-Options` headers.
- Harden remote configuration: accept only HTTP(S) URLs, enable `https_only` for
  HTTPS, restrict redirects to the same host and reject HTTPS downgrades, add a
  total body-read deadline, and let `ResponseVerifier` see the final URL/status
  and 304 responses.
- Add a tree-wide per-tick loop-step budget (`DEFAULT_STEP_BUDGET`), so nested
  `Repeat` nodes cannot multiply their per-node iteration caps.
- Pin GitHub Actions to commit SHAs, grant CI workflows read-only token
  permissions, and add a `cargo-deny` policy for advisories, licenses, bans,
  and sources. A `SECURITY.md` now documents private vulnerability reporting.
- The inspector rejects incomplete request heads and requires a `Host` header
  for HTTP/1.1, so padding cannot push the header past the read buffer and
  bypass the host allowlist. HTTP/1.0 requests without `Host` remain accepted.

### Added

- A bilingual onboarding guide covering the tick model, interruption, config,
  hot reload, remote config, snapshots, and migrations, plus a `first_tree`
  example that runs in CI.
- Package READMEs for `playact-cli` and `playact-macros`; the root README is
  reorganized as a landing page, with the full CLI reference moved to its crate.
- `BehaviorTree::with_step_budget` / `set_step_budget`, and
  `Context::consume_step` / `steps_remaining` for custom loop nodes.
- `Switch::try_new` for duplicate-key validation and `Switch::with_default` for
  missing or unmatched keys.
- Configuration `switch.default` and duplicate-value rejection
  (`ConfigBuildErrorKind::DuplicateSwitchValue`).

### Fixed

- `SubtreeContract` aborts and resets a Running child when a required blackboard
  key disappears.
- Hot reload and remote refresh abort a Running old tree before replacing it when
  applied through `tick` or the new world-aware reload/refresh methods.
- `restore_by_id` / `restore_by_id_matching` precheck version, duplicate IDs, and
  unknown IDs before resetting, so a precheck failure leaves the tree untouched.
- `Repeat::load_state` rejects a saved `done` count greater than `times`.
- `RandomSelector` no longer reshuffles or retries failed branches within one
  activation; it continues with the remaining branches in the activation's
  fixed order.
- Binary snapshot state decoding rejects `Duration` values whose nanosecond
  field is `1_000_000_000` or larger instead of silently normalizing them.

### Changed

- Cooldown and Throttle state is explicitly documented as per-activation;
  preemption's `abort → reset` clears it.
- docs.rs builds enable all features, so optional integrations such as config,
  hot reload, remote config, and the inspector are documented.
- Ticks no longer allocate for the loop-step budget: the owning `Context` keeps
  it inline and service/scoped contexts borrow it mutably, so `Context` remains
  `Send` when the world is `Send`. `Context` also skips node `kind` lookups when
  no tracer is installed.
- `WeightedRandomSelector` builds its activation order in place and maintains a
  running weight total instead of allocating and re-summing per pick.

## [0.2.0](https://github.com/hushink/playact/compare/playact-v0.1.2...playact-v0.2.0) - 2026-11-23

### Added

- complete migration tooling backlog
- add JSON migration plans and report schema
- add migration plan explain and rule provenance
- compose migration manifests from fragments
- report migration rule matches and add strict mode
- add manifest schema and init template
- stage migrated include graphs with --output
- add batch value maps and patch previews
- add migration value rules and field diffs
- add declarative migrate command
- add configuration version migration pipeline
- add check command for lint and formatting
- convert include graphs recursively
- format include graphs recursively
- diff shared include file contents
- detect moved nodes in config diff
- add diff command to playact-cli
- add fmt command to playact-cli
- auto-detect include formats in FsIncludeResolver
- add graph command to playact-cli
- add bundle command to playact-cli
- resolve includes when linting configurations
- add convert and watch to playact-cli
- add playact-cli workspace tools
- lint JSON, TOML, YAML, and RON configs
- add multi-file JSON reports to config lint
- add a config lint preflight example
- render a Markdown node catalog from registry metadata
- document keys and type key values in JSON schema
- add descriptions and params to config schema
- add registry schema export example
- inject registry names into config JSON schema
- serialize trace baselines as JSON
- parameterize config subtree templates
- reference code-built subtrees from config
- add save and resume example
- serialize snapshots as JSON
- show reload restore metadata in inspector
- bundle reload metadata into a report
- report rejected state restores
- show reload metadata in examples
- audit restored node state after reload
- demo configured boundaries in showcase
- configure scoped and contract subtrees
- report rename on moved tree nodes
- add end-to-end reload audit example
- expose diff history retention bounds
- add machine-readable status endpoint
- timestamp diff history entries
- watch include files during hot reload
- fetch diff history incrementally
- parse persisted tree diff json
- give diff history monotonic revisions
- inspect full diff history
- keep diff history and add diff json endpoint
- detect renamed nodes in tree diffs
- add tree diff json and inspector views
- add structural tree diffs to reloads
- report node id paths and audit ids
- reject duplicate node ids in builder
- reject duplicate node ids and test showcase
- add config-driven battle AI showcase
- support services in tree configuration
- add fallible and async action config nodes
- add utility, event, and value config nodes
- add switch and predicate-based config nodes
- add HTML inspector and debug server
- preserve node state across config reloads
- add scoped subtree blackboards
- add Switch and live tree visualization
- add BtNode derive macro
- add trace recording and replay verification
- add subtree contracts
- add probability and while decorators
- add remote response verification and prometheus metrics
- add node-id-keyed snapshots
- carry node ids through trace events and stats
- add config node ids, test driver, and remote config limits
- add events, fallible actions, and blackboard persistence
- add stable node ids and config schema validation

### Other

- add bilingual configuration reference
- list reload module in the API map
- add bilingual API usage guide
- make trace events non-exhaustive

## [0.1.2](https://github.com/hushink/playact/compare/playact-v0.1.1...playact-v0.1.2) - 2026-11-22

### Fixed

- resolve clippy warnings in utility selector and tree restore
