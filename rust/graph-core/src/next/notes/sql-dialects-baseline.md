# SQL dialects before the dialect work

Recorded on 31 December 2026 at 891f55f7d, the merge base of trail 3824's first
phase. That phase adds tools and notes only, so the engine is that commit's. The
runs used `mise run build` binaries, the full profile and default workers on an
Apple M5 Max (18 cores, macOS). "Production" has `ENTIRE_GRAPH_NEXT` unset and
"data" sets it to `data`. The [tool README](../../../../../tools/phase2/families/data/README.md#sql-dialects)
explains how to repeat them.

## Main results

- Of 32 probes, only `sqlite` differs between the routes.
- In all 13 repositories, SQL records and diagnostics are identical on both
  routes, by digest. The data family currently gains nothing on this cohort.
- Parse errors affect 40% to 100% of the parsed SQL files. In three
  repositories every such file has one.

## Probes

Relations leave out `DEFINES`. An arrow without a source symbol starts at the
file. The SHA-256 of the complete report is
`94ad786da1b385648223b5f70537b164f0715e923c5999438300ef0809d7de8f`.

| Probe | Symbols | Relations | Parse error |
|---|---|---|---|
| postgresql | 2 tables, view, 3 functions, trigger | function and trigger `CALLS` (exact 0.92), 3 `USES_TYPE` | no |
| sqlite, production | 2 tables. Trigger and view lost | none | yes |
| sqlite, data | 2 tables, trigger, view | 3 `USES_TYPE` | no |
| sqlite-options | 2 tables, view | 1 `USES_TYPE` | yes: `STRICT`, `WITHOUT ROWID` |
| sqlserver | table, 2 procedures | 2 `USES_TYPE`. `EXEC dbo.helper @a` has no call | yes: `EXEC` |
| sqlserver-options | table, procedure | none. The `UPDATE` in the procedure is missing | yes: `IDENTITY` |
| mysql | table, `helper`. `run` lost | file `CALLS` `helper` (exact 0.8), 2 `USES_TYPE`, one from the file | yes: `DELIMITER` |
| mariadb | none | none | yes |
| oracle-package | 2 modules, 4 routines | `shop.run` `CALLS` `shop.helper` in the body (name_only 0.62), 4 `CONTAINS` | no |
| oracle-dml | table, specification (module, 2 routines), unqualified `helper` for the body. Body module and `run` lost | file `CALLS` `shop.helper` (name_only 0.62) and `shop.run` (exact 0.8), 2 `CONTAINS`, 1 `USES_TYPE` | yes |
| oracle-locals | same as oracle-dml | same as oracle-dml | yes |
| oracle-locals-calls | specification (module, 2 routines). Whole body lost | file `CALLS` `shop.helper` and `shop.run` (both exact 0.8), 2 `CONTAINS` | yes |
| oracle-trigger | table. Procedure and trigger lost | none | yes |
| oracle-files | table from the `.sql` file, one `document` each for `.pks` and `.pkb`. `.pls`, `.plsql`, `.prc`, `.fnc` and `.trg` are not indexed | none | no |
| bigquery | view `acme.shop.latest_orders`. Table and function lost | none | yes |
| snowflake | view, procedure. Table, stream and task lost | file `CALLS` `helper` (exact 0.8) | yes |
| redshift | table, view, 2 procedures | `run` `CALLS` `helper` (exact 0.92), `DATA_FLOWS`, 1 `USES_TYPE` | yes |
| databricks | table, function, view | view `CALLS` `doubled` (exact 0.92), 1 `USES_TYPE` | yes |
| hive | 2 tables | 1 `USES_TYPE` from the file | yes |
| trino | table, view, function | 1 `USES_TYPE` (exact 0.95) | yes |
| clickhouse | 2 tables, view. Function lost | 1 `USES_TYPE`. The view's `TO` target is missing | yes |
| duckdb | view. Table and macros lost | none | yes |
| db2 | table. Both procedures lost | none | yes |
| teradata | table. View and macro lost | none | yes |
| cockroachdb | table, index, function | 1 `USES_TYPE` | yes |
| templated | none | none | yes, in all 3 files |

Calls that name a schema. None of these files has a parse error.

| Probe | Call | Defined, in order | Bound to |
|---|---|---|---|
| qualified-other-only | `hr.fn()` | `other.fn` | `other.fn` (exact 0.92) |
| qualified-both | `hr.fn()` | `hr.fn`, `other.fn` | `other.fn` (name_only 0.62) |
| qualified-both-reversed | `hr.fn()` | `other.fn`, `hr.fn` | `hr.fn` (name_only 0.62) |
| qualified-two-files | `hr.fn()` | each in its own file | nothing |
| qualified-two-files-other-only | `hr.fn()` | `other.fn` in another file | `other.fn` (name_only 0.68) |
| qualified-quoted | `"hr.eu".fn()` | `hr.fn` | `hr.fn` (exact 0.92) |
| qualified-quoted-both | `"hr.eu".fn()` | `hr.fn`, `"hr.eu".fn` | `"hr.eu".fn` (name_only 0.62) |

The last definition in the file wins, whatever the call names, so the correct
results above depend on order. The symbol for `"hr.eu".fn` is named `hr.eu.fn`,
which cannot be told apart from a three-part name.

### Validity

These were checked by loading them into an engine:

- **PostgreSQL 18.4:** `postgresql` loads with default settings. So do four
  qualified probes once schemas `hr`, `other` and `"hr.eu"` exist, and `run()`
  then returns the value of the function it names. By design, the other three
  (`qualified-other-only`, `qualified-quoted` and
  `qualified-two-files-other-only`) call a function that is not defined. There
  `CREATE FUNCTION run()` fails by default. With `check_function_bodies = off`
  it succeeds and `run()` fails instead. PostgreSQL never picks the function the
  graph binds to.
- **SQLite 3.54:** both SQLite probes load.
- **CockroachDB 26.2.3:** `cockroachdb` loads in `cockroach demo`.

No local engine was available for the rest. They were written by hand and their
validity is unchecked. That covers SQL Server, MySQL, MariaDB, Oracle, BigQuery
(its `bq` client only submits to the hosted service), Snowflake, Redshift,
Databricks, Hive, Trino, ClickHouse, DuckDB, Db2, Teradata and the templates.

## Differences from the trail's observations

The trail describes main at ed9aa59d. Its probe files were not kept, so these
may come from different inputs. Between that commit and this one the SQL
sources of both engines are unchanged, though shared engine code is not.

- **SQLite.** The data route still reports a parse error for `STRICT` and
  `WITHOUT ROWID`. Production loses a view only when it follows the trigger.
- **Oracle packages.** A package is read only when routine bodies consist of
  calls, `RETURN` and `NULL`. One `UPDATE` collapses it without a local
  variable (`oracle-dml`). With a local variable and no DML, nothing of the
  body remains. Routine headers in a lost body can read as calls from the file,
  such as the one to `shop.run`.
- **Oracle trigger.** A standalone procedure before the trigger is lost too.
- **Oracle files.** `.pks` and `.pkb` also get one `document` symbol.
- **SQL Server.** `UPDATE` in a procedure gives no table relation.
- **BigQuery.** The view is found. The trail found nothing.
- **Qualified names.** With both defined, the binding follows definition order
  as shown above. Across two files the ambiguous call binds to nothing.

The PostgreSQL, MySQL, `EXEC`, templated, unindexed extension and remaining
qualified-name observations were reproduced.

## Repositories

Counts cover SQL files only. The first rate divides parsed files with an error by
parsed files, which leaves out `.pks` and `.pkb`. The second divides by every
tracked file with a SQL extension, indexed or not. Supporting more extensions
can raise it, so compare the clean files as well: those parsed without any
failure.

Index time is the median of four runs, with the first route alternating. Each
run starts with an empty Graph cache. The operating system's file cache was not
cleared. Process memory is the largest single process in those runs. Tree memory
is the highest sampled sum for host and companion over four more runs. It counts
shared pages once per process and can miss a peak. Other work was running on the
machine (load average about 3), so treat small differences as noise. Some are
larger and repeat in every run. The data route takes about a fifth longer on
the First Responder Kit. Production's sampled total is higher in common_schema,
utPLSQL, alexandria, the First Responder Kit and the maintenance solution. Their
cause was not investigated.

| Repository | Route | Indexed/tracked | Parse errors, parsed files | Parse errors, tracked files | Clean | Symbols | Relations | CALLS | Index s | Process MiB | Tree MiB |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mysql/mysql-sys | production | 173/173 | 170/173 (98.3%) | 98.3% | 3 | 136 | 169 | 26 | 0.59 | 64 | 113 |
| mysql/mysql-sys | data | 173/173 | 170/173 (98.3%) | 98.3% | 3 | 136 | 169 | 26 | 0.56 | 66 | 111 |
| shlomi-noach/common_schema | production | 955/955 | 810/955 (84.8%) | 84.8% | 145 | 172 | 285 | 21 | 0.81 | 68 | 265 |
| shlomi-noach/common_schema | data | 955/955 | 810/955 (84.8%) | 84.8% | 145 | 172 | 285 | 21 | 0.74 | 81 | 131 |
| datacharmer/test_db | production | 15/15 | 10/15 (66.7%) | 66.7% | 5 | 92 | 200 | 24 | 1.76 | 251 | 662 |
| datacharmer/test_db | data | 15/15 | 10/15 (66.7%) | 66.7% | 5 | 92 | 200 | 24 | 1.85 | 253 | 659 |
| utPLSQL/utPLSQL | production | 281/529 | 86/91 (94.5%) | 16.3% | 5 | 232 | 254 | 0 | 0.60 | 68 | 218 |
| utPLSQL/utPLSQL | data | 281/529 | 86/91 (94.5%) | 16.3% | 5 | 232 | 254 | 0 | 0.55 | 75 | 121 |
| mortenbra/alexandria-plsql-utils | production | 160/160 | 42/46 (91.3%) | 26.2% | 4 | 121 | 129 | 0 | 0.45 | 59 | 169 |
| mortenbra/alexandria-plsql-utils | data | 160/160 | 42/46 (91.3%) | 26.2% | 4 | 121 | 129 | 0 | 0.41 | 64 | 105 |
| OraOpenSource/Logger | production | 28/29 | 24/24 (100.0%) | 82.8% | 0 | 7 | 7 | 0 | 0.37 | 54 | 67 |
| OraOpenSource/Logger | data | 28/29 | 24/24 (100.0%) | 82.8% | 0 | 7 | 7 | 0 | 0.34 | 54 | 74 |
| pgpartman/pg_partman | production | 242/242 | 97/242 (40.1%) | 40.1% | 145 | 1098 | 4480 | 1423 | 2.29 | 137 | 302 |
| pgpartman/pg_partman | data | 242/242 | 97/242 (40.1%) | 40.1% | 145 | 1098 | 4480 | 1423 | 2.13 | 175 | 310 |
| theory/pgtap | production | 56/56 | 40/56 (71.4%) | 71.4% | 16 | 595 | 1285 | 331 | 0.63 | 78 | 115 |
| theory/pgtap | data | 56/56 | 40/56 (71.4%) | 71.4% | 16 | 595 | 1285 | 331 | 0.61 | 80 | 128 |
| citusdata/citus | production | 1418/1418 | 939/1418 (66.2%) | 66.2% | 479 | 7580 | 12679 | 2291 | 4.75 | 219 | 599 |
| citusdata/citus | data | 1418/1418 | 939/1418 (66.2%) | 66.2% | 479 | 7580 | 12679 | 2291 | 4.35 | 267 | 596 |
| BrentOzarULTD/SQL-Server-First-Responder-Kit | production | 34/34 | 34/34 (100.0%) | 100.0% | 0 | 145 | 160 | 0 | 2.20 | 317 | 572 |
| BrentOzarULTD/SQL-Server-First-Responder-Kit | data | 34/34 | 34/34 (100.0%) | 100.0% | 0 | 145 | 160 | 0 | 2.69 | 294 | 446 |
| olahallengren/sql-server-maintenance-solution | production | 17/17 | 15/17 (88.2%) | 88.2% | 2 | 0 | 0 | 0 | 0.74 | 89 | 293 |
| olahallengren/sql-server-maintenance-solution | data | 17/17 | 15/17 (88.2%) | 88.2% | 2 | 0 | 0 | 0 | 0.71 | 96 | 180 |
| tSQLt-org/tSQLt | production | 281/281 | 279/281 (99.3%) | 99.3% | 2 | 1512 | 2737 | 740 | 1.19 | 147 | 428 |
| tSQLt-org/tSQLt | data | 281/281 | 279/281 (99.3%) | 99.3% | 2 | 1512 | 2737 | 740 | 1.13 | 147 | 463 |
| cal-itp/data-infra | production | 683/683 | 683/683 (100.0%) | 100.0% | 0 | 0 | 0 | 0 | 3.92 | 346 | 1406 |
| cal-itp/data-infra | data | 683/683 | 683/683 (100.0%) | 100.0% | 0 | 0 | 0 | 0 | 3.50 | 346 | 1381 |

All 13 repositories were cloned and measured. utPLSQL tracks 248
files that have no record at all: `.tps`, `.tpb`, `.trg`, `.syn`, `.pck` and
`.pkg`. Logger has one, a `.plb` file. Citus has the most SQL files and pg_partman the most
SQL bytes. The dbt project has the highest peak, over all 1,913 indexed files.
`graph-bench` reports 64 MiB at most for that project because it leaves out the
companion. Its whole-repository symbol and relation counts agree with this run.

The records behind the table are identical on both routes, so each repository
appears once here. The digest covers them in order with their diagnostics.

| Repository | Commit | SQL bytes | Symbols | Relations | Digest |
|---|---|---:|---|---|---|
| mysql/mysql-sys | `a1374ea7cf34` | 698,075 | function 22, table 7, view 107 | CALLS 26, DEFINES 136, SIMILAR_TO 2, USES_TYPE 5 | `9d9782dd96f9` |
| shlomi-noach/common_schema | `72512b328045` | 603,047 | function 3, table 93, view 76 | CALLS 21, DEFINES 172, USES_TYPE 92 | `a167a422eb1a` |
| datacharmer/test_db | `56a76a99ec40` | 3,479,360 | function 17, table 56, view 19 | CALLS 24, DATA_FLOWS 4, DEFINES 92, SIMILAR_TO 1, USES_TYPE 79 | `4d6de0eff05a` |
| utPLSQL/utPLSQL | `b8ed5824475c` | 1,931,638 | document 190, function 21, index 1, module 4, table 16 | CONTAINS 16, DEFINES 232, USES_TYPE 6 | `43ea747f5986` |
| mortenbra/alexandria-plsql-utils | `ada48755255d` | 1,316,939 | document 114, table 6, view 1 | DEFINES 121, USES_TYPE 8 | `bce405c46ded` |
| OraOpenSource/Logger | `600f0c44cd0c` | 158,371 | document 4, function 1, view 2 | DEFINES 7 | `44617a8340d4` |
| pgpartman/pg_partman | `e0a6c384a6c7` | 10,234,074 | function 820, index 45, policy 2, table 225, trigger 1, view 5 | CALLS 1423, CONTAINS 2, DATA_FLOWS 204, DEFINES 1098, SIMILAR_TO 1676, USES_TYPE 77 | `797b9da1dd30` |
| theory/pgtap | `8b2e4800f68b` | 900,832 | function 506, index 12, policy 5, table 65, trigger 2, view 5 | CALLS 331, DEFINES 595, SIMILAR_TO 342, USES_TYPE 17 | `42671fd8b4d7` |
| citusdata/citus | `0f57d478336d` | 8,073,218 | function 1697, index 463, policy 29, table 4855, trigger 117, view 419 | CALLS 2291, DATA_FLOWS 19, DEFINES 7580, SIMILAR_TO 803, USES_TYPE 1986 | `8e1dc6e66edf` |
| BrentOzarULTD/SQL-Server-First-Responder-Kit | `b5f430994bba` | 7,612,222 | function 1, index 15, table 129 | DEFINES 145, USES_TYPE 15 | `975a233d7691` |
| olahallengren/sql-server-maintenance-solution | `5cdb6971fe0e` | 1,596,620 | none | none | `8f92dbe39dd0` |
| tSQLt-org/tSQLt | `4a921d0dacfb` | 1,241,455 | function 1132, index 1, table 371, view 8 | CALLS 740, CONTAINS 60, DATA_FLOWS 4, DEFINES 1512, SIMILAR_TO 248, TESTS 6, USES_TYPE 167 | `fd179249719a` |
| cal-itp/data-infra | `1a088c4e1ae9` | 1,600,255 | none | none | `ddbc54498167` |

Every failure in these files is `E_PARSE_ERROR`. The first error per file points
to these constructs most often:

| Dialect | Constructs |
|---|---|
| MySQL | `CREATE ALGORITHM = ... DEFINER`, `DELIMITER`, `SET @name`, `USE` |
| Oracle | SQL*Plus commands (`set`, `prompt`, `whenever`, `define`), anonymous `declare` blocks |
| PostgreSQL | psql variables (`:name`), `INCLUDING ALL`, bare `ROLLBACK`, C preprocessor `#include` in Citus's extension sources |
| SQL Server | `SET ANSI_NULLS`, `IF OBJECT_ID`, `EXEC` |
| dbt | `{{ config }}`, `{{ ref }}`, `{% macro %}`. Only one of the 683 files holds no template tag |
