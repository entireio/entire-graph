# Oracle SQL and PL/SQL

Trail 3824, phase 7. The rules are in `lang/data/sql/oracle.rs` and the folder
`oracle/` beside it. No Oracle
database was available to confirm an answer.

## Sources

A lower-case rule with a line number is in `PlSqlParser.g4` and an upper-case one
in `PlSqlLexer.g4`, both in `sql/plsql` of
[grammars-v4](https://github.com/antlr/grammars-v4) at
`c529ed0301e2a87cb6b7579187904544efdb69a8`. The grammar accepts more than Oracle
does, so the manuals decide. They are at
`docs.oracle.com/en/database/oracle/oracle-database/23`, which led to release 26
when they were read on 2026-12-31:

- SQL: SQL Language Reference, G57157-12
- PL: PL/SQL Language Reference, G43964-05
- SP: SQL\*Plus User's Guide and Reference, G44104-04
- JS: JavaScript Developer's Guide

## How a file is read

The shared grammar has no PL/SQL, so `Reader` splits the file itself. It pulls
tokens one at a time, because a client line such as `PROMPT it's` must not open a
literal and only the statements before it tell that it is a client line.

1. `normalize_text` (`BaseRules::inline_data`) blanks comments and client lines
   and gives `q'[...]'` plain quotes.
2. `declarations` (`BaseRules::routines`) blanks each PL/SQL unit and emits its
   symbols. Plain SQL stays for the grammar if the grammar can parse it.
   Otherwise the statement is blanked and its table, view or index emitted.
3. `calls` blanks names in headers. It marks a call without parentheses with a `(`
   in place of the byte after the name, so that every name stays where it is.
   `SELF.` goes in a type body, since the methods are those of the type.
4. `table_sites` (`SqlRules::tables`) lists table uses from the tokens, without
   the grammar.
5. `scan` (`SqlRules::scan`) replaces the shared one, which takes the text between
   two `$$name` for a PostgreSQL literal. It writes them as `_$name`.

An undetermined file gets the hooks `routines` and `clauses` of `RULES` as before.
Only a detected one gets the rest.

## Diagnostics

`oracle/syntax.rs` matches every statement and unit against the rules in
`oracle/syntax.grammar`. If one does not match, or has no end, the file reports
`E_PARSE_ERROR` at that place. Its declarations, calls and table uses are still
emitted, also those of a damaged routine and of the routines after it. A missing
`;` before the next statement is found the same way.

The rules are our own wording of `PlSqlParser.g4` and the manuals. Rare DDL is not
spelled out: there, only repeated words, unbalanced parentheses and a clause
without its operand are damage.

Damaged copies were made of 900 inputs: 300 corpus files (*files*), 300 statements
that the generic pipeline reads without an error (*clean*) and 300 that it does
not (*other*). The table shows how many report a diagnostic.
*Before* is commit `2396cf522`. All copies were in a folder `oracle/`, which
selects the dialect.

| Inputs | Damage | Copies | Generic | Before | Now |
|---|---|---|---|---|---|
| clean | none | 300 | 0 | 0 | 0 |
| clean | token deleted | 586 | 53.4% | 28.2% | 72.0% |
| clean | token doubled | 586 | 60.6% | 18.3% | 88.9% |
| clean | keyword misspelled | 586 | 77.0% | 30.5% | 94.7% |
| clean | truncated | 586 | 87.5% | 52.7% | 86.5% |
| files | none | 300 | 267 | 0 | 6 |
| files | token deleted | 580 | 96.7% | 22.4% | 79.7% |
| files | token doubled | 580 | 97.9% | 13.3% | 93.8% |
| files | keyword misspelled | 580 | 98.6% | 34.1% | 97.2% |
| files | truncated | 580 | 95.7% | 77.6% | 89.7% |
| other | none | 300 | 300 | 0 | 3 |
| other | token deleted | 578 | 98.1% | 18.5% | 69.9% |
| other | token doubled | 578 | 99.5% | 9.7% | 94.5% |
| other | keyword misspelled | 574 | 99.7% | 33.4% | 91.5% |
| other | truncated | 578 | 96.5% | 62.8% | 85.6% |

The generic pipeline reports 89% of *files* and all of *other* without any damage,
so only *clean* compares the two. What stays undetected there is valid SQL:

- The last `;` of a file with one statement is gone. Such a file is common, and
  legal for most clients. All 29 truncated copies that only the generic pipeline
  reports are of this kind: its grammar cannot read `ALTER TABLE t ADD (c NUMBER)`
  without the semicolon. After another terminated statement it is reported.
- A removed word or operand was optional, or two names became one, as in
  `dbms_outputput_line`.
- A doubled name is an alias, as in `FROM t t`.
- A query without `FROM` and a condition without an operator are valid in 23ai.
- A misspelled word is a possible name.

## Specification and body

A package gives two `module` symbols, and a routine in both gives two `function`
symbols with one qualified name. Each routine belongs to its own module. The
shared qualified name ties them. This is what a simple package gave before, so
its IDs are the same. Merging the two, or marking a declaration as `bodyless`,
would change the ID of the definition. Object types work the same way with kind
`type`. A forward declaration inside a body gets no symbol.

Package bodies often have their specification in another file. `ties::ties` pairs
them over all Oracle files by folded name, and routines also by their parameters,
without defaults and `IN`. It gives no pair if several copies exist, unless one is
in the same file. The pass `Ties` adds an `IMPLEMENTS` edge from each definition to
its declaration, and picks the target of a call: the definition in the body, or the
declaration if nothing defines it. Its `stamp` covers the parameters, which the
symbols do not. IDs do not change.

## Constructs

*Left out* is a decision, *gap* is missing. `sql_unit` has 136 statement kinds
and `plsql_unit` 7. The SQL Language Reference lists more, such as domains. All
of them are accepted; the tables below list what has a meaning here.

### Script

| Construct | Source | State | Note |
|---|---|---|---|
| Statements separated by `;`, `/` or both | `sql_script`:35, `terminator`:45 | handled |  |
| `/` and `.` alone on a line | SP 4.4.1.2, 4.5 | handled |  |
| A blank line ends a SQL command | SP 4.4.1.2, 13.45.53 | handled | only before `CREATE`, and `DECLARE` needs no blank line; elsewhere `SET SQLBLANKLINES` and other clients allow blank lines |
| `/` as a division, alone on its line but for a comment | `more-examples/sqlplus_slash_separated.sql` | handled | decided from the text with its comments |
| Client commands and abbreviations | SP 13.1 and the page of each command | handled | one-letter forms are left out; `LOAD` (SQLcl) is from `db-sample-schemas`; `ORADEBUG` is in neither list |
| `-` continues a client command, and a statement | SP 4.6.1.1, SQL\*Plus Basics | handled | in a statement it can also be a minus |
| `SET` of a client variable, not `ROLE`, `TRANSACTION`, `CONSTRAINT[S]` | SP 13.45, `transaction_control_statements`:6240 | handled |  |
| `EXEC[UTE] statement` | SP 13.24 | handled | calls and DML |
| `&name`, `&&name`, `&name..object` | SP 6 | handled | the name stays as written |
| `$IF`, `$ELSIF`, `$ELSE`, `$ERROR`, `$END` | PL Conditional Compilation, `PlSqlPreprocessor.java` | handled | every branch is read, or the first one if they do not balance |

### Lexer

| Construct | Source | State | Note |
|---|---|---|---|
| `'...'`, `N'...'`, `B'...'`, `X'...'` | `CHAR_STRING`:2508, `NATIONAL_CHAR_STRING_LIT`:2472, `BIT_STRING_LIT`:2477, `HEX_STRING_LIT`:2483 | handled |  |
| `q'[...]'`, `nq'[...]'` | `CHAR_STRING_PERL`:2511 | handled |  |
| `--` and `/* */` without nesting | `SINGLE_LINE_COMMENT`:2560, `MULTI_LINE_COMMENT`:2561 | handled |  |
| `"name"` | `DELIMITED_ID`:2513, SQL Database Object Names | handled | `""` inside a name is left out: the grammar has it, but the manual forbids it |
| `$`, `_`, `#` in names | `REGULAR_ID`:2563 | handled |  |
| Bind variables, `$$name` | `BINDVAR`:2534, `INQUIRY_DIRECTIVE`:2565 | handled | no symbol |
| U+3000, U+2000 to U+200A, U+202F, U+205F, U+00A0 as white space | `SPACES`:2567 | handled | the corpus has U+3000 and U+2003; the others have no source |

### PL/SQL units

| Construct | Source | State | Note |
|---|---|---|---|
| Anonymous block, labels | `anonymous_block`:5883, `label_declaration`:6037 | handled | no symbol, also not for its local routines: nothing else can call them |
| Package specification | `create_package`:673, its 8 items `package_obj_spec`:689 | handled | variables, types, cursors, exceptions get no symbol |
| Package body with initialization | `create_package_body`:680, its 10 items `package_obj_body`:718 | handled |  |
| Standalone procedure | `create_procedure_body`:779 | handled |  |
| Standalone function | `create_function_body`:523 | handled |  |
| Local routines at any depth | `declare_spec`:5948, `procedure_body`:771, `function_body`:756 | handled | a forward declaration in a body gets no symbol |
| Header clauses, `AUTHID`, `ACCESSIBLE BY`, `SQL_MACRO` | `create_function_body`:523, `accessible_by_clause`:560 | handled |  |
| `DECLARE` after `IS` | `create_function_body`:523 and 8 more rules | handled | worked unless `BEGIN` or a routine followed |
| `AGGREGATE USING`, `PIPELINED ... USING` | `aggregate_clause`:568, `pipelined_using_clause`:572 | handled | the function is emitted, not its type |
| `LANGUAGE JAVA`, `LANGUAGE C`, `EXTERNAL` | `call_spec`:5893, PL Call Specification | handled |  |
| `MLE MODULE ... SIGNATURE` | JS Call Specification for an MLE Module | handled |  |
| `MLE LANGUAGE ... {{ ... }}` with any delimiter | JS Inline MLE Call Specification | handled |  |
| Type specification and its methods | `create_type_spec`:1020, `object_type_def`:1035, `element_spec_options`:1117 | handled | attributes and the supertype in `UNDER` are left out |
| Type body | `create_type_body`:1025, `type_body_elements`:1061 | handled |  |
| Simple DML trigger | `simple_dml_trigger`:881, `dml_event_clause`:941 | handled | `referencing_clause`:953 allows `REFERENCES` alone, as in `create_trigger02.sql` |
| Trigger on a nested table column | `dml_event_nested_clause`:949 | handled | the view is the table |
| Compound trigger, 4 timing points | `compound_trigger_block`:903, `timing_point_section`:907 | handled |  |
| System trigger, 24 events | `non_dml_trigger`:893, `non_dml_event`:914 | handled | no table |
| `CALL routine` as the body | `trigger_body`:897, PL CREATE TRIGGER | handled |  |
| Wrapped unit | PL PL/SQL Source Text Wrapping | handled | only its name |

### Statements in a body

| Construct | Source | State | Note |
|---|---|---|---|
| Blocks, `IF`, `CASE`, loops, `GOTO`, handlers | `statement`:6041, 17 kinds | handled |  |
| Call with or without parentheses | `call_statement`:6135 | handled | not a call on a variable, as in `x.method()`: its type is not followed |
| Call without parentheses in an expression | `general_element`, PL Function Invocation | handled | only for a function of the same file or package that needs no argument, if no variable or parameter hides it; in SQL it must be qualified |
| SQL in `FOR`, `OPEN`, `CURSOR`, `FORALL` | `cursor_loop_param`:6095, `open_for_statement`:6234, `cursor_declaration`:5972, `forall_statement`:6101 | handled |  |
| `EXECUTE IMMEDIATE`, `OPEN ... FOR 'text'` | `execute_immediate`:6177, `open_for_statement`:6234 | left out | the SQL is data |

### Table uses

| Construct | Source | State | Note |
|---|---|---|---|
| `FROM` list, joins, `APPLY`, `LATERAL`, `ONLY` | `table_ref_aux`:6440, `join_clause`:6450, `dml_table_expression_clause`:6815 | handled |  |
| `CONTAINERS(t)`, `SHARDS(t)` | SQL SELECT, containers_clause and shards_clause | handled |  |
| Flashback, partition, sample, pivot, model | `flashback_query_clause`:6506, `pivot_clause`:6511 | handled |  |
| `WITH` names hide tables | `with_clause`:6335 | handled |  |
| `TABLE(...)`, `THE(...)`, `XMLTABLE`, `JSON_TABLE` | `table_collection_expression`:6825 | handled | no table; `INSERT INTO TABLE (...)` named one |
| `INSERT`, one or more targets | `single_table_insert`:6705, `multi_table_insert`:6709 | handled |  |
| `UPDATE`, also with `FROM`; `DELETE`, also without `FROM` | `update_statement`:6677, `delete_statement`:6695, SQL UPDATE | handled | a target that is a subquery counts as read |
| `MERGE` | `merge_statement`:6741 | handled |  |
| `REFERENCES`, `ALTER TABLE` | `references_clause`:5871, `constraint_clauses`:5835 | handled |  |
| `TRUNCATE TABLE` | `truncate_table`:4348 | handled |  |
| `TRUNCATE CLUSTER` | `truncate_cluster`:4548 | handled | no table |
| `LOCK TABLE`, `EXPLAIN PLAN`, `GRANT`, `COMMENT`, `ANALYZE` | `lock_table_statement`:6770, `explain_statement`:6316, `comment_on_table`:4440 | left out | they neither read nor write rows |
| `%ROWTYPE`, `table.column%TYPE` | `type_spec`, PL %ROWTYPE and %TYPE Attributes | handled | read, unless the name is a cursor, variable or parameter in scope |
| `t@link` | `tableview_name`:7645 | left out | a remote table |

### SQL statements

| Construct | Source | State | Note |
|---|---|---|---|
| Table, 9 forms | `create_table`:3459, SQL CREATE TABLE | handled |  |
| View, materialized view, duality view | `create_view`:2785, `create_materialized_view`:3308, SQL CREATE JSON RELATIONAL DUALITY VIEW | handled |  |
| Functions in `WITH`, in a view too | `with_clause`:6335, SQL SELECT | handled | a query of its own worked; the functions get no symbol |
| Index, also vector and multivalue | `create_index`:1644, SQL CREATE VECTOR INDEX | handled |  |
| Sequence and synonym | `create_sequence`:1216, SQL CREATE SYNONYM | handled |  |
| `CREATE SCHEMA` with its tables and views | `create_schema`:4931, SQL CREATE SCHEMA | handled |  |
| Query that starts with a parenthesis | `subquery_basic_elements`:6397 | handled |  |
| `... AUTOEXTEND ON` at the end | `autoextend_clause`:3068 | handled | so for the switches `FLASHBACK`, `INDEXING`, `SYNC`, `UNDO` |
| Java source after `AS` | `create_java`:2668 | handled | no symbol |
| Java class from a file or table | `create_java`:2668 | handled | no symbol; it took the next statements with it |
| JavaScript module | SQL CREATE MLE MODULE | handled | no symbol |
| Materialized view log, zonemap, cluster, domain, assertion, property graph, library, directory, link and so on | the other alternatives of `sql_unit`:63 | left out | accepted without a symbol, as the core has no kind for them |

There is no list of supplied packages. `dbms_output.put_line` binds only to a
package of that name in the repository.

An unquoted name and a quoted one without small letters are the same name.
`names::Rules` folds both. The reader has its own `folded` for names inside a file.

## Development corpus

The reader ran over the SQL files of these repositories, each in a folder
`oracle/` so that it reads all of them. The files are not part of this project.

| Repository | Commit | Files | With an error, before | Now |
|---|---|---|---|---|
| antlr/grammars-v4, `sql/plsql` | `c529ed0301e2` | 524 | 11 | 16 |
| oracle-samples/oracle-db-examples, 4 folders | `643c881499a7` | 504 | 11 | 34 |
| oracle-samples/db-sample-schemas | `6660bad68c07` | 88 | 1 | 0 |
| utPLSQL/utPLSQL | `b8ed5824475c` | 529 | 0 | 0 |
| mortenbra/alexandria-plsql-utils | `ada48755255d` | 160 | 0 | 10 |
| OraOpenSource/Logger | `600f0c44cd0c` | 29 | 0 | 0 |

*Before* is the first version of the reader, which overlooked most mistakes. The
generic pipeline reports 1,592 of the 1,834 files. The 60 files left contain a mistake: `commit` or a query without a terminator before
the next statement, prose, a placeholder such as `<password>`, `VALUES ('','',)`, a
join without `ON`, or a negative example of the grammar. One is a limit of the
reader: `cc_conditions.sql` has text that is no PL/SQL in an inactive `$IF` branch.

Under their own paths and names, detection selects Oracle for 1,376 of 1,831 files
(`.plb` and `.pkg` are not read as SQL, which leaves out three).
Of the 455 others, 448 hold nothing that only some dialects accept, 5
fit several and 2 contradict themselves. 391 are short examples of the grammar. They
are read as undetermined SQL, so 366 files report an error.

`co_populate.sql` in `customer_orders` has 1.3 MB. A release build takes 0.6 s and
100 MB for the whole run. A file of 30,000 `INSERT`s without any terminator takes
1.5 s. Time grows with the size for 23 shapes of files with 5,000 and 20,000
statements, among them queries, blocks and packages without an end. For
statements without a terminator, `statement` gives up after 20 that could follow.

## Limits in shared code

- `schema.f()` binds to an `f` whose declaration names no schema only as
  `name_only` at 0.6, also for the constructor of a type. Oracle has no default
  schema that says which one it is.
- If several files declare a package of the same name, a name without a
  qualifier is looked up in all of them, and the caller's own file does not come first.
- `names::Facts` takes an odd number of `$$` for an open literal and then drops every
  unqualified call of the file. `scan` hides the marks from it.
