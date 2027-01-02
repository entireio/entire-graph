# MySQL and MariaDB

`lang/data/sql/mysql.rs` reads both, by the rules in `mysql.rules`. A file gets
this reader when `detect.rs` finds its dialect. Evidence that both servers
share counts as MySQL.

## Sources

Every line below names a rule in one of these repositories. A bare number is a
line in `sql/sql_yacc.yy`.

| Short | Repository | Commit |
|---|---|---|
| My | `mysql/mysql-server` (26.10.0) | `4573da3722ad8cb3395b032b06f990226dd2db4d` |
| Ma | `MariaDB/server` (13.3.0) | `a31c18c2029a68caa344f3e06bcf02f5ee1ab3fe` |
| Gr | `antlr/grammars-v4`, `sql/mysql` and `sql/mariadb`, example files only | `c529ed0301e2a87cb6b7579187904544efdb69a8` |

The names of the built-in functions come from `sql/item_create.cc` and
`sql/item_geofunc.cc` at the same commits.

No server ran. The sources say what parses, not what a server accepts
afterwards. The fixtures are the `mysql-*` folders in
`tools/phase2/families/data/sql-dialects`.

## How it works

1. `Lexer` follows the mysql client and the lexer of the server. It reads one
   token at a time, because a `DELIMITER` or a `SET sql_mode` changes what
   comes after it.
2. `mysql.rules` holds the statements of both servers in a notation of its own,
   with the reserved words and the synonyms. `mysql_syntax.rs` matches one
   statement at a time. The rules mark the names that the graph needs: tables
   read, written, referenced by a key or watched by a trigger, names of a
   `WITH`, calls and declarations.
3. A statement ends where its rule does. So a `;` ends a routine after its
   last `END` under every delimiter, and a bare `IF` or loop is a body.
4. `graph` turns the marks into declarations and into a list of table sites
   with their place, line and evidence. Tables and indexes are also drawn into
   a blank copy of the file, where the shared grammar gives them the same
   symbols as in the other dialects.
5. `scan` gives the binder the text as the client sends it: every delimiter is
   a `;`, and the lines of the client are blank. For calls, a name before a
   parenthesis that calls nothing is blank too. Names keep their place and
   their quotes. There is no `client` hook, since a text without the
   `DELIMITER` lines could no longer be read by step 1.

A file need not say which settings or server it is for. So a statement that
fails is read again with the words that MySQL before 8.0 reserved, as MariaDB,
in the Oracle mode of MariaDB, and with names in double quotes. A MySQL file
read as MariaDB gets neither free table options nor `FROM .t`, because there a
misspelled option and a lost schema are more likely.

## Diagnostics

Every token has to fit a rule. The first one that does not becomes a closing
parenthesis in the drawn text, which the shared grammar reports as
`E_PARSE_ERROR` at its line. The same holds for a literal or a comment without
an end, and for a `DELIMITER` inside a statement.

What came before the error stays. After it the reader goes on with the next
statement of the block, and with the tables after `SELECT`, `FROM`, `JOIN`,
`INSERT INTO` and `DELETE FROM`. A table name that the statement also defines
in a `WITH` is left out. A routine that lost its `END` stops at the next
`CREATE PROCEDURE` or similar.

Nesting beyond `DEPTH` continues on a thread with a larger stack, up to `DEEP`.
Only text nested deeper than that reports an error although it may be valid.

`ALTER TABLE t` without an action is valid, so an edit that lost the action
goes unnoticed. So does a lost comma in `f(a, b)` if `f` is no built-in
function, because loadable functions take an alias without `AS`.

## Coverage

*Read* means that symbols, tables and calls come out. *Ignored* means that the
statement gives nothing and no error, on purpose. *Gap* means that something is
lost.

### Client, `client/mysql.cc`

| Construct | Source | State |
|---|---|---|
| `DELIMITER`, any string, quoted or not | My `com_delimiter` 4652 | Read |
| A delimiter inside a word, `END$$` | My `add_line` 2839 | Read. One that starts with a letter must stand alone, although the client would split a word |
| `DELIMITER $$;` in scripts for mysqltest | Gr and My test files | Read as `$$` |
| Several statements before one delimiter | My 5004, `CLIENT_MULTI_STATEMENTS` | Read |
| `USE` without a delimiter | My `com_use` 4675 | Ignored |
| Commands that take a line, `\G`, `\g`, `\.` | My `commands` 409, Ma 387 | Ignored. `\d` sets the delimiter |
| `\N` | My 2792 | Read as a value |
| A line that starts with `--` between statements, without a space | Ma 2806, same in My | Skipped |
| A routine, trigger, event or package without `DELIMITER` | Drivers send one statement | Read, with any body |

### Lexer, `sql/sql_lex.cc`

| Construct | Source | State |
|---|---|---|
| `#`, `-- `, `/* */`, `/*+ */` | My 1934, 1941 | Skipped |
| `/*! */`, `/*!50003 */`. A sixth digit needs a space in MySQL | My 1941 | Read as code. 999999 is skipped |
| `/*!50700` to `/*!99999` in MariaDB | Ma 2481 | Skipped |
| `/*M! */`, and `/*!!100000 */` for older servers | Ma 2481 | Read, and skipped |
| One comment inside a skipped one | My `consume_comment` | Read |
| Strings, doubled quotes, backslashes, `N''`, `_cs ''`, `_cs 0x`, `x''`, `b''` | My 1553 to 1573, 1916, `text_literal` 15447 | Read |
| Names that start with a digit, `1e`, `0b2` | My 1696 | Read |
| `$tag$` bodies | My 2180 | Read as text |
| `@name`, `@'name'`, `@@scope.name` | My 1785, 2143 | Read, each part with quotes of its own |
| `sql_mode` set in the file: `ANSI_QUOTES`, `ANSI`, `NO_BACKSLASH_ESCAPES`, `ORACLE` | Lexer state | Read. Gap: a mode set elsewhere |
| Strings in sjis, gbk, big5 and similar | Lexer state | Gap. The second byte of a character can be a backslash |

### Definitions

| Construct | Source | State |
|---|---|---|
| Tables, columns, keys, options, partitions, `LIKE`, `AS` query in any form | My 3341, 7144, 7078, 6441. Ma 5010 | Read |
| `REFERENCES t (c)` in a column, a key and `ALTER TABLE` | My 7907 | Read |
| `REFERENCES t` without columns | My 7922 `opt_ref_list` | Read |
| Indexes, also `FULLTEXT`, `SPATIAL`, `VECTOR`, `WITHOUT OVERLAPS` | My 3585. Ma 2737 | Read |
| Views, `ALGORITHM`, `DEFINER`, `MATERIALIZED`, JSON duality views | My 18360, 18333, 18351 | Read |
| Views of `VALUES` and `TABLE t` | My 18427 | Read |
| Triggers, `FOLLOWS`, `PRECEDES` | My 18519 | Read |
| Triggers on several events and on columns | Ma 19476, 5005 | Read |
| Events | My 3650 | Read. Their symbol kind is `event` |
| Procedures, functions, all characteristics, `USING (library)` | My 18840, 18671, 3903 | Read. The library gives no edge |
| Loadable functions, JavaScript bodies | My 18601, 18811 | Read, the body is data |
| `OR REPLACE`, `AGGREGATE`, parameter defaults, `TYPE OF` | Ma 20983, 19932 | Read |
| `ALTER VIEW`, `ALTER EVENT ... DO` | My 8348, 8387 | Read. The references belong to the file, since the object is defined elsewhere |
| Packages in every `sql_mode` | Ma 20983, 20777, 20866 | Read as a `module` with its routines. Only the Oracle mode has an `AS` |
| Sequences, databases, users, roles, servers, tablespaces, libraries, masking policies, reference systems | My 2493 and 3394, Ma 2737 | Ignored. No other dialect has symbols for them |
| Other `ALTER`, every `DROP`, `RENAME` | My 2493 | Ignored |

### Routine bodies

| Construct | Source | State |
|---|---|---|
| Variables, conditions, handlers, cursors | My 4174 | Read |
| `IF`, `CASE`, `LOOP`, `WHILE`, `REPEAT`, labels | My 4907, 5373, 5594 | Read |
| `RETURN`, `SET`, `SIGNAL`, `FETCH` and others | My 4934, 4993 | Subqueries and calls are read |
| `FOR`, cursors with parameters, `OPEN c FOR` query | Ma 4840, 4591 | Read |
| Control flow outside of a routine | Ma 19180, 21310 | Read |
| `<<label>>`, `GOTO`, `RAISE`, `EXCEPTION`, `:=`, calls without `CALL`, `:NEW` | Ma 20549, 3998, 20563 | Read after `sql_mode=ORACLE` |
| `CALL name`, `CALL db.name(...)` | My 3991 | Read. Names match regardless of case and quotes |
| SQL in strings, `PREPARE`, `EXECUTE IMMEDIATE` | My 2660, Ma 2312 | Left out. Dynamic text, as in the PostgreSQL rules |

### Queries

| Construct | Source | State |
|---|---|---|
| `UNION`, `EXCEPT`, `INTERSECT`, `MINUS`, parentheses at any depth | My 10138, Ma 9435 | Read |
| `WHERE` and later clauses without `FROM` | My 10206 | Read |
| `VALUES ROW(...)`, `VALUES (...)` | My 10287, Ma 9306 | Read |
| `TABLE t` | My 10294 | Read |
| Modifiers, locking, `INTO`, `LIMIT`, `FETCH FIRST`, `ROWS EXAMINED`, `PROCEDURE` | My 10322, 10350, 13243, 13118. Ma 13505, 13476, 13731 | Read |
| `WITH`, also before `UPDATE` and `DELETE`, `CYCLE` | My 12842, Ma 16624 | Read |
| `WINDOW`, `QUALIFY`, `GROUPING SETS`, `ROLLUP` | My 12915, 12834, 13036 | Read |
| Joins without `ON`, in parentheses, `{ OJ }`, `STRAIGHT_JOIN` | My 12364, 12496, 12282 | Read |
| `LATERAL`, `JSON_TABLE`, `TABLESAMPLE`, index hints, `PARTITION` | My 12501, 12525, 11584, 12670, 12429 | Read |
| `FOR SYSTEM_TIME`, `FOR PORTION OF`, `(+)` | Ma 9739, 9728, 11628 | Read |
| Window functions, `FROM FIRST`, `IGNORE NULLS` | My 11595, 11716, 11700 | Read |
| `CAST`, `CONVERT`, `AT TIME ZONE`, `JSON_VALUE`, `TO_DATE`, `WEIGHT_STRING`, `MATCH` | My 12025, 12598, 10704. Ma 10777 | Read |
| Operators that the grammar lacks, `IS JSON`, `ESCAPE`, `INTERVAL` | My 10606, 10510. Ma 10213 | Read |

### Writes

| Construct | Source | State |
|---|---|---|
| `INSERT`, `REPLACE` with `VALUES`, `VALUE`, `SET` or a query | My 13698, 13835 | Read |
| `INSERT INTO t TABLE u` | My 13854 | Read |
| Subqueries in `ON DUPLICATE KEY UPDATE`, `RETURNING`, `ORDER BY` | My 14009, Ma 14902 | Read |
| `UPDATE`, `DELETE` of one or several tables, `DELETE HISTORY` | My 14023, 14079. Ma 14749 | Read. The tables that a `DELETE` names count as written. An `UPDATE` of several tables writes the first one |
| `LOAD DATA`, `LOAD XML`, `TRUNCATE` | My 15057, 14132 | Read |
| `EXPLAIN` and MariaDB's `ANALYZE` of a statement | My 14612, Ma 15620 | Read as that statement |
| `SET`, `SHOW`, `GRANT`, `DENY`, `LOCK`, `XA`, replication, plugins and the rest | My 2493, Ma 2220 | Ignored |

Both dialects accept a few things that only one of the servers has. A name with
a dollar, a double backtick or a digit at its start gets its symbol from the
reader, since the shared grammar cannot read it.

## Measured

The statements in the `.test` files under `mysql-test` of both servers were the
development corpus, without those that expect an error and those with variables
of the test tool. So were all `.sql` files of the three repositories. None of
them is part of this project.

| Corpus | Size | With an error before | Now |
|---|---|---|---|
| MySQL test statements | 131,314 | 1,222 | 13 |
| MariaDB test statements | 166,446 | 2,349 | 10 |
| `.sql` files | 462 | 41 | 17 |

Most of the 23 statements are no valid SQL: a wrong split of the test files, or
Perl. The others hold a string in cp932. Of the 17 files, 2 are templates and 3 test
the client or the test tool. The others hold statements that the servers
reject: a missing semicolon, a reserved word as a name or `LIMIT @x`.

An edit that breaks a statement was the second test: 890 files, which were the
fixtures, statements and files of the corpora, each with one token deleted,
doubled, misspelled (keywords only) or cut off after it. The share of damaged
files with a diagnostic:

| Damage | Shared rules, no dialect | This reader |
|---|---|---|
| Deleted token | 84.5% | 85.2% |
| Doubled token | 85.8% | 91.7% |
| Misspelled keyword | 93.3% | 94.8% |
| Cut off | 92.4% | 85.6% |
| No damage | 47.0% | 0.1% |

The shared rules already fail for almost half of the files without any damage.
On the 472 files that they accept, they find 71.8, 73.3, 87.5 and 86.0%, and
this reader 85.8, 90.5, 94.7 and 86.0%. What both miss is valid SQL as well,
such as a statement cut off before its `WHERE`.
