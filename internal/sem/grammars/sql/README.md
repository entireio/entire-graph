# SQL grammar

Based on DerekStride's tree-sitter-sql v0.3.13, commit
`4cd7224bfcf1fee23227c4d626760341c9b26772`. The license is copied from
upstream. Upstream commits no generated parser, so the parser and its headers
are generated at ABI 14 with tree-sitter-cli **0.24.7** after applying
[compatibility.patch](compatibility.patch) to upstream's grammar.

Graph parses every `.sql` file with this grammar and masks the PostgreSQL
statements it still rejects (see `maskPostgresUnsupportedSyntax` in
`internal/sem/parser.go`). It replaces a snapshot of the same grammar from
March 2025 (source commit `3991202`), vendored without a recorded origin under
`internal/sem/pgsql`.

The patch makes `ALTER TYPE` take an `object_reference`, as `CREATE TYPE` and
`DROP TYPE` already do, so `ALTER TYPE "public"."Status" ADD VALUE 'B'` parses.
Upstream still accepts only a bare identifier there. The patch also updates the
expected trees of upstream's nine `ALTER TYPE` corpus tests and adds one for a
schema-qualified name.

The patch keeps `object_id` usable as a PostgreSQL column, table or function
name. The grammar considers both an ordinary identifier and the SQL Server
`OBJECT_ID(...)` form when it sees an opening parenthesis. It also accepts
`pivot`, `unpivot`, `refresh` and `while` as implicit table aliases
in the same position where the previous grammar accepted them.

The grammar treats `QUALIFY` after a table name as a window filter. For
implicit PostgreSQL aliases such as `SELECT 1 FROM t qualify`, Graph retries
a failed parse once with the ambiguous keywords replaced by same-width
identifiers. It accepts the result only if the whole file parses cleanly
and every replacement is a relation alias (see [sql_qualify.go](../../sql_qualify.go)).
Genuine window filters and explicit `AS qualify` aliases already parse directly.

The manifest's `local_build` entry records the patch and generator version, so
regenerating needs Node.js (`npx`) and one command from the repository root:

```sh
go run ./cmd/grammar-refresh -lang sql -ref v0.3.13
```

At the recorded commit this reuses tree-sitter-cli 0.24.7 and reproduces the
vendored files byte for byte. A newer ref uses the latest tree-sitter-cli and
stops if the patch no longer applies; reconcile the patch, then run it again.
To check the patch against upstream's corpus, apply it to a checkout of the
recorded commit, run `npx tree-sitter-cli@0.24.7 generate --abi 14` there to
build the parser, then `npx tree-sitter-cli@0.24.7 test`; all 581 corpus cases
(including seven expected errors) and the highlight tests pass. The CLI caches the compiled parser by grammar
name in a per-user directory (`~/.cache/tree-sitter/lib/sql.so` on Linux; the
location and extension differ by platform), so a second checkout of this
grammar can silently reuse the first one's parser. Give each checkout its own
cache by running `test` with `TREE_SITTER_LIBDIR` set to a separate directory,
for example `TREE_SITTER_LIBDIR=$PWD/.tslib`. No generation or download occurs
when building or running Graph. Bump the SQL identity revision
(`internal/identity/revisions/languages/sql`) whenever the resulting parser
changes.

Regression coverage lives in `internal/sem/sql_grammar_regression_test.go`;
the PostgreSQL masking tests in `parser_postgres_regression_test.go` and
`postgres_do_index_test.go` run against this grammar too.
