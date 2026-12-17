# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.1](https://github.com/hushink/playact/compare/playact-macros-v0.5.0...playact-macros-v0.5.1) - 2026-12-17

### Fixed

- Restore the 0.5 macro surface; the 0.6 skip/precondition syntax is not
  included on this line.

## [0.5.0](https://github.com/hushink/playact/compare/playact-macros-v0.4.0...playact-macros-v0.5.0) - 2026-12-15

### Added

- *(runtime)* add async thresholds/race/timeout, broadcast observers, listener filters, derive, and macro diagnostics
- *(nodes)* add async task config, any-broadcast waits, dynamic commands, and expression builtins
- *(nodes)* add batch 3 nodes, expression scripts, and async composites
- *(nodes)* add observer/event decorators, delay, retry backoff, run-once, simple parallel, and utility curves
- *(nodes)* add expression writes, key comparisons, event emitters, key-change wait, random sequences, log and constant leaves
- *(observability,api)* trace services/scoped nodes, inspector blackboard and params, ID stats, sampled tracer, builder/bt! parity, BtNode compile errors, CLI run/replay

### Other

- add migration guide and expand usage examples
- add changelog and engineering assessments; lower MSRV to 1.92; add CI benchmark smoke

## [0.4.0](https://github.com/hushink/playact/compare/playact-macros-v0.3.0...playact-macros-v0.4.0) - 2026-12-09

### Fixed

- *(security)* harden inspector, remote config, events, and CLI limits

## [0.3.0](https://github.com/hushink/playact/compare/playact-macros-v0.2.0...playact-macros-v0.3.0) - 2026-12-04

### Other

- refine READMEs and add package landing pages
- add onboarding guide and first_tree example

## [0.2.0](https://github.com/hushink/playact/compare/playact-macros-v0.1.2...playact-macros-v0.2.0) - 2026-11-23

### Added

- add BtNode derive macro

## [0.1.2](https://github.com/hushink/playact/compare/playact-macros-v0.1.1...playact-macros-v0.1.2) - 2026-11-22

### Other

- release v0.1.2
