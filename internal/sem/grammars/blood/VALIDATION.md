# Blood grammar validation

Vendored from `https://github.com/anomalyco/blood` (`editors/tree-sitter`) at
commit `e9ec084ace7ea0442ae6fa4fbd5e281c27aa6a51` (2026-12-27, MIT License) via
`cmd/grammar-refresh`. The mirror `https://github.com/anomalyco/tree-sitter-blood`
(`53868306130cb4039580b2d12bf9d57684f93ab8`, 2026-12-22) lagged behind and
shipped an ABI 15 `parser.c`.

Because upstream ignores `src/parser.c`, `cmd/grammar-refresh` regenerates
`parser.c` at ABI 14 using `tree-sitter-cli@0.25.3` (matching upstream's sync
workflow CLI version). Blood has no `binding.go`; `rust/graph-core/build.rs`
compiles `parser.c` and `scanner.c` directly into `grammar_blood` for the Rust
engine only (the Go engine treats `.blood` as inventory-only).

## Upstream corpus run (ABI 14)

Executed with `npx --yes tree-sitter-cli@0.25.3 generate --abi 14 && npx --yes tree-sitter-cli@0.25.3 test`
against a temporary copy of `editors/tree-sitter` at `e9ec084a`:

- Corpus (`test/corpus/regression.txt`): **42 / 42 passed (100.00%)**, 0 failed, average speed 2100 bytes/ms.
- Syntax highlighting (`test/highlight/functions.blood`): **8 / 8 assertions passed**.
- Note: case 1 printed a slow-parse-rate warning (63.182 bytes/ms) on the tiny first-file warmup.
