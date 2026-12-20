# SQL v0.3.13 validation

Compared on linux/amd64 against main at
`5400594834ce68d4fb20b1a0c0aa064b34dd98f7` (identity revision 8, the March
2025 grammar) and the initial v0.3.13 patch for qualified
`ALTER TYPE` names. The comparison predates the identifier and alias fixes
described in [README.md](README.md). Each corpus
is every tracked `.sql` file of the repository at the listed commit, copied
into a fresh repository and indexed with `snapshot --worktree --format
ndjson`, so masking, entity extraction and relation resolution all run as in a
real index. The first nine commits are the ones pinned in
`bench/repos.lock.json`; the three Prisma applications are not in the lock and
were read at their default branch on 2026-12-15.

| Repository | Commit | SQL files | Flagged before | Flagged after | Symbols before | Symbols after | Relations before | Relations after |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| bitwarden/server | `19cb8124` | 1,165 | 1,155 | 1,154 | 439 | 395 | 442 | 398 |
| datacharmer/test_db | `e324b561` | 15 | 10 | 10 | 88 | 88 | 123 | 123 |
| grafana/grafana | `adeb8760` | 875 | 175 | 169 | 1,176 | 1,180 | 1,187 | 1,191 |
| lerocha/chinook-database | `7f677725` | 11 | 7 | 7 | 227 | 227 | 227 | 227 |
| postgres/postgres | `ff8bec8c` | 855 | 418 | 402 | 10,866 | 10,882 | 14,757 | 14,810 |
| prisma/prisma | `918cf5d7` | 221 | 34 | 20 | 105 | 105 | 109 | 109 |
| sqlfluff/sqlfluff | `224f1485` | 2,473 | 1,871 | 1,755 | 1,376 | 1,385 | 1,422 | 1,433 |
| supabase/supabase | `4a57a957` | 103 | 32 | 31 | 358 | 358 | 488 | 488 |
| tobymao/sqlglot | `dbc83df5` | 29 | 29 | 29 | 12 | 12 | 13 | 13 |
| calcom/cal.com | `ae027bb7` | 601 | 11 | 5 | 616 | 616 | 697 | 697 |
| documenso/documenso | `24f58417` | 173 | 2 | 2 | 209 | 209 | 218 | 218 |
| formbricks/formbricks | `820766b9` | 263 | 7 | 3 | 473 | 473 | 507 | 507 |
| **Total** | | **6,784** | **3,751** | **3,587** | **15,945** | **15,930** | **20,190** | **20,214** |

`dbcli/pgcli` and `sorentwo/oban`, also pinned, track no `.sql` files.

## By file

- **Clean before and after (3,033 files).** No symbol is lost or gained. One
  relation is lost: `CREATE PUBLICATION abc FOR ... TABLE f (col2, col3)` in
  sqlfluff's `postgres/create_publication.sql` was read as a call to `f` and
  resolved to an unrelated T-SQL function in another fixture.
- **Flagged before, clean after (164 files).** No file goes the other way. In
  162 of them the symbols and relations are unchanged; the other two now name
  their table in full (`tpch100.lineitem_parq_partitioned`,
  `hive_catalog.hive_db.hive_table` instead of a truncated prefix).
- **Flagged before and after (3,587 files).** 133 of them recover a different
  set of declarations, because error recovery differs between the two parse
  tables: 242 symbols lost and 227 gained, 281 relations lost and 308 gained.
  They are T-SQL (bitwarden, 49 files, net -44 symbols; neither grammar parses
  bracketed identifiers or `GO`), sqlfluff dialect fixtures (52 files) and the
  PostgreSQL regression suite (27 files), plus 5 elsewhere.

The PostgreSQL files that still fail in the Prisma applications are
hand-written statements outside this change: a schema-qualified cast
(`'cancelled'::public."BookingStatus"`), `DEFAULT ARRAY[]::"T"[]`,
`DELETE ... RETURNING *`, a CTE after a `DO` block, `LOCK TABLE` and
`UPDATE ... FROM`. The remaining prisma/prisma failures are its deliberately
invalid fixtures and its MySQL, SQLite and SQL Server fixtures.

## Identifier compatibility

A separate check of 687 synthetic files compared the previous grammar,
the initial patch and the patch merged in #434. It covered identifiers and aliases
that overlap with new keywords, the three Prisma examples and controls.
The initial patch introduced 94 parse failures on files the previous grammar
accepted. The patch in #434 fixed 81 of those, including every tested
`object_id` expression. All three Prisma examples parse cleanly.

Compared with #434 (`6f9f28d0`), the [alias recovery](README.md) for #439
restores all 13 remaining implicit `qualify` aliases. Of the 687 files,
48 had parse errors before recovery and 35 afterwards. No new errors or
symbol ID changes appeared. Repeating the comparison on all 2,473 SQL files
in sqlfluff/sqlfluff at `224f1485` produced identical file, symbol and
relation records, with the same 1,755 files flagged.

## Grammar and size

- Upstream's corpus at the recorded commit, with the patch applied: 574
  positive cases (573 upstream, nine updated for the patched `ALTER TYPE`
  shape, plus one for a schema-qualified name), seven expected errors and
  all four highlight files pass.
  Without the patch, `alter_type` takes a bare `identifier`, so the
  schema-qualified form is still an error.
- `go run ./cmd/grammar-refresh -lang sql -ref v0.3.13` reproduces the vendored
  files byte for byte.
- `parser.c` grows from 14.5 MB (14,876 states) to 47.5 MB (33,075 states).
  On macOS amd64 with Go 1.27.1, `go build -trimpath -ldflags '-s -w'`
  produces a 99.7 MB CLI, up from 88.3 MB on `371b9311`. These are decimal
  sizes. No timing was measured.
- With the same build flags and toolchain, alias recovery for #439 leaves
  the generated parser unchanged at 47,505,037 bytes. The stripped CLI grows
  by 12,304 bytes, from 99,693,840 to 99,706,144 bytes.
