The Rust engine moves to quick-xml 0.41.0, which fixes RUSTSEC-2026-0194 and
RUSTSEC-2026-0195 in reading XAML, MSBuild and `pom.xml` files. CI now checks
the engine's dependencies with `cargo deny`, runs OpenSSF Scorecard, pins every
GitHub Action to a commit SHA, and fails on new `unwrap` or `expect` calls in
the engine (656 existing calls are allow-listed). `SECURITY.md` gives
security@entire.io as the reporting address.
