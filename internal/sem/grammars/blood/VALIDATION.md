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

## Full Blood repository parse audit

Executed against `anomalyco/blood` (`dev` @ `e9ec084a`, 6,468 `.blood` files):

- Accounted for: **6,468 / 6,468 files**
- Cleanly parsed: **6,457 / 6,468 (99.83%)**
- `E_PARSE_ERROR`: **7 files** (all upstream grammar gaps):
  - `bench/everyday/todobackend/main.blood:812` — `sql"` tagged template literal
  - `pkg/html/render_tests.blood:122` — `html"` tagged template literal
  - `compiler/find/find_tests.blood:6223` — `$${...}` interpolation escape
  - `pkg/bitmap/roaring_tests.blood:1093` — `catch` struct pattern
  - `releases/migrations/to-0.0.24.blood`, `releases/migrations/to-0.0.26.blood`, `releases/migrations/to-0.0.27.blood` — standalone `Migration` manifests
- `E_MINIFIED`: **4 files** (skipped by size/line-length guard):
  - `pkg/brotli/brotli/tables.blood`
  - `pkg/brotli/brotli_tests.blood`
  - `pkg/bsqlite/fixtures_tests.blood`
  - `std/url/idna/data.blood`
- Totals extracted (full profile): `334,074` Blood symbols, `883,066` `CALLS`, `297,250` `TESTS`, `28,413` `RESOURCE_DEPENDS_ON`, `39,898` `CONFIGURES`, `9,642` `IMPLEMENTS`, `10,766` `OVERRIDES`.

## Pre-resolution call-site validation vs `blood lsp`

Fixed-seed (`3714`) sample of **220** pre-resolution call sites drawn from `2,430,522` raw sites (140 non-`std` + 80 `std`, 0 timeouts), checked against official `blood` v0.0.25 `blood lsp`:

- Call-only (`204` sites; LSP resolved `199`, ours `186`):
  - Raw precision: **172 / 181 = 95.03%** (`172 / 199 = 86.43%` raw recall)
  - All 9 / 9 call disagreements are `std.sys.Fs.*` / `ProcSys.*` service operations where our edge targets the exact op method while `blood lsp` jumps to the enclosing `service` header.
  - Effective precision: **181 / 181 = 100.00%** (**181 / 199 = 90.95%** effective recall)
- Enclosing symbol + variants: **179 / 190 = 94.21%** raw (**188 / 190 = 98.95%** effective)
- Strict `(file, line)` evidence: **161 / 171 = 94.15%**
- Missed calls (`18`): index expressions, `Result<u64, str>.Ok(10).and_then`, local callable variable `o`, chained `uf8.lane(i).to_bits`.
- Skipped intrinsics (`4`): `.clone`, `.copy`, `.to_owned`; both-unresolved (`4`).
