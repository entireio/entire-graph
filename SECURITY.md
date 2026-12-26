# Security policy

## Reporting a vulnerability

Report a suspected vulnerability privately by email to
**[security@entire.io](mailto:security@entire.io)**. Please do not open a
public issue for it.

Include what you can: the affected version (`entire graph version`), the
platform, steps to reproduce, and what an attacker gains. A short repository or
file that reproduces the problem is worth more than a long description.

## What Graph handles

Graph parses repositories it does not control. Its built-in analysis is local
and no-egress: no network, no model, no keys. What it reads and writes is
described in [trust and security](docs/trust-and-security.md). A file that
crashes the parser, makes it run without bound, or makes it read or write
outside what that document states is in scope.

## How the code is checked

Every pull request runs the security workflow: `cargo deny` checks the Rust
engine's dependencies for RustSec advisories, licences and sources, every
GitHub Action is pinned to a commit SHA, and a lint fails on any `unwrap` or
`expect` call in the engine's non-test code that is not on its allow-list
(`rust/graph-core/unwrap-allowlist.txt`, a count per file that only shrinks).
CodeQL analyzes the Go host and the Rust engine through the repository's
default code scanning setup, a repository setting that this tree does not
contain; GitHub rejects an advanced CodeQL workflow while that setup is on.
OpenSSF Scorecard reviews the repository's practices. Dependabot updates Go
modules, Cargo crates and Actions.
