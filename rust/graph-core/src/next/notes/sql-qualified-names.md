# Qualified names in SQL

A qualified call or table reference binds as `exact` only to a definition with
that qualifier. It never binds to one that names another schema, except through a
synonym that the repository creates. If nothing has the qualifier, a definition that names no schema at all can still be meant, and the edge
to it is `name_only` (see the rules below). The dialect also limits the certainty: a
file whose dialect stays undetermined, or is a guess, gives `name_only` edges into
other files unless the conditions under "Systems and databases" hold. This is the
data route (`crate::next::use_family("SQL")`). Every other route binds as before.

## How it works

`qualified_name` joins its parts with dots, and symbol IDs contain it, so it
stays as it is. `lang/data/sql/names.rs` reads the exact parts from the source
again and keeps them beside the symbols. The first name in a declaration that
reads like the symbol's name is the declared one, so this needs no list of
`CREATE` forms. If none matches, the name is split at its dots.

The same index answers calls in the full and fast profiles, data flows,
recursion and table references:

- Two names agree when the shorter one is the end of the longer one and has at
  least two parts. `db.dbo.t` and `dbo.t` agree, `hr.fn` and `fn` do not.
- A definition without a schema takes the one its file selects above it. Without
  one, nobody knows its schema. `hr.fn` then finds `fn` as `name_only` at 0.6,
  or at 0.68 (calls) and 0.8 (tables) if `hr` is the dialect's default schema.
  It never does if the repository has an `fn` that names another schema, or if
  `hr` is a system schema, a collection or something else that is no schema.
- The fast profile drops every call that is `name_only`.
- If two different objects remain, there is no edge. Several definitions of one
  object in the caller's file keep the old rule: the nearest, at 0.62.
- A call that can mean its own caller gives no edge. Only the same symbol counts,
  not one of another kind or one declared inside the caller.

Views, materialized views and tables share one lookup in `tables_index.rs`, which
every dialect's reader uses. Synonyms and aliases have no symbol. A reference to
one leads to the table or view it names. A foreign key only reaches a table, and
if a script defines a table and a view of one name, the table wins.

## Systems and databases

`SqlDialect::family` and `Index::reach` hold these two rules.

A name in one database system cannot mean an object in another. Dialects that run
each other's scripts are one system: PostgreSQL with Redshift and CockroachDB,
MySQL with MariaDB, Hive with Databricks. The system of a file is that of the
dialect that detection recorded for it. The binder has no rule of its own for a
file that says nothing. If such a file stays undetermined, or its neighbours'
reader rejected it, its names can mean an object in any system, as `name_only`.
The types in a routine's signature follow the same rule, and the schema written in
front of them counts.

A dialect that the neighbours or a trial decided is a guess. It says where to look,
and it excludes other systems. What it finds in another file is `exact` only if all
of this holds, otherwise `name_only`:

- the use is qualified, and the definition has the same qualifier
- the definition's file has evidence of its own, or is in the same folder

Within one file there is one dialect, so nothing there depends on the guess.

A name with a database, `shop.dbo.t`, or one below `USE shop`, means an object of
that database. If the definition is in another known one, there is no edge. If
only one side is known, the edge is `name_only`: nothing says in which database
the script without a `USE` runs. `sp_` procedures in `master` are visible from all.

Oracle's `SELF.f()` means a method of the type or of one it is derived from
(`UNDER`), and nothing else. A bare call in a package prefers the caller's file to
another package of the same name.

## What is not a call

`sql/lists.rs` drops the lists that look like arguments, for all dialects at once:
columns behind a table, an alias, a CTE or an index, and the argument types in
`DROP`, `GRANT`, `COMMENT` and `ALTER`. `CREATE CAST ... WITH FUNCTION f (a)` stays
a use of `f`, because the cast runs it.

## Damaged names

A damaged name has no edge: a quote or bracket without its end, two dots where
the dialect has no part to leave out, or a dot at the end. `RETURN hr.fn fn()`
calls nothing, and a body that runs into the next `CREATE FUNCTION` ends there.

## Bare names

A bare name is looked up in this order. The first place that has it wins. Steps 5
and 9 depend on the dialect: `Home` in `sql/families.rs` says where the schema of
the calling routine or view stands.

1. `pg_catalog`, if the repository defines something in it and the path does not
   list it. PostgreSQL searches it before the path.
2. The routine's own `SET search_path` clause, in `CREATE` or a later `ALTER`. It
   is complete: nothing below counts.
3. The search path in force, if the file sets a non-empty one with
   `SET search_path`, `set_config` or PostgreSQL's `SET SCHEMA`. Nothing else
   counts then, except a definition in another file that names no schema, which is
   `name_only`. An empty path is pg_dump's and says nothing about routines.
4. What is declared in the caller, then the package of the caller.
5. The caller's schema, where the dialect searches it first, or is undetermined.
6. `SET PATH`, for routines only, except in Databricks. Then the schemas selected
   above the caller in the file.
7. The default schema, and definitions that name none.
8. Synonyms: in the caller's schema, then those without a schema.
9. The caller's schema, where the dialect has a search path. It is a guess.
10. The only other schema that defines it. The strict dialects below skip this when
   the caller has a schema. A call outside every routine skips it after a statement
   that selects a schema. A package member is never found this way.

### When a bare name is `exact`

A bare table reference is never `exact`, and neither is a bare call into another
file: nothing says that both files run with the same path. Within one file a call is
`exact` in these cases, otherwise `name_only` at 0.68:

- a statement or a clause selects the schema (steps 1, 2, 3 and 6)
- the caller's own package or routine holds it (step 4)
- the dialect searches the caller's schema first (steps 5 and 7)
- in a dialect with a search path, the default schema has it (step 7), and
  everything of this name in all files of that system is one object. `public.fn` and
  a plain `fn` are one object, `hr.fn` and a plain `fn` are two
- in PostgreSQL the same holds for steps 9 and 10, in CockroachDB and Redshift for
  step 9, unless their own documentation lists the name. Every other dialect keeps both steps `name_only`: a unique name
  can still be a function of the system there
- in an undetermined file it holds for steps 5 and 7, and not for step 10

BigQuery has one more limit. A persistent function or a view has to write the dataset
of a persistent function, so a bare call to one in another dataset is never `exact`,
not even if the file selects that dataset. The page does not say so of procedures. They
are read the same way, which is our choice. A temporary function has no dataset: a bare
call to one of the same file is `exact`, and it comes before any persistent one.

So in PostgreSQL `fn()` in `hr.caller` means `public.fn` before `hr.fn`, as
`name_only` if both exist.

### The caller's schema

| Dialects | Caller's schema | Source |
|---|---|---|
| Oracle | first | "Syntax for Schema Objects and Parts in SQL Statements": the database resolves a name "within the namespaces in your own schema before considering namespaces outside". A routine with definer's rights runs in its owner's schema |
| SQL Server | first, after `sys`, then `dbo` | ms `execute-a-stored-procedure.md`: "the schema that contains this other procedure is searched next", then `dbo` |
| MySQL, MariaDB | first | mysql `fill_help_tables.sql`, "CREATE PROCEDURE": "an implicit USE db_name is performed (and undone when the routine terminates)". maria `sp.cc`: it changes to the routine's database before it parses the body |
| Snowflake | first, and the only one | "Object name resolution": "All unqualified objects in a view or UDF definition will be resolved in the view's or UDF's schema only". It says nothing of procedures. That they work the same way is not confirmed |
| PostgreSQL | a guess | pg `ddl.sgml` "The Schema Search Path": the first match in the path is taken, an object outside it is an error |
| CockroachDB | a guess | crdb `search_path.go` `DefaultSearchPath`: `$user`, `public` |
| Redshift | a guess | "search_path": `$user`, `public`, and `pg_catalog` is always searched |
| Databricks, Spark | a guess | spark `sql-ref-name-resolution.md`: views and SQL functions "capture the SQL Path at `CREATE` time" |
| Trino | a guess | trino `set-path.md` |
| DuckDB | a guess | duck `catalog_search_path.cpp` |
| ClickHouse | a guess | ch `use.mdx`: the current database |
| BigQuery | a guess | "System variables": `@@dataset_id` is the default dataset. "User-defined functions": "When referencing a persistent UDF from another persistent UDF or a logical view, you must qualify the name with the dataset" |
| SQLite | a guess | sqlite `build.c` `sqlite3FindTable` |
| Hive, Db2, Teradata | a guess | not confirmed: no page says that the caller's schema comes first. Db2 has `SET PATH` |
| Undetermined | preferred, but `exact` only if the name is unique | our choice |

### Names that the system defines

PostgreSQL looks in `pg_catalog` before the path, but it also sees overloads with
other argument types in every schema of the path. So a bare name on its list binds
like this:

- to a definition in a schema of the path that the file or the routine sets:
  `name_only`. Listing `pg_catalog` behind that schema changes nothing, because
  PostgreSQL then picks by the argument types, and nothing here compares them. Only
  after `CALL` it makes the edge `exact`: 18.4 defines no procedure of its own
- without such a path, to one in `public` or one that names no schema, in any file:
  `name_only`
- to one in any other schema: not at all, because no path in the text leads there

A name that only some versions define is never `exact` either, but it keeps its edge in
all lookup steps.

| Dialects | List |
|---|---|
| PostgreSQL | `sql/postgresql_names.txt`: what new databases of 13.2 and 18.4 hold in `pg_catalog`, and the keywords that cannot name a function, such as `trim`. It keeps the names that only one of them has apart. The versions between were not read |
| MySQL, MariaDB | `@native` and `@function` in `sql/mysql.rules`. No tables. A function of the system wins even over one in the routine's own database (mysql `sql_yacc.yy`, at `is_native_function`). But the list joins both servers and all versions, and `nvl` is only in MariaDB. So a name on it is never `exact`. It keeps its edge to a routine of the caller's own database, of a selected one, or without a database, and has none to any other |
| CockroachDB, Redshift | `sql/cockroachdb_names.txt` from `docs/generated/sql`, and `sql/redshift_names.txt` from the guide's "SQL functions reference". They count in step 9 only. Everywhere else a name in the list of PostgreSQL is never `exact`, but keeps its edge |
| undetermined | none of its own. A name in the lists of PostgreSQL and MySQL is never `exact`, but keeps its edge |
| Databricks | `sql/databricks_names.txt`: its page "Alphabetical list of built-in functions" and `FunctionRegistry.scala` of Spark. The default path is `system.session`, `system.builtin`, `system.ai`, then the current schema ("Name resolution"). So a name on the list is `name_only`, unless `SET PATH` puts the schema before `system.builtin`, or the same file has a temporary function of this name. `CALL` runs a procedure, so there this list does not count, and the one of MySQL leaves the edge to another database. Up to runtime 18 a temporary one comes after the built-in one |
| all others | none in the repository, so a function of the system can look like one of the repository. That edge is `name_only` in the last two steps, and can be `exact` in the earlier ones. In Transact-SQL a scalar function needs its schema, and the reader leaves out the others |

## Sources

Read at these commits. Paths below are relative to the repository named.

| Short name | Repository and commit |
|---|---|
| pg | postgres/postgres 8a892d6cbd1e |
| crdb | cockroachdb/cockroach 11147ab57483 |
| ms | MicrosoftDocs/sql-docs 57927aae8020 |
| mysql | mysql/mysql-server 4573da3722ad |
| maria | MariaDB/server a31c18c2029a |
| trino | trinodb/trino b0f50eb65f6b |
| spark | apache/spark 31f8d35c3283 |
| hive | apache/hive ed3c9d0853c5 |
| duck | duckdb/duckdb cab8beba7750 |
| ch | ClickHouse/ClickHouse e854ce4662c5 |
| gsql | google/googlesql 0a80a3b976a6 |
| sqlite | sqlite/sqlite d30fb6519c57 |
| g4 | antlr/grammars-v4 c529ed0301e2, directory `sql/`. Maintained by volunteers, not by the vendors |

Oracle, Snowflake, Redshift and Db2 publish no grammar, so their rules come from
the vendor's documentation, named by page title. Teradata's pages could not be
opened.

## Rules per dialect

| Dialect | Bare names | Default schema | Strict | Source |
|---|---|---|---|---|
| PostgreSQL | lower case, quoted exact | `public` | no: a role or database can set the path | pg `syntax.sgml` "Identifiers and Key Words", `ddl.sgml` "The Schema Search Path". Fixture run on 18.4 |
| CockroachDB | as PostgreSQL | `public` | no | crdb `sql.y` `db_object_name`. Fixture run on 26.2.3 |
| Redshift | lower case, quoted too unless `enable_case_sensitive_identifier` is on | `public` | no | "Names and identifiers", "search_path" |
| SQL Server | case ignored, really the collation | `dbo` | yes | ms `database-identifiers.md`, `execute-a-stored-procedure.md` (`sys`, caller's default, schema of the enclosing procedure, `dbo`), `ownership-and-user-schema-separation.md` |
| MySQL | routines: case ignored. Tables: depends on the platform | none | yes: an implicit `USE` of the routine's database | "CREATE PROCEDURE", "Identifier Case Sensitivity" |
| MariaDB | as MySQL | none | yes | maria `sp.cc` `sp_resolve_package_routine`: package first, then the database |
| Oracle | upper case, quoted exact | none | yes: own schema, then public synonyms | "Syntax for Schema Objects and Parts in SQL Statements", "Database Object Names and Qualifiers" |
| Snowflake | upper case, quoted exact | `PUBLIC` | no: `SEARCH_PATH` can change | "Object name resolution", "Identifier requirements" |
| Db2 | upper case, quoted exact | none | no: routines use the SQL path | "Identifiers", "SET PATH" |
| BigQuery | case matters unless the dataset says otherwise | none | no | "Lexical structure and syntax". gsql `lexical.md` is looser: usually ignored |
| Databricks, Spark | case ignored, quoted too | `default` | no | spark `sql-ref-identifier.md`, `sql-ref-name-resolution.md` |
| Hive | case ignored | `default` | no | quoting and parts: hive `IdentifiersParser.g`. Case and default: not confirmed |
| ClickHouse | case matters | `default` | no | ch `syntax.mdx`, `use.mdx`. The name `default`: not confirmed |
| DuckDB | case ignored | `main` | no | duck `catalog_search_path.cpp` `SetPathsInternal`. Case: not confirmed |
| SQLite | case ignored | `main` | no | sqlite `build.c` `sqlite3FindTable`: `temp`, `main`, then attached |
| Trino | case ignored, quoted too | none | no | trino `reserved.md` |
| Teradata | case ignored | none | yes | parts: g4 `TeradataSQLIdentifiersParser.g4`. Case and lookup order: not confirmed |
| Undetermined | as PostgreSQL, but names in brackets or backticks ignore case | `public`, `dbo` | no | our choice |

Where case is ignored and two names differ only in case, the spelling decides.

## Constructs

"Before" is the first version of this change, written without these sources.

| # | Construct | Source | Before | Now |
|---|---|---|---|---|
| 1 | `"a.b"`, doubled quote inside | pg `scan.l` `xdinside`; g4 `PlSqlLexer.g4` `DELIMITED_ID` | handled | handled |
| 2 | `` `a.b` `` | trino `BACKQUOTED_IDENTIFIER`; spark, hive | handled | handled |
| 3 | `[a.b]`, `]]` | g4 `TSqlLexer.g4` `SQUARE_BRACKET_ID` | handled | handled |
| 4 | `` `p.d.t` `` as a whole path | BigQuery "Lexical structure" | handled | handled |
| 5 | `my-project.d.t` | gsql `dashed_path_expression` | handled | handled |
| 6 | a single name with dashes, `my-table` | gsql `dashed_path_expression` | gap | handled where only a table can stand, also when the dialect is undetermined |
| 7 | `U&"d\0061t"` | pg `scan.l` `xuistart` | gap | gap: rare |
| 8 | a line break inside quotes | pg `scan.l` `xdinside` | gap | left out: an unpaired quote would swallow code |
| 9 | a digit first, `2024_t` | trino `DIGIT_IDENTIFIER`; spark `IDENTIFIER`; hive `Identifier`; mysql `MY_LEX_NUMBER_IDENT` | gap | handled |
| 10 | `@`, `$`, `#` in a name | ms `database-identifiers.md` | no `@` | handled |
| 11 | `#temp`, whose `#` the grammar drops | g4 `TSqlLexer.g4` `TEMP_ID` | gap | handled |
| 12 | two or three parts | pg `qualified_name`; g4 `SnowflakeParser.g4` `object_name` | handled | handled |
| 13 | four parts: a linked server | ms `transact-sql-syntax-conventions-transact-sql.md` | wrong edge | no edge, also when the dialect is undetermined |
| 14 | nested schemas, more than three parts | duck `CatalogReservedSchemaFunctionName`; spark `multipartIdentifier` | name cut | handled |
| 15 | `db..t` | ms, as 13; Snowflake "Object name resolution" | handled | handled |
| 16 | `srv...t`, `srv..s.t` | ms, as 13 | name cut | handled |
| 17 | `name@link`, a table | g4 `PlSqlParser.g4` `tableview_name` | no edge | no edge |
| 18 | `fn@link(...)` | g4 `routine_name` | called `link` | no edge |
| 19 | nested block comments in a name | ms `slash-star-comment-transact-sql.md`; g4 `SnowflakeLexer.g4` `SQL_COMMENT` | gap | handled |
| 20 | `SET search_path` | pg `set_rest_more` | handled | handled |
| 21 | `RESET search_path` | pg `VariableResetStmt` | gap | handled |
| 22 | `SELECT set_config('search_path', ...)` | pg; `pg_dump` writes it | left out | handled |
| 23 | `SET search_path` clause of a routine | pg `common_func_opt_item` | handled | handled |
| 24 | the same in `ALTER FUNCTION`, same file | pg `AlterFunctionStmt` | gap | handled, for every overload |
| 25 | `SET search_path = 'a,b'`, one string | duck `CatalogSearchEntry::ParseList` | gap | handled |
| 26 | `SET SCHEMA`, `SET CURRENT SCHEMA`, `ALTER SESSION SET CURRENT_SCHEMA` | pg; g4 `Db2Parser.g4` `set_statement`; `alter_session` | handled | handled, except `= USER` |
| 27 | `SET PATH` | g4 `path_opt_list`; trino `set-path.md`; spark `setPath` | left out | handled |
| 28 | `USE x`, `USE a.b` | mysql `use`; trino `USE`; hive `switchDatabaseStatement`; ch `use.mdx` | handled | handled |
| 29 | `USE db.schema`, and `USE db` as a reset | Snowflake "USE SCHEMA", "USE DATABASE" | gap | handled |
| 30 | `CREATE SCHEMA x` selects `x` | Snowflake "Object name resolution" | gap | handled |
| 31 | `DATABASE x`, `SET SESSION DATABASE x` | g4 `database_stat`, `set_session_stat` | the first | handled |
| 32 | `SET @@dataset_id = 'x'` | BigQuery "System variables" | gap | handled |
| 33 | `CREATE SCHEMA x CREATE TABLE t` | pg `OptSchemaEltList`; g4 T-SQL `create_schema`, Db2 `schema_sql_statement` | left out | handled |
| 34 | `USE db` in SQL Server and CockroachDB | g4 `use_statement`; crdb `use_stmt` | left out | handled: it names a database |
| 35 | schema settings of a role or user | pg `ALTER ROLE`; ms `create-user` | left out | left out: the user is not in the text |
| 36 | `SET LOCAL search_path` in a body | pg | left out | left out: depends on the control flow |
| 37 | `ALTER ... SET SCHEMA`, `ALTER SCHEMA ... TRANSFER` | pg `AlterObjectSchemaStmt`; g4 `alter_schema_azure_sql_dw_and_pdw` | gap | handled. The symbol keeps its name and ID, but answers to the new schema. The old one counts above the statement and in other files. One of several overloads stays where it is |
| 38 | synonyms, public and private | g4 `create_synonym`; Oracle "CREATE SYNONYM" | public ones also matched `hr.s` | handled |
| 39 | `CREATE ALIAS a FOR TABLE b` | g4 Db2 `table_alias`, `module_alias` | bound to `TABLE` | handled |
| 40 | `f(...)` | pg `func_application`; mysql `function_call_generic` | handled | handled |
| 41 | `CALL p` | mysql `opt_paren_expr_list`; maria `opt_sp_cparam_list`; g4 Db2 `call_statement` | gap | handled |
| 42 | `EXEC p`, `EXEC @rc = p` | g4 T-SQL `execute_body`; Teradata `execute_stat` | gap | handled. `EXECUTE p` only where it cannot be a prepared statement |
| 43 | `p;` as a statement | g4 `PlSqlParser.g4` `call_statement` | gap | handled |
| 44 | a batch that starts with a name, `hr.p @x = 1` | g4 T-SQL `execute_body_batch` | gap | handled at the start of a batch. An undetermined file needs a `GO` |
| 45 | `IDENTIFIER('a.b')` | spark `identifierReference`; Snowflake `object_name_or_identifier` | gap | gap: a name in a literal |
| 46 | `session.v`, `system.session.v` | spark `sql-ref-identifier.md` | gap | gap: temporary views only |
| 47 | `OPERATOR(s.+)` | pg `ddl.sgml` | left out | left out: operators are no symbols |
| 48 | `@extschema@.fn` | PostgreSQL extension scripts | handled | handled |
| 49 | `${schema}.fn(...)` | no grammar: templates | no edge | no edge |
| 51 | `{schema}.t`, filled in by Python | no grammar. dbt's test data | syntax error | read. The same placeholder in one file is the same schema. Otherwise the edge is `name_only`. Not in ClickHouse and DuckDB, where braces have a meaning |
| 52 | `.t` | MariaDB and MySQL: the database in force | no edge | handled, as `t` |
| 53 | `..t`, `[a (b)]`, `EXEC[my proc]` | ms, as 13 | no edge | handled |
| 54 | `FROM 'orders'` | duck: a file, or a table of that name | no edge | an edge if a definition has the whole name |
| 50 | `RETURN hr.fn(x)`, `v := hr.fn(x)`, `SET v = hr.fn(x)`, `SELECT hr.fn(x) INTO v` as data flows | g4 `PlSqlParser.g4` `return_statement`, `assignment_statement`, `into_clause`; g4 T-SQL `set_statement` | left out | handled, if `v` is returned with no other value in between |

A search of 15 grammars finds 971 rules that hold a qualified name. Most are
`CREATE`, `ALTER`, `DROP`, `GRANT`, `COMMENT` or `SHOW` on one object. They need
nothing of their own here: a definition is found by its symbol, and the other
statements are no dependencies.

## Time

A file can be one line with any number of names, and a list can open any number
of brackets that nothing closes. So no name reads more than the two words before
it to find a `GO`, and a bracket without an end answers for those behind it. A name
in brackets ends within 1024 bytes, or it is none. Statements like `USE a;` can stand
on one line just as often, so their search goes through a text once and remembers
where the line, the next semicolon and the next clause are.
The tests count steps at two sizes and do not measure time. A scan that takes such a
text as a plain slice counts as if it read all of it.

## Hooks for a dialect

All of this runs on the data route only. `RULES` is the dialect's `SqlRules`, and
"default" is what a dialect gets without a line of its own. No dialect has to edit
`names.rs`, `bindings.rs`, `tables_index.rs` or `workspace.rs`.

| # | Need | Where | Default | Line a dialect adds |
|---|---|---|---|---|
| 1 | Owner of a table use | `names::Owners::new(&File)`, `.at(offset) -> Option<&Symbol>` | the innermost symbol around the site, of any kind but `module`, `schema`, `database` and `namespace` | none |
| 2 | Foreign key in a routine | `Tables::resolve` | any owner of rule 1 has the edge. Only a table's key to itself has none | none |
| 3 | Table defined twice | `Tables::exact` | the one definition outside migrations, then the only one in the same file, then none | none |
| 4 | Same name, other kind | `Calls::sql_targets` | only the same symbol is recursion | none |
| 5 | Nested routines | `workspace.rs`, `Index::find` | a caller loses the ranges of all symbols inside it. A routine sees those declared in it first | none, if the nested name is `outer.inner` and its range lies inside |
| 6 | Folding | `SqlRules::fold: Option<fn(&str) -> String>` | `names::Rules` of the dialect | `fold: Some(f),` |
| 6 | Parts of a used name | `SqlRules::name: Option<fn(&str) -> Option<(Vec<String>, usize)>>` | the same | `name: Some(f),` |
| 6 | Parts of a declared name | `SqlRules::declared_name: Option<fn(text: &str, name: &str) -> Option<Vec<String>>>` | the first name in the declaration that reads like the symbol's | `declared_name: Some(f),` |
| 7 | Passes over the repository | `PASSES` in `sql/passes.rs` | none | see below |
| 8 | Table sites of a reader | `SqlRules::tables: Option<fn(&[u8]) -> TableSites>` | the grammar finds them | `tables: Some(f),` |
| 8 | Text for the grammar | `SqlRules::references: fn(src: &[u8], masked: &mut [u8], dialect: SqlDialect)` | `names::references` | `references: f,` where `f` calls `names::references(src, masked, dialect)` first |

### Names

`name` and `declared_name` return the parts **as written, delimiters included**:
`[Foo]`, `"ORDERS"`, `orders`. They do not fold. The index keeps the quote,
because a file of another dialect can use the name. `fold` gets one such part and
returns its key. Two names that are the same must also be equal without regard to
case. `text` is the symbol's source and `name` its qualified name.

The defaults already read `"ORDERS"` as `orders` in Oracle, `[dbo].[Foo]`, a
schema that `CREATE SCHEMA` supplies, backticks, one pair of them around a whole
BigQuery path, and upper-case folding in Snowflake and Db2. So `table_key` of
SQL Server and the cloud warehouses, `oracle::folded` and `engines::fold` need no
hook. They return folded names and must not be set as they are. The test
`declared_names_need_no_hook` holds their cases. An exception is a DuckDB table
named by a string, `'My.File'`: return `"My.File"` from `declared_name`.

`TemplateRules::declared_name` has the same form for its result and comes first.

### Table sites

The linker reads the name again at `Site::offset`, so that is where the file starts
to write it, delimiter included. For a name inside a string, it is the byte after
the quote. `Site::table` counts only if its last part is another name than the one
there. Then it is the table: `UPDATE o ... FROM dbo.Orders o` can point at `o`
with `["dbo", "orders"]`. `Site::kind` is the evidence kind: `sql_read`,
`sql_write`, `sql_foreign_key` or `sql_trigger_table`. A foreign key reaches only
a table, and the other kinds reach a view too.

### Calls without parentheses

`names::sites` owns them: `EXEC p`, `EXEC @rc = p`, `CALL p`, a name that opens a
batch, and PL/SQL's `p;`. A reader may mark the same name with a parenthesis, in
`call_forms` or in its call text. One written name is one call either way. The
call text must leave each name at its own offset with its delimiters. SQL Server's
reader moves a name by one byte and drops its brackets to make room for a
parenthesis. It should keep the word `EXEC` and the name instead.

### Passes

```rust
pub(crate) struct Passes {
    pub declare: Option<fn(&mut Inventory)>,
    pub start: Option<for<'a> fn(&'a Inventory) -> Box<dyn Pass + 'a>>,
    pub stamp: Option<fn(&File) -> Option<Vec<u8>>>,
}
pub(crate) trait Pass {
    fn resolve(&self, f: &File, emit: &mut dyn FnMut(Relation)) {}
    fn target<'c>(&self, candidates: &[&'c str]) -> Option<&'c str> { None }
}
```

`declare` runs in `scheduler.rs` after `qualify_included_types`. `start` runs once
per link, and `resolve` for each SQL file after its table uses, in both profiles.
The fast profile drops `USES_TYPE` and `DATA_FLOWS`. `target` gets the symbol ids
of two or more candidates for one call. `stamp` covers what a pass reads from a
file besides its path, language and symbols, such as the name in
`dbt_project.yml`. Without it, a cached resolution can be stale.

Oracle adds to `PASSES`, where `start_ties` boxes a type that holds
`ties::ties(&files)`. Its `resolve` emits `IMPLEMENTS`, and its `target` is
`ties::target(&self.ties, candidates)`:

```rust
Passes { start: Some(super::oracle::start_ties), ..Passes::NONE },
```

Templates add, where `start_models` boxes `Models::new(inv)`. `Models::resolve`
becomes `Pass::resolve`, and its search for an owner becomes `names::Owners`:

```rust
Passes { declare: Some(super::templated::declare_models), start: Some(super::templated::start_models), stamp: Some(super::templated::project_stamp) },
```

The first line also removes the `expect(dead_code)` on `Passes::NONE`.

The names of all declared packages need no hook. A qualified call binds only to a
routine with that whole name, so `dbms_lock.sleep()` finds a package of the
repository or nothing. Oracle's `calls` can therefore stop leaving out the
packages in `SUPPLIED`.

## Damage

One random token was removed, repeated, misspelled or cut off in the
`qualified-names-*` fixtures, 1548 variants of each. A new edge is one that the
intact files do not have. In brackets are those without any diagnostic.

| Edit | Before | Now |
|---|---|---|
| removed | 192 (32) | 163 (13) |
| repeated | 55 (23) | 12 (0) |
| misspelled | 261 (0) | 261 (0) |
| cut off | 25 (0) | 25 (0) |

The same edits on the binder with systems, databases and torn declarations give 97
(17), 31 (0), 156 (0) and 0 (0) of 1548. Of these 284, 232 are true uses that
belong to the file, because the edit took the declaration around them. About 40
lost the dot in a declared name, which leaves valid SQL. The others have a lost or
doubled `$$`, or a lost semicolon, and a diagnostic.

The 13 of the version before are right: `hr.v` without its dot is the view `hrv`, and
that is valid SQL. The other 42 were of two classes:

- The caller's own name is damaged (39): `hr.()`, `.f()`, `hr..f()`,
  `FUNCTION hr.f()`, `hr hr.f()`, `"hr"f()`. Such a symbol has no edges, and no
  name means it.
- A lost semicolon joins two routines (3). The first one now ends before the
  `CREATE` that follows its quoted body.

The shared header reader rejects these with a diagnostic and declares nothing:
a second word before the parenthesis, or a missing part. It still reads
`hr..f()`, which is valid in some dialects.

The name of a CTE is compared like an alias. BigQuery documents that aliases in a
query ignore case. It does not mention CTEs there, so that part is assumed.
