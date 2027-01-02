# Templated SQL: dbt and other Jinja

Code: `next/lang/data/sql/templated.rs`. Fixtures: `templated-*` in
`tools/phase2/families/data/sql-dialects/`. dbt is not installed here, so the
expected answers follow from the sources below and were not run.

A template is a property in addition to a dialect. `project` runs first, on the
source, and returns text of the same length and lines that holds ordinary SQL.
The dialect's rules read that text. Names in the template come back as explicit
sites, independent of the SQL around them.

It is wired as `TEMPLATES` in `sql.rs` and as a pass in `sql/passes.rs`, both only
with `use_family("SQL")`. How it works with a dialect is at the end.

## Sources

| Short name | Repository and commit |
|---|---|
| J | pallets/jinja `b09c8735`, paths below `src/jinja2/` |
| C | dbt-labs/dbt-core branch 1.13.latest `8105a72b`, paths below `core/dbt/` |
| M | dbt-labs/dbt-common `b0c9812f`, paths below `dbt_common/` |
| D | dbt-labs/docs.getdbt.com `37b55019`, paths below `website/docs/` |

The default branch of dbt-core is now the engine in Rust, without the Python
parser, hence the release branch. SQL to develop against came from jaffle-shop
`5beb145b`, dbt-utils `f8d1f7c4`, dbt-adapters `f312a337`, cal-itp/data-infra
`1a088c4e` and the strings in dbt's functional tests.

Status: **yes** is handled, **out** is left out on purpose, **gap** is missing.

## Lexical constructs

| # | Construct | Source | Status |
|---|---|---|---|
| 1 | `{{ }}`, `{% %}`, `{# #}` | J lexer.py `root_tag_rules` | yes |
| 2 | `-` and `+` at either end | J lexer.py:522, 570-581 | yes, except that two names joined by removed white space stay apart |
| 3 | `}}` and `%}` inside brackets or strings do not close | J lexer.py:699-804 `balancing_stack` | yes |
| 4 | a comment ends at the first `#}` | J lexer.py:538 | yes |
| 5 | `{% raw %}` to the first `endraw` | J lexer.py:517, 574 | yes. The text stays. A `{{ }}` in it is filled but names nothing |
| 6 | line statements and line comments | J lexer.py:246, 589 | out. Only with a configured prefix, which dbt does not set (M clients/jinja.py:585-594) |
| 7 | string, number and dictionary constants | J parser.py `parse_primary` | yes. A string or number that is the whole expression is written into the SQL |
| 8 | `'x' if cond else 'y'` | J parser.py `parse_condexpr` | yes, for strings |
| 9 | tag in an SQL comment | D reference/dbt-jinja-functions/ref.md:139 | yes. Blanked, and its names count |
| 10 | tag in an SQL string or quoted name | not special in J lexer.py | yes. Filled with `_` |
| 11 | `'{{1,2},{3,4}}'`, an unclosed `{{` | not Jinja | yes. An expression with a comma at its top level, or only a number directly after a quote, is a PostgreSQL array. Without one whole tag in the file, what looks like a broken tag in a comment or a literal is text |

## Statements

| # | Statement | Source | Status |
|---|---|---|---|
| 12 | `if`/`elif`/`else` | J parser.py:251 | yes, see below |
| 13 | `for`, with `if`, `recursive`, `else` | J parser.py:232 | yes. The body, once. Conditions false for an only item (`not loop.last`) drop their branch |
| 14 | `set x = ...` | J parser.py:221 | yes. Blanked |
| 15 | `set x`, also `set x \| f(a=1)`, to `endset` | J parser.py:221 | yes. A whole statement between statements stays one. Anything else is blanked |
| 16 | `macro` | J parser.py:439, C parser/macros.py:60 | yes. A symbol |
| 17 | `call`, also `call(a) m()` | J parser.py:418 | yes. An edge. The body as for `set` |
| 18 | `filter` | J parser.py:433 | yes. Body kept |
| 19 | `with` | J parser.py:269 | yes. Body kept |
| 20 | `autoescape` | J parser.py:286 | yes. Body kept |
| 21 | `block` | J parser.py:292 | yes. Body kept |
| 22 | `print` | J parser.py:446 | yes. Blanked |
| 23 | `include`, `import`, `from`, `extends` | J parser.py:341, 353, 360, 324 | out. Blanked, without an edge to the other template |
| 24 | `do` | J ext.py:575, on in M clients/jinja.py:586 | yes. Blanked, and its calls count |
| 25 | `break`, `continue` | J ext.py:586, on in M clients/jinja.py:586 | yes. Blanked |
| 26 | `trans`, `debug` | J ext.py:247, 616 | out. dbt does not load them. Blanked, body kept |
| 27 | `materialization`, `default` or `adapter=` | M clients/jinja.py:442, utils/jinja.py `get_materialization_macro_name` | yes. Symbol `materialization_<name>_<adapter or default>` |
| 28 | `test`, `data_test` | C parser/generic_test.py:47, M utils/jinja.py `get_test_macro_name` | yes. Symbol `test_<name>` |
| 29 | `snapshot` | C parser/snapshots.py:40, D reference/resource-configs/snapshots-jinja-legacy.md | yes. A symbol, and its body is a statement |
| 30 | `docs` | M clients/jinja.py:485 | yes. Blanked |

**Branches that conflict.** Branches are alternatives, but the projection puts
them one after another. It keeps all that continue the same list (leading or
trailing commas, `AND`/`OR`, joins, `WHEN`, statements ending in `;`). It joins
whole queries with `UNION ALL`, or `UNION` if the tag is too narrow. Otherwise
it keeps the first branch that has text and blanks the rest. `ref`, `source` and
macro calls in blanked text remain sites. The next section says what becomes of
plain table names.

**Macro bodies.** What a macro writes is SQL only once it is rendered. A
fragment is completed in the place of its tags: `where ...` gets
`select 1 from a`, a lone `intersect` a query on each side. A body that the
grammar still rejects is blanked, keeps its sites and is reported. Errors in models, snapshots and other files
are always reported.

## What an expression becomes

These rules are ours. They follow from what may stand at a position in SQL.

| Position | Text |
|---|---|
| `ref`, `source`, `function`, `this` | the model, `source.table`, the function or `this`, with characters and reserved words changed so that the grammar reads one name |
| `config`, `return`, `log`, `print`, `debug`, `exceptions.*`, an empty string | nothing |
| touching a name, as in `stg_{{ x }}` | `_` for the whole width, so one name results |
| after a keyword, comma or operator that needs an operand | a name. A number after `LIMIT` or in a type's size, a string after `INTERVAL`, a list after `IN` and `VALUES` |
| `select {{ columns() }} count(a)`, `select {{ star() }} 1 as n` | a name and the comma that the macro writes |
| where only a query can stand (`FROM (`, `AS (`, `UNION`), and after `WITH a AS (...)` | `select 1` |
| between two queries | `union` |
| `over ({{ x }} order by a)` | nothing |
| `create {{ x }} table`, `drop {{ type }} {{ name }}` | nothing, and `table` for a type |
| at the start of a statement | nothing. Before a comma, a CTE, for macros that write their own `WITH` |
| between two operands in a condition or an argument | `=` |
| after a complete operand otherwise | nothing |

## dbt names and functions

| # | Construct | Source | Status |
|---|---|---|---|
| 31 | `ref('m')` | C context/providers.py:400, contracts/graph/manifest.py:229 `RefableLookup` | yes. `USES_TYPE` to the model or snapshot in the same project, else the only one in the repository |
| 32 | `ref('p', 'm')` | C context/providers.py:402 | yes. Only in the project named `p` |
| 33 | `ref('m', version=2)`, `v=2` | C contracts/graph/nodes.py:1208 `versioned_name`, D docs/mesh/govern/model-versions.md | yes. `m_v2`, the default file name |
| 34 | `ref` without a version to a model that has only versions, `defined_in` | D docs/mesh/govern/model-versions.md | gap. Declared in YAML. External endpoint |
| 35 | `ref` to a seed | C contracts/graph/manifest.py:229 | gap. A seed is a CSV file without a symbol. External endpoint |
| 36 | `source('a', 'b')` | C context/providers.py:430, exactly two arguments | yes. `USES_TYPE` to the table or view `a.b`, if exactly one exists |
| 37 | source `schema` and `identifier` | D reference/source-properties.md | gap. Declared in YAML. External endpoint |
| 38 | `function('f')`, `function('p', 'f')` | C context/providers.py:471-498, D docs/build/udfs.md | yes. `CALLS` to the dbt function, else to `external:symbol:f` |
| 39 | `this` | D reference/dbt-jinja-functions/this.md | yes. No edge, as it is the model itself |
| 40 | `builtins.ref` and the like | D reference/dbt-jinja-functions/builtins.md | yes |
| 41 | `config(a=b)` | C context/providers.py:511 | yes. Literal `materialized`, `alias`, `schema` |
| 42 | `config({'a': 'b'})` | C context/providers.py:526 | yes. The same keys |
| 43 | settings in YAML or `dbt_project.yml` | D reference/model-configs.md | gap. Not read |
| 44 | `m(...)` | C context/macros.py:90-125 | yes. `CALLS` to the macro in the same project, else in the project `dbt` |
| 45 | `p.m(...)` | C context/macros.py:37 | yes. Only in project `p` |
| 46 | macro of the root project | C context/macros.py:103 | gap. Needs to know which project is the root |
| 47 | `adapter.dispatch('m', 'p')` | C context/providers.py:187 | yes. `CALLS` to every `<adapter>__m` in that project, `name_only` 0.6 and `AMBIGUOUS`, since the adapter selects one. For `dbt` also in each `dbt_<adapter>`, where dbt keeps them |
| 48 | `dispatch` search order | C context/providers.py:168 | gap. Set in `dbt_project.yml` |
| 49 | other functions and variables: `var`, `env_var`, `target`, `run_query`, `graph`, `modules` ... | D reference/dbt-jinja-functions/ | yes, as an expression. They name no object |
| 50 | names computed at run time, `ref(x)` | - | out. No edge |

## Files

| # | Construct | Source | Status |
|---|---|---|---|
| 51 | `models` | C config/project.py:478, D docs/build/sql-models.md | yes. Symbol `table`, named by the file |
| 52 | `functions` | C config/project.py:494, parser/functions.py:32 | yes. Symbol `function`, named by the file, which holds only the body. A body that is an expression, such as `value / 2`, is read as one |
| 53 | `macros`, `tests`, `tests/generic`, `analyses`, `snapshots`, `seeds` | C config/project.py:482-493 | yes. Not models. References of a test or analysis start at the file |
| 54 | other folders set in `dbt_project.yml` | C config/project.py:478-494 | yes, if the file calls `ref`, `source`, `function` or `config`. Then it is a model |
| 55 | `.sql.j2`, `.sql.jinja2`, `.sql.jinja` | C parser/read_files.py:426, D reference/jinja-file-support.md | out, by decision. Only with a flag. File routing does not read them as SQL |
| 56 | models and functions in Python or JavaScript | D docs/build/python-models.md, docs/build/udfs.md | out. Not SQL |
| 57 | overloaded functions in YAML | D docs/build/udfs.md:479 | gap. Declared in YAML. One symbol |
| 58 | SQLMesh `MODEL (...)`, `@macro()` | not checked against a source | out. No Jinja. `@x` is also a T-SQL variable, so it needs a dialect of its own |
| 59 | Dataform `config {}`, `${ref()}` | not checked against a source | out. No Jinja, in `.sqlx` files that are not indexed |
| 60 | Airflow `{{ ds }}`, `{{ params.x }}` | J parser.py. Airflow not checked | yes, as expressions. A computed table name gives no edge |

Choices that the sources do not decide:

- A model is a `table` whatever its `materialized`. The table index ignores views
  on purpose, and the kind is part of the symbol ID: with `view` for a view, a
  change of `materialized` would re-key the model. The signature holds the
  settings, `dbt model orders materialized=table alias=facts`.
- `ref` uses the file name even with an `alias`. Plain SQL finds the model under
  the alias alone. The schema is not part of the key, as dbt builds it from the
  target schema at run time.
- A snapshot is a `table`, since `ref` finds it like a model.
- A `ref`, `source` or `function` without exactly one match gets an external
  endpoint. An unknown macro, filter or Jinja test gets no edge.
- A project is the nearest directory above with a `dbt_project.yml`.

## Branches

A file is read several times, at most 12, until every branch of an `if` was part
of one reading. The first reading is `masked`, the others are in `others`.

- Branches that are whole statements follow each other in one reading, as do
  branches that continue one list. Otherwise each reading takes one.
- Conditions stay consistent in a reading: `x` and `not x`, `x == 'a'` and
  `x == 'b'`. So separate opposite blocks do not meet.
- What a loop writes between two items is left out, as it has one pass. It is
  still checked: `, ,` is damage.
- The text of `{% set x %}` and `{% call f() %}` is completed and read on its own.
- `tables::references` reads the table names of `masked`. `Models::resolve` adds
  those of the other readings that have no relation yet. A declaration in another
  branch is a symbol, unless the template writes its name.

## Diagnostics

A file reports `E_PARSE_ERROR` in these cases and still gives all it could read.
`masked` gets a byte there that no grammar reads, so the file's own parse reports
it with the source around it. The message does not name the template's problem.

- a tag that is not closed, or whose text is no Jinja (`templated/jinja.rs`
  follows jinja parser.py and the tags of dbt), an unknown statement, a block
  without its end, an end without its block
- `ref`, `source` or `function` with a number of arguments that dbt refuses
- a branch, a macro or stored text that the SQL grammar does not read. It is not
  dropped silently any more. The one exception is a part that only holds options
  of `CREATE`, as `partition by {{ x }}`: no statement can be built around it
- more than 12 readings needed, or blocks nested too deep

Damage that stays undetected, because the result is a valid template:

- the only word of a macro is deleted, or a branch text such as `{{ x }}`
- an operator or a comma is missing next to a `{{ }}` that could write it
- an argument is missing or doubled in a call of a macro: its signature is
  checked by dbt at run time. Two strings side by side are one string in Jinja
- a misspelled variable, macro name or Jinja test
- `as` misspelled before a `{{ }}`

**Go templates.** `{{ .Schema }}`, `{{ if eq .A "b" }}`, `{{ define "q" }}` and
`{{ $id }}` are tags of Go's `text/template`, which SQL files outside dbt often hold. They are no Jinja,
so the file reports `E_PARSE_ERROR`, and the SQL around the tags is still read.
Only a tag that is no Jinja makes a file a Go template. `{{ target .name }}` and
Go's `{{ (len .X) }}` are valid in both languages and are read as Jinja, and so
is a file with a whole `{% %}`.
A Go template is no dbt model, even in a folder `models`, unless it lies in a dbt
project or also calls `ref`, `source`, `function` or `config`.

## Time

The scans of `templated.rs` and `jinja.rs` over one file take a number of steps
that is linear in its size, also when each of its tags is broken:

- A string may reach over the tags after it, and each of them is then read on
  its own. `jinja::Endings` keeps what follows each closed string and bracket,
  so this has no limit, and damage does not change how a later tag is read.
- Each call reads its own arguments, whatever their length. Inside 64 other
  calls they are not read. If such a call is `ref`, `source`, `function`,
  `config` or `adapter.dispatch`, the file reports it.

A call finds the macros of its name by package and does not look through all of
them. A dispatch has an edge to each implementation, from each macro that makes
it, so there the number of edges can be quadratic.

`hostile_templates_take_linear_steps` counts the steps at two sizes. A new scan
that can start over for each tag has to call `work` and needs a case there.

`jinja.rs` avoids `matches!(self.peek(), Token::Name(_))` in `name`. With rustc
1.91.1 it was false for a name from `-C opt-level=2` on, and right below that.

## What still fails

Measured with a release build on 1,924 SQL files and strings from the
repositories. 361 have an error, and 211 in a copy without the plain BigQuery
syntax that the shared grammar rejects. Without the template rules it was 1,801.
What remains:

- plain syntax of a dialect: BigQuery `QUALIFY`, `UNNEST(...)`, `* EXCEPT`,
  `ARRAY<STRUCT<...>>`, Spark `INSERT OVERWRITE`, Snowflake dynamic tables. The
  dialects' own rules must take it, since the projected text is plain SQL
- Python in macros, and strings of dbt's tests that are no Jinja: `{schema}.a` is
  a Python placeholder, and some are wrong on purpose

Detection leaves 1,545 of the files without a dialect. Nearly all of them are
short queries in syntax that every dialect has. A dbt project names its adapter
in a profile outside the repository.

## Working with a dialect

The mask runs first, then the reader of the file's dialect on the masked text.
This needs nothing from a reader that keeps these rules:

- Read only the text that the hook receives, never `File::content`. A tag in the
  source is no SQL in any dialect.
- Keep length and offsets, as every hook has to.
- Leave a byte 1 in code as it is, and reject or ignore the statement around it.
  It marks template text that could not be read. A reader that blanks a statement
  hides the mark, so `report` tries the places around that statement too.
- Accept a part of a statement where the grammar does. `accepted` asks the
  dialect whether a macro's text, completed to a statement, is SQL. What the
  dialect rejects is reported, and what it takes wrongly is hidden.
- Report a table use at the offset of its name. The linker reads the name from
  the source there. At a tag it finds `{` or a name that is no table's.

`declare_models` drops a symbol whose name the mask wrote, as a reader that
declares `CREATE VIEW {{ this }}` calls it `this`. `extract.rs` filters names
before it adds the symbols of a dialect's reader, so it does not see those. The
change analysis reads single files and keeps such a symbol.

`relation_name` gives a macro a name that no SQL can write. Otherwise `datediff(a)`
in the macro `default__datediff` would call the macro `datediff`.

## Models without a tag

`declare_models` runs once all files are read, as only then it is known whether a
`dbt_project.yml` lies above a file. It gives such models and functions their
symbol, takes it back from a cached file when the project is gone, and drops the
parse error of a function body such as `value / 2`. `project_stamp` renews cached
relations when a project gets another name.

The change analysis reads single files and has no such step, so it reports
`models/plain.sql` with the kind `module` and not as the table `plain`. A stamp
does not help, as it only decides when cached relations are stale.

`.sql.j2`, `.sql.jinja2` and `.sql.jinja` stay out of file routing by decision.
