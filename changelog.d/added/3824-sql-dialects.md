Try experimental support for SQL dialects by setting `ENTIRE_GRAPH_NEXT=data`.
Graph then finds the dialect of each SQL file, records it in the optional
`dialect` field and reads the file by that dialect's own rules: PostgreSQL,
SQLite, SQL Server, MySQL, MariaDB, Oracle, BigQuery, Snowflake, Redshift,
Databricks, Hive, Trino, ClickHouse, DuckDB, Db2, Teradata and CockroachDB. It
also reads dbt and other Jinja templates, and Oracle scripts such as `.pks`,
`.pkb` and `.prc`. Leave the variable unset to read SQL as before.
