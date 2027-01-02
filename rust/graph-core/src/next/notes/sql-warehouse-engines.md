# ClickHouse, DuckDB, Db2, Teradata and CockroachDB

Written for trail 3824, phase 8 part B, and checked against the vendors'
grammars on 1 January 2027. The rules are in
`lang/data/sql/{clickhouse,duckdb,db2,teradata,cockroachdb}.rs`, on top of the
token reader in `sql/engines.rs`. They read a file that detection gives to one
of these dialects, and only where the new core reads SQL.

## Coverage

"Yes" means the rules produce it.

| | Quoting and naming | Tables | Views | Routines | Triggers | Calls |
|---|---|---|---|---|---|---|
| ClickHouse | `` `a` ``, `"a"`; case always matters | Yes, and dictionaries | Yes, and materialized, live and window views | Lambda functions | The engine has none | Functions used in expressions |
| DuckDB | `"a"`, `` `a` ``; case never matters | Yes | Yes | Scalar and table macros | Yes | Macros used in expressions |
| Db2 | `"a"`; bare names fold to upper case | Yes, and nicknames | Yes; an alias leads to its table | Procedures, functions, module routines | Yes | `CALL`, also without parentheses, and functions in expressions |
| Teradata | `"a"`; case never matters | Yes | Yes | Macros, procedures, functions | Yes | `CALL`, `EXEC` and `EXECUTE`, and functions in expressions |
| CockroachDB | `"a"`; bare names fold to lower case | Yes | Yes, and materialized | As PostgreSQL | Yes | As PostgreSQL |

Symbol kinds: a macro, function or procedure is a `function`. A ClickHouse
dictionary and a Db2 nickname are a `table`, because queries read one. A Db2 alias or synonym has no symbol, and a use of it is a use of what it
stands for. A Db2 module module is a `module` and a named
index an `index`. Sequences, types, schemas and roles get no
symbol. A policy gets one in CockroachDB only, as in PostgreSQL.

## How it works

`engines.rs` splits a file into tokens and statements and matches patterns
against them. A `CREATE` it recognizes gets its symbol directly. The shared
grammar then sees only the queries inside it, at their original offsets.
References outside any query, such as a materialized view's target, are in
`Projection::sites`.

Hiding text also hides its errors. So every statement is first checked against
a grammar of its own dialect, in `sql/grammars/*.grammar`. `engines_grammar.rs`
describes the notation and matches it against the tokens. The grammars are our
own text, written after the sources below.

- A statement that passes leaves no error. What the shared grammar cannot read
  of it is hidden, and `Doc::settle` reads its tables from the tokens.
- A statement that fails keeps its symbols and tables, and leaves a `)` at the
  token where it fails. The shared grammar reports that as the syntax error.
- A string, quoted name or comment that never ends leaves the same mark.
- A statement without its semicolon ends where a statement keyword starts a new
  line. The missing semicolon is an error, and both statements are read.

The grammars are strict on purpose. Valid SQL in a form that they do not know
gets a syntax error, and its symbols and tables are still emitted.
[Evidence](#evidence) has the rates.

CockroachDB keeps the PostgreSQL rules. Its own rules hide what PostgreSQL does
not have, and declare a table, view or routine only where the grammar cannot
read it. They run in `RULES.routines`, which the pipeline for undetermined
files does not include. `RULES.references` reads `UPSERT`, index hints and
`AS OF SYSTEM TIME` in quoted bodies, which are opened only then.

The binder takes every `name(` for a call. `engines::only_calls` removes those
that are not, such as `WITH f (a) AS`, `FROM t AS f (a)`, `INDEX f (a)` and
`INSERT INTO f (a)`. Otherwise a function of the same name gets a false caller.

These questions have an answer further on in the file, and would read the rest
of it for each token or statement: where a dollar quote, block, name, clause or
statement ends, and where the next `BEGIN ATOMIC` stands. One pass answers each
of them for the whole file, and every later question is a lookup. In Db2, a
terminator reads the blanks behind it and not the line. The tests count looks at
tokens at two sizes. For dollar quotes and the ends of blocks they also compare
the lookup with a plain search, on all short texts. For names, clauses, the ends
of statements and `BEGIN ATOMIC` there is no such comparison.

## Sources

| Short name | Repository and path | Commit |
|---|---|---|
| CH | ClickHouse/ClickHouse, `src/Parsers` | `5b17b9a22ed3` |
| DD | duckdb/duckdb, `src/parser/peg/grammar/statements` | `cab8beba7750` |
| DB2 | antlr/grammars-v4, `sql/db2/Db2Parser.g4`, `Db2Lexer.g4` | `c529ed0301e2` |
| IBM | IBM/db2-samples | `b6347a3b7fcd` |
| TD | antlr/grammars-v4, `sql/teradata/*.g4` | `c529ed0301e2` |
| CR | cockroachdb/cockroach, `pkg/sql/parser/sql.y`, `docs/generated/sql/bnf` | `11147ab57483` |

The ClickHouse, DuckDB and CockroachDB sources are the vendors' own parsers.
The two ANTLR grammars are written by others from the vendors' manuals. The
Db2 one leaves statements inside a routine as `todo`, and the Teradata one has
no `CREATE TRIGGER`. These come from IBM's samples and Teradata's manual.

The Db2 and Teradata rules for routines, triggers and macros were then compared
with the vendors' own pages.

| Page | Differences found, now fixed |
|---|---|
| Db2 11.5 [CREATE TRIGGER][db2-trigger] | `NO CASCADE` goes with `BEFORE` only |
| Db2 11.5 [CREATE PROCEDURE][db2-procedure] and [CREATE FUNCTION][db2-function] | `RETURNS TABLE` with a row type or an anchor, `ELEMENT OF`, `NO COLLID` |
| Db2 11.5 [compound SQL][db2-compound] | `DECLARE s STATEMENT`, a local `DECLARE PROCEDURE`, cursor values with parameters |
| Teradata 20.00 [CREATE TRIGGER][td-trigger] | No `INSTEAD OF`; a temporal option is allowed |
| Teradata 20.00 [CREATE MACRO][td-macro] and [CREATE JOIN INDEX][td-join] | None |
| Teradata 20.00 [CREATE PROCEDURE][td-procedure] | The SQL data access clause is required. The rules leave it optional, as older procedures omit it |

The Db2 pages for `FOR`, `FETCH`, `DECLARE CURSOR` and `RETURN` could not be
read, so these rest on IBM's samples.

[db2-trigger]: https://www.ibm.com/docs/en/db2/11.5?topic=statements-create-trigger
[db2-procedure]: https://www.ibm.com/docs/en/db2/11.5?topic=statements-create-procedure-sql
[db2-function]: https://www.ibm.com/docs/en/db2/11.5?topic=statements-create-function-sql-scalar-table-row
[db2-compound]: https://www.ibm.com/docs/en/db2/11.5?topic=statements-compound-sql-compiled
[td-macro]: https://docs.teradata.com/r/Enterprise_IntelliFlex_VMware/SQL-Data-Definition-Language-Syntax-and-Examples/Macro-Statements/CREATE-MACRO-and-REPLACE-MACRO/CREATE-MACRO-and-REPLACE-MACRO-Syntax
[td-join]: https://docs.teradata.com/r/Enterprise_IntelliFlex_VMware/SQL-Data-Definition-Language-Syntax-and-Examples/Index-Statements/CREATE-JOIN-INDEX/CREATE-JOIN-INDEX-Syntax
[td-procedure]: https://docs.teradata.com/r/Enterprise_IntelliFlex_VMware/SQL-Data-Definition-Language-Syntax-and-Examples/Procedure-Statements/CREATE-PROCEDURE-and-REPLACE-PROCEDURE-SQL-Form/CREATE-PROCEDURE-and-REPLACE-PROCEDURE-Syntax-SQL-Form

## Statements

Each statement rule of a grammar was tried with one example. A rule counts as
read if the result has no syntax error. One example does not cover every option
of a rule. The counts are from 2d5580f3a. Since then about 110 of the examples,
which only held a placeholder after the keywords, are rejected as incomplete.

| | Rules from | Rules | Read at 5eefd88e1 | Read at 2d5580f3a |
|---|---|---|---|---|
| ClickHouse | `ParserQuery.cpp`, `ParserQueryWithOutput.cpp`, `ParserCreateQuery.cpp` | 68 | 63 | 68 |
| DuckDB | `Statement`, `CreateStatementVariation` | 44 | 39 | 44 |
| Db2 | `sql_schema_statement` and the six other groups of `sql_statement` | 185 | 173 | 185 |
| Teradata | every `*_stat` outside routine bodies, and `CREATE TRIGGER` | 153 | 139 | 153 |
| CockroachDB | `create_stmt`, `alter_stmt`, `drop_stmt`, `preparable_stmt`, `stmt_without_legacy_transaction` | 105 | 81 | 105 |

Statements that neither declare an object with a symbol nor name a table in a
query are hidden: grants, roles, sessions, backups, statistics, and `ALTER` and
`DROP`. A foreign key in `ALTER TABLE` is still a reference.

## Constructs

"Handled" has a unit test, a fixture or a clean vendor test. "Left out" is a
decision. "Gap" is valid SQL that is still read wrongly.

### ClickHouse

| Construct | Source | Status |
|---|---|---|
| Names in `` ` `` or `"`, names that start with a digit | CH `Lexer.cpp`, `ParserIdentifier::parseImpl` | Handled |
| `{name:Identifier}` in place of a name | CH `ParserIdentifier::parseImpl` | Handled. It is dropped from the name. As the whole name it gives no symbol |
| Nested `/* */`, `--`, `//`, `#` before a space or `!`, dollar quotes, backslash escapes, Unicode spaces | CH `Lexer.cpp` | Handled |
| Typographic quotes and the minus sign U+2212 | CH `Lexer.cpp` | Gap, reported |
| `CREATE`, `ATTACH`, `REPLACE TABLE`: cluster, codecs, indexes, projections, TTL, settings, trailing comma, `AS other`, `CLONE AS`, `AS SELECT` | CH `ParserCreateTableQuery` | Handled |
| `CREATE TABLE t EMPTY AS function()` | CH `ParserCreateTableQuery` | Handled |
| `Distributed` and `Buffer` read the table they forward to | CH vendor tests | Handled |
| Plain, materialized, live and window views, `REFRESH`, `TO`, `EMPTY`, `POPULATE` | CH `ParserCreateViewQuery`, `ParserRefreshStrategy` | Handled |
| `CREATE DICTIONARY` with a `CLICKHOUSE(TABLE … DB …)` source | CH `ParserCreateDictionaryQuery`, `ParserDictionary` | Handled |
| `CREATE FUNCTION f AS (x) -> …` | CH `ParserCreateFunctionQuery` | Handled |
| `CREATE FUNCTION … AS () -> *`, and WebAssembly functions | CH `ParserCreateFunctionQuery` | Handled |
| Triggers, procedures | CH has no such rule | Do not exist |
| Queries: `FINAL`, `SAMPLE`, `PREWHERE`, `ARRAY JOIN`, join strictness, `LIMIT BY`, `WITH expr AS name`, `SETTINGS`, `FORMAT` | CH `ParserSelectQuery`, `ParserTablesInSelectQueryElement` | Handled |
| `INSERT` with a query, `FORMAT` or `FUNCTION` | CH `ParserInsertQuery` | Handled |
| `x IN table`, `dictGet('d', …)` and its relatives, `joinGet`, `cluster()` | CH `ParserSelectQuery`, `ParserExpressionWithOptionalArguments` | Handled |
| `merge('db', '^(a\|b)$')` | CH `merge` table function | Handled if the pattern only lists names. Any other pattern needs the list of all tables |
| `remote()` | CH `remote` table function | Left out: the table is on another server |
| `in(x, y)` as a function call | CH `ExpressionListParsers.cpp` | Handled. So `AND IN (1)`, usually a lost operand, is no error |
| A bare expression as a statement | CH setting `implicit_select` | Left out: it would hide errors |
| KQL, LogsQL, PromQL, PRQL | CH setting `dialect` | Left out: other languages |

### DuckDB

| Construct | Source | Status |
|---|---|---|
| Names in `"`, literals as names of tables, views and macros | DD `common.gram`, `create_table.gram`, `create_macro.gram` | Handled |
| `CREATE TABLE`, generated columns, foreign keys, trailing comma (`List(D)`) | DD `create_table.gram`, `common.gram` | Handled |
| `CREATE TABLE` or `VIEW` `AS` a query, `FROM`, `TABLE`, `PIVOT` or `UNPIVOT` | DD `CreateTableAs`, `CreateViewStmt` | Handled |
| Scalar and table macros, overloads, defaults, `RETURNS` | DD `CreateMacroStmt`, `MacroDefinition` | Handled |
| `CREATE TRIGGER`, transition tables, all four body statements | DD `CreateTriggerStmt`, `TriggerBody` | Handled |
| `CREATE INDEX`, also unnamed or `CONCURRENTLY` | DD `CreateIndexStmt` | Handled. Unnamed gives no symbol |
| `FROM` first, `QUALIFY`, samples, `GROUP BY ALL`, `alias: x`, `COLUMNS`, lambdas, comprehensions, `AT (VERSION …)`, `LIMIT n %` | DD `select.gram`, `expression.gram` | Handled |
| `MATCH_RECOGNIZE` | DD `match_recognize.gram` | Handled. The pattern itself is not checked |
| `PIVOT`, `UNPIVOT`, `PIVOT_WIDER`, `PIVOT_LONGER` | DD `PivotStatement` | Handled |
| `INSERT … BY NAME`, `MERGE`, `COPY` | DD `insert.gram`, `merge_into.gram`, `copy.gram` | Handled |
| `$x := …`, `CONNECT`, `UPDATE EXTENSIONS`, external resources | DD `set.gram`, `connect.gram`, `load.gram`, `external_resource.gram` | Handled, hidden |
| `CASE x WHEN 1, 2 THEN` | DD `expression.gram` | Handled |
| `WITH MACRO f(a) AS …` | DD `WithMacroStatement` | Handled, without a symbol |
| A comma at the very end of a `SELECT` list, as in `SELECT 1, 2,;` | DD `List(D)` | Handled. ClickHouse allows it too, in `ParserSelectQuery.cpp` |
| Files read as tables (`FROM 'x.parquet'`) | DD `select.gram` | Left out: no table in the repository. A table read by a literal (`FROM 'orders'`) is missed too |
| `.read` and other shell commands | DuckDB documentation, CLI | Handled, hidden. The file they name is not read |

### Db2

| Construct | Source | Status |
|---|---|---|
| Names in `"`, nested comments | DB2 `DOUBLE_QUOTE_ID`, `SQL_COMMENT` | Handled |
| `--#SET TERMINATOR x` | IBM `clp/temporal_revert.db2`, `perf/db2mon_import.sql` | Handled |
| A terminator given to `db2 -td@` | IBM: 96 command lines in the samples | Handled. Inferred after `END`, alone on a line, or `@` at the end of a line |
| `ECHO`, `CONNECT`, `UPDATE DB CFG` and other command-line statements | IBM `sqlpl/modules.db2`, `admin_scripts` | Handled, hidden |
| `CREATE TABLE`, `LIKE`, `AS`, external, temporary and staging tables | DB2 `create_table_statement`, `create_external_table_statement`, `create_global_temporary_table_statement` | Handled. An external table that is only a file gives no symbol |
| Views, aliases, synonyms, nicknames, modules, indexes | DB2 `create_view_statement`, `create_alias_statement`, `create_nickname_statement`, `create_module_statement`, `create_index_statement` | Handled |
| Procedures and functions in SQL PL, sourced and external | DB2 `create_procedure_statement`, `create_function_statement`; bodies from IBM `sqlpl` | Handled. Code in C or Java is not read |
| Parameters named `from` and `to` | IBM `webservices/soapsample.sql` | Handled |
| `ALTER MODULE … ADD` or `PUBLISH` a routine | DB2 `alter_module_statement` | Handled |
| Triggers, `INSTEAD OF`, several events | DB2 `create_trigger_statement`; several events from IBM's reference | Handled |
| `CALL`, also without parentheses | DB2 `call_statement` | Handled |
| `FETCH FIRST`, isolation, `FINAL TABLE`, `MERGE`, `TRUNCATE` options, cursors | DB2 `fetch_clause`, `isolation_clause`, `data_change_table_reference`, `merge_statement`, `truncate_statement` | Handled |
| XQuery as a statement | IBM `xml/xquery/clp` | Gap, reported |
| Function mappings, index extensions, masks, permissions, methods | DB2 `create_function_mapping_statement` and others | Handled, hidden. They are not routines or tables |
| `!NAME!` placeholders in replication scripts | IBM `repl` | Left out: not SQL until a tool fills them in |

### Teradata

| Construct | Source | Status |
|---|---|---|
| `CREATE MACRO`, `CM`, `REPLACE MACRO`; several statements; optional parameters | TD `create_replace_macro_stat` | Handled. Confirms the earlier reading, except `CM`, which was missing |
| `CREATE` and `REPLACE PROCEDURE` with a compound or a single statement | TD `create_replace_procedure_sql_form_stat`, `procedure_body` | Handled. Confirms the earlier reading |
| SQL, table and external functions | TD `create_replace_function_stat` | Handled. Confirms the earlier reading |
| `CREATE` and `REPLACE TRIGGER`, `ENABLED`, `ORDER n`, `OLD_TABLE`, `NEW_TABLE`, `BEGIN ATOMIC (…) END` | [Teradata DDL manual][td-trigger] | Handled |
| `SEL`, `INS`, `UPD`, `DEL`, `CT`, `CV`, `BT`, `ET` | TD `TeradataSQLDMLParser.g4`, `TeradataSQLDDLParser.g4` | Handled |
| Tables: `SET`, `MULTISET`, `VOLATILE`, trace, queue and foreign tables, options before the columns, `AS … WITH DATA` | TD `create_table_stat`, `create_foreign_table_stat` | Handled |
| `CREATE ERROR TABLE [e] FOR t` | TD `create_error_table_stat` | Handled. Without a name it gives no symbol |
| Secondary, join and hash indexes | TD `create_index_stat`, `create_join_index_stat`, `create_hash_index_stat` | Handled. Join and hash indexes are an `index` and read their tables |
| `LOCKING … FOR …`, `USING (…)` | TD `locking_request_modifier` | Handled |
| `QUALIFY`, `SAMPLE`, `TOP`, `EXPAND ON`, `LOGGING ERRORS`, `UPDATE … FROM` | TD `qualify_clause`, `sample_clause`, `top_n`, `expand_on_clause`, `logging_errors`, `update_with_from_stat` | Handled |
| BTEQ dot commands continued with `-` as the last character of a line | [Teradata BTEQ manual][td-bteq] says a dash continues a command. That it is the last character of the line is from [a third party][bteq-3p] only | Handled. A dash followed by blanks continues nothing |
| BTEQ `*` comments | The manual has "BTEQ comments" without showing their form; the `*` is from [the same third party][bteq-3p] | Handled between statements |
| `[DATABASE]` and `{schema}` placeholders | Teradata/jupyter-demos, Teradata/dbt-teradata | Left out: not SQL until a tool fills them in |

[td-trigger]: https://docs.teradata.com/r/Enterprise_IntelliFlex_VMware/SQL-Data-Definition-Language-Syntax-and-Examples/Triggers-Statements/CREATE-TRIGGER-and-REPLACE-TRIGGER/CREATE-TRIGGER-and-REPLACE-TRIGGER-Syntax
[td-bteq]: https://docs.teradata.com/r/Enterprise_IntelliFlex_Lake_VMware/Basic-Teradata-Query-Reference-20.00/Using-BTEQ/Using-Comments-in-a-BTEQ-Session/Invalid-Comments
[bteq-3p]: https://www.dataengines.in/p/bteq-commands_39.html

### CockroachDB

| Construct | Source | Status |
|---|---|---|
| Inline indexes, families, `USING HASH`, `LOCALITY` | CR `index_def`, `family_def`, `opt_hash_sharded`, `opt_locality` | Handled. Inline indexes give no symbol |
| `REFERENCES t` without columns, `MATCH`, `ON UPDATE value`, `COLLATE`, empty tables, `LIKE … INCLUDING` | CR `col_qualification_elem`, `reference_actions`, `create_table_stmt` | Handled |
| `CREATE TABLE t (a) AS …`, `CREATE VIEW v AS VALUES` or `TABLE t` | CR `create_table_as_stmt`, `create_view_stmt`, `table_clause` | Handled |
| Functions and procedures with a quoted body | CR `create_func_stmt`, `create_proc_stmt` | Handled |
| `BEGIN ATOMIC … END` bodies | CR `routine_body_stmt` | Handled |
| A quoted body that holds another dollar-quoted block | CR `do_stmt` | Handled |
| Triggers, `REFERENCING OLD ROW` | CR `create_trigger_stmt`, `trigger_transition` | Handled |
| `UPSERT`, CTEs that change data | CR `upsert_stmt`, `common_table_expr` | Handled |
| `t@index`, `t@{…}`, `AS OF SYSTEM TIME`, `EXPLAIN` | CR `opt_index_flags`, `as_of_clause`, `explain_stmt` | Handled |
| `[FUNCTION 1074](…)`, `TABLE [ … ]` | CR `special_function`, `table_ref` | Handled |
| `INTERLEAVE IN PARENT` | Not in CR | Handled for files from old releases |

In DuckDB, Db2 and Teradata the rows that a trigger names (`NEW TABLE AS n`) are
not a table. A dialect never reads a table called `_`; that name stands for
something else in the projected text.

In every dialect, SQL built in strings (`EXECUTE IMMEDIATE`) is not read.

## Limits outside these files

- Detection gives no dialect to many files of these engines, see
  [Evidence](#evidence). They read by the generic rules.
- Bare Db2 names may hold an `@`, which `names::Rules` cannot say. `db2.rs` has
  its own `name` hook for it, and a hook cannot mark a name as broken.

## Evidence

The fixtures are in `tools/phase2/families/data/sql-dialects/warehouse-engines-*`.
CockroachDB 26.2.3 loaded its fixture without an error, and the expected
answers come from its catalog. The others were derived by hand and checked
against the sources above; no such engine ran them.

The expected answers are found in all five: 26 for ClickHouse, 24 for DuckDB,
28 for Db2, 31 for Teradata and 22 for CockroachDB. No fixture has a syntax
error.

Vendor test SQL with a syntax error. These files steered the rules, so the
counts are not an estimate for unseen code. They are statements.

| Corpus | Statements | At 5eefd88e1 | At 2d5580f3a | Now |
|---|---|---|---|---|
| ClickHouse stateless tests | 365,656 | 24,457 | 1,888 | 2,047 |
| DuckDB tests | 111,088 | 5,365 | 151 | 3,480 |
| CockroachDB logic tests | 49,664 | 2,224 | 30 | 24 |
| CockroachDB parser tests | 3,215 | 617 | 2 | 9 |
| IBM Db2 samples | 9,458 | 1,159 | 263 | 1,591 |
| Db2 ANTLR examples | 31 | 3 | 2 | 2 |
| Teradata ANTLR examples | 311 | 55 | 0 | 2 |
| Teradata's own repositories | 85 | 20 | 18 | 78 |

The increases are mostly text that is not SQL and used to pass: 3,457 of the
DuckDB statements hold a `{placeholder}` of the test runner, 1,541 of the Db2
ones a `!NAME!` placeholder, and the Teradata ones are templates. Most
ClickHouse ones are in KQL or another query language; about 200 are SQL in rare
forms. Without placeholders, 30
DuckDB and 51 Db2 statements are left, most of them invalid as published.

Statements that the vendors' tests expect to fail, and how many get a syntax
error:

| | Statements | Shared grammar alone | At 2d5580f3a | Now |
|---|---|---|---|---|
| DuckDB | 483 | 271 | 103 | 396 |
| ClickHouse | 324 | 127 | 69 | 203 |
| CockroachDB | 291 | 91 | 36 | 152 |

Of 30 random ones that still pass, this many are well formed and fail for their
meaning, such as an option given twice or a wrong type: DuckDB 12, ClickHouse 8,
CockroachDB 22. The others are malformed in places where the grammars are loose,
such as `SYSTEM`, `GRANT` and lambda parameters in ClickHouse and `SELECT a
filter FROM t` in DuckDB.

Damage. Valid statements from the same sources were damaged in four ways, two
variants each. The table has the share that gets a syntax error, for statements
that the generic pipeline reads: generic, 2d5580f3a, now.

| | Statements | Delete a token | Double a token | Misspell a keyword | Cut off |
|---|---|---|---|---|---|
| ClickHouse | 354 | 77, 35, 82 | 78, 30, 91 | 88, 53, 91 | 86.1, 50.6, 82.3 |
| DuckDB | 499 | 76, 38, 79 | 79, 33, 93 | 84, 59, 86 | 78.3, 53.3, 76.6 |
| Db2 | 299 | 64, 36, 79 | 65, 31, 90 | 75, 48, 85 | 85.0, 47.7, 83.6 |
| Teradata | 53 | 39, 18, 88 | 34, 12, 89 | 45, 25, 76 | 92.5, 15.1, 92.5 |
| CockroachDB | 551 | 67, 38, 86 | 59, 27, 91 | 76, 53, 89 | 86.6, 62.0, 86.9 |

Three cells are below the generic pipeline, by 27, 17 and 10 statements. There
the text that is left is valid in the dialect: `SET flag` and a list that ends
in a comma in ClickHouse, such a list in DuckDB, `WITH DEFAULT`, `REFERENCES t` and
`VOLATILE` in Db2, and files cut between two statements.

Files that did not steer the grammars, as statements with a syntax error when
the grammars first met them, and after the missing forms were added:

| Source | Statements | First | Now |
|---|---|---|---|
| ClickHouse documentation | 101 | 20 | 15, none a whole statement |
| DuckDB documentation | 331 | 1 | 1 |
| sqlfluff, ClickHouse | 1,248 | 102 | 15 |
| sqlfluff, DuckDB | 625 | 12 | 6 |
| sqlfluff, Db2 | 404 | 27 | 1 |
| sqlfluff, Teradata | 136 | 3 | 3 |

A second sample came from directories and repositories that were not opened
before: ClickHouse `tests/performance` and `1_stateful`, DuckDB `benchmark` and
`test/{optimizer,fuzzer,parquet,extension}`, CockroachDB `pkg/ccl/logictestccl`
and `opt/exec/execbuilder`, angoca/log4db2 and db2unit for Db2, and six small
repositories for Teradata. "Left" counts statements that do not hold a
placeholder, shell text or the syntax of a test-only parser extension.

| | Statements | Flagged first | Flagged now | Left now |
|---|---|---|---|---|
| ClickHouse | 13,186 | 116 | 115 | 6: four cut out of shell scripts, two nested over 250 deep |
| DuckDB | 20,181 | 488 | 488 | 1, nested too deep |
| CockroachDB | 6,698 | 0 | 0 | 0 |
| Db2 | 1,604 | 39 | 9 | 3, all invalid as published |
| Teradata | 469 | 14 | 11 | 10: nine invalid as published, one table partitioned by a column with a type |

Files whose text alone does not tell detection their dialect. A folder or file
name that holds the dialect would.

| Corpus | Files | This dialect | None | Another |
|---|---|---|---|---|
| ClickHouse | 16,215 | 9,298 | 6,908 | 9 |
| DuckDB | 7,185 | 405 | 6,733 | 47 |
| CockroachDB | 604 | 226 | 273 | 105, nearly all PostgreSQL |
| Db2 | 627 | 352 | 268 | 7 |
| Teradata | 28 | 22 | 6 | 0 |

Most vendor tests are short, and the forms they hold are not evidence yet:
camel-case functions and types, `numbers(…)` and `SETTINGS x =` in ClickHouse,
`SET x`, `range(…)`, list literals, `ATTACH` and `PRAGMA` in DuckDB, and an
unannounced `@` terminator and `CONNECT TO` in Db2.
