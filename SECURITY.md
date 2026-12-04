# Security Policy

## Supported Versions

Security fixes are provided for the latest published `playact` and
`playact-macros` release. Older releases are not maintained; please upgrade
before reporting.

| Version | Supported |
| ------- | --------- |
| 0.2.x   | Yes       |
| < 0.2   | No        |

`playact-cli` is a workspace tool and is not published to crates.io.

## Reporting a Vulnerability

Please do **not** open a public issue, discussion, or pull request for a
suspected vulnerability.

Report it privately through GitHub Security Advisories:

<https://github.com/hushink/playact/security/advisories/new>

Include, when possible:

- the affected version, feature flags, and target platform;
- the impact you believe is possible;
- a minimal reproduction or configuration that triggers the issue;
- any suggested fix or mitigation.

You will receive an acknowledgement as soon as possible. We aim to confirm or
reject a report within 7 days and to publish a fixed release and advisory within
90 days for confirmed issues. Please allow time for a release before public
disclosure.

## Scope

In scope:

- The `playact` and `playact-macros` sources, including optional features such
  as `config`, `hot-reload`, `remote-config`, `inspector`, and `snapshot`.
- Parsing of untrusted configuration, include files, remote payloads, and
  snapshot data.
- The inspector HTTP server's authentication, host validation, and network
  exposure defaults.

Out of scope:

- Bugs in an application's own actions, conditions, world types, or registered
  configuration factories.
- Resource exhaustion caused by an application intentionally disabling the
  engine's build limits, step budget, or Inspector access controls.
- Third-party dependency issues that are already public and fixed upstream;
  report those upstream first, though a heads-up is still welcome.
