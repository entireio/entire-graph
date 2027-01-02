//! ClickHouse: table engines, materialized views with a target, dictionaries
//! and lambda functions. Names are case-sensitive, quoted or not.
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
        backslash: true,
        extra_comments: true,
        nested_comments: true,
        loose_names: true,
        backticks: true,
        dollar_quotes: true,
        names: b"$",
        commands: b"",
    },
    inline: |src, masked| engines::lexical(src, masked, &ENGINE.lexical),
    blocks: false,
    utility: &[
        "alter", "attach", "backup", "begin", "check", "commit", "desc", "describe", "detach",
        "drop", "execute", "exchange", "exists", "explain", "grant", "kill", "move", "optimize", "rename",
        "restore", "revoke", "rollback", "show", "snapshot", "system", "table", "copy", "undrop", "use", "watch",
    ],
    abbreviations: &[],
    clauses: &[
        ("FINAL", ""),
        ("SAMPLE ~ ?OFFSET ~", ""),
        ("GLOBAL &IN|NOT|JOIN|PASTE|ANY|ALL|ASOF|SEMI|ANTI|LEFT|RIGHT|INNER|FULL", ""),
        ("PASTE JOIN", "CROSS JOIN"),
        ("ANY|ALL|ASOF|SEMI|ANTI &LEFT|RIGHT|INNER|FULL|OUTER|ANY|SEMI|ANTI|JOIN", ""),
        ("NULLS FIRST|LAST", ""),
        (", &FROM|)", ""),
        ("LEFT ARRAY JOIN ~", ""),
        ("ARRAY JOIN ~", ""),
        ("PREWHERE", "WHERE"),
        ("IN []", "IN (1)"),
        ("NOT IN @", "= 1"),
        ("IN @", "= 1"),
        ("USING @ ?, ?@ ?, ?@", "ON 1=1"),
        ("FROM #", "FROM _"),
        ("TRUNCATE ?TABLE IF EXISTS", "TRUNCATE TABLE"),
        ("ON CLUSTER @|#", ""),
        ("LIMIT # ?, ?# BY ~", ""),
        ("LIMIT # OFFSET # BY ~", ""),
        ("LIMIT # , #", "LIMIT 1"),
        ("WITH TOTALS|ROLLUP|CUBE|TIES", ""),
        ("WITH FILL ?FROM ~", ""),
        ("INTERPOLATE ()", ""),
        ("SETTINGS ~", ""),
        ("FORMAT @", ""),
        ("INTO OUTFILE # ~", ""),
        ("COMMENT #", ""),
        ("QUALIFY ~", ""),
        ("GROUP BY ALL", "GROUP BY 1"),
        ("ORDER BY ALL", "ORDER BY 1"),
        ("GROUPING SETS ()", "1"),
        ("INTERVAL #|@|() SECOND|SECONDS|MINUTE|MINUTES|HOUR|HOURS|DAY|DAYS|WEEK|WEEKS|MONTH|MONTHS|QUARTER|QUARTERS|YEAR|YEARS|MILLISECOND|MILLISECONDS|MICROSECOND|MICROSECONDS", "1"),
        ("* EXCEPT|REPLACE|APPLY|EXCLUDE ?STRICT ()|@ ?REPLACE|APPLY ?STRICT ?()", "*"),
        ("COLUMNS ()", "_"),
        ("DISTINCT ON ()", "DISTINCT"),
        ("IS ?NOT DISTINCT FROM", "<>"),
        ("DIV|MOD", "/"),
        (":: @ ?()", ""),
        ("<=>", "="),
        ("==", "="),
        (". #", ""),
        ("?", "+"),
        (":", "+"),
    ],
    exotic: &["->", "from", "both", "leading", "trailing", "for"],
    readable: engines::plain_delete,
    statement,
    tree: false,
    grammar: LazyLock::new(|| {
        Grammar::new(&[
            include_str!("grammars/common.grammar"),
            include_str!("grammars/clickhouse.grammar"),
        ])
    }),
};

const CLUSTER: &str = "ON CLUSTER @|#|{}";

// Tables that an expression names: on the right of IN, and in the arguments of
// functions. The projection replaces or ignores them.
fn relations(doc: &mut Doc, a: usize, b: usize) {
    // Names that stand for a value or a CTE and not for a table.
    let mut values = Vec::new();
    for i in a..b {
        if doc.is(i, &["as"]) {
            let cte = doc.open(i + 1, b);
            values.extend(
                [Some(i + 1), (cte && i > a).then(|| i - 1)]
                    .into_iter()
                    .flatten(),
            );
        }
        if doc.eat(i, "->").is_some() && i > a {
            values.extend((a..i).rev().take_while(|p| !doc.open(*p, b)).take(8));
        }
    }
    let values: Vec<_> = values.into_iter().map(|i| doc.literal(i)).collect();
    let table = |doc: &Doc, at: usize| {
        doc.name(at)
            .filter(|n| n.end <= b && !doc.open(n.end, b))
            .filter(|n| n.end > at + 1 || !values.contains(&doc.literal(at)))
    };
    // Here IN is followed by a database, a storage of users or a parent.
    let skipped = doc.is(a, &["show", "system", "grant", "revoke", "exists"])
        || doc
            .eat(
                a,
                "CREATE|ALTER|DROP ?OR ?REPLACE ?SETTINGS WORKLOAD|USER|ROLE|QUOTA|PROFILE",
            )
            .is_some();
    let mut skip = a;
    for i in a..b {
        if let Some(open) = doc.eat(i, "POSITION &(") {
            // POSITION(needle IN haystack).
            skip = doc.close(open).max(skip);
        }
        if i >= skip && !skipped && doc.is(i, &["in"]) && !doc.is(i + 1, &["partition"]) {
            if let Some(name) = table(doc, i + 1) {
                doc.site("sql_read", &name);
            }
        }
        if !doc.open(i + 1, b) {
            continue;
        }
        let function = doc.literal(i).to_ascii_lowercase();
        let close = doc.close(i + 1);
        let mut at = i + 2;
        match function.as_str() {
            "cluster" | "clusterallreplicas" => {
                // The name of the cluster comes first.
                let Some(comma) = doc.eat(at, "@|# ,") else {
                    continue;
                };
                at = comma;
            }
            "dictionary" | "loop" | "mergetreeindex" | "mergetreeprojection" | "merge" => {}
            "dicthas" | "dictisin" | "joinget" | "joingetornull" => {}
            name if name.starts_with("dictget") => {}
            _ => continue,
        }
        let lookup = function.starts_with("dict") || function.starts_with("joinget");
        let local = doc.eat(at, "CURRENTDATABASE ( ) ,");
        at = local.unwrap_or(at);
        let pair = doc
            .eat(at, "@|# , @|#")
            .filter(|_| !lookup && local.is_none());
        let single = doc.eat(at, "@|#").unwrap_or(close);
        if function == "merge" {
            let last = pair.unwrap_or(single);
            if last == close {
                let database = pair.map(|_| at);
                merged(doc, last - 1, database);
            }
        } else if let Some(end) = pair.filter(|end| *end == close || doc.literal(*end) == ",") {
            literals(doc, &[at, end - 1]);
        } else if single < close && doc.literal(single) != "," && doc.name(at).is_none() {
            // The name is computed.
        } else if doc.literal(at).contains('.') || doc.name(at).is_none() {
            literals(doc, &[at]);
        } else if let Some(name) = table(doc, at) {
            if name.end == close || doc.literal(name.end) == "," {
                doc.site("sql_read", &name);
            }
        }
    }
}

// A table whose name can be spelled in literals, also as one with a dot.
fn literals(doc: &mut Doc, tokens: &[usize]) {
    let text: Vec<_> = tokens.iter().map(|i| doc.literal(*i)).collect();
    let text = text.join(".");
    let parts: Vec<_> = text
        .split('.')
        .map(|p| p.trim_matches(['"', '`']).to_owned())
        .collect();
    let plain = |p: &String| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b == b'_' || b.is_ascii_alphanumeric() || !b.is_ascii())
    };
    if parts.len() < 3 && parts.iter().all(plain) {
        doc.argument_site("sql_read", doc.content(tokens[0]), parts);
    }
}

// Merge reads every table that an expression matches. Only an anchored one
// without patterns, such as `^(a|b)$`, says which.
fn merged(doc: &mut Doc, at: usize, database: Option<usize>) {
    let text = doc.literal(at);
    let Some(text) = text.strip_prefix('^').and_then(|t| t.strip_suffix('$')) else {
        return;
    };
    let group = text.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
    if group.is_none() && text.contains('|') {
        return;
    }
    let names: Vec<_> = group.unwrap_or(text).split('|').collect();
    let plain =
        |n: &&str| !n.is_empty() && n.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric());
    if names.iter().all(plain) {
        let mut offset = doc.content(at) + 1 + usize::from(group.is_some());
        for name in names {
            let mut parts: Vec<_> = database.iter().map(|i| doc.literal(*i)).collect();
            parts.push(name.to_owned());
            doc.argument_site(
                "sql_read",
                database.map_or(offset, |i| doc.content(i)),
                parts,
            );
            offset += name.len() + 1;
        }
    }
}

fn statement(doc: &mut Doc, a: usize, b: usize) -> bool {
    relations(doc, a, b);
    if doc.eat(a, "TRUNCATE ALL|DATABASE|TABLES").is_some() {
        // These name a database.
        doc.erase(a, b + 1);
        return true;
    }
    if doc.is(a, &["insert"]) {
        return insert(doc, a, b);
    }
    if doc.is(a, &["select", "with"]) {
        query(doc, a, b);
        return true;
    }
    let Some(at) = doc.eat(a, "CREATE|ATTACH|REPLACE ?OR ?REPLACE ?TEMPORARY") else {
        return false;
    };
    if let Some(at) = doc.eat(at, "TABLE ?IF ?NOT ?EXISTS") {
        return table(doc, a, at, b);
    }
    let view = doc.eat(at, "?MATERIALIZED|LIVE|WINDOW VIEW ?IF ?NOT ?EXISTS");
    if let Some(at) = view {
        let Some(name) = doc.name(at) else {
            return false;
        };
        let Some(select) = doc.as_query(name.end, b) else {
            // ATTACH names an existing view without its query.
            return false;
        };
        doc.declare("view", a, b, &name);
        let target = doc.find(name.end, select, &["to"]);
        if let Some(target) = target.and_then(|to| doc.name(to + 1)) {
            doc.site("sql_write", &target);
        }
        doc.keep_query(a, select, b, b);
        scalars(doc, select, b);
        return true;
    }
    if let Some(at) = doc.eat(at, "DICTIONARY ?IF ?NOT ?EXISTS") {
        return dictionary(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "FUNCTION ?IF ?NOT ?EXISTS") {
        let Some(name) = doc.name(at) else {
            return false;
        };
        let body = doc.eat(name.end, CLUSTER).unwrap_or(name.end);
        if doc.eat(body, "AS @|() -> &@|#|()|[]|-").is_none() {
            return false;
        }
        doc.declare("function", a, b, &name);
        doc.subqueries(a, b);
        return true;
    }
    if doc.is(at, &["handler"]) {
        if let Some(select) = doc.as_query(at, b) {
            doc.keep_query(a, select, b, b);
            return true;
        }
    }
    const OTHER: &[&str] = &[
        "database",
        "handler",
        "hypothetical",
        "iceberg",
        "index",
        "named",
        "policy",
        "profile",
        "quota",
        "resource",
        "role",
        "row",
        "settings",
        "token",
        "user",
        "workload",
        "unique",
        "masking",
    ];
    if doc.is(at, OTHER) {
        doc.erase(a, b + 1);
        return true;
    }
    false
}

fn table(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.name(at) else {
        return false;
    };
    let mut next = doc.eat(name.end, "UUID #").unwrap_or(name.end);
    next = doc.eat(next, CLUSTER).unwrap_or(next);
    let select = doc.as_query(next, b);
    if doc.open(next, b) {
        next = doc.close(next) + 1;
    }
    // CREATE TABLE b AS a copies the structure. AS f(...) reads a function.
    let copy = doc.eat(next, "?CLONE AS").and_then(|i| doc.name(i));
    doc.declare("table", a, b, &name);
    if select.is_none() {
        if let Some(copy) = copy.filter(|c| !doc.open(c.end, b)) {
            doc.site("sql_read", &copy);
        }
    }
    // Distributed(cluster, db, table) and Buffer(db, table, ...) forward to
    // another table.
    if let Some(engine) = doc.find(next, b, &["engine"]) {
        let args = doc.eat(engine, "ENGINE ?= DISTRIBUTED ( @|# ,");
        let args = args.or_else(|| doc.eat(engine, "ENGINE ?= BUFFER ("));
        if let Some(at) = args {
            forwards(doc, at, b);
        }
    }
    let query = select.unwrap_or(b);
    doc.keep_query(a, query, b, b);
    scalars(doc, query, b);
    true
}

fn forwards(doc: &mut Doc, at: usize, b: usize) {
    if doc.eat(at, "@|# , @|#").is_none_or(|end| end > b) {
        return;
    }
    let part = |i: usize| doc.literal(i).trim_matches(['"', '`']).to_owned();
    let mut named = vec![at, at + 2];
    named.retain(|i| !part(*i).is_empty());
    if let Some(first) = named.first() {
        let parts = named.iter().map(|i| part(*i)).collect();
        doc.argument_site("sql_read", doc.content(*first), parts);
    }
}

// A dictionary is read like a table, with FROM or dictGet.
fn dictionary(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    let Some(name) = doc.name(at) else {
        return false;
    };
    let list = doc.eat(name.end, CLUSTER).unwrap_or(name.end);
    doc.declare("table", a, b, &name);
    if let Some(source) = (list..b).find_map(|i| doc.eat(i, "SOURCE ( CLICKHOUSE (")) {
        let end = doc.close(source - 1);
        let value = |key: &str| (source..end).find(|i| doc.is(*i, &[key])).map(|i| i + 1);
        if let Some(table) = value("table") {
            let database = value("db");
            let mut parts: Vec<_> = database.map(|i| doc.literal(i)).into_iter().collect();
            parts.extend(doc.literal(table).split('.').map(str::to_owned));
            doc.argument_site("sql_read", doc.content(database.unwrap_or(table)), parts);
        }
    }
    doc.erase(a, b + 1);
    true
}

fn insert(doc: &mut Doc, a: usize, b: usize) -> bool {
    let Some(at) = doc.eat(a, "INSERT INTO ?TABLE") else {
        return false;
    };
    let function = doc.eat(at, "FUNCTION @ ()");
    let select = doc.find(at, b, &["select", "with", "from"]);
    if function.is_none() && select.is_none() && doc.find(at, b, &["format", "settings"]).is_none()
    {
        // Only VALUES, which the grammar reads once the lists are projected.
        if at == a + 2 {
            return false;
        }
    }
    if let Some(name) = doc.name(at).filter(|_| function.is_none()) {
        doc.site("sql_write", &name);
    }
    let query_start = select.unwrap_or(b);
    doc.keep_query(a, query_start, b, b);
    scalars(doc, query_start, b);
    true
}

fn query(doc: &mut Doc, a: usize, b: usize) {
    doc.query(a, b);
    scalars(doc, a, b);
}

// WITH expression AS name has no counterpart in the grammar. Neither has a
// WHERE after PREWHERE, which the projection already turned into the first one.
fn scalars(doc: &mut Doc, a: usize, b: usize) {
    // Many clauses can wait for a query that never comes.
    let mut queries = None;
    for i in a..b {
        if doc.is(i, &["prewhere"]) {
            if let Some(next) = doc.eat(i + 1, "~ &WHERE") {
                doc.put(next, next + 1, "AND");
            }
        }
        if !doc.is(i, &["with"]) || !(i == a || doc.is(i - 1, &["(", "as"])) {
            continue;
        }
        let first = doc.eat(i, "WITH ?RECURSIVE").unwrap_or(i + 1);
        let queries = queries.get_or_insert_with(|| doc.finds(a, b, &["select", "insert"]));
        let Some(end) = queries.get(first - a).copied().flatten() else {
            continue;
        };
        let (mut at, mut kept, mut last) = (first, None, first);
        while at < end {
            let stop = doc.find(at, end, &[","]).unwrap_or(end);
            let cte = doc.eat(at, "@ ?() AS ?MATERIALIZED (");
            if cte.is_some_and(|open| doc.starts_query(open)) {
                kept = Some(stop);
            } else {
                doc.hide_tables(at, stop);
                doc.erase(at, stop + usize::from(stop < end));
            }
            last = stop;
            at = stop + 1;
        }
        match kept {
            None => doc.erase(i, end),
            Some(stop) if stop < last => doc.erase(stop, stop + 1),
            Some(_) => {}
        }
    }
}

#[test]
fn tables_views_and_functions_are_declared() {
    let sql = r"CREATE TABLE IF NOT EXISTS shop.`Orders` ON CLUSTER '{cluster}' (
  id UInt64 CODEC(Delta, ZSTD), tags Array(LowCardinality(String)) DEFAULT [], # note; '
  total Decimal(10, 2) COMMENT 'it\'s; here', INDEX i total TYPE minmax GRANULARITY 4
) ENGINE = ReplicatedMergeTree('/x/{shard}', '{replica}')
PARTITION BY toYYYYMM(now()) ORDER BY (id, total) TTL d + INTERVAL 1 DAY SETTINGS index_granularity = 8192;
CREATE TABLE totals AS shop.Orders ENGINE = Memory; // it's a copy
CREATE TABLE all_orders AS shop.Orders ENGINE = Distributed(main, shop, 'Orders', rand());
CREATE OR REPLACE TABLE c ENGINE = Memory AS SELECT * EXCEPT (x) FROM totals FINAL;
CREATE MATERIALIZED VIEW mv ON CLUSTER main TO totals (id UInt64) AS
WITH 1 AS one, (SELECT max(id) FROM c) AS top, o AS (SELECT * FROM shop.Orders)
SELECT id, arrayMap((x, y) -> x + y, [1, 2], [3, 4]) AS m, t.1, quantile(0.9)(total)
FROM o GLOBAL ANY LEFT JOIN c USING (id) ARRAY JOIN m AS z
PREWHERE id > 0 WHERE total > {low:Float64} GROUP BY id WITH TOTALS SETTINGS max_threads = 1 COMMENT 'x';
CREATE DICTIONARY d (id UInt64, name String DEFAULT '') PRIMARY KEY id
SOURCE(CLICKHOUSE(TABLE 'Orders' DB 'shop')) LAYOUT(FLAT()) LIFETIME(300);
CREATE FUNCTION doubled AS (x) -> x * 2;
CREATE FUNCTION same AS x -> x;
INSERT INTO totals SETTINGS async_insert = 1 SELECT * FROM c;
INSERT INTO TABLE totals VALUES ([1], {'a': 1});
OPTIMIZE TABLE totals FINAL;
SELECT id FROM totals GLOBAL PASTE JOIN c;";
    let (symbols, sites, clean) = engines::read(sql, SqlDialect::ClickHouse);
    assert!(clean);
    assert_eq!(
        symbols,
        [
            "table shop.Orders",
            "table totals",
            "table all_orders",
            "table c",
            "view mv",
            "table d",
            "function doubled",
            "function same",
        ]
    );
    // The tree's own references are lower-cased until the reader of names
    // learns the dialect.
    assert_eq!(
        sites,
        [
            "totals read shop.Orders",
            "all_orders read shop.Orders",
            "all_orders read shop.Orders",
            "c read totals",
            "mv write totals",
            "mv read c",
            "mv read shop.Orders",
            "mv read c",
            "d read shop.Orders",
            "- write totals",
            "- read c",
            "- write totals",
            "- read totals",
            "- read c",
        ]
    );
}

#[test]
fn malformed_declarations_keep_the_diagnostic() {
    for sql in [
        "CREATE TABLE t (id UInt64,, x String) ENGINE = Memory;",
        "CREATE TABLE t (id) ENGINE = Memory;",
        "CREATE FUNCTION f AS (x) -> ;",
        "CREATE VIEW v AS SELECT a FROM t GROUP id;",
    ] {
        assert!(!engines::read(sql, SqlDialect::ClickHouse).2, "{sql}");
    }
}

#[test]
fn constructs_from_the_vendor_tests_are_read() {
    engines::check(
        SqlDialect::ClickHouse,
        &[
            ("CREATE WORKLOAD w IN all; CREATE USER u IN local_directory; SHOW TABLES IN db;", &[], &[]),
            ("DELETE FROM user WHERE a IN t;", &[], &["- write user", "- read t"]),
            // ParserCreateFunctionQuery: a function can come from a module.
            (
                "CREATE FUNCTION f LANGUAGE WASM FROM 'm' ARGUMENTS (UInt32) RETURNS Int32;",
                &["function f"],
                &[],
            ),
            ("SELECT x = 0x1.f7cp-4 FROM t;", &[], &["- read t"]),
            // IN can name a table, and functions name dictionaries and tables.
            (
                "WITH [1, 2] AS few, old AS (SELECT 1) SELECT id FROM t WHERE id IN few AND id IN db.users AND id GLOBAL NOT IN old AND position('a' IN name) > 0;",
                &[],
                &["- read t", "- read db.users"],
            ),
            (
                "CREATE VIEW v AS SELECT dictGet('db.names', 'name', id), dictGetOrDefault(codes, 'c', id, 0), dictHas(concat('a', 'b'), id), joinGet('j', 'x', id) FROM t;",
                &["view v"],
                &["v read db.names", "v read codes", "v read j", "v read t"],
            ),
            (
                "SELECT * FROM merge('db', '^(a|b)$'); SELECT * FROM merge('^logs_'); SELECT * FROM cluster('main', db, t); SELECT * FROM cluster('main', db.u); SELECT * FROM dictionary('d');",
                &[],
                &["- read db.a", "- read db.b", "- read db.t", "- read db.u", "- read d"],
            ),
            ("CREATE TABLE t ENGINE = MergeTree ORDER BY id EMPTY AS numbers(3);", &["table t"], &[]),
            // ParserIdentifier: a parameter stands for a name, here the database.
            (
                "CREATE TABLE {db:Identifier}.t (a UInt8) ENGINE = Memory; SELECT a FROM {db:Identifier}.t;",
                &["table t"],
                &["- read t"],
            ),
            // Lexer.cpp: a name can start with a digit, and 1e5 stays a number.
            ("CREATE VIEW 01_v AS SELECT 1e5 FROM 02_t;", &["view 01_v"], &["01_v read 02_t"]),
            ("CREATE TABLE t (a UInt8, b UInt8,) ENGINE = Memory;", &["table t"], &[]),
            ("TRUNCATE ALL TABLES FROM d LIKE '%x';", &[], &[]),
            ("SELECT a\u{a0}FROM\u{3000}t;", &[], &["- read t"]),
            // The grammar cannot read this query, so its tables come from here.
            (
                "WITH c AS (SELECT 1) SELECT a FROM t, c WHERE x IN (SELECT x FROM u) AND s GLOBAL NOT IN y FORMAT Null;",
                &[],
                &["- read t", "- read u", "- read y"],
            ),
        ],
    );
}
