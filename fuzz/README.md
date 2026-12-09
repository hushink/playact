# Fuzzing

Optional `cargo-fuzz` targets for the parsers that accept untrusted input.
The `fuzz` directory is excluded from the workspace, the normal test run, and
CI, so it does not affect the library build.

Run them with a nightly toolchain:

```text
cargo +nightly fuzz run config_parsers
cargo +nightly fuzz run yaml_aliases
cargo +nightly fuzz run snapshot_json
```

The targets assert that arbitrary UTF-8 input never panics. They are a
development aid; add seeds under `corpus/<target>/` when reproducing a finding.
