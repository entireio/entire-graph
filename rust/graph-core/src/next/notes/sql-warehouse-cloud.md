# BigQuery, Snowflake, Redshift, Databricks, Hive and Trino

Written on 31 December 2026 and checked against the grammars on 1 January 2027,
for trail 3824, phase 8 part A. The code is in `lang/data/sql/warehouse.rs`, the
folder `warehouse/` and one file per dialect. It reads a file that
[detection](sql-dialect-detection.md) gives one of these dialects, on the data
route only.

## Approach

The shared grammar rejects most of this syntax, and a mask per clause would
never be complete. `warehouse.rs` reads whole statements from tokens instead.
It returns declarations, table sites and the text that can hold calls.
Differences between dialects are data: one `Spec` per file, for quoting,
literals, comments, name folding and the words that can follow `CREATE` or start
a statement.

A statement the reader accepts is blanked. One it gives up on, also inside a
quoted routine body, leaves a byte that no SQL has, so the file always reports
`E_PARSE_ERROR`. The grammar alone would accept some of them in silence. The
symbol a `CREATE` names and the tables read before the mistake are kept.

The reader checks structure. It wants balanced delimiters, a name where one
belongs, an operand for each operator and a query after `AS`. In commands and
options it also wants known words: `warehouse/options.rs` lists them, and which
of them a name can follow. It does not check types, clause order or whether a
clause belongs to the statement, so some invalid SQL still passes.

Functions, procedures and macros are `function`. Row access, RLS and Redshift
masking policies are `policy`. An HPL/SQL package is a `module` and its routines
are `package.name`, as for Oracle. Objects that no existing kind describes have
their own: `task`, `alert`, `scheduled_query`, `stream` and `semantic_view`.
None of them is a trigger on a table or a plain view.

Each declaration carries the names of its parameters, and an empty list if it
has none. Without them the linker takes what stands between the first and last
parenthesis of the signature. `CREATE SCHEDULED QUERY q ... SELECT f(id)` then
had a parameter `id` and a false `DATA_FLOWS` to `f`.

## Sources

Public repositories, read at these commits. Rule names below are from these
files.

| Short name | Repository and commit | File or folder |
|---|---|---|
| googlesql | google/googlesql `0a80a3b9` | `googlesql/parser/googlesql.tm`, `docs/`, `parser/testdata/` |
| snowflake | antlr/grammars-v4 `c529ed03` | `sql/snowflake/*.g4` |
| redshift | awsdocs/amazon-redshift-developer-guide `7fb36045` | `doc_source/`, archived, so newer features are missing |
| postgres | postgres/postgres `8a892d6c` | `src/backend/parser/scan.l` |
| spark | apache/spark `31f8d35c` | `SqlBaseParser.g4`, `SqlBaseLexer.g4`, `docs/` |
| hive | apache/hive `ed3c9d08` | `HiveParser.g` and the files it imports |
| hplsql | apache/hive `ed3c9d08` | `Hplsql.g4` |
| trino | trinodb/trino `b0f50eb6` | `SqlBase.g4`, `docs/` |
| presto | prestodb/presto `69d3154a` | `SqlBase.g4`, `presto-docs/` |
| sqlfluff | sqlfluff/sqlfluff `9ab703b4` | `test/fixtures/dialects/` |

Two sources are weak. Snowflake and Databricks publish no grammar, and their
documentation is not in a public repository. The Snowflake grammar is a
community one. For Databricks the Spark grammar applies, and what Databricks
adds rests on sqlfluff's test files. The Databricks grammar in grammars-v4 is
unfinished, with `TODO` in place of many rules.

googlesql is the parser behind BigQuery, Spanner and others, so it also accepts
syntax that BigQuery does not have.

## Constructs

Each line says where the syntax comes from and its state: **read**, **left
out** with the reason, or **gap**.

### Lexical rules

| Dialect | Construct | Source | State |
|---|---|---|---|
| BigQuery | `--`, `#` and `/* */`, not nested | googlesql `docs/lexical.md`, Comments | read |
| BigQuery | Triple quotes, `r`, `b`, `rb` prefixes, backslash escapes | googlesql `docs/lexical.md`, String and bytes literals | read |
| BigQuery | Backticks around a part or a path, dashes in the first part | googlesql `dashed_path_expression` | read |
| BigQuery | Path parts that start with a digit, such as `a.b.2daysago. 456` | googlesql `testdata/field_access.test` | gap, only with a space in the path |
| BigQuery | Hints `@{a=1}` and `@5` | googlesql `hint` | read and ignored |
| BigQuery | Case of table names | googlesql `docs/lexical.md`, Case sensitivity: depends on the database | treated as significant |
| BigQuery | Macros, `$x` and `DEFINE MACRO` | googlesql `define_macro_statement` | left out, not in BigQuery |
| Snowflake | `--`, `//`, nested `/* */`, `$$...$$`, `"x""y"` | snowflake `LINE_COMMENT_2`, `SQL_COMMENT`, `DBL_DOLLAR`, `DOUBLE_QUOTE_ID` | read |
| Snowflake | Bare names fold to upper case, quoted ones are exact | docs.snowflake.com `sql-reference/identifiers-syntax`: "stored and resolved in uppercase" | read. An account can set `QUOTED_IDENTIFIERS_IGNORE_CASE`, off by default, which a file does not show |
| Snowflake | `JOIN` and `LEFT` as columns | docs.snowflake.com `sql-reference/reserved-keywords`: reserved only in `FROM` | read |
| Redshift | Nested comments, `$tag$`, `E'...'` | postgres `scan.l` `xcstart`, `dolqdelim`, `xestart` | read |
| Redshift | Names fold to lower case, also in quotes | redshift `r_names.md` | read |
| Redshift | `#name` is a temporary table | redshift `r_CREATE_TABLE_NEW.md` | read |
| Spark | Nested comments, `r'...'`, `"..."` as a literal or a name | spark `BRACKETED_COMMENT`, `STRING_LITERAL`, `quotedIdentifierAlternative` | read. In quotes, a name only where a name must stand |
| Spark | Names that start with a digit | spark `IDENTIFIER` | read |
| Spark | `IDENTIFIER('a.b')`, `IDENTIFIER('a').b` | spark `identifierReference`, `simpleUnquotedIdentifier` | read if the text is fixed, otherwise no table |
| Databricks | `-- COMMAND ----------` ends a statement | sqlfluff `databricks/command_terminator.sql` | read |
| Databricks | Cells in another language, `%python` | sqlfluff `databricks/bare_magic_*.sql` | left out. Exported notebooks comment them out with `-- MAGIC` |
| Hive | `--`, nested `/* */`, both quotes, names with a leading digit | hive `LINE_COMMENT`, `QUERY_HINT`, `StringLiteral`, `Identifier` | read |
| Hive | `//` comments in HPL/SQL | hplsql `L_S_COMMENT` | left out, since Hive paths hold `//` |
| Trino | `"x"`, no backslash escapes, comments not nested | trino `QUOTED_IDENTIFIER`, `STRING`, `BRACKETED_COMMENT` | read |
| Trino | Names that start with a digit | trino `digitIdentifier` | read |
| Presto | `@` and `:` inside names | presto `IDENTIFIER` | read |

### Tables, views and other objects

| Dialect | Construct | Source | State |
|---|---|---|---|
| BigQuery | `CREATE TABLE`, also `TEMP`, `EXTERNAL`, `SNAPSHOT`, `LIKE`, `CLONE`, `COPY` | googlesql `create_table_statement`, `create_snapshot_statement`, `create_external_table_statement` | read |
| BigQuery | Views, also `MATERIALIZED`, `APPROX`, `REPLICA OF` | googlesql `create_view_statement` | read |
| BigQuery | Indexes and row access policies, also without a name | googlesql `create_index_statement`, `create_row_access_policy_statement` | read. Without a name there is no symbol |
| BigQuery | `CREATE LIVE TABLE` without columns or query, `DEFINE TABLE` | googlesql `create_live_table_statement`, `define_table_statement` | left out, not in BigQuery |
| BigQuery | Models, schemas, connections, property graphs, sequences, constants | googlesql `create_model_statement`, `create_entity_statement` and others | read, no symbol. Queries in them belong to the file |
| Snowflake | Tables, also dynamic, external, event, hybrid, `LIKE`, `CLONE`, `AS` | snowflake `create_table`, `create_dynamic_table`, `create_event_table`, `create_object_clone` | read |
| Snowflake | `DEFINE` in place of `CREATE` | snowflake `define`, sqlfluff `snowflake/` | read |
| Snowflake | Views, materialized and semantic views, streams | snowflake `create_view`, `create_semantic_view`, `create_stream` | read |
| Snowflake | Tasks and alerts with a statement, block or `CLONE` | snowflake `create_task`, `task_scripting_block`, `create_alert` | read |
| Snowflake | Masking policies, roles, warehouses, stages, integrations | snowflake `create_masking_policy` and others | read, no symbol |
| Redshift | `CREATE TABLE`, `AS`, `LIKE`, `EXTERNAL`, `SELECT INTO` | redshift `r_CREATE_TABLE_NEW.md`, `r_CREATE_TABLE_AS.md`, `r_CREATE_EXTERNAL_TABLE.md`, `r_SELECT_INTO.md` | read |
| Redshift | Views, late binding, materialized | redshift `r_CREATE_VIEW.md`, `materialized-view-create-sql-command.md` | read |
| Redshift | RLS and masking policies, models | redshift `r_CREATE_RLS_POLICY.md`, `r_CREATE_MASKING_POLICY.md`, `r_CREATE_MODEL.md` | read. Policies have symbols |
| Spark | Tables with and without columns, `LIKE`, `REPLACE TABLE` | spark `createTable`, `createTableLike`, `replaceTable` | read |
| Spark | Views, `USING`, metric views with a YAML text | spark `createView`, `createTempViewUsing`, `createMetricView` | read |
| Spark | Streaming tables, flows, `AUTO CDC` | spark `createPipelineDataset`, `createPipelineInsertIntoFlow`, `createFlowAutoCdc` | read. A flow has no symbol |
| Spark | `CREATE MATERIALIZED VIEW v` with no query | spark `createPipelineDataset` | left out. The Spark grammar allows it, but it defines nothing |
| Databricks | `CLONE`, `OR REFRESH`, widgets, `UNSET TAG` | sqlfluff `databricks/` | read |
| Hive | Tables, `LIKE`, `AS`, no columns | hive `createTableStatement` | read |
| Hive | Views and materialized views | hive `createViewStatement`, `createMaterializedViewStatement` | read |
| Hive | Scheduled queries | hive `createScheduledQueryStatement` | read |
| Hive | `CREATE TRIGGER`, pools, mappings | hive `createTriggerStatement`, `resourcePlanDdlStatements` | read, no symbol. They belong to resource plans |
| Trino, Presto | Tables, views, materialized views | trino `createTable`, `createTableAsSelect`, `createView`, `createMaterializedView` | read |
| Presto | `CREATE TYPE`, `CREATE VECTOR INDEX` | presto `createType`, `createVectorIndex` | read. An index has a symbol |
| all | `ALTER`, `DROP` | rules of the same names | read. `REFERENCES`, `SWAP`, `APPEND FROM` and queries in `ALTER` are sites |

None of the six has a table trigger.

### Routines and calls

| Dialect | Construct | Source | State |
|---|---|---|---|
| BigQuery | Functions, table functions, procedures in SQL, JavaScript, Python or remote | googlesql `create_function_statement`, `create_table_function_statement`, `create_procedure_statement` | read |
| BigQuery | A function with neither body nor language | googlesql `create_function_statement` | left out, not in BigQuery |
| BigQuery | Scripts | googlesql `begin_end_block`, `if_statement`, `case_statement`, `while_statement`, `loop_statement`, `for_in_statement` | read |
| BigQuery | Labels spelled `LOOP` or `DO` | googlesql `testdata/loop.test` | gap, rare |
| Snowflake | Functions, procedures, bodies in quotes, `$$` or a bare block | snowflake `create_function`, `create_procedure`, `procedure_definition` | read |
| Snowflake | `WITH p AS PROCEDURE ... CALL p()` | sqlfluff `snowflake/create_procedure_extra.sql` | read |
| Redshift | Functions, procedures, external functions | redshift `r_CREATE_FUNCTION.md`, `r_CREATE_PROCEDURE.md`, `r_CREATE_EXTERNAL_FUNCTION.md` | read |
| Redshift | PL/pgSQL, also `SELECT INTO a FROM t` and `a = 1` | redshift `c_PLpgSQL-structure.md`, `c_PLpgSQL-statements.md` | read |
| Spark | Functions as an expression, a query, a class or Python | spark `createFunction`, `createUserDefinedFunction` | read |
| Spark | Procedures and SQL scripts | spark `createProcedure`, `compoundStatement` | read |
| all | Cursors outside a block | redshift `declare.md`, spark `fetchCursorStatement` | read. Snowflake has cursors only inside a block |
| Spark | `FOR TABLE t DO` | spark `forStatement` | gap, rare |
| Hive | Functions that name a Java class, macros | hive `createFunctionStatement`, `createMacroStatement` | read |
| Hive | HPL/SQL functions, procedures and packages, `IS` with declarations, cursors, handlers, `PRINT` | hplsql `create_function_stmt`, `create_procedure_stmt`, `create_package_stmt`, `create_package_body_stmt`, `declare_handler_item` | read |
| Hive | HPL/SQL statements that are only an expression or a name | hplsql `expr_stmt` | left out. Any text would pass |
| Hive | HPL/SQL `IF` and `WHILE` without `THEN` or `DO`, `.IF`, `TYPE ... IS TABLE OF`, parameters without parentheses, statements without a semicolon | hplsql `if_tsql_stmt`, `if_bteq_stmt`, `declare_stmt_item`, `create_routine_params`, `semicolon_stmt` | read |
| Trino | SQL and Python functions | trino `createFunction`, `controlStatement` | read |
| Trino | `WITH FUNCTION` before a query | trino `rootQuery`, `functionSpecification` | read. The function has no symbol, as only the query can call it |
| Trino | `WITH SESSION` | trino `rootQueryWithSession` | read |
| all | `CALL`, `f()`, `p.f()` | googlesql `call_statement`, snowflake `call`, redshift `r_CALL_procedure.md`, spark `call`, trino `call`, hplsql `call_stmt` | read. HPL/SQL also has `EXEC` and a call as a statement |
| all | SQL built from strings | googlesql `execute_immediate`, snowflake `execute_immediate`, spark `visitExecuteImmediate`, trino `executeImmediate` | left out, as for PostgreSQL. Snowflake's `EXECUTE IMMEDIATE $$` is a block and is read |
| all | `PREPARE` with a statement | redshift `r_PREPARE.md`, hive `prepareStatement`, trino `prepare` | read |

### Queries and writes

| Dialect | Construct | Source | State |
|---|---|---|---|
| BigQuery | Set operations with `FULL OUTER`, `STRICT`, `BY NAME ON`, `CORRESPONDING BY` | googlesql `set_operation_metadata` | read |
| BigQuery | Pipe operators, also `FORK`, `TEE`, `IF`, `INSERT`, `CREATE TABLE` | googlesql `pipe_operator` | read |
| BigQuery | `WITH RECURSIVE` and `RECURSIVE UNION` with `WITH DEPTH` inside a pipe | googlesql `pipe_recursive_union` | read |
| BigQuery | `GRAPH_TABLE(...)` | googlesql `graph_table_query` | read as a whole. Labels are not tables |
| BigQuery | `LOAD DATA`, `CLONE DATA`, `EXPORT DATA` | googlesql `aux_load_data_statement`, `clone_data_statement` | read |
| BigQuery | `INSERT OR UPDATE`, `ON CONFLICT`, `THEN RETURN`, `ASSERT_ROWS_MODIFIED`, nested writes | googlesql `insert_mode`, `insert_source_and_opt_on_conflict` | left out, Spanner or internal |
| Snowflake | `INSERT ALL`, `MERGE`, `COPY INTO`, stages, pipes, time travel | snowflake `insert_multi_table_statement`, `merge_statement`, `copy_into_table`, `object_ref`, `create_pipe` | read |
| Snowflake | `->>` between statements | snowflake `FLOW` | read. `$1` is not a table |
| Snowflake | `DIRECTED` joins, `MATCH_RECOGNIZE`, `ASOF`, `CONNECT BY` | snowflake `join_clause`, `object_ref`, sqlfluff `snowflake/select_directed_join.sql` | read |
| Redshift | `COPY`, `UNLOAD` with the query in its text, `MERGE`, `ALTER TABLE APPEND` | redshift `r_COPY.md`, `r_UNLOAD.md`, `r_MERGE.md`, `r_ALTER_TABLE_APPEND.md` | read |
| Redshift | `MERGE ... REMOVE DUPLICATES` | sqlfluff `redshift/`, newer than the archived guide | read |
| Redshift | Paths into `SUPER`, `AT`, `UNPIVOT` | redshift `query-super.md` | read |
| Spark | `INSERT` forms, several inserts after one `FROM`, `MERGE`, `LOAD DATA` | spark `insertInto`, `multiInsertQuery`, `mergeIntoTable`, `loadData` | read |
| Spark | `TRANSFORM`, `MAP`, `REDUCE` | spark `transformClause` | read. `MAP` must start with a name |
| Spark | Time travel, `t@v5`, `CHANGES`, `WATERMARK`, `NEAREST BY`, `BIN BY` | spark `temporalClause`, `changesClause`, `watermarkClause` | read |
| Spark | Pipe operators, `\|>` and some with one bar | spark `operatorPipeStatement` | read |
| Hive | `FROM ... INSERT`, `LATERAL VIEW`, `UNIQUEJOIN`, `MAP`, `REDUCE` | hive `fromStatement`, `lateralView`, `uniqueJoinSource`, `selectTrfmClause` | read |
| Trino | `MATCH_RECOGNIZE`, patterns in windows, `UNNEST`, table functions | trino `patternRecognition`, `rowPattern`, `tableFunctionCall` | read |
| Trino | Branches, `t @ b` | trino `insertInto`, `delete`, `update`, `merge` | read as `t` |
| Trino | `"t$partitions"` | trino `docs/`, connector pages | read as `t` |
| all | Templates, `{{ }}` and `${x}` outside a name | repositories' own test files | left out. Another part of the trail owns templates |

JavaScript, Python, Java and Scala bodies yield nothing. A temporary table that
a routine creates is local to it.

## Coverage

A script turned each ANTLR grammar into short statements that use every
alternative of every rule at least once. The table counts alternatives whose
statements are all read. Some generated statements mean nothing, such as
`ALTER SCHEMA a SET`, and are refused since commands are checked.

| Grammar | Alternatives | Read |
|---|---:|---:|
| snowflake | 1,789 | 1,618 |
| spark | 1,160 | 1,019 |
| hive, v4 in grammars-v4 | 878 | 851 |
| hplsql | 708 | 355 |
| trino | 628 | 606 |
| presto | 437 | 422 |

Of the 376 hplsql statements left, 338 are an expression or keyword that stands
alone.

The same sources ship SQL of their own. Files with text left to the grammar:

| Dialect | Source | Files | Left | What is left |
|---|---|---:|---:|---|
| BigQuery | googlesql parser tests, valid cases | 3,074 | 331 | Spanner and internal syntax, single expressions |
| BigQuery | googlesql docs | 580 | 27 | Spanner inserts, templates, fragments |
| BigQuery | sqlfluff | 154 | 2 | |
| Snowflake | grammars-v4 and sqlfluff | 370 | 6 | `...` as a body, reserved words as names, misprints |
| Redshift | developer guide | 1,308 | 73 | printed results, misprints, placeholders |
| Redshift | sqlfluff | 96 | 0 | |
| Databricks | spark SQL tests | 25,373 | 30 | strings with half a query, `view` as a view's name, `GAP FILL ... ALIGN TO a + b` |
| Databricks | spark docs, sqlfluff and grammars-v4 | 372 | 21 | printed results, `%` cells |
| Hive | hive query tests | 3,876 | 38 | commands of the test driver, `#` lines |
| Hive | HPL/SQL tests | 137 | 16 | |
| Hive | sqlfluff and grammars-v4 | 77 | 0 | |
| Trino | trino and presto docs | 1,508 | 40 | printed results, placeholders |
| Trino | trino and presto repositories | 800 | 89 | templates, test files with their results |
| Trino | sqlfluff and grammars-v4 | 150 | 3 | misprints, no semicolon between statements |

An empty statement, `;;`, is a mistake in BigQuery alone. Hive's own tests use it,
and PostgreSQL's grammar, which Redshift follows, has it.

To see that mistakes are reported, one token was deleted, doubled, misspelled or
the text cut at one, in files that the generic pipeline reads without a report.
Share of the damaged copies with a report:

| Damage | Copies | Generic | Warehouse |
|---|---:|---:|---:|
| deleted token | 1,328 | 63.1% | 69.4% |
| doubled token | 1,328 | 68.9% | 83.8% |
| misspelled keyword | 1,325 | 87.8% | 93.7% |
| cut at a token | 1,328 | 78.0% | 75.8% |

These numbers come from the real command line with the files in a folder named
for their dialect. A doubled `;` counts as damage there, although only BigQuery
rejects it.

Cut files pass more often because the rest is still valid SQL, such as `COPY`
without its last options. The generic pipeline reported those only as syntax it
does not know. Of 1,627 invalid cases in the googlesql tests, generic reports 490
and this reader 717. About two in five of the others are malformed, such as bad
escapes or `LIMIT 1 LIMIT 1`. The rest break rules of meaning.

Damaged copies caused no panic and kept every offset.

## Limits

A reader that can reach itself counts its depth and gives up at 128 levels, with
a diagnostic for the statement. This covers queries, expressions, types and
blocks, and every statement that holds another: `EXPLAIN`, `PREPARE`,
`CREATE TASK ... AS`, Hive's scheduled queries, `IF a IF b` and handlers, nested
writes, `FLOW AUTO CDC`, chained `AT TIME ZONE`, `COLLATE @a` and `INTERVAL -`.
SQL in a literal goes on from the depth around it. Lists such as
`DECLARE a INT, b INT` have no limit. A statement past the limit is hidden from
the shared grammar, which would spend the time of the whole file on it.

Snowflake's `WITH p AS PROCEDURE () ... CALL p()` needs no limit. What follows
`CALL` is a call and never another `WITH`, so a chain of them fails at its first
link and goes to the shared grammar.

A statement that fails resumes after its first semicolon, so its content is read
again. To keep that in proportion to the text, the reader remembers for the file
and for the SQL in each literal:

- where a block ends from each of its statements, or that it never does,
- where a statement of a block ended,
- which literals it has read,
- which way of reading a token failed, where there is another one: a type or a
  name, an expression or a list, a sum with or without the unit of an interval.

What it remembers must hold wherever it reads the same tokens again. So the
names in scope have no part in the reading. Each temporary table and table
expression goes into `Out::scopes` with its range in the file, and
`Out::only_tables` removes the uses of those names at the end. A temporary table
in a procedure without `END` therefore hides nothing from the procedures after
it. A test reads every script of up to five pieces with and without the memory.

What the limit of depth cut short holds only where at least as many levels are
around it. So each result also has the depth from which on it holds, and the text
is read again where there are fewer levels, such as behind a procedure without
`END`.

After a mistake the reader goes on behind the first semicolon of the statement.
The blocks in it are read again from there, so their limits are not those of the
statement. What stands before that semicolon, such as the first statement of a
block, is not read again, so its limit stays (`Slack::heads`).

What is found out in a literal is kept by its place in the file (`Out::literals`):
its tokens, its tables and all that is remembered there. The text around it only
notes that the literal stands there. So a literal and a statement of a block are
each read at most once for each of the 128 depths, also in a literal within
literals. Without that, each level of literals would multiply the readings. The
parts of an attempt that failed are the exception. They are read again when the
same tokens are read in another way.

A table or symbol found twice at one place counts once. A statement that was too deep in
one block is hidden from the shared grammar when another block reads it again.
Only the reading outside all blocks can leave it there.

Tests count work as visits to tokens: from 24 to 4,000 procedures without `END`
cost between 460 and 730 visits each. Where deep statements have to be read again
it is several times as much. The tests allow 250 visits for each byte, for
procedures with a deep statement or literal in each of them and for two, four and
six levels of literals with such procedures in every level.

## Wiring

Each dialect has a `PIPELINE` and a `RULES` in its own file, and one line each in
`SqlDialect::pipeline`, `rules` and `handled`.

| Hook | Use |
|---|---|
| `BaseRules::routines` | `declarations` reads the whole file, pushes its symbols and blanks what it accepted |
| `SqlRules::tables` | `sites` gives every table use, so the grammar does not run for them |
| `SqlRules::scan` | Comments and literals of the dialect. The shared scan would end a literal at the quote in `'it\'s'`, take `//root/*.txt` in backticks for a comment and miss a `USE` after them |
| `SqlRules::name` | Databricks only: `LIVE.t` is `t` |
| `SqlRules::declared_name` | Snowflake and Databricks: the name in `CREATE TABLE IDENTIFIER('a.b')` |

Names reach the linker as they are written. It folds and compares them, and the
reader folds only to find table expressions in scope. Call text keeps each name
with its quotes at its own offset. Names of tables and declarations are blanked
in it, so that a list of columns does not read as a call.

## Detection

The same 37,875 files of the sources above were read once in a folder named for
their dialect and once in a folder without a meaning. Most hold one statement,
so a repository's own files have more evidence than these.

| Folder | Files with a report | Undetermined | Taken for another dialect |
|---|---:|---:|---:|
| named | 676 | 0 | 0 |
| without a meaning | 12,455 | 33,773 | 182 |

Of the undetermined files 32,770 hold no cue at all. In the others the cues fit
several dialects or contradict each other. An undetermined file gets the shared
rules, which reject most of this syntax.
