The Blood tree-sitter grammar is vendored under `internal/sem/grammars/blood/` (with `parser.c` regenerated at ABI 14 using `tree-sitter-cli@0.25.3` via `cmd/grammar-refresh`) and compiled directly by `rust/graph-core/build.rs` rather than as a Cargo crate, because upstream sets `bindings.rust: false`.

Upstream source: `https://github.com/anomalyco/blood`, directory `editors/tree-sitter`, commit `e9ec084ace7ea0442ae6fa4fbd5e281c27aa6a51` (2026-12-27, MIT License). The mirror `https://github.com/anomalyco/tree-sitter-blood` (`53868306130cb4039580b2d12bf9d57684f93ab8`, 2026-12-22) lagged behind and shipped an ABI 15 `parser.c`.

The adjacent license file matches `internal/sem/grammars/blood/LICENSE` verbatim (upstream root `LICENSE`).
