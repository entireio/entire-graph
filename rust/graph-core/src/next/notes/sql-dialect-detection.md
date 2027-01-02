# SQL dialect detection

All of this runs only where `ENTIRE_GRAPH_NEXT` selects the `data` family, which
is SQL, Protocol Buffers and CUE, by name or with `all`. The variable needs the
Rust engine, and each selection has caches of its own. Every other route reads SQL
as before. It records no dialect and reports neither `E_UNSUPPORTED_DIALECT` nor
`W_SQL_CONTEXT_UNAVAILABLE`.

The data family decides the dialect of each SQL file in two steps.
[Detection](../lang/data/sql/detect.rs) is a function of one path and one text.
It never looks at another file. Where it leaves several dialects open,
[the fallback](../lang/data/sql/fallback.rs) asks the file's neighbours, and then
tries the readers. The [constructs](../lang/data/sql/detect_cues.rs) are a table
of their own.

An extension decides first. Then the directories and the text decide together.

Every one of the 17 dialects has a reader. An undetermined file gets the shared
rules. The dialect also decides the value on the file record and how names are
compared.

## Extensions

| Extension | Dialect | Reaches the data family |
|---|---|---|
| `.pks` `.pkb` | Oracle | yes. Other routes list them as PLSQL without reading them |
| `.pls` `.plsql` `.prc` `.fnc` `.trg` | Oracle | yes. Other routes skip them |
| `.tps` `.tpb` `.pck` `.pkg` `.plb` | Oracle | yes. Other routes skip them |
| `.hql` | Hive | through an extension alias |
| `.pgsql` `.psql` | PostgreSQL | through an extension alias |
| `.mysql` | MySQL | through an extension alias |
| `.tsql` | SQL Server | through an extension alias |
| `.db2` | Db2 | through an extension alias |
| `.X.sql`, where `X` is a name below | `X` | yes |
| `schema-X.sql` and `data-X.sql`, also with `_` | `X` | yes. Spring Boot's platform scripts |

`.tps`, `.tpb` and `.pck` were evaluated and added. Linguist gives all three to
PL/SQL alone, and the 228 such files in utPLSQL are `CREATE` scripts for type
specifications, type bodies and packages.

`.plb` and `.pkg` are read only where the text says so. `.plb` is also the
default output of Oracle's wrap utility, whose text is encoded, and the name that
several projects give to readable package bodies, such as
`logger_configure.plb`. `.pkg` is also an installer archive and a DataFlex
source. For these two a file is SQL if it is not wrapped and its first 1,024
bytes hold a `CREATE` statement or nothing but comments.

`.syn` was evaluated and rejected. It is not in Linguist and held only synonyms
in utPLSQL.

`.pls` is also a playlist, `.pck` also a Godot or Python archive, and others are
program files elsewhere. One of these suffixes makes a file SQL only if its
first 1,024 bytes can start an Oracle script: a comment, a statement, a SQL*Plus
command, a label, `@file`, `&variable` or a template tag, and no NUL byte.
Any other file is read as on every other route. A script goes by its `#!` line,
`.pks` and `.pkb` go to the PLSQL inventory, and the rest is listed as a skipped
path with the reason `unrecognized_extension`.

The host decides this in `oracleSource` (`internal/sem/next.go`) and the
companion in `oracle_source` (`next/input/mod.rs`). Both read the cases in
`internal/sem/testdata/oracle_content.txt`.

An extension alias set by the user still decides any extension that is not built
in. The host and the companion keep the same list, and a test compares them.

## Paths

A directory counts when its whole name is a dialect's name. Case, `-`, `_` and
spaces do not matter.

- One such directory decides.
- With several, the text picks the one that it fits. Where it fits more than one,
  or says nothing, the **outermost** decides. What lies in
  `mariadb/suite/compat/oracle/` tests MariaDB, and `mysql/Oracle/examples/` is
  MySQL's.
- Two or more constructs that none of the named dialects has overrule the
  directories. One does not, because a single cue can be wrong.
- The first line of a test for Tempto does, `-- database: presto; groups: x`. It
  names the connection that runs the query. Presto keeps such tests of its
  connectors in `connectors/mysql/` and the like. Only `presto` and `trino`
  count, also before an underscore as in `presto_tpcds`. The `-- Database: a` of
  a dump names a database and says nothing.
- The files below a directory can show that its name is not about them: Spark
  keeps tests that it took from PostgreSQL in `postgreSQL/`, and `Oracle/` can be
  the company. If at least three have syntax that the named system and its
  family lack, and they are nine in ten of those that point anywhere, the name
  does not count. A file below it is then what its text says, or its neighbours.
  If neither says anything the name stays. This depends on other files, so it is
  a part of the neighbours' answer in caches and partial requests.

| Names | Dialect |
|---|---|
| postgres, postgresql, pgsql | PostgreSQL |
| sqlite, sqlite3 | SQLite |
| mssql, sqlserver, tsql | SQL Server |
| mysql | MySQL |
| mariadb | MariaDB |
| oracle, plsql | Oracle |
| bigquery | BigQuery |
| snowflake | Snowflake |
| redshift | Redshift |
| databricks, spark, sparksql | Databricks |
| hive, hplsql | Hive |
| trino, presto | Trino |
| clickhouse | ClickHouse |
| duckdb | DuckDB |
| db2 | Db2 |
| teradata | Teradata |
| cockroachdb, cockroach | CockroachDB |

The old rule, a directory `sqlite` or a name ending in `.sqlite.sql`, is part of
this. Languages and routes that the data family does not own keep the old rule.

## Content

One pass reads the text as tokens. Comments, literals, dollar-quoted bodies,
template tags and the rows after `COPY ... FROM stdin;` are not evidence.

Each construct names **every** listed dialect that accepts it. The dialects of
all constructs found are intersected:

- One dialect left: that is the answer.
- PostgreSQL left together with Redshift or CockroachDB: PostgreSQL. MySQL left
  with MariaDB: MySQL. Hive left with Databricks: Hive. SQL Server left with
  Hive, whose HPL/SQL runs T-SQL: SQL Server. In each case the others implement
  the syntax of the first and show themselves by their own constructs.
- Any other tie, or none left because two constructs contradict each other:
  undetermined.

There are four kinds of construct, and each is a table in `detect_cues.rs`:

- **Strong** (`PHRASES`, `PREFIXES`), as above.
- **Led** (`LED`). One dialect defines the syntax, and others accept it in a
  compatibility mode or a copy. `CREATE PACKAGE` is Oracle's, and MariaDB, Db2
  and Hive's HPL/SQL take it. `NO FALLBACK`, `PRIMARY INDEX (a)` and `SEL` are
  Teradata's, and HPL/SQL takes them too. All of them stay possible. If nothing
  narrows them to one, the dialect that defines it is the answer, and neighbours
  can still say otherwise. A dialect that merely remains, without a construct of
  its own, is not an answer.
- **Weak** (`WEAK`). Common syntax such as `x::type`, `ILIKE` or `getdate()`. It
  is intersected after everything above and ignored where it would contradict
  that. So it can settle a tie and never overrides a stronger construct.
- **Foreign** (`FOREIGN`, and directories in `FOREIGN_NAMES`). Syntax of a system
  without a reader here, such as Informix, Firebird or Vertica. See below.

So `SET @x = 1` alone decides nothing (SQL Server and MySQL), and neither does
`IDENTITY(1,1)` (SQL Server, Redshift and Snowflake), but a file with both is
SQL Server.

Constructs that look specific and are not, each with what else accepts it:
`AUTOINCREMENT` (Snowflake), `CROSS APPLY` (Oracle), `INT64` (ClickHouse, DuckDB,
CockroachDB), `STORED AS` (Redshift external tables), `ON CLUSTER` (Oracle's
cluster indexes), `USING HASH` (MySQL's index types), `OWNER TO` (Databricks),
`@@error` (SQL Server, and `@@error.message` in BigQuery), `CREATE RULE`
(PostgreSQL and SQL Server), `CREATE EXTENSION` (DuckDB), `LANGUAGE plpgsql` (CockroachDB), `SET @@x`
(BigQuery), `SET GLOBAL` (DuckDB), `CREATE APPLICATION ROLE` (Snowflake),
`[DATA_DB].t` (a placeholder in any system's scripts), `a.dbo.t` (any system that reads SQL Server through a catalog), and backticks
around `a.b.c` where a `WITH` defines that name (Spark).

## Files that do not show their dialect

Detection returns every dialect that the file leaves open. If that is more than
one, the following is asked in this order. None of it contradicts the file: a
dialect that its own text excludes is never chosen.

**Neighbours.** The directories above the file are asked from the nearest one
outwards. The first that has enough SQL files with evidence of their own decides:
two in the directory itself, or three in everything below it.

- Nine in ten of these files must be able to be the dialect.
- At least two must name it. A dialect that files name alone precedes one that
  only stands for its family.
- If they disagree, the search ends without an answer. So a folder that holds
  `mysql/`, `oracle/` and `postgresql/` gives none of them to its other files.
- A nearer directory with too few files to decide can still object.

If the reader of the neighbours' dialect rejects the file, the generic rules read
it, and the record says so.

**Trial.** Only a file that the generic rules reject, of at most 512 KiB, without
a neighbours' dialect and without a led construct. Every dialect still open reads
it. If those that accept it without a diagnostic all see the same declarations,
calls and tables, it does not matter which one it is, and the file is read as one
of them. If they see different things, nothing is chosen and the diagnostic stays.

That a reader accepts a text is weak evidence, because for most slips there is a
dialect that allows the result. So there is no trial for a text with the marks of
a broken edit: a word, comma or operator written twice, a list or statement that
stops halfway, an unbalanced parenthesis (`damage.rs` has the list). And one of the
accepting readers must be Trino's, DuckDB's or Databricks', which reject a
statement that they do not know. A reader that passed over any statement counts
neither as one of them nor among those that must agree (next section).

Among those that agree the file is read as the one that takes the fewest
spellings for a name. If a quoted name has capitals they can differ in what else
refers to it, so nothing is chosen. The exception is a name such as `"A.b"`, which
needs its quotes, when PostgreSQL is among them: it accepts only that spelling.

### Work on long lines

A whole file can be one line, so no check may read a line or the rest of the text
for each token. `@` and `\` look only as far as the first byte that decides. What
may fail to find its end is searched for eight times in a file, and a `DELIMITER`
of more than 64 bytes is no delimiter. Tests count the bytes that a scan looks at
(`visited` and `assert_linear` in `shared.rs`) and hold them to a fixed number for
each byte of the text. A new scan has to call `visited` to be counted.
The search for marks of an edit in `damage.rs` and the one for the end of each
`CHECK (` and identity clause in `shared.rs` are held to the same. In `damage.rs`
the tokens read the text through `Ahead`, which counts for them.

So are PostgreSQL's script reader (`statements.rs`) and the lists of columns
(`lists.rs`). A psql command ends where its own text does, not after a look at the
whole line. Operators without a gap, an unclosed `[` and the missing end of the
rows of a `COPY` are each searched for once. A `CREATE SCHEMA` can go on with more
`CREATE` lines, and each check at such a line reads it from its start, so after 200
of them it is only checked at its end. A mistake behind the 200th no longer starts a
new statement at the next `CREATE`, but is still reported.

### Statements that a reader passes over

Some readers accept a statement because they know all of its words, or up to the
next semicolon, without reading how it is built. They list its range in
`BaseView::skipped`. What they saw in it is still emitted, and two things follow,
both in shared code (`skipped.rs` and `fallback.rs`):

- The verdict of the generic rules on that statement stands. If they report an
  error in it, so does the file.
- In a trial the reader does not count.

The generic rules do not know every statement of every dialect, so the first
applies only to kinds that they handle: those of which they accepted every
statement that the reader skipped in the undamaged files of that dialect, with at
least two of them in the files. `KINDS` in `skipped.rs` lists them: three for
BigQuery, Snowflake, Databricks and Trino, ten for Redshift and for Hive. None
qualified for the others. PostgreSQL's, SQLite's, MySQL's and MariaDB's readers
skip nothing.

### What is recorded

The optional field `dialect` of the file record, which is a string without a
closed list of values, also says what decided. No field was added.

| Value | Meaning |
|---|---|
| `mysql` | The path or the text of the file |
| `mysql:neighbors` | Its neighbours |
| `bigquery\|duckdb:trial` | A trial. These readers accept it and agree |
| `generic:rejected-mysql` | The neighbours are MySQL, whose reader rejects it |
| `informix` | A dialect without a reader |
| none | Undetermined |

To compare dialects, split the value at the first `:` and the part before it at
each `|`. `generic` is no dialect. Nothing in `schema_features` announces the
field, so a reader must accept a file without it.

### Caches and partial requests

What is read from a file now depends on other files. The facts that a cache keeps
of an open file include the neighbours' dialect at that time (`Decision`). The
companion gets every source of a tree, settles all dialects before it reads the
first file, and compares. If a neighbour was added, removed or renamed and the
answer changed, it reads the file again and marks the frame `reread`, and the host
replaces the cached entry. A syntax-only index keeps no facts, so it reads open
files each time.

A request for a part of a tree (`OnlyFiles`), a diff and its dependents do not
have the other files. The host then asks the companion (`--sql-context-v1`) about
the whole tree, and sends the answer with each file. The mode first gets the
wanted files, and asks for the others only if one of these is open. The same
answer says whether a file is in a dbt project, because there a plain query is a
model. If the mode fails, both sides of a diff are read without it and
`W_SQL_CONTEXT_UNAVAILABLE` says so.

## Templates

A file with `{{ }}` or `{% %}` tags, as in dbt, has a second property beside its
dialect. Tags never decide the dialect. In a literal only a spaced tag counts,
because `'{{1,2},{3,4}}'` is a PostgreSQL array. The property is carried with the
dialect. `sql-templated.md` describes what reads the tags. Oracle's
`MLE LANGUAGE JAVASCRIPT {{ ... }}` holds the source of a routine and no tag.

## Files that do not parse

A file that a dialect's reader or the shared rules reject reports
`E_PARSE_ERROR`. Where template tags are the reason, the detail says what is wrong
with them and in which line.

`E_UNSUPPORTED_DIALECT` replaces that code for a dialect that is known by name and
has no reader: a directory or script suffix in `FOREIGN_NAMES`, or a construct in
`FOREIGN`. The record and the detail name it. The shared rules read the file, and
what they could read stays in the graph. Without an error there is no diagnostic.
Only a parse error is replaced. A timeout, a depth limit or binary content keeps
its own code in every dialect.

**Health.** Such a file is partly read, so it counts as parsed and not as
flagged, and never makes a graph `unsafe`. If these files and the other
intentional skips are more than a quarter of the sources, the graph is
`degraded`, and the reason says so. The files stay listed in the intentional
skips, the skipped paths and the diagnostics, and
`unsupported_dialect_files` counts them. The companion's own summary in
`rust/graph-core/src/stream.rs` is shared with the production core and was not
changed. It still counts them as flagged, but the host does not use it.

In the skipped paths the reason is `dialect`. The count is there for the whole
snapshot and for each language, and is left out where it is zero. Such files only
degrade a graph that would be `ok` without them.

**Compact snapshots.** Readers of schema 1.x refuse a file row that is not six
fields long, and ignore a dictionary string that no row names. The dialect is
such a string, `\u0000dialect:<index of the file's ID>:<dialect>`, in the
dictionary line before the file's row. An older reader loses the dialect and
nothing else.

## Hooks for a dialect's reader

Each dialect registers one line in `SqlDialect::pipeline`, one in
`SqlDialect::rules` and, once it reads its files, one in `SqlDialect::handled`
(all in `lang/data/sql/dialects.rs`). Nothing else needs a condition on the
route: outside the data family every file is `Generic`. The fields of `SqlRules`
from `client` on run only for the file's own dialect, so setting them does not
change undetermined files, even in a dialect whose other rules those run.

| Need | Was | Now |
|---|---|---|
| Whole-file reader, declarations | `BaseRules::routines` with `view.masked`, or a guess to reach `view.src` | `BaseRules::routines` with `view.src`. Push to `declarations` and blank in `masked` what the grammar must not see |
| Whole-file reader, table uses | a patch of `tables::references` | `SqlRules::tables`. Return `TableSites` with `sites`. With `rest: None` the grammar does not run |
| Reader of a part, table uses | the same | `rest: Some(text)`: the grammar reads `text` after `sites`. `routines: true` also opens quoted routine bodies in it |
| Call text | `BaseRules::calls`, called for `Generic` only | `BaseRules::calls`, called for the file's dialect. A `scan` replaces it |
| Scanner for comments and literals | `shared::scan` | `SqlRules::scan` |
| Calls not written `name(` | none | `SqlRules::call_forms` |
| Client commands | part of `BaseRules::inline_data` | `SqlRules::client`, which also runs for calls. `inline_data` still works for declarations and table uses |
| Name splitter | `tables::object` and `table_key` | `SqlRules::name`, which returns the parts as written |
| Folding of one identifier | `tables::identifier` | `SqlRules::fold` |
| Name in a whole declaration | `tables_index::table_key` | `SqlRules::declared_name`, which returns the parts as written |
| Template mask | none | `TEMPLATES` in `lang/data/sql.rs`, a `TemplateRules`. It runs before any dialect reads the text |

All offsets are offsets in the file. A `rest` or a template's `masked` with
another length than its input is ignored. With a `tables` hook the steps for
undetermined files (`inline_data`, the blanking of a dialect's own comments and
SQLite's trigger headers) do not run, so `rest` must be text the grammar can read.

`sql-qualified-names.md` has the signatures and defaults of the hooks for names
and for the linker. Where the two notes differ, that one is newer.

`shared::entity_at` builds a declaration. A table, a view and an index get their
whole text as signature, so that a new column is a changed signature. Where the
grammar reads them the signature also has the comments. Here it has those only if
the reader passes them in, and most readers pass text without comments. So
BigQuery, ClickHouse, Databricks, Db2, DuckDB, Hive, PostgreSQL, Redshift,
Snowflake, SQLite, Teradata and Trino have no comments in these signatures.
Everything else gets its first line, because the text goes on
with a body. A reader that knows where a routine's header ends calls
`shared::sign_header`, so that another return type or parameter is a changed
signature too. A body that starts on the first line stays in it. SQL Server
procedures keep their first line, as on the production route.
Only a function or procedure has parameters. `params` in `link/flows.rs` says so for
all SQL, whether a reader or the grammar declared it. It would otherwise take the `a`
of `CREATE VIEW v AS SELECT f(a)` for one and report a flow into `f`. The same holds
for tables and triggers.

### What each reader sets

The names are those on the branches of this trail on 1 January 2027.

- **SQL Server.** `pipeline` gives `&sqlserver::PIPELINE`. In `sqlserver::RULES`,
  `tables: Some(|src| TableSites { sites: references(src), ..TableSites::default() })`.
- **PostgreSQL and SQLite.** Done, and an example to follow. `pipeline` gives
  their `PIPELINE`, and each `RULES` has `tables: Some(sites)`.
- **MySQL and MariaDB.** `pipeline` gives `&mysql::MYSQL` and `&mysql::MARIADB`,
  `rules` gives `MYSQL_RULES` and `MARIADB_RULES`. No `tables` hook: the grammar
  reads the projected text through `inline_data`.
- **Oracle.** `pipeline` gives `&oracle::PIPELINE`. In `oracle::RULES`,
  `tables: Some(|src| TableSites { sites: table_sites(src), ..TableSites::default() })`.
  `BaseView::src` has the comments that its signatures miss.
- **Cloud warehouses.** `pipeline` gives `warehouse::pipeline` of each dialect.
  Each needs an `SqlRules` of its own, because a hook cannot capture the dialect:
  `tables: Some(|src| TableSites { sites: warehouse::sites(SqlDialect::X, src).unwrap_or_default(), ..TableSites::default() })`.
- **ClickHouse, DuckDB, Db2, Teradata and CockroachDB.** One `SqlRules` each.
  `tables` calls `engines::project` and returns its `sites` and
  `rest: Some(text)`, with `routines: true` for CockroachDB only.
- **Templates.** `TEMPLATES` becomes a `TemplateRules` with `templated::project`,
  `without_tags`, `generated_name`, `template_block` and `relation_name`. The
  `generated` field of its `Projection` has to be visible to `sql.rs`. `project`
  gets no answer to whether the file lies in a dbt project, as in the patch of
  that worker, which passes `false`.

`prepared(src, dialect, in_do_block)` is now `prepare(src, dialect)`. The two
`cfg_attr(..., expect(dead_code))` kinds on the workers' functions and the one on
`BaseView::src` go as soon as something uses them, and the compiler says so.

### Changes to the linker

These are done, and `sql-qualified-names.md` describes them: the owner of a table
use, nested routines, names that are the end of a longer one, and passes for
Oracle's packages and for templates.

## Measurements

Taken on 1 January 2027 over the SQL files of 17 dialects: the vendors' own tests
and samples, sqlfluff's and ANTLR's fixtures, statements cut from grammars and
documentation, and the repositories of the [baseline](sql-dialects-baseline.md).
Expected is the dialect that the source is about. Hidden paths keep the
directories apart and take away their names, so only content and neighbours
decide. Some constructs were found in these files, so this checks for wrong
answers more than for reach.

| | Real paths, before | Real paths, now | Hidden paths, before | Hidden paths, now |
|---|---:|---:|---:|---:|
| Files | 32577 | 32580 | 32805 | 32805 |
| Own evidence: expected, or its family | 13711 | 18216 | 13604 | 17973 |
| Own evidence: another dialect | 225 | 48 | 107 | 28 |
| Neighbours: expected, or its family | | 11378 | | 12596 |
| Neighbours: another dialect | | 0 | | 0 |
| Trial: expected among those that agree | | 412 | | 148 |
| Trial: another dialect | | 4 | | 1 |
| Neighbours' reader rejects the file | | 727 | | 808 |
| From a system without a reader | 230 | 280 | 21 | 97 |
| Undetermined | 18411 | 1515 | 19073 | 1154 |
| With a diagnostic | 12400 | 2581 | 12670 | 2292 |

Each corpus is of one vendor, which favours neighbours. In a repository of many
dialects without named directories they decide less.

Of the 28 wrong on hidden paths, 24 are scripts that were written for the system
they were taken for: MySQL and PostgreSQL migrations in Trino's repository,
T-SQL and Db2 scripts among the tests of Hive's HPL/SQL, test_db's
PostgreSQL version, and Db2's replication scripts for an Oracle server. On real
paths 48 are left. 30 are Trino's migrations again.

Damage is tried on samples of 2,500 of these files with four edits each: a token
deleted or doubled, a keyword misspelled, the end cut off. What counts is an edit
of a file that was clean, that was reported before there were readers, and that is
not reported now.

Five samples with seeds that nobody had looked at (211, 223, 227, 229, 233) have
48,100 edits, of which 180 pass. 142 of these are valid SQL by the dialect's own
grammar or on an installed database, or cut the file between two statements. The
other 38 are not shown to be valid. 10 are in Hive, 8 in Redshift, 7 come from a
trial, and the rest are in Databricks, Snowflake, Oracle, MySQL, DuckDB and a
file that only the generic rules read. Examples that still pass are
`bin bin binary` and `COMMENT` without its text in a column list of Hive, `DISTSTYLE`
missing before `EVEN` in Redshift, `USING` missing before `parquet` in Databricks,
and `INSERT IGNORE IGNORE` in MySQL.

The edits that used to pass and were broken were nearly all read loosely by a
warehouse reader. Few were in a statement that a reader passes over.

## Sources

- **Grammars, read for each phrase.** PostgreSQL `gram.y`, SQLite `parse.y`,
  MySQL and MariaDB `sql_yacc.yy`, CockroachDB `sql.y`, GoogleSQL
  `googlesql.tm`, Trino `SqlBase.g4`, Spark `SqlBaseParser.g4`, Hive's parser
  grammars, DuckDB's grammar files, and the ANTLR grammars for PL/SQL, T-SQL,
  Snowflake, ClickHouse, Databricks, Db2 and Teradata. sqlfluff's dialect files
  covered Redshift and served as a second opinion elsewhere.
- **Extensions.** [GitHub Linguist](https://github.com/github-linguist/linguist/blob/main/lib/linguist/languages.yml)
  and the [Oracle FAQ](https://www.orafaq.com/wiki/File_extensions).
- **Wrapped source.** [Oracle's wrap utility](https://docs.oracle.com/en/database/oracle/oracle-database/26/lnpls/wrapping-pl-sql-source-text-pl-sql-wrapper-utility.html).
- **Platform scripts.** [Spring Boot data initialization](https://docs.spring.io/spring-boot/how-to/data-initialization.html).
- **Test headers.** [Tempto's README](https://github.com/prestodb/tempto#readme), and
  `tempto-configuration.yaml` in Presto's product tests for the connections.
- **Notebooks.** [Databricks export format](https://docs.databricks.com/aws/en/notebooks/notebook-export-import).
- **Redshift.** [CREATE TABLE](https://docs.aws.amazon.com/redshift/latest/dg/r_CREATE_TABLE_NEW.html).
- **Clients.** psql's `command.c`, the MySQL client's `mysql.cc`, the sqlcmd page
  of Microsoft's SQL documentation, IBM's Db2 samples, sqlfluff's BTEQ fixture and
  the scripts of Oracle's sample repositories for SQL*Plus.
- **Db2.** IBM's documentation of `--#SET TERMINATOR` for SPUFI.

Systems that are neither among the 17 nor in `FOREIGN` are not considered. A
construct one of them shares with a listed dialect can be taken for that dialect.
