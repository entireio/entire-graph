# Phase 1 integration notes

Each lane maintains its own handoff. Put assumptions other stages rely on here
before changing an interface.

| Lane | Shared contract |
|---|---|
| [Extraction](extraction.md) | Source trees, scopes, call sites and projection ownership |
| [Source views](views.md) | Header contexts, recovery and source positions |
| [Linking](linking.md) | Shared indexes, member lookup and ordered resolution |
| [Integration](integration.md) | Registration, route selection and fixture replay |

All lanes use the same [family registry](../../../../../internal/identity/families.txt).
The [build script](../../../build.rs) discovers optional stage files in each
family folder. It generates dispatch for call sites, binding, members, type
signatures and symbol rules. Keep defaults in the consuming stage and
overrides under the family that owns them.

The [SQL dialect baseline](sql-dialects-baseline.md) records what both routes
report for each dialect before the family gains dialect support.

## SQL dialects

[Detection](sql-dialect-detection.md) finds the dialect of a file, and
[qualified names](sql-qualified-names.md) says how its names bind. Each reader
has a note that lists what it reads, leaves out and misses:

| Files | Note |
|---|---|
| PostgreSQL, SQLite | [sql-postgresql-sqlite.md](sql-postgresql-sqlite.md) |
| SQL Server | [sql-sqlserver.md](sql-sqlserver.md) |
| MySQL, MariaDB | [sql-mysql.md](sql-mysql.md) |
| Oracle, with PL/SQL and SQL\*Plus | [sql-oracle.md](sql-oracle.md) |
| BigQuery, Snowflake, Redshift, Databricks, Hive, Trino | [sql-warehouse-cloud.md](sql-warehouse-cloud.md) |
| ClickHouse, DuckDB, Db2, Teradata, CockroachDB | [sql-warehouse-engines.md](sql-warehouse-engines.md) |
| dbt and other Jinja templates, in any dialect | [sql-templated.md](sql-templated.md) |

The [ledger](differences.md#sql-dialects) compares each dialect with the
production route and lists the open regressions and the known limits.
