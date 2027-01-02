//! Teradata: table options, macros, LOCKING modifiers, abbreviated verbs and
//! the dot commands of BTEQ. Names never depend on case, quoted or not.
use super::dialects::Pipeline;
use super::engines::{self, Doc, Engine, Grammar, Lexical};
use super::*;

const BASE: BaseRules = BaseRules {
    inline_data: |_, _| {}, // `scan` has the whole text.
    routines: |view| engines::routines(view, &ENGINE),
    calls: shared::calls,
};

pub(super) const RULES: SqlRules = SqlRules {
    scan: Some(|src, mode| engines::scan(src, mode, &ENGINE)),
    tables: Some(|src| engines::sites(src, &ENGINE)),
    call_forms: |_, code| engines::only_calls(code, &ENGINE),
    ..SqlRules::DEFAULT
};

pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BASE,
    guesses: &[],
    clauses: &[],
};

pub(super) static ENGINE: Engine = Engine {
    lexical: Lexical {
        backslash: false,
        extra_comments: false,
        nested_comments: false,
        loose_names: false,
        backticks: false,
        dollar_quotes: false,
        names: b"#$",
        // A line that starts with an asterisk is a comment in BTEQ.
        commands: b".*",
    },
    inline: |src, masked| engines::lexical(src, masked, &ENGINE.lexical),
    blocks: true,
    utility: &[
        "abort", "alter", "begin", "bt", "call", "checkpoint", "collect", "comment", "commit",
        "database", "diagnostic", "drop", "flush", "incremental", "initiate", "logging", "dump", "echo", "end", "et", "exec", "execute",
        "explain", "give", "grant", "help", "modify", "rename", "restart", "revoke", "rollback",
        "set", "show", "ss",
    ],
    abbreviations: &["sel", "ins", "upd", "del"],
    clauses: &[
        ("LOCKING|LOCK ROW FOR|IN ACCESS|READ|SHARE|WRITE|EXCLUSIVE|EXCL|CHECKSUM|LOAD ?COMMITTED|UNCOMMITTED|OVERRIDE ?MODE ?NOWAIT", ""),
        ("LOCKING|LOCK TABLE|VIEW|DATABASE @ FOR|IN ACCESS|READ|SHARE|WRITE|EXCLUSIVE|EXCL|CHECKSUM|LOAD ?COMMITTED|UNCOMMITTED|OVERRIDE ?MODE ?NOWAIT", ""),
        ("LOCKING|LOCK @ FOR|IN ACCESS|READ|SHARE|WRITE|EXCLUSIVE|EXCL|CHECKSUM|LOAD ?COMMITTED|UNCOMMITTED|OVERRIDE ?MODE ?NOWAIT", ""),
        ("NULLS FIRST|LAST", ""),
        ("QUALIFY ~", ""),
        ("SAMPLE ~", ""),
        ("NORMALIZE ?ALL ?ON ?MEETS ?OR ?OVERLAPS", ""),
        ("EXPAND ON ~", ""),
        ("TOP # ?PERCENT", ""),
        ("WITH TIES", ""),
        ("LOGGING ?ALL ERRORS ?WITH ?NO ?LIMIT ?OF ?#", ""),
        ("HASH BY ~", ""),
        ("LOCAL &ORDER", ""),
        // Same number of operands, and room for no longer word.
        ("MINUS ?ALL", "UNION"),
        ("FORMAT|TITLE #", ""),
        ("( FORMAT|TITLE # )", ""),
        ("( NAMED @ )", ""),
        ("( ?NOT CASESPECIFIC|CS )", ""),
        ("( DATE|INTEGER|FLOAT|DECIMAL|CHAR|VARCHAR|SMALLINT|BIGINT|BYTEINT ?() ?, ?FORMAT|UC|CS ?# )", ""),
        ("GROUPING SETS ()", "1"),
        ("GROUP BY ROLLUP|CUBE ()", "GROUP BY 1"),
        ("INTERVAL # YEAR|MONTH|DAY|HOUR|MINUTE|SECOND ?() ?TO ?MONTH|HOUR|MINUTE|SECOND ?()", "1"),
        ("EQ|NE|LT|LE|GT|GE", "="),
        ("^=", "="),
        ("NOT =", "="),
        ("MOD", "/"),
        ("OVERLAPS", "="),
        ("NOT IN @", "= 1"),
        ("IN @", "= 1"),
        ("**", "*"),
        ("# XC|XCV|XCF|XB|XBV|XBF|XI", "1"),
        (": @", "_"),
        ("?", "1"),
    ],
    exotic: &["both", "leading", "trailing", "for", "using", "reset", "translate"],
    readable,
    statement,
    tree: false,
    grammar: LazyLock::new(|| {
        Grammar::new(&[
            include_str!("grammars/common.grammar"),
            include_str!("grammars/teradata.grammar"),
        ])
    }),
};

fn statement(doc: &mut Doc, a: usize, b: usize) -> bool {
    if doc.eat(a, "BEGIN|END ?TRANSACTION|WORK") == Some(b) {
        doc.erase(a, b + 1);
        return true;
    }
    if doc.is(a, &["using", "locking", "lock", "select", "with"]) {
        // USING (...) describes the record that BTEQ reads for the statement.
        let start = doc.eat(a, "USING ()").unwrap_or(a);
        doc.erase(a, start);
        query(doc, start, b);
        return true;
    }
    if doc.eat(a, "DELETE DATABASE|USER").is_some() {
        // Empties a whole database.
        doc.erase(a, b + 1);
        return true;
    }
    if doc.eat(a, "INSERT EXPLAIN").is_some() {
        // Keeps the plan of a request in a database of its own.
        let request = (a + 2..b).find(|i| doc.starts_query(*i));
        doc.erase(a, request.unwrap_or(b + 1));
        if let Some(request) = request {
            query(doc, request, b);
        }
        return true;
    }
    if doc.is(a, &["insert", "update", "delete"]) {
        doc.query(a, b);
        return true;
    }
    if let Some(at) = doc.eat(a, "CT").filter(|_| doc.name(a + 1).is_some()) {
        return table(doc, a, at, b);
    }
    if let Some(at) = doc.eat(a, "CV").filter(|_| doc.name(a + 1).is_some()) {
        return view(doc, a, at, b);
    }
    if let Some(at) = doc.eat(a, "CM").filter(|_| doc.name(a + 1).is_some()) {
        return macros(doc, a, at, b);
    }
    if doc.eat(a, "REPLACE QUERY LOGGING").is_some() {
        doc.erase(a, b + 1);
        return true;
    }
    let Some(at) = doc.eat(a, "CREATE|REPLACE") else {
        return false;
    };
    let modifiers = "?SET|MULTISET|GLOBAL|VOLATILE|FOREIGN ?SET|MULTISET|GLOBAL|VOLATILE|TEMPORARY|FOREIGN ?TEMPORARY|TRACE ?TRACE|TEMPORARY TABLE";
    if let Some(at) = doc.eat(at, modifiers) {
        return table(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "?RECURSIVE VIEW") {
        return view(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "ERROR TABLE") {
        // CREATE ERROR TABLE [name] FOR table. The default name is not in the file.
        let name = doc.name(at).filter(|_| !doc.is(at, &["for"]));
        let Some(source) = doc.find(at, b, &["for"]).and_then(|i| doc.name(i + 1)) else {
            return false;
        };
        if let Some(name) = name {
            doc.declare("table", a, b, &name);
            doc.site("sql_read", &source);
        }
        doc.erase(a, b + 1);
        return true;
    }
    if let Some(at) = doc.eat(at, "MACRO") {
        return macros(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "TRIGGER") {
        return doc.trigger(a, at, b);
    }
    if let Some(at) = doc.eat(at, "?SPECIFIC PROCEDURE|FUNCTION") {
        let Some(name) = doc.name(at).filter(|n| doc.open(n.end, b)) else {
            return false;
        };
        doc.declare("function", a, b, &name);
        let options = doc.close(name.end) + 1;
        const STARTS: &[&str] = &[
            "begin", "return", "select", "insert", "update", "delete", "merge", "call", "set",
            "if", "while", "for", "sel", "ins", "upd", "del",
        ];
        let body = doc.find(options, b, STARTS).unwrap_or(b);
        doc.sign(options, body, b);
        doc.body(body, b);
        doc.erase(a, body);
        return true;
    }
    if let Some(name) = doc.eat(at, "JOIN|HASH INDEX").and_then(|i| doc.name(i)) {
        // Both keep a copy of their tables' rows.
        if let Some(table) = doc
            .eat(at, "HASH")
            .and_then(|_| doc.find(name.end, b, &["on"]))
        {
            if let Some(table) = doc.name(table + 1) {
                doc.site("sql_read", &table);
            }
        }
        doc.declared(Some(("index", &name)), a, b);
        return true;
    }
    if let Some(at) = doc.eat(at, "?UNIQUE INDEX") {
        // A secondary index needs no name.
        if let Some(name) = doc.name(at).filter(|n| !doc.is(n.at, &["on", "all"])) {
            doc.declare("index", a, b, &name);
        }
        doc.erase(a, b + 1);
        return true;
    }
    const OTHER: &[&str] = &[
        "authorization",
        "cast",
        "constraint",
        "database",
        "foreign",
        "function",
        "glop",
        "map",
        "method",
        "ordering",
        "profile",
        "role",
        "schema",
        "server",
        "transform",
        "type",
        "user",
        "zone",
    ];
    if doc.is(at, OTHER) {
        doc.erase(a, b + 1);
        return true;
    }
    false
}

fn macros(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.name(at) else {
        return false;
    };
    let Some(open) = doc.eat(name.end, "?() AS &()") else {
        return false;
    };
    doc.declare("function", a, b, &name);
    doc.erase(a, b + 1);
    doc.body(open + 1, doc.close(open));
    true
}

fn table(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.name(at) else {
        return false;
    };
    // Options such as `, NO FALLBACK` stand between the name and the columns.
    let select = doc.as_query(name.end, b);
    let copy = (name.end..b)
        .find_map(|i| doc.eat(i, "AS &@"))
        .filter(|_| select.is_none());
    doc.declare("table", a, b, &name);
    if let Some(source) = copy.and_then(|i| doc.name(i)) {
        doc.site("sql_read", &source);
    }
    doc.foreign_keys(name.end, select.unwrap_or(b));
    let (open, end) = match select {
        Some(open) if doc.open(open, b) => (open + 1, doc.close(open)),
        Some(open) => (open, b),
        None => (b, b),
    };
    doc.erase(a, b + 1);
    if open < end {
        doc.statement_at(open, end);
    }
    true
}

fn view(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let (Some(name), Some(select)) = (doc.name(at), doc.as_query(at, b)) else {
        return false;
    };
    doc.declare("view", a, b, &name);
    let end = (select..b)
        .find(|i| doc.eat(*i, "WITH CHECK OPTION") == Some(b))
        .unwrap_or(b);
    doc.erase(a, b + 1);
    query_at(doc, select, end);
    true
}

// The query that follows LOCKING may start with an abbreviation.
fn query(doc: &mut Doc, a: usize, b: usize) {
    doc.erase(a, b + 1);
    query_at(doc, a, b);
}

fn query_at(doc: &mut Doc, a: usize, b: usize) {
    let mut start = a;
    while doc.is(start, &["locking", "lock"]) {
        let words = [
            "select", "sel", "with", "insert", "ins", "update", "upd", "delete", "del", "locking",
            "lock", "(",
        ];
        match (start + 1..b).find(|i| doc.is(*i, &words)) {
            Some(next) => start = next,
            None => return,
        }
    }
    doc.statement_at(start, b);
}

// The verbs also take a shorter form that the grammar does not know.
fn readable(doc: &Doc, a: usize, b: usize) -> bool {
    let from = doc.find(a, b, &["from"]);
    if doc.is(a, &["insert"]) {
        doc.eat(a, "INSERT INTO @").is_some()
            && doc.find(a, b, &["values", "select", "with"]).is_some()
    } else if doc.is(a, &["update"]) {
        // UPDATE target FROM source SET ... has the clauses in another order.
        let set = doc.find(a, b, &["set"]);
        from.is_none_or(|from| set.is_some_and(|set| set < from))
            && doc.find(a, b, &["else"]).is_none()
    } else {
        engines::plain_delete(doc, a, b)
    }
}

#[test]
fn tables_views_macros_and_routines_are_declared() {
    let sql = r#".LOGON tdp/user,it's;
.SET WIDTH 200
* don't read this
CREATE MULTISET TABLE shop.orders, NO FALLBACK, CHECKSUM = DEFAULT (
  id INTEGER NOT NULL, note VARCHAR(20) CHARACTER SET LATIN NOT CASESPECIFIC COMPRESS ('a', 'b'),
  buyer INTEGER REFERENCES WITH NO CHECK OPTION shop.buyers (id)
) UNIQUE PRIMARY INDEX (id) PARTITION BY RANGE_N(d BETWEEN DATE '2020-01-01' AND DATE '2030-12-31' EACH INTERVAL '1' MONTH);
.IF ERRORCODE <> 0 THEN .QUIT 1
CREATE VOLATILE TABLE vt AS (SEL id FROM shop.orders) WITH DATA ON COMMIT PRESERVE ROWS;
CREATE SET TABLE shop.copied AS "SHOP"."ORDERS" WITH NO DATA;
REPLACE VIEW shop.latest AS LOCKING ROW FOR ACCESS
SELECT TOP 5 id (FORMAT '999'), total MOD 2 FROM shop.orders WHERE id NE 3 QUALIFY ROW_NUMBER() OVER (PARTITION BY id ORDER BY d DESC) = 1;
REPLACE VIEW shop.short AS LOCKING TABLE shop.orders FOR ACCESS SEL * FROM shop.orders o, vt WHERE id IN (SELECT id FROM shop.copied);
REPLACE MACRO shop.one (wanted INTEGER) AS (
  SELECT id FROM shop.orders WHERE id = :wanted;
  UPD vt SET id = 1;
);
REPLACE PROCEDURE shop.run (IN a INTEGER, OUT n INTEGER)
BEGIN
  DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN SET n = 0; END;
  SELECT COUNT(*) INTO :n FROM vt;
  IF a = 1 THEN INSERT INTO shop.copied SELECT * FROM shop.orders; END IF;
  CALL shop.other(a);
  EXECUTE shop.one (a);
END;
REPLACE FUNCTION shop.twice (x INTEGER) RETURNS INTEGER LANGUAGE SQL CONTAINS SQL DETERMINISTIC
  SQL SECURITY DEFINER COLLATION INVOKER INLINE TYPE 1 RETURN x * 2;
CREATE TRIGGER shop.audit ENABLED AFTER INSERT ON shop.orders REFERENCING NEW AS n FOR EACH ROW
  ( INSERT INTO shop.copied (n.id); );
BT; UPDATE o FROM vt v SET id = 1 WHERE o.id = v.id; ET;
DELETE shop.orders ALL;
EXEC shop.one (1);
COLLECT STATISTICS ON shop.orders COLUMN (id);"#;
    let (symbols, sites, clean) = engines::read(sql, SqlDialect::Teradata);
    assert!(clean);
    assert_eq!(
        symbols,
        [
            "table shop.orders",
            "table vt",
            "table shop.copied",
            "view shop.latest",
            "view shop.short",
            "function shop.one",
            "function shop.run",
            "function shop.twice",
            "trigger shop.audit",
        ]
    );
    assert_eq!(
        sites,
        [
            "shop.orders foreign_key shop.buyers",
            "vt read shop.orders",
            "shop.copied read SHOP.ORDERS",
            "shop.latest read shop.orders",
            "shop.short read shop.orders",
            "shop.short read vt",
            "shop.short read shop.copied",
            "shop.one read shop.orders",
            "shop.one write vt",
            "shop.run read vt",
            "shop.run write shop.copied",
            "shop.run read shop.orders",
            "shop.audit trigger_table shop.orders",
            "shop.audit write shop.copied",
            "- write o",
            "- read vt",
            "- write shop.orders",
        ]
    );
}

#[test]
fn malformed_declarations_keep_the_diagnostic() {
    for sql in [
        "CREATE TABLE t, NO FALLBACK (id INTEGER,) PRIMARY INDEX (id);",
        "REPLACE MACRO m AS ();",
        "REPLACE VIEW v AS SELECT a FROM t GROUP id;",
        "REPLACE PROCEDURE p () BEGIN DELETE FROM t;",
    ] {
        assert!(!engines::read(sql, SqlDialect::Teradata).2, "{sql}");
    }
}

#[test]
fn constructs_from_the_reference_grammar_are_read() {
    engines::check(
        SqlDialect::Teradata,
        &[
            // TeradataSQLDDLParser.g4: create_replace_macro_stat
            (
                "CM m (a INTEGER) AS (SELECT * FROM t WHERE x = :a;);",
                &["function m"],
                &["m read t"],
            ),
            // create_error_table_stat
            ("CREATE ERROR TABLE e FOR t;", &["table e"], &["e read t"]),
            ("CREATE ERROR TABLE FOR t;", &[], &[]),
            // Neither names a table after its first words.
            (
                "DELETE DATABASE d ALL; DELETE USER u; INSERT EXPLAIN INTO q SELECT a FROM t;",
                &[],
                &["- read t"],
            ),
            // Join and hash indexes hold rows of their tables.
            (
                "CREATE JOIN INDEX j, NO FALLBACK AS SELECT a.x, b.y FROM db.a, b INNER JOIN c ON b.y = c.y PRIMARY INDEX (x); CREATE HASH INDEX h (x) ON a;",
                &["index j", "index h"],
                &["j read db.a", "j read b", "j read c", "h read a"],
            ),
            (
                "BEGIN LOGGING ON EACH ALL ON t; SELECT a FROM t;",
                &[],
                &["- read t"],
            ),
            (
                "INSERT INTO t SELECT * FROM s LOGGING ERRORS WITH LIMIT OF 5;",
                &[],
                &["- write t", "- read s"],
            ),
        ],
    );
}
