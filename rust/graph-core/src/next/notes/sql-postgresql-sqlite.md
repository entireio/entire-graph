# PostgreSQL and SQLite statements

Written on 1 January 2027 for the pipelines in `lang/data/sql/postgresql_script.rs`
and `sqlite_script.rs`, which share the reader in `statements.rs`. They run only
for a file detected as PostgreSQL or SQLite, on the data route.

Sources: PostgreSQL `8a892d6` (the development version after 18) and SQLite
`d30fb65`. A rule name in backticks is a rule of the file in its heading.
"Left out" is a decision. "Gap" is something the reader gets wrong or misses.

## Approach

The reader splits a script the way the client does and checks each statement,
and each body in SQL or PL/pgSQL, against a grammar: `postgresql.grammar` from
`gram.y` and `pl_gram.y`, `sqlite.grammar` from `parse.y`. `grammar.rs` runs
both. Every statement is blanked, and one that the grammar rejects leaves a
mark that the shared grammar reports as `E_PARSE_ERROR`. What a broken
statement declares and uses is still emitted. If it ran into the next one, it
is cut at the next line that starts with `CREATE`. Symbols come from the reader.
Table uses come from tokens, because the shared grammar loses them in the
constructs it does not know. Offsets and line breaks never change.

## PostgreSQL tokens: `src/backend/parser/scan.l`

- `xqstart`, `xestart`, `xbstart`, `xhstart`, `xnstart`, `xusstart`: handled. Only `E''` has backslash escapes.
- `dolqdelim`: handled. A body ends at its own tag.
- `xdstart`, `xuistart`: handled, with `UESCAPE`. A symbol has the decoded name. A wrong escape is an error.
- `xcstart`: handled, with nested comments.
- `operator`: handled, including the early end before a comment and the trailing `+` or `-` rule.
- `identifier`, `param`: handled, with `$` inside a name.
- `param_junk` and the number rules beside it: handled as errors.
- Literals that continue on the next line: handled as adjacent literals.

## psql: `src/fe_utils/psqlscan.l`, `src/bin/psql/`

- `psqlscan.l`, `;` at depth zero and `identifier` for `BEGIN ... END`: handled. A semicolon in `BEGIN ATOMIC` or `CREATE RULE ... DO (...)` does not split. Any other open parenthesis is an error that ends at the semicolon, so later statements survive.
- `psqlscan.l`, `\;`: handled as a separator. An empty statement (`;;`) is valid.
- `psqlscan.l`, `:name`, `:'name'`, `:"name"`, `:{?name}`: handled. A variable can stand for any text. A name made of one is kept as written (`:schema_name.sites`), or not declared when it is all there is. Left out: values from `\set`, which the command line can replace.
- `psqlscanslash.l`, arguments and `\\`: handled. The text after `\\` is SQL again.
- `command.c`, `exec_command`: handled. `\g`, `\gx`, `\gset`, `\gexec`, `\gdesc`, `\crosstabview`, `\watch`, `\bind`, `\bind_named`, `\parse` and `\sendpipeline` send the statement.
- `command.c`, `\if`, `\elif`, `\else`: both branches are read, and a name that both declare is one symbol. Left out: the condition, which is known only at run time.
- `command.c`, `\i`, `\ir`: left out. An include is not a table or call relation.
- `copy.c`, `\copy` and rows up to `\.`: handled. Rows without the closing line are read as SQL, because nothing shows that they are data.
- `\gexec` results: left out. The statements exist only at run time.

## PostgreSQL statements: `src/backend/parser/gram.y`

Tables

- `CreateStmt`, `OptTypedTableElementList`, `PartitionBoundSpec`, `OptInherit`: handled. A partition and an inheriting table use their parent.
- `TableElement`, `ColConstraintElem`, `ConstraintElem`: handled. `REFERENCES` is a use by the table that holds it, also in `ALTER TABLE`.
- `TableLikeClause`: handled as syntax. Left out: a use, because PostgreSQL copies the columns and records no dependency.
- `partition_cmd`, and `INHERIT` in `alter_table_cmd`: handled. The child uses its parent.
- `CreateAsStmt`, `into_clause`: handled, both declare a table.
- `CreateForeignTableStmt`: handled as a table.
- `AlterTableStmt`, renames and schema moves: left out. Symbols keep the name of their declaration.

Views, indexes and schemas

- `ViewStmt`, `CreateMatViewStmt`: handled, including `RECURSIVE`, options and `WITH CHECK OPTION`.
- `IndexStmt`: handled. An index without a name is listed under its table. The index uses its table or materialized view.
- `CreateSchemaStmt`, `OptSchemaEltList`: handled. Contained tables and views take the schema's name.

Routines

- `CreateFunctionStmt`, `func_arg`, `func_return`: handled. A table used as an argument or return type is a use. A type of `pg_catalog` without a schema is none, because PostgreSQL looks there first. The signature is the header up to the body for a routine in C, for `RETURN` and `BEGIN ATOMIC` below the first line and for a few quoted bodies. For others it is the first line, as before.
- `func_as`: handled for `sql` and `plpgsql`. Left out: bodies in other languages.
- `opt_routine_body`: handled, both `RETURN` and `BEGIN ATOMIC`.
- `DefineStmt`, `aggr_args`, `old_aggr_definition`: handled. An aggregate is a function that calls its support functions.
- `DoStmt`: handled. Static DDL in the block is declared.
- `CallStmt`, `func_expr_windowless`: handled by the shared call scan. Signatures in `ALTER`, `COMMENT`, `DROP`, `GRANT`, `REVOKE` and `SECURITY LABEL` are not calls.
- Overloads: left out. A call goes to a name, because argument types need the catalog.

Triggers, rules and policies

- `CreateTrigStmt`, `TriggerWhen`: handled. A trigger uses its table and the constraint table after `FROM`, and calls its function.
- `CreateEventTrigStmt`: handled as a trigger that calls its function.
- `CreatePolicyStmt`: handled as a policy that calls functions. It uses its table and the tables in its conditions. Gap: as for an index, these uses belong to the file.
- `RuleStmt`: handled as syntax. Its uses belong to the file, because there is no rule symbol.

Queries

- `SelectStmt`, `table_ref`, `relation_expr`, `tablesample_clause`: handled, with `ONLY`, `LATERAL` and comma lists.
- `common_table_expr`: handled. A name hides a table where PostgreSQL's scope does, so a query without `RECURSIVE` still reads the table of the same name.
- `func_table`, `rowsfrom_item`, `xmltable`, `json_table`: handled. A function in `FROM` is a call and not a table.
- `InsertStmt`, `UpdateStmt`, `DeleteStmt`, `MergeStmt`, `TruncateStmt`: handled, with the tables after `USING` and `FROM`.
- `qual_all_Op`: handled, including `OPERATOR(schema.+)`. Left out: a call from a use of an operator to its function.
- `json_name_and_value`: handled.
- `CopyStmt`: handled, with the rows after it. `FROM` writes the table and `TO` reads it.

Other objects

- `CreateDomainStmt`, `CreateCastStmt`, `CreateOpClassStmt`, `CreateTransformStmt`, `CreateStatsStmt`, `CreatePublicationStmt`, `CreateSubscriptionStmt`: accepted without a symbol, because the graph has no kind for them. Functions named with arguments in a cast, and after `FUNCTION =` in an operator, are calls of the file.
- Everything else: checked as syntax. Left out: checks that PostgreSQL makes after parsing, such as unknown options in `WITH (...)`.

## PL/pgSQL: `src/pl/plpgsql/src/pl_gram.y`

- `pl_block`, `proc_stmt`, `stmt_execsql`, `for_control`, `stmt_open`: handled, including the structure of the blocks.
- `stmt_perform`, `stmt_call`: handled as calls.
- `decl_datatype`: handled. `%ROWTYPE` and `table.column%TYPE` are uses.
- `stmt_dynexecute`: handled for a dollar quoted string in a `DO` block. Left out: other strings, which are often templates, and DDL that exists only once a function runs.
- Routines and policies in a string: declared when all of the string is valid, as in `run_command_on_workers($$CREATE FUNCTION ...$$)`.

## Extension scripts: `contrib/` and the pg_partman and Citus sources

- `#include` and the other preprocessor lines: skipped. An `#include` without a path is an error.
- `@extschema@` and `@extschema:name@`: handled as part of a name, which keeps the placeholder.
- `\echo ... \quit` at the top: handled as a client line.

## SQLite tokens: `src/tokenize.c`, `src/shell.c.in`

- `CC_QUOTE`, `CC_QUOTE2`, `CC_X`: handled. Names can use `"`, backticks, brackets or, where the grammar takes `STRING`, `'`.
- `CC_VARNUM`, `CC_DOLLAR`, `CC_VARALPHA`: handled as parameters.
- `CC_SLASH`: handled. Comments do not nest, and an open one runs to the end.
- `shell.c.in`, `do_meta_command`: handled. Lines that start with `.` or `#` between statements belong to the shell.
- `shell.c.in`, `line_is_command_terminator`: handled for `GO` and `/`.

## SQLite statements: `src/parse.y`

- `create_table`, `columnlist`, `carglist`, `ccons`, `tcons`: handled. A type is optional, and `REFERENCES` is a use.
- `table_option_set`: handled for `STRICT` and `WITHOUT ROWID`. Any other option is an error, as in SQLite.
- `generated`: handled, `STORED` and `VIRTUAL`.
- `create_vtab`, `vtabarg`: handled as a table. The module reads its arguments, so they are not checked. `content='t'` in FTS and the table of `fts5vocab` and `fts4aux` are uses. Left out: shadow tables such as `docs_data`.
- `seltablist`: handled, including a virtual table with arguments, as in `docs('word')`.
- `trigger_decl`, `trigger_event`, `trigger_cmd`, `tridxby`: handled. The body ends at `END` after a semicolon. A trigger uses its table and every table in its body.
- `insert_cmd`, `orconf`, `setlist`: handled, with `REPLACE INTO` and `UPDATE OR IGNORE`.
- `uniqueflag` (indexes), views, and `ATTACH`, `PRAGMA`, `SAVEPOINT`, `EXPLAIN`: handled. An index uses its table.
- Temporary triggers and `main.` names: handled. A table keeps the prefix it was written with.
- Calls: left out. SQL cannot define a function in SQLite, so there is nothing to call.
- `UPDATE` and `DELETE` with `LIMIT`: accepted, although only some builds of SQLite allow it.

## How this was checked

These were development checks, not proofs. The numbers cannot be repeated from
the repository alone.

- PostgreSQL 18.4 parsed 102,784 distinct statements from the PostgreSQL, Citus, pg_partman and pgTAP sources. The reader accepted all 101,523 valid ones. It also rejected 12 that the server did not call syntax errors: broken bodies, which the server checks later, and wrong numbers, escapes and options. It rejected 148 that were errors and accepted 1,101, which are PostgreSQL 19 syntax, `@extschema@` placeholders, text in `jsonpath` and `E''` literals, and one body with an `\if` inside.
- SQLite 3.53.2 parsed 45,937 distinct statements from SQLite's own tests. The reader accepted 45,690 valid ones and rejected 118 errors. It rejected 29 others, which are wrong in a way that SQLite words differently or were cut badly out of the test. It accepted 100 errors, most of which need build options.
- Damage: about 600 inputs per dialect, each with a token deleted, doubled, misspelt or the rest cut off, three times each. Counted are variants that the real parser rejects, where it accepts the undamaged input. No undamaged input was flagged. The two SQLite variants that were missed are whole files that end in a comment.

| Damage | PostgreSQL | Before | After | SQLite | Before | After |
|---|---|---|---|---|---|---|
| Delete | 1,096 | 843 | 1,096 | 1,316 | 1,253 | 1,316 |
| Double | 1,219 | 864 | 1,219 | 1,365 | 1,201 | 1,365 |
| Misspell | 1,425 | 1,190 | 1,425 | 1,605 | 1,594 | 1,605 |
| Truncate | 1,068 | 1,058 | 1,068 | 1,164 | 1,159 | 1,162 |

- Files with a parse error, before and after, with the dialect detected:

| Repository | Files | Before | After | `USES_TYPE` before | After |
|---|---|---|---|---|---|
| Citus | 1,418 | 939 | 121 | 1,986 | 6,145 |
| pg_partman | 242 | 97 | 1 | 77 | 1,124 |
| pgTAP | 56 | 40 | 0 | 17 | 68 |
| PostgreSQL | 712 | 361 | 92 | 1,619 | 5,856 |

Most files that still fail name no dialect: 112 in Citus, the one in pg_partman
and 55 in PostgreSQL. With the reader selected by hand, 10 and 40 are left. The
ten hold real errors, mostly on purpose. So do 37 of PostgreSQL's tests, and the
other three count as minified. `CALLS` falls in all but pg_partman, mostly
because signatures in `DROP` and `GRANT` no longer count.

## Names

- `@extschema@` is the schema that the script's plain names go to, so
  `@extschema@.f` is the `f` that the script declares.
- `pg_catalog` is searched before the search path, unless the path lists it. An
  extension can create its objects there.
- Gap: `plperl.sql` holds an odd number of `$$`, so `names.rs` binds no bare
  name in it.
