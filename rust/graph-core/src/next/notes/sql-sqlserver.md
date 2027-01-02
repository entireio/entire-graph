# SQL Server (T-SQL) in the new core

Code in `lang/data/sql/`: `sqlserver.rs` (pipeline and entry points),
`sqlserver_reader.rs` (lexer, batches, modules, names), `sqlserver.peg` (the
statements as a grammar), `sqlserver_grammar.rs` (its compiler and matcher) and
`sqlserver_words.txt` (the words that statements use, `!` marks reserved ones).

## Sources

| Key | Repository and commit | Used |
|---|---|---|
| S | microsoft/SqlScriptDOM `7ab66e52a` | `SqlScriptDom/Parser/TSql/TSql170.g`, Microsoft's parser. `SF` is `TSqlFabricDW.g` |
| A | antlr/grammars-v4 `c529ed030` | `sql/tsql/TSqlParser.g4`. `AL` is `TSqlLexer.g4` |
| D | MicrosoftDocs/sql-docs `57927aae8` | Pages of `docs/t-sql`, without the ending `-transact-sql` |

Their examples and tests, with microsoft/sql-server-samples `7f0630c53`, were
the development corpus: 5,619 scripts and code blocks. No file from it is in
this repository. No SQL Server was available, so no fixture was loaded into one.

## Design

`SqlDialect::SqlServer` has its own pipeline and base. The rules that an
undetermined file gets (`RULES`) are unchanged.

- The base withholds the text from the grammar, which has no brackets or `GO`.
- `RULES.scan` blanks comments and literals with the same lexer, so the steps
  that all dialects share do not take the quote in `[it's]` for a literal.
- The reader lexes the file and splits it into batches, modules and statements.
  T-SQL needs no `;`, so often there is no spare byte in which to project one.
  Symbols, table references and calls come from the tokens.
- Each statement must match `sqlserver.peg`, which follows the rules of S and
  the syntax blocks of D. The match also gives the end of the statement. Where
  none matches, the file gets an error and reading goes on at the next word that
  starts a statement.
- The matcher keeps its stack on the heap, so nested parentheses have no limit.
  Most rules look ahead by a few tokens. `special` does not: it reads the
  argument of `TRIM` twice, so nested calls take exponential time until the
  budget of the matcher ends and the file gets an error. That is a known gap.
- Rare statements take options of the form `WORD = value`, where the word has to
  be in `sqlserver_words.txt`. An option that a new version adds needs a line
  there. The list joins the keywords of S and D. A word is reserved when D
  `reserved-keywords-transact-sql` lists it and S has a token for it.
- The reader tracks blocks: `BEGIN`, `TRY` and `IF` need a statement, `TRY` needs
  its `CATCH`, and `ELSE` its `IF`.
- The masked file is blank, with `)` at the start of each error. The parse error
  therefore has the right line.

After a parse error the reader goes on, and keeps what it reads before and after
it. Some mistakes still change or lose a symbol or relation:

- A batch that starts with a misspelled keyword is an error: `SELCT 1` calls no
  procedure `SELCT`.
- A template parameter in place of a name is no name.
- The rest of a damaged query in a view is read as a query, so it calls no
  procedure and writes nothing. Most statements with a mistake of their own end
  the view and belong to the file. Some stay in the view, and their writes and
  calls are lost: one in the middle of a line that does not name its table in the
  usual form, such as `DELETE dbo.t OUTPUT , 1`, and one whose keyword a word such as
  `AS` or `WHERE` follows.
- A keyword in place of a column or table can be taken for a statement if it
  begins a line: `DELETE FROM dbo.t` there is a write by the file, even if a comma
  is missing before it.
- A function whose last `END` is missing ends at the first statement that it
  cannot hold, unless a block that is open there is closed later. What follows
  belongs to the file. Without such a statement, all up to the next module
  belongs to the function.

Without `GO`, tables and indexes after a procedure or trigger count as a part of
its body. That is valid T-SQL, so there is no error and they are no symbols.

## Constructs

Status: `yes` handled from the start, `new` handled since the sources were
read, `out` left out on purpose, `gap` known and open.

### Lexical

| Status | Construct | Source |
|---|---|---|
| yes | `[a]]b]`, `"a""b"` | AL `SQUARE_BRACKET_ID`, D `database-identifiers` |
| yes | `'it''s'`, `N'...'` | AL `STRING` |
| yes | Nested `/* */`, `--` | D `slash-star-comment`, `comment` |
| yes | `@v`, `@@v`, `#t`, `##t`, `$action` | AL `LOCAL_ID`, `TEMP_ID`, `DOLLAR_ACTION` |
| yes | `0x1F`, `1e5`, `$1.5` | AL `BINARY`, `REAL`, D `constants` |
| new | `.5` | AL `DEC_DOT_DEC` |
| new | Unicode spaces, such as U+00A0 and U+200B | S `WS_CHAR_WO_NEWLINE` |
| new | Backslash and line break inside a literal or a binary constant | D `sql-server-utilities-statements-backslash` |
| new | `\|\|`, `\|\|=` | D `string-concatenation-pipes`, `compound-assignment-pipes` |
| new | `{fn f()}` and nested `{ }` | S `odbcFunctionCall` |
| out | `"text"` as a literal after `SET QUOTED_IDENTIFIER OFF`. `ON` is the default | D `set-quoted-identifier` |

### Batches and client commands

| Status | Construct | Source |
|---|---|---|
| yes | `GO [count]` alone on a line, with a comment. Known gap: `GO -- /*` opens a block comment | D `sql-server-utilities-statements-go`, A `go_statement` |
| yes | `GO;`. An error, as the page says. It still separates, so that what follows is read | D `sql-server-utilities-statements-go` |
| yes | `:r`, `:setvar`, `!!` at the start of a line, `$(name)` | D `sqlcmd-utility`, `sqlcmd-use-scripting-variables` |
| yes | A procedure name alone as the first statement of a batch | D `execute`, A `execute_body_batch` |
| yes | Statements without `;` | D `transact-sql-syntax-conventions` |
| out | The file that `:r` includes | D `sqlcmd-commands` |

### Modules

| Status | Construct | Source |
|---|---|---|
| yes | `CREATE [OR ALTER]`, `ALTER` `PROC[EDURE]`, `name;number`, parameters with and without parentheses, `OUT`, `OUTPUT`, `READONLY`, `VARYING`, `FOR REPLICATION` | S `createProcedureStatement`, A `create_or_alter_procedure` |
| yes | Scalar functions | A `func_body_returns_scalar` |
| yes | Inline table functions | A `func_body_returns_select` |
| yes | Multi-statement table functions | A `func_body_returns_table` |
| yes | `EXTERNAL NAME` bodies | A `as_external_name` |
| new | `AS EXTERNAL FUNCTION`, without `RETURNS` | SF `createExternalFunctionStatement` |
| yes | `BEGIN ATOMIC WITH (...)` | D `create-procedure` |
| yes | Views with columns, options and `WITH CHECK OPTION` | S `createViewStatement`, A `create_view` |
| new | `CREATE MATERIALIZED VIEW` | S `createMaterializedViewStatement` |
| yes | DML triggers on a table or view | S `createTriggerStatement`, A `create_or_alter_dml_trigger` |
| yes | DDL and logon triggers, without a table | A `create_or_alter_ddl_trigger` |
| yes | `DROP`, `ENABLE`, `DISABLE`. No symbol | A `drop_trigger`, `enable_trigger`, `disable_trigger` |

### Control flow

| Status | Construct | Source |
|---|---|---|
| yes | `BEGIN`/`END`, `IF`/`ELSE`, `WHILE`, `BREAK`, `CONTINUE`, `RETURN` | A `cfl_statement` |
| yes | `TRY`/`CATCH`, `THROW`, `RAISERROR` | A `try_catch_statement`, `throw_statement` |
| yes | Labels and `GOTO` | S `labelStatement`, A `goto_statement` |
| yes | Cursors, transactions, `DECLARE`, `SET`, `WAITFOR` | A `cursor_statement`, `transaction_statement`, `declare_statement` |
| yes | Service Broker conversations | A `conversation_statement`, `message_statement` |
| new | Statement words as names: `SELECT receive`, `AS throw` | S `identifierStatements` |

### Reads

| Status | Construct | Source |
|---|---|---|
| yes | `FROM` lists, joins, `APPLY`, hints with and without `WITH`, `FOR SYSTEM_TIME`, `TABLESAMPLE`, `PIVOT` | S `selectTableReferenceElement`, A `table_source_item` |
| new | `INNER LOCAL HASH JOIN`, `REDUCE`, `REPLICATE`, `REDISTRIBUTE` | D `hints-transact-sql-join` |
| new | `FROM t SELECT a` | D `from-select` |
| new | Parenthesized queries as statements and operands, `EXCEPT ALL` | S `queryExpression` |
| yes | Common table expressions, which hide tables | S `withCommonTableExpressionsAndXmlNamespaces` |
| new | `WITH XMLNAMESPACES`, `CHANGE_TRACKING_CONTEXT`, nested ones | D `with-common-table-expression`, `nested-common-table-expression` |
| yes | `OPENXML`, `OPENJSON`, `.nodes()`. Not tables | A `open_xml`, `open_json`, `nodes_method` |
| new | A query as an argument, `OPENJSON((SELECT ...))` | S `expression` |
| new | `LAG(a) IGNORE NULLS`, `WINDOW`, `QUALIFY` | D `lag`, `select-window`, `select-qualify-clause` |
| new | `GROUPING SETS (ROLLUP (a), ())` | S `groupingSetItem` |
| new | `IS [NOT] DISTINCT FROM`, whose `FROM` names no table | D `is-distinct-from` |
| new | `FETCH APPROXIMATE`, `TOP (n) WITH APPROXIMATE` | D `vector-search` |
| yes | `USING` of `MERGE`, reads in `IF`, `WHILE`, `SET`, `RETURN` | A `merge_statement`, `if_statement` |
| new | `CREATE TABLE ... AS SELECT`, also into a temporary table | S `ctasCreateTableStatement` |
| out | `OPENQUERY`, `OPENROWSET`, `OPENDATASOURCE` and four-part names. Not objects of this database | A `rowset_function`, S `schemaObjectFourPartName` |

### Writes

| Status | Construct | Source |
|---|---|---|
| yes | `INSERT` from `VALUES`, a query, `EXEC` or `DEFAULT VALUES` | S `insertStatement` |
| yes | `UPDATE` and `DELETE`, also through `TOP` or an alias from the `FROM` clause of the statement itself. An alias in a subquery means nothing outside it, and the target of `INSERT` and `MERGE` is never an alias | S `updateStatement`, `deleteStatement`, D `update`, `delete` |
| gap | A write through a common table expression, `WITH c AS (SELECT a FROM t) DELETE FROM c`, is only a read of `t` | D `with-common-table-expression` |
| yes | `MERGE`, `OUTPUT INTO`, `SELECT INTO`, `TRUNCATE TABLE` | S `mergeStatement`, `truncateTableStatement` |
| new | `INSERT DEFAULT VALUES` in `MERGE`, a CTE before `MERGE` | D `merge` |
| new | `BULK INSERT`, `INSERT BULK`, `COPY INTO` | S `bulkInsertStatement`, `insertBulkStatement`, `copyStatement` |

### Calls

| Status | Construct | Source |
|---|---|---|
| yes | `EXEC[UTE] [@rc =] name` | S `executeStatement`, `execProc` |
| new | `EXEC name;2`, one call with the name | D `execute` |
| yes | `schema.f(...)`. A scalar function needs its schema | D `create-function` |
| yes | `f(...)` after `FROM`, `JOIN` or `APPLY` | A `table_source_item` |
| out | `EXEC (@sql)`, `EXEC @name`, `sp_executesql`. The text is known only when it runs | A `execute_body`, D `execute` |

### Schema objects

| Status | Construct | Source |
|---|---|---|
| yes | `CREATE TABLE`: identity, computed columns, constraints, inline indexes, temporal, graph, memory-optimized | S `createTableStatement`, D `create-table`, `create-table-sql-graph` |
| yes | `CREATE EXTERNAL TABLE` | D `create-external-table` |
| yes | `REFERENCES` in `CREATE` and `ALTER TABLE` | S `foreignKeyTableConstraint`, `foreignKeyColumnConstraint` |
| yes | Rowstore, columnstore, XML, spatial, JSON and vector indexes with a name | A `create_index`, `create_columnstore_index`, D `create-json-index`, `create-vector-index` |
| new | Selective XML indexes `WITH XMLNAMESPACES` | D `create-selective-xml-index` |
| out | `TYPE`, `SEQUENCE`, `SCHEMA`, `SYNONYM`. No symbol, as for PostgreSQL. A reference through a synonym stays unresolved | A `create_type`, `create_sequence`, `create_synonym` |
| out | The other statements of `ddl_clause`, `backup_statement`, `dbcc_clause`, and `CREATE AGGREGATE`, `RULE`, `DEFAULT`. Checked, but they name nothing that the graph has | A `ddl_clause`, `backup_statement`, `dbcc_clause`, D `create-aggregate` |
| new | `ADD [COUNTER] SIGNATURE`, `ADD SENSITIVITY CLASSIFICATION`, `RENAME`, `LOCK TABLE`. Checked only | S `addStatements`, `renameEntityStatement`, A `lock_table` |
| new | Words of other statements inside one: security policy `AFTER INSERT`, `MERGE RANGE`, `START UPDATE POPULATION` | D `create-security-policy`, `alter-partition-function`, `alter-fulltext-index` |
| new | Tables and views inside `CREATE SCHEMA s` belong to `s`, and so do names without a schema there | S `createSchemaElementList`, D `create-schema` |

### Remaining

| Status | Construct | Source |
|---|---|---|
| new | `FROM t (1)`, the index hint without `WITH` of old versions | S `oldForceIndex` |
| new | A table function named `MATCH` | S `selectTableReferenceElement` |
| new | `SET OFFSETS SELECT, FROM ON` | D `set-offsets` |
| new | Clauses that name no table, such as `OVER (...)` and `CAST(...)`, are checked and read | S `overClause`, `castCall` |
| out | `FROM: t`. An error: the rule has no colon. The lexer of old versions took `FROM:` for a label | S `fromClause` |
| out | `<name, type, value>` in templates. An error, and no name. What surrounds it is read | D `create-procedure` |

## Symbols

Tables, views, triggers and indexes keep their kinds. Procedures and functions
are `function`. This is what PostgreSQL files yield.

- `ALTER` of a module declares it unless the file also creates it. Scripts often
  create a stub in a string and then alter it.
- Temporary tables, table variables, `inserted`, `deleted` and common table
  expressions are neither symbols nor references.
- A table created inside a module is not a symbol. It exists only when that
  runs.
- A module ends with its batch. Without `GO` it ends at the next module, which
  SQL Server would reject: these must be first in their batch (D `create-view`).
- Without `GO`, a view or function also ends where nothing more can belong to it.
  That is an error. What follows is read as a part of the script, so a table
  there is a symbol.
  - A view is one query (S `viewStatementBody`), and so is an inline function.
    It ends at the semicolon after the query, or where another statement
    begins: a complete one, or one with a mistake whose first words have no other
    meaning, such as `CREATE TABLE` or `UPDATE t SET`. That holds even if the
    query breaks off after a comma or `WHERE`. After the `FROM` of the query, a
    keyword at the start of a line is enough, unless the query goes on after it.
    In a damaged query, a column `open` stays a part of the view. So does a
    second query without a semicolon before it, except `SELECT INTO`.
  - A function with a block ends at the `END` that closes it. `CASE` and inner
    blocks have their own. If a `BEGIN` is missing, an `END` too many closes the
    function, provided that `RETURN` precedes it outside of any block: that has
    to be the last statement of a function. A body that has closed after `RETURN`
    is complete. It goes on to a later `END` only if `RETURN` is right before
    that one too and a function can hold all in between.
  - S accepts any `statement` in a function. D `create-function` lists the valid
    ones, and those that define or administer objects are not among them
    (`NOT_IN_FUNCTION` in `sqlserver_reader.rs`), such as `CREATE`, `DROP`,
    `TRUNCATE` and `GRANT`. They are errors where they stand, but the function
    goes on if a block that is open there is closed later. SQL Server also rejects
    `PRINT`, `TRY` and changes of tables there. These get no error here.
  - A module with an `EXTERNAL NAME` has no body, so it ends at once.
- The shared linker binds names, as `sql-qualified-names.md` describes: without
  case, with `dbo` as the default schema, and by the end of a longer name. So
  `other.dbo.t` reaches `dbo.t`, whatever database `USE` selects.

## Measured

Scripts with a parse error: 623 of 5,619. Of these, 349 are templates with
`<name, type, value>` in place of names, 96 are fragments that Microsoft's tests
call invalid, and 7 use `GO;`. The rest are fragments of the documentation, text
with `<placeholders>`, tests that are meant to fail, and mistakes such as a
missing comma. A crude text search for module headers, two-part table names and
`EXEC` (7,152 hits) found no module, table or call that the reader missed.

Damage: one token deleted, one doubled, one keyword misspelled, or the text cut
at a token. Share of damaged scripts that report an error, over the 125 scripts
of two samples that neither pipeline rejects undamaged:

| Damage | Undetermined SQL | This reader |
|---|---|---|
| Deleted | 57.3% | 75.5% |
| Doubled | 67.5% | 82.4% |
| Misspelled | 83.7% | 98.4% |
| Cut | 70.7% | 69.6% |

What is left is valid T-SQL: a doubled `;`, a dropped alias, `a..b`, `RETURN`
without its value, two words that read as a procedure and its argument, and a
cut after a complete statement.

These counts force this reader on every script. Detection, without a path that
names the dialect, finds 3,586 of the 5,619 to be SQL Server. It leaves 2,028
undetermined, 1,913 of them because they hold no cue at all, such as a lone
`GRANT` or `ALTER DATABASE`, and takes 5 for another dialect. The
others keep the shared rules. With detection in front, the damage table reads
67.5%, 73.3%, 91.5% and 69.1%.

Case-sensitive collations and a default schema other than `dbo` are settings of
the server, so a file does not show them.

## Integration

`SqlDialect::pipeline`, `rules` and `handled` have a line for this dialect.
`RULES` sets two hooks that no undetermined file runs:

- `tables` returns every table use. An offset is where the file writes the name,
  and the linker reads it there. `Site::table` counts only behind an alias.
- `scan` also answers for `Mask::Calls`. That text holds the called names as they
  are written and at their own offsets, `EXEC` where there is one, and `GO`
  before a batch that starts with a name. `names::sites` finds the calls in it.
  `RETURN`, `SET @v =` and `SELECT @v =` stay as well, for the flow of results.
  All else is blank. A semicolon keeps two calls apart, because `a.b f(` reads as
  a name and its alias.

Names and folding need no hook.

The linker reads `[Orders (old)]`, `EXEC[my proc]` and `..t` as names.
