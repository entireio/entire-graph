//! DuckDB: macros, FROM-first queries, files as tables and star modifiers.
//! Names never depend on case, quoted or not.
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
    declared_name: Some(declared_name),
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
        nested_comments: true,
        loose_names: false,
        backticks: true,
        dollar_quotes: true,
        names: b"$",
        // The shell's .read, .mode and so on.
        commands: b".",
    },
    inline: |src, masked| engines::lexical(src, masked, &ENGINE.lexical),
    blocks: false,
    utility: &[
        "abort", "alter", "analyse", "analyze", "attach", "begin", "checkpoint", "comment", "commit",
        "connect", "deallocate", "desc", "destroy", "detach", "disconnect", "drop", "execute", "explain", "export", "force", "import",
        "install", "join", "load", "pragma", "prepare", "register", "reset", "rollback", "show", "start",
        "use", "vacuum",
    ],
    abbreviations: &[],
    clauses: &[
        ("* EXCLUDE|REPLACE|RENAME ()|@ ?REPLACE|RENAME ?() ?RENAME ?()", "*"),
        ("COLUMNS ()", "_"),
        ("POSITIONAL JOIN", "CROSS JOIN"),
        ("JOIN BY ()", "JOIN"),
        ("NULLS FIRST|LAST", ""),
        ("WITHIN GROUP ()", ""),
        // A comma may follow the last item.
        (", &FROM|)", ""),
        ("ASOF|SEMI|ANTI &LEFT|RIGHT|INNER|FULL|SEMI|ANTI|JOIN", ""),
        ("NEAREST # BY ~", "ON 1 = 1"),
        ("APPROX NEAREST # BY ~", "ON 1 = 1"),
        ("UNION ALL BY NAME", "UNION ALL"),
        ("UNION BY NAME", "UNION"),
        ("BY NAME|POSITION", ""),
        ("INSERT OR REPLACE|IGNORE INTO", "INSERT INTO"),
        ("DEFAULT VALUES", "SELECT 1"),
        ("ON CONFLICT ?() DO NOTHING", ""),
        ("ON CONFLICT ?() DO UPDATE SET ~ ?WHERE ~", ""),
        ("PIVOT|UNPIVOT ?INCLUDE ?NULLS ()", ""),
        ("QUALIFY ~", ""),
        ("USING SAMPLE ~", ""),
        ("TABLESAMPLE ~", ""),
        ("WITH ORDINALITY", ""),
        ("IN []", "IN (1)"),
        ("IN MAP {}", "IN (1)"),
        ("NOT IN @", "= 1"),
        ("IN @", "= 1"),
        ("USING KEY ()", ""),
        ("FILTER ()", ""),
        ("!", ""),
        ("GROUP BY ALL", "GROUP BY 1"),
        ("ORDER BY ALL", "ORDER BY 1"),
        ("GROUPING SETS ()", "1"),
        ("LIMIT # % #", "LIMIT 1"),
        ("LIMIT # %|PERCENT", "LIMIT 1"),
        ("INTERVAL #|@|() SECOND|SECONDS|MINUTE|MINUTES|HOUR|HOURS|DAY|DAYS|WEEK|WEEKS|MONTH|MONTHS|QUARTER|QUARTERS|YEAR|YEARS|MILLISECOND|MILLISECONDS|MICROSECOND|MICROSECONDS", "1"),
        ("IS ?NOT DISTINCT FROM", "<>"),
        ("DISTINCT ON ()", "DISTINCT"),
        ("TRY_CAST", "CAST"),
        (":: @ ?() ?[] ?[]", ""),
        ("MAP {}", "_"),
        ("//", "/"),
        ("**", "^"),
        ("==", "="),
        ("FROM #", "FROM _"),
        ("JOIN #", "JOIN _"),
    ],
    exotic: &["->", ":=", "=>", "from", ":", "lambda", "both", "leading", "trailing", "for", "order"],
    // MERGE can leave out the columns to change, and join with USING (column).
    readable: |doc, a, b| engines::plain_delete(doc, a, b) && doc.find(a, b, &["merge"]).is_none(),
    statement,
    tree: false,
    grammar: LazyLock::new(|| {
        Grammar::new(&[
            include_str!("grammars/common.grammar"),
            include_str!("grammars/duckdb.grammar"),
        ])
    }),
};

const HEAD: &str = "CREATE ?OR ?REPLACE ?PERSISTENT|LOCAL|GLOBAL|SECURE|UNLOGGED ?TEMP|TEMPORARY ?SECURE|RECURSIVE";

// A table can be named by a literal. The index knows it in double quotes.
fn declared_name(text: &str, name: &str) -> Option<Vec<String>> {
    let quoted = format!("'{}'", name.replace('\'', "''"));
    let (before, _) = text.split_once(&quoted)?;
    let header = !before.contains('(') && !before.contains('"');
    header.then(|| vec![format!("\"{}\"", name.replace('"', "\"\""))])
}

/// A literal after FROM names a file, or a table that has this name. Only the
/// index can tell, so it takes no edge without a definition.
fn literal_sources(doc: &mut Doc, a: usize, b: usize) {
    if doc.is(a, &["attach", "copy", "force", "install", "load"]) {
        return;
    }
    let mut around = Vec::new();
    for i in a..b {
        match doc.text(i) {
            b"(" => around.push(i),
            b")" => {
                around.pop();
            }
            text if text.first() == Some(&b'\'') && text.len() > 2 && i > a => {
                // trim(both FROM 'x') and x IS DISTINCT FROM 'y' have values.
                let call = around.last().and_then(|o| o.checked_sub(1));
                let value = call.is_some_and(|f| {
                    doc.is(f, &["extract", "overlay", "position", "substring", "trim"])
                }) || i > a + 1 && doc.is(i - 2, &["distinct"]);
                if doc.is(i - 1, &["from", "join"]) && !value {
                    let name = doc.literal(i).replace('"', "\"\"");
                    let offset = doc.content(i);
                    doc.argument_site("sql_read", offset, vec![format!("\"{name}\"")]);
                }
            }
            _ => {}
        }
    }
}

fn statement(doc: &mut Doc, a: usize, b: usize) -> bool {
    literal_sources(doc, a, b);
    if doc
        .eat(a, "UPDATE EXTENSIONS")
        .is_some_and(|i| i == b || doc.eat(i, "()") == Some(b))
    {
        doc.erase(a, b + 1);
        return true;
    }
    if doc.is(
        a,
        &[
            "select", "with", "insert", "update", "delete", "merge", "from",
        ],
    ) {
        query(doc, a, b);
        return true;
    }
    if doc.is(
        a,
        &[
            "pivot",
            "pivot_longer",
            "pivot_wider",
            "unpivot",
            "describe",
            "summarize",
            "copy",
            "table",
        ],
    ) {
        // These name their table directly after the verb.
        let at = doc.eat(a + 1, "?TABLE").unwrap_or(a + 1);
        if let Some(table) = doc
            .name(at)
            .filter(|n| !doc.starts_query(n.at) && !doc.open(n.end, b))
        {
            let write = doc.is(a, &["copy"]) && doc.find(at, b, &["from"]).is_some();
            doc.site(if write { "sql_write" } else { "sql_read" }, &table);
        }
        doc.subqueries(a, b);
        return true;
    }
    if doc
        .eat(a, "@ :=")
        .or_else(|| doc.eat(a, "$ @ :="))
        .is_some()
        && doc.src_starts(a, b'$')
    {
        doc.subqueries(a, b);
        return true;
    }
    let Some(at) = doc.eat(a, HEAD) else {
        return false;
    };
    // CREATE takes a statement after AS, not only a query.
    let kind = if doc.is(at, &["view"]) {
        "view"
    } else {
        "table"
    };
    if let Some(name) = doc
        .eat(at, "TABLE|VIEW ?IF ?NOT ?EXISTS")
        .and_then(|i| doc.new_name(i))
    {
        let list = doc.eat(name.end, "()").unwrap_or(name.end);
        if doc
            .eat(list, "AS PIVOT|UNPIVOT|TABLE")
            .is_some_and(|i| i < b)
        {
            doc.declared(Some((kind, &name)), a, b);
            return true;
        }
    }
    if let Some(at) = doc.eat(at, "TABLE ?IF ?NOT ?EXISTS") {
        return table(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "VIEW ?IF ?NOT ?EXISTS") {
        let (Some(name), Some(select)) = (doc.new_name(at), doc.as_query(at, b)) else {
            return false;
        };
        doc.declare("view", a, b, &name);
        keep(doc, a, select, b, b);
        return true;
    }
    if let Some(at) = doc.eat(at, "MACRO|FUNCTION ?IF ?NOT ?EXISTS") {
        return macros(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "TRIGGER ?IF ?NOT ?EXISTS") {
        return doc.trigger(a, at, b);
    }
    if let Some(at) = doc.eat(at, "?UNIQUE INDEX ?IF ?NOT ?EXISTS") {
        let at = doc.eat(at, "CONCURRENTLY").unwrap_or(at);
        if !doc.is(at, &["on"]) {
            let Some(name) = doc.name(at).filter(|n| doc.is(n.end, &["on"])) else {
                return false;
            };
            doc.declare("index", a, b, &name);
        }
        doc.erase(a, b + 1);
        return true;
    }
    if doc.is(
        at,
        &[
            "schema",
            "secret",
            "sequence",
            "type",
            "extension",
            "external",
        ],
    ) {
        // CREATE TYPE ... AS ENUM can take its values from a query.
        doc.subqueries(a, b);
        return true;
    }
    false
}

fn table(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.new_name(at) else {
        return false;
    };
    let select = doc.as_query(name.end, b);
    doc.declare("table", a, b, &name);
    doc.foreign_keys(name.end, select.unwrap_or(b));
    let start = select.unwrap_or(b);
    let end = (start..b)
        .find(|i| doc.eat(*i, "WITH ?NO DATA") == Some(b))
        .unwrap_or(b);
    keep(doc, a, start, end, b);
    true
}

// name(parameters) AS [TABLE] body, and more (parameters) AS body after commas.
fn macros(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.new_name(at) else {
        return false;
    };
    let mut bodies = Vec::new();
    let mut at = name.end;
    loop {
        let Some(body) = doc
            .eat(at, "() ?RETURNS")
            .and_then(|i| doc.find(i, b, &["as"]))
            .map(|i| i + 1)
            .filter(|i| *i < b)
        else {
            return false;
        };
        let next = (body..b).find(|i| doc.eat(*i, ", () AS").is_some());
        bodies.push((body, next.unwrap_or(b)));
        match next {
            Some(next) => at = next + 1,
            None => break,
        }
    }
    doc.declare("function", a, b, &name);
    doc.erase(a, b + 1);
    for (body, end) in bodies {
        if let Some(select) = doc.eat(body, "TABLE").filter(|i| doc.starts_query(*i)) {
            doc.statement_at(select, end);
            modifiers(doc, select, end);
        } else {
            doc.subqueries(body, end);
        }
    }
    true
}

fn keep(doc: &mut Doc, a: usize, select: usize, end: usize, b: usize) {
    doc.keep_query(a, select, end, b);
    modifiers(doc, select, end);
}

fn query(doc: &mut Doc, a: usize, b: usize) {
    doc.query(a, b);
    modifiers(doc, a, b);
}

// An alias can come first: `SELECT total: sum(x) FROM o: orders`.
fn modifiers(doc: &mut Doc, a: usize, b: usize) {
    if doc.is(a, &["from"]) {
        return;
    }
    if b > a && doc.is(b - 1, &[","]) {
        doc.erase(b - 1, b);
    }
    for i in a + 1..b {
        let alias = doc.is(i - 1, &["select", ",", "from", "join"]);
        if let Some(end) = doc.eat(i, "@ :").filter(|end| alias && *end == i + 2) {
            doc.erase(i, end);
        }
    }
}

#[test]
fn macros_tables_and_views_are_declared() {
    let sql = r#".mode box it's
CREATE TEMP TABLE main."Orders" (id INTEGER PRIMARY KEY, tags VARCHAR[], s STRUCT(a INT, b INT),
  two AS (id * 2), buyer INTEGER REFERENCES buyers (id));
CREATE OR REPLACE TABLE raw AS FROM 'orders.parquet';
CREATE TABLE copied AS SELECT * EXCLUDE (id) FROM db.main.orders WITH NO DATA;
CREATE MACRO doubled(x, y := 2) AS x * y;
CREATE MACRO top_id() AS (SELECT max(id) FROM raw);
CREATE OR REPLACE TEMP MACRO large(least) AS TABLE SELECT * FROM orders WHERE id > least,
  (least, most) AS TABLE FROM raw;
CREATE VIEW v AS SELECT COLUMNS('a.*'), list_transform([1, 2], lambda x: x + 1) AS l, {'a': 1} AS s,
  total: sum(id)::DECIMAL(10, 2) FROM o: "ORDERS" ASOF JOIN raw USING (id) GROUP BY ALL QUALIFY row_number() OVER () = 1;
CREATE TYPE mood AS ENUM (SELECT name FROM raw);
CREATE SEQUENCE ids START 1;
CREATE TRIGGER audit AFTER INSERT ON raw REFERENCING NEW TABLE AS n FOR EACH STATEMENT INSERT INTO copied SELECT * FROM n;
CREATE INDEX by_id ON raw (id);
SELECT id, ['a',] AS l, sum(x) OVER (PARTITION BY id ORDER BY x DESC NULLS LAST) FROM raw POSITIONAL JOIN copied;
WITH p AS (PIVOT raw ON id USING sum(x)) SELECT 1, 2, FROM p;
MERGE INTO raw USING copied USING (id) WHEN MATCHED THEN UPDATE;
INSERT OR REPLACE INTO raw BY NAME SELECT 1 AS id;
PIVOT raw ON id USING sum(x);
FROM raw JOIN copied USING (id);"#;
    let (symbols, sites, clean) = engines::read(sql, SqlDialect::DuckDb);
    assert!(clean);
    assert_eq!(
        symbols,
        [
            "table main.Orders",
            "table raw",
            "table copied",
            "function doubled",
            "function top_id",
            "function large",
            "view v",
            "trigger audit",
            "index by_id",
        ]
    );
    assert_eq!(
        sites,
        [
            "main.Orders foreign_key buyers",
            "raw read orders.parquet",
            "copied read db.main.orders",
            "top_id read raw",
            "large read orders",
            "large read raw",
            "v read ORDERS",
            "v read raw",
            "- read raw",
            "audit trigger_table raw",
            "audit write copied",
            "audit read _",
            "- read raw",
            "- read copied",
            "- read raw",
            "- write raw",
            "- read copied",
            "- write raw",
            "- read raw",
            "- read raw",
            "- read copied",
        ]
    );
}

#[test]
fn malformed_declarations_keep_the_diagnostic() {
    for sql in [
        "CREATE TABLE t (a INTEGER,,);",
        "CREATE MACRO f(x) AS ;",
        "CREATE MACRO f AS x;",
        "CREATE VIEW v AS SELECT a FROM t GROUP id;",
    ] {
        assert!(!engines::read(sql, SqlDialect::DuckDb).2, "{sql}");
    }
}

#[test]
fn constructs_from_the_vendor_tests_are_read() {
    engines::check(
        SqlDialect::DuckDb,
        &[
            // common.gram: List(D) <- D (',' D)* ','?
            ("CREATE TABLE t (a INTEGER,);", &["table t"], &[]),
            // expression.gram: CaseWhenThen takes a list
            ("SELECT CASE a WHEN 1, 2 THEN 'x' ELSE 'y' END FROM t;", &[], &["- read t"]),
            ("CREATE MACRO 'm'(a) AS a + 1;", &["function m"], &[]),
            // select.gram: WithMacroStatement
            ("WITH MACRO f(a) AS a + 1, c AS (SELECT a FROM t) SELECT f(a), interval FROM c;", &[], &["- read t"]),
            (
                "CREATE TRIGGER g AFTER INSERT ON t REFERENCING NEW TABLE AS n FOR EACH STATEMENT MERGE INTO u USING n ON (u.a = n.a) WHEN NOT MATCHED THEN INSERT VALUES (1, n.a);",
                &["trigger g"],
                &["g trigger_table t", "g write u"],
            ),
            ("CREATE MACRO f(x) RETURNS INTEGER AS x + 1;", &["function f"], &[]),
            ("CREATE INDEX ON t (a); CREATE INDEX CONCURRENTLY i ON t (a);", &["index i"], &[]),
            ("CREATE TABLE 'a b' (a INTEGER);", &["table a b"], &[]),
            ("CREATE VIEW v AS PIVOT t ON a USING sum(b);", &["view v"], &["v read t"]),
            ("CREATE TABLE c AS TABLE t UNION ALL SELECT a FROM u;", &["table c"], &["c read t", "c read u"]),
            ("SELECT * FROM (SUMMARIZE SELECT a FROM t);", &[], &["- read t"]),
            ("$x := (SELECT a FROM t); DISCONNECT;", &[], &["- read t"]),
            (
                "SELECT * FROM (SELECT a FROM t) MATCH_RECOGNIZE (ORDER BY a PATTERN (A+ B*) DEFINE A AS a > 1) LIMIT 10 %;",
                &[],
                &["- read t"],
            ),
        ],
    );
}

#[test]
fn a_literal_can_name_a_table() {
    let parts = |sql: &str, name| declared_name(sql, name).map(|p| p.join("."));
    assert_eq!(
        parts("CREATE TABLE 'My.File' (x INT)", "My.File").as_deref(),
        Some("\"My.File\"")
    );
    assert_eq!(parts("CREATE TABLE t (x TEXT DEFAULT 't')", "t"), None);
}
