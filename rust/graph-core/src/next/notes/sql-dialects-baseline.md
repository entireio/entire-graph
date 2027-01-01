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
- Parse errors affect 40% to 100% of the files read as SQL. In three
  repositories every such file has one.

## Probes

Relations leave out `DEFINES`. An arrow without a source symbol starts at the
file. The SHA-256 of the complete report is
`a3ca3b950c2992df4f6d88a01d2a54b9281bc3971b368a544a9fbb00e960e052`.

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
| oracle-dml | table, unqualified `helper`. Package and `run` lost | file `CALLS` `helper` (exact 0.8), 1 `USES_TYPE` | yes |
| oracle-locals | same as oracle-dml | same as oracle-dml | yes |
| oracle-locals-calls | none | none | yes |
| oracle-trigger | table. Procedure and trigger lost | none | yes |
| oracle-files | one `document` each for `.pks` and `.pkb`. `.pls`, `.plsql`, `.prc`, `.fnc` and `.trg` are not indexed | none | no |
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

PostgreSQL 18.4 accepted the PostgreSQL and qualified probes (the latter with
their schemas created first). It rejected the call at run time in both
probes where only another schema's function exists, and called the named one
elsewhere. SQLite 3.54 accepted both SQLite probes. No engine was available for the
other dialects, so those probes were written by hand and their validity is
unchecked.

## Differences from the trail's observations

The trail describes main at ed9aa59d. Its probe files were not kept, so these
may come from different inputs. Between that commit and this one the SQL
sources of both engines are unchanged, though shared engine code is not.

- **SQLite.** The data route still reports a parse error for `STRICT` and
  `WITHOUT ROWID`. Production loses a view only when it follows the trigger.
- **Oracle packages.** A package is read only when routine bodies consist of
  calls, `RETURN` and `NULL`. One `UPDATE` collapses it without a local
  variable (`oracle-dml`). With a local variable and no DML, nothing remains.
- **Oracle trigger.** A standalone procedure before the trigger is lost too.
- **Oracle files.** `.pks` and `.pkb` also get one `document` symbol.
- **SQL Server.** `UPDATE` in a procedure gives no table relation.
- **BigQuery.** The view is found. The trail found nothing.
- **Qualified names.** With both defined, the binding follows definition order
  as shown above. Across two files the ambiguous call binds to nothing.

The PostgreSQL, MySQL, `EXEC`, templated, unindexed extension and remaining
qualified-name observations were reproduced.

## Repositories

Counts cover SQL files only. The parse error rate is over files read as SQL, so
it excludes `.pks` and `.pkb`. Index time is the median of three runs with an
empty cache. Process memory is the largest single process in those runs.
Tree memory is the highest of three sampled totals for host and companion. It
varies by more than half between runs on small repositories. Other work
was running on the machine (load average 4 to 6), so treat small time and
memory differences as noise.

| Repository | Route | SQL files (indexed/tracked) | Parse errors | Symbols | Relations | CALLS | Index s | Process MiB | Tree MiB |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| mysql/mysql-sys | production | 173/173 | 170/173 (98.3%) | 136 | 169 | 26 | 0.65 | 65 | 99 |
| mysql/mysql-sys | data | 173/173 | 170/173 (98.3%) | 136 | 169 | 26 | 0.63 | 67 | 101 |
| shlomi-noach/common_schema | production | 955/955 | 810/955 (84.8%) | 172 | 285 | 21 | 0.86 | 68 | 269 |
| shlomi-noach/common_schema | data | 955/955 | 810/955 (84.8%) | 172 | 285 | 21 | 0.80 | 80 | 140 |
| datacharmer/test_db | production | 15/15 | 10/15 (66.7%) | 92 | 200 | 24 | 1.84 | 250 | 674 |
| datacharmer/test_db | data | 15/15 | 10/15 (66.7%) | 92 | 200 | 24 | 1.92 | 252 | 638 |
| utPLSQL/utPLSQL | production | 281/507 | 86/91 (94.5%) | 232 | 254 | 0 | 0.64 | 68 | 210 |
| utPLSQL/utPLSQL | data | 281/507 | 86/91 (94.5%) | 232 | 254 | 0 | 0.59 | 74 | 117 |
| mortenbra/alexandria-plsql-utils | production | 160/160 | 42/46 (91.3%) | 121 | 129 | 0 | 0.49 | 59 | 167 |
| mortenbra/alexandria-plsql-utils | data | 160/160 | 42/46 (91.3%) | 121 | 129 | 0 | 0.45 | 64 | 99 |
| OraOpenSource/Logger | production | 28/28 | 24/24 (100.0%) | 7 | 7 | 0 | 0.40 | 55 | 64 |
| OraOpenSource/Logger | data | 28/28 | 24/24 (100.0%) | 7 | 7 | 0 | 0.37 | 53 | 77 |
| pgpartman/pg_partman | production | 242/242 | 97/242 (40.1%) | 1098 | 4480 | 1423 | 2.44 | 137 | 303 |
| pgpartman/pg_partman | data | 242/242 | 97/242 (40.1%) | 1098 | 4480 | 1423 | 2.25 | 173 | 363 |
| theory/pgtap | production | 56/56 | 40/56 (71.4%) | 595 | 1285 | 331 | 0.71 | 77 | 206 |
| theory/pgtap | data | 56/56 | 40/56 (71.4%) | 595 | 1285 | 331 | 0.67 | 83 | 130 |
| citusdata/citus | production | 1418/1418 | 939/1418 (66.2%) | 7580 | 12679 | 2291 | 5.08 | 216 | 601 |
| citusdata/citus | data | 1418/1418 | 939/1418 (66.2%) | 7580 | 12679 | 2291 | 4.57 | 266 | 606 |
| BrentOzarULTD/SQL-Server-First-Responder-Kit | production | 34/34 | 34/34 (100.0%) | 145 | 160 | 0 | 2.42 | 318 | 579 |
| BrentOzarULTD/SQL-Server-First-Responder-Kit | data | 34/34 | 34/34 (100.0%) | 145 | 160 | 0 | 2.87 | 289 | 437 |
| olahallengren/sql-server-maintenance-solution | production | 17/17 | 15/17 (88.2%) | 0 | 0 | 0 | 0.82 | 89 | 278 |
| olahallengren/sql-server-maintenance-solution | data | 17/17 | 15/17 (88.2%) | 0 | 0 | 0 | 0.79 | 96 | 179 |
| tSQLt-org/tSQLt | production | 281/281 | 279/281 (99.3%) | 1512 | 2737 | 740 | 1.26 | 147 | 457 |
| tSQLt-org/tSQLt | data | 281/281 | 279/281 (99.3%) | 1512 | 2737 | 740 | 1.19 | 147 | 430 |
| cal-itp/data-infra | production | 683/683 | 683/683 (100.0%) | 0 | 0 | 0 | 4.05 | 346 | 1406 |
| cal-itp/data-infra | data | 683/683 | 683/683 (100.0%) | 0 | 0 | 0 | 3.69 | 346 | 1389 |

All 13 repositories were cloned and measured. utPLSQL tracks 226 `.tps`, `.tpb`
and `.trg` files that have no record at all. Citus has the most SQL files and pg_partman the most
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
