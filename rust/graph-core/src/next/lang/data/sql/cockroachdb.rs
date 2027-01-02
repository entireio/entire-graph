//! CockroachDB: PostgreSQL plus column families, inline and hash-sharded
//! indexes, `INTERLEAVE`, `UPSERT`, index hints (`table@index`) and `LOCALITY`.
use super::dialects::Pipeline;
use super::engines::{self, Doc, Engine, Grammar, Lexical};
use super::*;
use crate::next::pattern::bytes::Regex;

const BASE: BaseRules = BaseRules {
    inline_data: |src, masked| (ENGINE.inline)(src, masked),
    routines: |view| {
        // The PostgreSQL rules hide what they declare, with its errors.
        let errors = engines::errors(view.masked, &ENGINE);
        (postgresql::BASE.routines)(view);
        engines::mark(view.masked, errors);
    },
    calls: postgresql::BASE.calls,
};

pub(super) const RULES: SqlRules = SqlRules {
    // Not part of the pipeline for undetermined files, whose output stays.
    routines: |view| {
        let found = engines::project(view.masked, &ENGINE);
        view.masked.copy_from_slice(&found.text);
        view.code = scan(view.masked, Mask::Literals);
        view.declarations.extend(found.declarations);
    },
    clauses,
    tables: Some(|src| engines::sites(src, &ENGINE)),
    call_forms: |_, code| engines::only_calls(code, &ENGINE),
    references: |src, masked, dialect| {
        names::references(src, masked, dialect);
        // The bodies of routines are open only now.
        static OWN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"(?ix)\b(?P<verb>up)sert\s+into\b
                    | [\w"](?P<index>@(?:\{[^}]*\}|"[^"]*"|\w+))
                    | \b(?P<time>as\s+of\s+system\s+time\s+(?:-?'[^']*'|[\w.]+(?:\(\s*(?:'[^']*')?\s*\))?))"#,
            )
        });
        let code = scan(src, Mask::Literals);
        for c in OWN.captures_iter(&code) {
            if let Some(verb) = c.name("verb") {
                masked[verb.start()..verb.end()].copy_from_slice(b"IN");
            }
            for part in [c.name("index"), c.name("time")].into_iter().flatten() {
                blank(&mut masked[part.start()..part.end()]);
            }
        }
    },
    ..SqlRules::DEFAULT
};

pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BASE,
    guesses: &[SqlDialect::CockroachDb],
    clauses: &[SqlDialect::PostgreSql, SqlDialect::CockroachDb],
};

// The grammar and the PostgreSQL rules read the declarations. This only hides
// what they do not know.
pub(super) static ENGINE: Engine = Engine {
    lexical: Lexical {
        backslash: false,
        extra_comments: false,
        nested_comments: true,
        loose_names: false,
        backticks: false,
        dollar_quotes: true,
        names: b"$",
        commands: b"",
    },
    inline: |src, masked| {
        (postgresql::BASE.inline_data)(src, masked);
        engines::lexical(&masked.to_vec(), masked, &ENGINE.lexical);
    },
    blocks: false,
    utility: &[
        "abort",
        "analyze",
        "backup",
        "begin",
        "cancel",
        "checkpoint",
        "close",
        "commit",
        "deallocate",
        "declare",
        "discard",
        "end",
        "execute",
        "experimental",
        "export",
        "fetch",
        "import",
        "inspect",
        "move",
        "pause",
        "prepare",
        "reassign",
        "refresh",
        "release",
        "reset",
        "restore",
        "resume",
        "rollback",
        "savepoint",
        "scrub",
        "set",
        "show",
        "start",
        "unlisten",
        "use",
    ],
    abbreviations: &[],
    clauses: &[
        ("HASH|MERGE|LOOKUP|INVERTED|STRAIGHT &JOIN", ""),
        ("AS OF SYSTEM TIME #|- ?#", ""),
        ("AS OF SYSTEM TIME @ ?()", ""),
        ("NULLS FIRST|LAST", ""),
        ("WITH ORDINALITY", ""),
        ("DEFAULT VALUES", "SELECT 1"),
        ("IS ?NOT DISTINCT FROM", "<>"),
        ("FOR UPDATE|SHARE ?SKIP|NOWAIT ?LOCKED", ""),
        ("::: @ ?() ?[]", ""),
        (":: @ ?() ?[]", ""),
    ],
    exotic: &["both", "leading", "trailing", "for"],
    readable: engines::plain_delete,
    statement,
    tree: true,
    grammar: LazyLock::new(|| {
        Grammar::new(&[
            include_str!("grammars/common.grammar"),
            include_str!("grammars/cockroachdb.grammar"),
        ])
    }),
};

fn statement(doc: &mut Doc, a: usize, b: usize) -> bool {
    const DML: &[&str] = &[
        "select", "with", "insert", "upsert", "update", "delete", "merge",
    ];
    if doc.is(a, DML) {
        query(doc, a, b);
        // The grammar has no CTE that changes data.
        let changes = |i: usize| {
            doc.is(i, &DML[2..])
                && (doc.is(i - 1, &[")"])
                    || doc.is(i - 1, &["("]) && doc.is(i - 2, &["as", "materialized"]))
        };
        if doc.is(a, &["with"]) && (a + 3..b).any(changes) {
            doc.declared(None, a, b);
        }
        return true;
    }
    if doc
        .eat(a, "TABLE @")
        .is_some_and(|i| i == b || doc.eat(i, "UNION|EXCEPT|INTERSECT").is_some())
    {
        doc.declared(None, a, b);
        return true;
    }
    if let Some(at) = doc.eat(a, "EXPLAIN|EXPLAIN_ANALYZE ?ANALYZE|ANALYSE ?()") {
        if doc.is(at, DML) {
            doc.erase(a, at);
            return statement(doc, at, b);
        } else {
            doc.erase(a, b + 1);
        }
        return true;
    }
    if let Some(at) = doc.eat(
        a,
        "CREATE ?GLOBAL|LOCAL|UNLOGGED ?TEMPORARY|TEMP TABLE ?IF ?NOT ?EXISTS",
    ) {
        if let Some(name) = doc.name(at) {
            table(doc, name.end, b);
            if !doc.accepted(a, b) {
                doc.declared(Some(("table", &name)), a, b);
            }
        }
        return true;
    }
    if let Some(name) = doc
        .eat(a, "CREATE LOGICALLY REPLICATED TABLE")
        .and_then(|at| doc.name(at))
    {
        doc.declared(Some(("table", &name)), a, b);
        return true;
    }
    if let Some(at) = doc.eat(a, "CREATE ?OR ?REPLACE FUNCTION|PROCEDURE ?IF ?NOT ?EXISTS") {
        // The PostgreSQL rules read a body in a literal. This is the other form.
        let body = (at..b).find_map(|i| doc.eat(i, "BEGIN ATOMIC"));
        if let Some((name, body)) = doc.name(at).filter(|n| doc.open(n.end, b)).zip(body) {
            doc.declare("function", a, b, &name);
            // Before BEGIN ATOMIC
            doc.sign(name.end, body - 2, b);
            doc.erase(a, b + 1);
            doc.body(body, b - 1);
        }
        return true;
    }
    if doc
        .eat(a, "CREATE ?UNIQUE ?INVERTED|VECTOR INDEX")
        .is_some()
    {
        index(doc, a, b);
        return true;
    }
    if let Some(at) = doc.eat(a, "CREATE ?OR ?REPLACE ?TEMPORARY|TEMP ?MATERIALIZED VIEW") {
        let name = doc.name(at);
        let list = name
            .as_ref()
            .map_or(at, |n| doc.eat(n.end, "()").unwrap_or(n.end));
        if doc
            .eat(list, "?WITH ?() AS VALUES|TABLE")
            .is_some_and(|i| i < b)
        {
            if let Some(name) = name {
                doc.declared(Some(("view", &name)), a, b);
            }
        } else if let Some(select) = doc.as_query(at, b) {
            if let Some(options) = doc.find(at, select, &["with"]) {
                doc.erase(options, select - 1);
            }
            let end = (select..b)
                .find(|i| doc.eat(*i, "WITH ?NO DATA") == Some(b))
                .unwrap_or(b);
            doc.erase(end, b);
            query(doc, select, end);
            // The symbol must cover the query for its references to belong to
            // it, so the view is declared here if the grammar cannot read it.
            if let Some(name) = name.filter(|_| !doc.accepted(a, b)) {
                doc.declared(Some(("view", &name)), a, b);
            }
        }
        return true;
    }
    if doc.eat(a, "CREATE ?OR ?REPLACE TRIGGER").is_some() {
        // The grammar knows the other three events.
        for i in a..b {
            if doc.is(i, &["upsert"]) {
                doc.put(i, i + 1, "INSERT");
            }
        }
        if let Some(names) = doc.find(a, b, &["referencing"]) {
            let end = doc.find(names, b, &["for", "when", "execute"]).unwrap_or(b);
            doc.erase(names, end);
        }
        let table = doc.find(a, b, &["on"]).and_then(|on| doc.name(on + 1));
        if let Some(table) = table {
            doc.site("sql_trigger_table", &table);
        }
        return true;
    }
    if let Some(name) = doc.eat(a, "COPY").and_then(|at| doc.name(at)) {
        // STDIN is no table.
        let from = doc.find(name.end, b, &["from"]).is_some();
        doc.site(if from { "sql_write" } else { "sql_read" }, &name);
        doc.erase(a, b + 1);
        return true;
    }
    const OTHER: &[&str] = &[
        "changefeed",
        "database",
        "domain",
        "extension",
        "external",
        "language",
        "logical",
        "policy",
        "resource",
        "role",
        "schedule",
        "schema",
        "sequence",
        "statistics",
        "tenant",
        "type",
        "user",
        "virtual",
    ];
    const DROP: &[&str] = &[
        "aggregate",
        "cast",
        "collation",
        "conversion",
        "database",
        "domain",
        "extension",
        "external",
        "foreign",
        "function",
        "index",
        "language",
        "materialized",
        "operator",
        "owned",
        "policy",
        "procedure",
        "provisioned",
        "publication",
        "resource",
        "role",
        "rule",
        "schedule",
        "schedules",
        "schema",
        "sequence",
        "server",
        "subscription",
        "table",
        "tenant",
        "text",
        "trigger",
        "type",
        "user",
        "view",
        "virtual",
    ];
    const ALTER: &[&str] = &[
        "backup",
        "changefeed",
        "default",
        "domain",
        "function",
        "index",
        "job",
        "materialized",
        "partition",
        "policy",
        "procedure",
        "range",
        "view",
    ];
    let other = doc
        .eat(a, "CREATE ?OR ?REPLACE ?TEMPORARY|TEMP|TRUSTED ?PROCEDURAL")
        .is_some_and(|i| doc.is(i, OTHER))
        || doc.is(a, &["alter"]) && (doc.is(a + 1, OTHER) || doc.is(a + 1, ALTER))
        || doc.is(a, &["drop"]) && doc.is(a + 1, DROP)
        || doc.eat(a, "COMMENT ON").is_some()
        || doc.eat(a, "CHECK EXTERNAL CONNECTION").is_some()
        || doc.eat(a, "LOCK ?TABLE @").is_some();
    if other {
        doc.erase(a, b + 1);
    }
    other
}

fn query(doc: &mut Doc, a: usize, b: usize) {
    doc.query(a, b);
    if doc.is(a, &["upsert"]) {
        doc.put(a, a + 1, "INSERT");
    }
    for i in a..b {
        // The name stays as an alias at the end, to keep the statement's range.
        if doc.is(i, &["@"]) {
            if let Some(hint) = doc
                .eat(i, "@ {}|[]")
                .or_else(|| doc.name(i + 1).map(|_| i + 2))
            {
                doc.erase(i, if hint < b { hint } else { i + 1 });
            }
        }
    }
}

// Indexes and families in the list of columns become a column each, and what
// follows the list goes. An interleaved table depends on its parent.
fn table(doc: &mut Doc, open: usize, b: usize) {
    if !doc.open(open, b) {
        if let Some(select) = doc.as_query(open, b) {
            query(doc, select, b);
        }
        return;
    }
    let close = doc.close(open);
    let mut at = open + 1;
    while at < close {
        let end = doc.find(at, close, &[","]).unwrap_or(close);
        let extra = doc
            .eat(at, "?UNIQUE|INVERTED|VECTOR INDEX ?@ ()")
            .or_else(|| doc.eat(at, "FAMILY ?@ ()"));
        if extra.is_some() {
            doc.put(at, end, "_ int");
        } else {
            // The shared rules lose a short key of two columns.
            let mut i = at;
            if let Some(key) = doc
                .eat(at, "FOREIGN KEY ()")
                .or_else(|| doc.eat(at, "CONSTRAINT @ FOREIGN KEY ()"))
            {
                doc.put(at, key, "_ int");
                i = key;
            }
            while i < end {
                let found = QUALIFIERS
                    .iter()
                    .find_map(|(q, text)| Some((doc.eat(i, q)?, text)))
                    .filter(|(next, _)| *next <= end);
                if let Some((next, text)) = found {
                    doc.put(i, next, text);
                }
                i = found.map_or(doc.close(i) + 1, |f| f.0);
            }
        }
        at = end + 1;
    }
    let select = doc.as_query(close + 1, b);
    interleave(doc, close, select.unwrap_or(b));
    match select {
        Some(select) => query(doc, select, b),
        None => doc.erase(close + 1, b),
    }
}

const QUALIFIERS: &[(&str, &str)] = &[
    ("USING HASH ?WITH ?()", ""),
    ("WITH ()", ""),
    ("STORING|COVERING|INCLUDE ()", ""),
    ("CREATE ?IF ?NOT ?EXISTS FAMILY ?@", ""),
    ("FAMILY @", ""),
    ("NOT VISIBLE", ""),
    ("ON UPDATE @ ()", ""),
    ("AS () STORED|VIRTUAL", ""),
    ("GENERATED ALWAYS AS () STORED|VIRTUAL", ""),
    ("WHERE ~", ""),
    ("::: @ ?() ?[]", ""),
    ("STRING|BYTES|VARBIT|GEOMETRY|GEOGRAPHY ()", "text"),
];

fn index(doc: &mut Doc, a: usize, b: usize) {
    for i in a..b {
        if doc.is(i, &["inverted", "vector"]) && doc.is(i + 1, &["index"]) {
            doc.erase(i, i + 1);
        }
        if doc.is(i, &["("]) {
            interleave(doc, i, b);
            doc.erase(doc.close(i) + 1, b);
            return;
        }
    }
}

fn interleave(doc: &mut Doc, a: usize, b: usize) {
    let parent = (a..b).find_map(|i| doc.eat(i, "INTERLEAVE IN PARENT"));
    if let Some(parent) = parent.and_then(|i| doc.name(i)) {
        doc.site("sql_foreign_key", &parent);
    }
}

// Only project complete CockroachDB clauses. The grammar still checks the
// index operation, column list, and query, using the original byte offsets.
fn clauses(masked: &mut [u8], search: &[u8]) -> Option<usize> {
    const IDENT: &str = r#"(?:[a-z_\x80-\xff][a-z0-9_$\x80-\xff]*|"\s+")"#;
    static PATH: LazyLock<String> = LazyLock::new(|| format!(r"{IDENT}(?:\s*\.\s*{IDENT}){{0,2}}"));
    static INDEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i-u)(?:^|;)\s*(?:(?:drop|alter)\s+index\s+(?:if\s+exists\s+)?|comment\s+on\s+index\s+)({}\s*@)\s*({IDENT})",
            *PATH
        ))
    });
    static TABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i-u)(?:^|;)\s*create\s+(?:(?:temporary|temp)\s+)?table\s+(?:if\s+not\s+exists\s+)?{}\s*\(",
            *PATH
        ))
    });
    static LOCALITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i-u)^\s*(locality\s+(?:global|regional\s+by\s+table\s+in\s+primary\s+region))\s*(?:;|$)",
        )
    });
    static SELECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i-u)[();]|\bselect\b|\bis\s+(?:not\s+)?distinct\s+from\b|(?:\b(?:from|join)\s+|,\s*){}\s*(@\s*({IDENT}))|\b(?:from|where|group|order|having|limit|offset|fetch|for|union|except|intersect|window)\b",
            *PATH
        ))
    });

    for table in TABLE.find_iter(search) {
        let Some(end) = paren_end(search, table.end() - 1) else {
            continue;
        };
        if let Some(locality) = LOCALITY.captures(&search[end..]).and_then(|c| c.get(1)) {
            blank(&mut masked[end + locality.start()..end + locality.end()]);
        }
    }
    if !search.contains(&b'@') {
        return None;
    }
    let complete_index = |captures: &regex::bytes::Captures| {
        let Some(index) = captures.get(2) else {
            return false;
        };
        // A clause cannot supply a missing index name. Quoted names
        // include their delimiters and never match a bare keyword.
        !matches!(
            index.as_bytes().to_ascii_lowercase().as_slice(),
            b"all"
                | b"and"
                | b"any"
                | b"array"
                | b"asc"
                | b"asymmetric"
                | b"both"
                | b"case"
                | b"cast"
                | b"check"
                | b"collate"
                | b"column"
                | b"constraint"
                | b"create"
                | b"current_date"
                | b"current_role"
                | b"current_time"
                | b"current_timestamp"
                | b"current_user"
                | b"default"
                | b"deferrable"
                | b"desc"
                | b"distinct"
                | b"do"
                | b"else"
                | b"end"
                | b"false"
                | b"foreign"
                | b"from"
                | b"grant"
                | b"in"
                | b"initially"
                | b"into"
                | b"lateral"
                | b"leading"
                | b"localtime"
                | b"localtimestamp"
                | b"not"
                | b"null"
                | b"only"
                | b"or"
                | b"placing"
                | b"primary"
                | b"references"
                | b"returning"
                | b"select"
                | b"session_user"
                | b"some"
                | b"symmetric"
                | b"table"
                | b"then"
                | b"to"
                | b"trailing"
                | b"true"
                | b"unique"
                | b"user"
                | b"variadic"
                | b"when"
                | b"with"
                | b"as"
                | b"cascade"
                | b"restrict"
                | b"where"
                | b"join"
                | b"left"
                | b"right"
                | b"inner"
                | b"outer"
                | b"full"
                | b"cross"
                | b"natural"
                | b"on"
                | b"using"
                | b"group"
                | b"order"
                | b"having"
                | b"limit"
                | b"offset"
                | b"fetch"
                | b"for"
                | b"union"
                | b"except"
                | b"intersect"
                | b"window"
                | b"is"
        ) && !search.get(index.end()).is_some_and(|c| keyword_char(*c))
            && !matches!(
                search[index.end()..].trim_ascii_start().first(),
                Some(b'@' | b'.')
            )
    };
    for captures in INDEX.captures_iter(search) {
        let Some(captures_group1) = captures.get(1) else {
            continue;
        };
        if complete_index(&captures) {
            blank(&mut masked[captures_group1.range()]);
        }
    }

    // FROM can also introduce a function argument. Require a SELECT at
    // the same parenthesis depth before treating @ as an index hint.
    let mut invalid_hint = None;
    #[derive(Clone, Copy, Default)]
    struct Clause {
        selected: bool,
        tables: bool,
    }
    let mut selects = vec![Clause::default()];
    for captures in SELECT.captures_iter(search) {
        let Some(m) = captures.get(0) else {
            continue;
        };
        let Some(state) = selects.last_mut() else {
            break;
        };
        match m.as_bytes() {
            b";" => {
                selects.truncate(1);
                selects[0] = Clause::default();
            }
            b"(" => selects.push(Clause::default()),
            b")" => {
                if selects.len() > 1 {
                    selects.pop();
                }
            }
            _ if m.as_bytes()[0] == b',' && !state.tables => continue,
            _ if m.as_bytes()[0] != b','
                && m.start() > 0
                && keyword_char(search[m.start() - 1]) =>
            {
                continue
            }
            _ if m.as_bytes().eq_ignore_ascii_case(b"select") => {
                if !search.get(m.end()).is_some_and(|c| keyword_char(*c)) {
                    *state = Clause {
                        selected: true,
                        tables: false,
                    };
                }
            }
            _ if state.selected => {
                let Some(hint) = captures.get(1) else {
                    if !search.get(m.end()).is_some_and(|c| keyword_char(*c))
                        && !m.as_bytes()[..2].eq_ignore_ascii_case(b"is")
                    {
                        state.tables = m.as_bytes().eq_ignore_ascii_case(b"from");
                    }
                    continue;
                };
                state.tables = true;
                if !complete_index(&captures) {
                    invalid_hint.get_or_insert(hint.start());
                    continue;
                }
                if matches!(
                    search[m.end()..].trim_ascii_start().first(),
                    None | Some(b';')
                ) {
                    // Keep the terminal name as an alias so a view's span
                    // and signature still include the complete source.
                    masked[hint.start()] = b' ';
                } else {
                    blank(&mut masked[hint.range()]);
                }
            }
            _ => {}
        }
    }
    invalid_hint
}

#[test]
fn index_hints_and_locality_are_hidden() {
    for (sql, expected) in [
        (
            "CREATE TABLE a (id INT) LOCALITY GLOBAL;",
            "CREATE TABLE a (id INT)                ;",
        ),
        ("DROP INDEX app.a@by_id;", "DROP INDEX       by_id;"),
        (
            "SELECT * FROM a@by_id WHERE id = 1;",
            "SELECT * FROM a       WHERE id = 1;",
        ),
        // The last name stays as an alias to keep the statement's range.
        ("SELECT * FROM a@by_id;", "SELECT * FROM a by_id;"),
    ] {
        let p = super::prepare(sql.as_bytes(), SqlDialect::Generic);
        assert_eq!(String::from_utf8_lossy(&p.masked), expected);
        assert_eq!(p.invalid_hint, None);
        assert!(clean_tree(&p.masked).is_some(), "{sql}");
    }
}

#[test]
fn hint_without_an_index_is_invalid() {
    let p = super::prepare(b"SELECT * FROM a@ WHERE id = 1;", SqlDialect::Generic);
    assert_eq!(p.invalid_hint, Some(15));
    assert_invalid("SELECT * FROM a@ WHERE id = 1;");
    // FROM in a function argument does not introduce a table.
    let p = super::prepare(b"SELECT 1; extract(day FROM a@b);", SqlDialect::Generic);
    assert_eq!(p.invalid_hint, None);
}

#[test]
fn clauses_beyond_postgresql_are_hidden() {
    let sql = r#"CREATE TABLE app.public."Orders" (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(), total DECIMAL NOT NULL CREATE FAMILY money, note STRING FAMILY text,
  twice DECIMAL AS (total * 2) STORED, seen TIMESTAMPTZ DEFAULT now() ON UPDATE now(),
  INDEX by_total (total DESC) STORING (note), UNIQUE INDEX (note), INVERTED INDEX inv (note), FAMILY main (id, total),
  FOREIGN KEY (id) REFERENCES buyers (id) ON DELETE CASCADE
) WITH (ttl_expire_after = '1 day') LOCALITY REGIONAL BY ROW;
CREATE TABLE items (id INT, PRIMARY KEY (id) USING HASH WITH (bucket_count = 8)) INTERLEAVE IN PARENT app.orders (id);
CREATE INDEX by_hash ON items (id) USING HASH WITH (bucket_count = 4);
CREATE VIEW v AS SELECT id FROM items@{FORCE_INDEX=by_hash} INNER LOOKUP JOIN buyers@[1] USING (id);
UPSERT INTO items (id) VALUES (1:::INT8);
SELECT * FROM items@by_hash AS OF SYSTEM TIME '-10s';
SET CLUSTER SETTING a.b = true;
BACKUP DATABASE app INTO 'x';"#;
    let p = super::prepare(sql.as_bytes(), SqlDialect::CockroachDb);
    assert_eq!(p.masked.len(), sql.len());
    assert!(
        clean_tree(&p.masked).is_some(),
        "{}",
        String::from_utf8_lossy(&p.masked)
    );
    let file = engines::file(sql, SqlDialect::CockroachDb);
    let mut sites = Vec::new();
    assert!(tables::references(&file, |s| sites.push((s.table.join("."), s.line))).is_ok());
    let sites: Vec<_> = sites
        .iter()
        .map(|(table, line)| (table.as_str(), *line))
        .collect();
    assert_eq!(
        sites,
        [
            ("app.orders", 7),
            ("buyers", 5),
            ("items", 9),
            ("buyers", 9),
            ("items", 10),
            ("items", 11)
        ]
    );
}

#[test]
fn constructs_from_the_grammar_are_read() {
    engines::check(
        SqlDialect::CockroachDb,
        &[
            (
                "CREATE TABLE t (a STRING COLLATE en REFERENCES u ON DELETE CASCADE, b INT ON UPDATE 5, FOREIGN KEY (b) REFERENCES v (b) MATCH FULL);",
                &["table t"],
                &["t foreign_key u", "t foreign_key v"],
            ),
            ("CREATE TABLE t ();", &["table t"], &[]),
            ("CREATE TABLE t (a) AS SELECT a FROM u;", &["table t"], &["t read u"]),
            ("CREATE VIEW v AS TABLE t;", &["view v"], &["v read t"]),
            ("CREATE MATERIALIZED VIEW v (a) AS SELECT a FROM t WITH DATA;", &["view v"], &["v read t"]),
            (
                "WITH x AS (INSERT INTO t VALUES (1) RETURNING a) DELETE FROM u WHERE a IN (SELECT a FROM x);",
                &[],
                &["- write t", "- write u"],
            ),
            (
                "CREATE FUNCTION f() RETURNS INT LANGUAGE SQL BEGIN ATOMIC SELECT a FROM t; SELECT g(1); END;",
                &["function f"],
                &["f read t"],
            ),
            ("COPY t FROM STDIN; COPY u TO STDOUT;", &[], &["- write t", "- read u"]),
            // special_function: an overload by its number
            ("SELECT [FUNCTION 1074](x) FROM t;", &[], &["- read t"]),
            // A literal ends at its own tag, whatever other tags it holds.
            (
                "CREATE FUNCTION f() RETURNS INT LANGUAGE PLpgSQL AS $a$ BEGIN EXECUTE $b$ SELECT 1; $b$; RETURN 1; END $a$; CREATE TABLE t (a) AS SELECT a FROM u;",
                &["function f", "table t"],
                &["t read u"],
            ),
            // The body stays for the routine rules that find its tables.
            ("CREATE PROCEDURE p() LANGUAGE SQL AS $$ CALL q(); $$\n;", &["function p"], &[]),
            ("EXPLAIN (OPT) CREATE FUNCTION f() RETURNS INT LANGUAGE SQL AS $$ SELECT 1 $$;", &[], &[]),
            ("EXPLAIN ANALYZE (DISTSQL) SELECT a FROM t; DROP PROCEDURE p(INT); ALTER POLICY p ON t TO r;", &[], &["- read t"]),
        ],
    );
}

#[test]
fn a_literal_body_stays_for_the_routine_rules() {
    let sql = "CREATE FUNCTION f() RETURNS INT LANGUAGE SQL AS $$ SELECT a FROM t $$;";
    assert_eq!(
        engines::project(sql.as_bytes(), &ENGINE).text,
        sql.as_bytes()
    );
}

#[test]
fn malformed_statements_keep_the_diagnostic() {
    for sql in [
        "CREATE TABLE t (a INT,, b INT COLLATE x);",
        "CREATE MATERIALIZED VIEW v (a) AS SELECT a FROM t GROUP id;",
        "SELECT a FROM t WHERE ORDER BY a;",
        r#"SELECT "[2,2]" < # "[3,4]";"#,
    ] {
        assert!(!engines::read(sql, SqlDialect::CockroachDb).2, "{sql}");
    }
}

#[test]
fn a_routine_body_reads_its_tables() {
    let sql = "CREATE FUNCTION f() RETURNS INT LANGUAGE SQL AS $$
  UPSERT INTO a (id) VALUES (1);
  SELECT b.id FROM b@by_id AS OF SYSTEM TIME '-10s' JOIN c@{FORCE_INDEX=i} ON true;
$$;
EXPLAIN WITH d AS (DELETE FROM e RETURNING x) SELECT * FROM d;";
    let mut inv = Inventory {
        full: true,
        files: vec![engines::file(sql, SqlDialect::CockroachDb)],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut sites = Vec::new();
    assert!(tables::references(&inv.files[0], |s| sites.push((s.table.join("."), s.kind))).is_ok());
    sites.sort();
    let (read, write) = ("sql_read", "sql_write");
    let expected = [("a", write), ("b", read), ("c", read), ("e", write)];
    assert!(
        sites.iter().map(|(t, k)| (t.as_str(), *k)).eq(expected),
        "{sites:?}"
    );
}
