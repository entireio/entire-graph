//! PostgreSQL: COPY data, routines and policies whose bodies are literals,
//! DO blocks, and the clauses the grammar rejects.
use super::*;
use crate::next::pattern::{bytes, Regex};
#[path = "postgresql_script.rs"]
mod script;
use dialects::Pipeline;
use statements::Flavor;

/// For a file known to be PostgreSQL. The rules below also read undetermined
/// files, where they must keep matching the production engine.
pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BaseRules {
        inline_data: |src, masked| statements::client(src, masked, Flavor::Postgres, script::fault),
        routines: |view| {
            statements::project(view, Flavor::Postgres, script::fault, script::declared)
        },
        calls: script::calls,
    },
    guesses: &[],
    clauses: &[],
};

/// The table references of one file, for `tables::references`.
pub(super) fn sites(content: &[u8]) -> TableSites {
    TableSites {
        sites: statements::sites(content, script::references(content)),
        ..TableSites::default()
    }
}

pub(super) const BASE: BaseRules = BaseRules {
    inline_data,
    routines,
    calls: shared::calls,
};

pub(super) const RULES: SqlRules = SqlRules {
    clauses,
    tables: Some(sites),
    ..SqlRules::DEFAULT
};

// The rows after COPY ... FROM stdin are data up to the closing \. line. An
// apostrophe in them must not open a literal.
pub(super) fn inline_data(src: &[u8], masked: &mut [u8]) {
    static COPY: LazyLock<bytes::Regex> = LazyLock::new(|| {
        bytes::Regex::new(
            r"(?ims)^[ \t]*copy\b[^\n]*\bfrom\s+stdin\b[^\n]*;[^\n]*\n.*?^\\\.[ \t]*\r?$",
        )
    });
    for m in COPY.find_iter(src) {
        blank(&mut masked[m.range()])
    }
}

// Functions and policies can contain bodies which are not SQL. Recover their
// declarations from the original text and hide them from the grammar.
fn routines(view: &mut BaseView) {
    if !view.in_do_block {
        project_do(view.dialect, view.masked)
    }
    let Ok(text) = std::str::from_utf8(view.masked) else {
        return;
    };
    let ddl = if crate::next::use_family("SQL") {
        whole_ddl(text)
    } else {
        production_ddl(text)
    };
    let (mut found, mut damaged) = (Vec::new(), Vec::new());
    let mut offset = 0;
    let mut line = 1;
    for (kind, name, range) in ddl {
        let (start, end) = (range.start, range.end);
        if kind == DAMAGED {
            // Nobody can say what this declares. Leave a mark that the grammar
            // reports.
            damaged.push(range);
            continue;
        }
        let block = &text[range];
        let name = name
            .split('.')
            .map(|s| s.trim().trim_matches(['"', 96 as char]))
            .collect::<Vec<_>>()
            .join(".");
        let signature = block
            .lines()
            .next()
            .unwrap_or("")
            .trim_end_matches(['{', ':', ';', ' ', '\t', '\r'])
            .to_owned();
        line += text[offset..start].bytes().filter(|&b| b == b'\n').count();
        let start_line = line;
        line += block.bytes().filter(|&b| b == b'\n').count();
        offset = end;
        let mut e = Entity {
            kind: kind.into(),
            name,
            signature,
            start_line,
            end_line: line,
            source_start_byte: start,
            source_end_byte: end,
            body_hash: hash(&normalize(block)),
            ..Default::default()
        };
        e.fingerprint = fingerprint(&e, block);
        found.push(e)
    }
    for e in &found {
        blank(&mut view.masked[e.source_start_byte..e.source_end_byte])
    }
    for range in damaged {
        view.masked[range.start] = b')';
        blank(&mut view.masked[range.start + 1..range.end]);
    }
    view.declarations.append(&mut found);
}

// Stands for the kind of a routine whose name cannot be read.
const DAMAGED: &str = "";

/// Kind, name and range of each routine or policy.
type Ddl<'a> = Vec<(&'static str, &'a str, std::ops::Range<usize>)>;

// The engine in production ends a body at any `$tag$`, and misses one with a
// space before the semicolon.
fn production_ddl(text: &str) -> Ddl<'_> {
    static DDL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)\bcreate\s+(?:(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?([^;(]+)\([^;]*?\bas\s+(?:\$[a-z0-9_]*\$.*?\$[a-z0-9_]*\$|'[^']+'(?:\s*,\s*'[^']+')?)(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?|policy\s+("[^"]+"|[^\s;]+)(?:[^;']|'(?:[^']|'')*')*);"#,
        )
    });
    DDL.captures_iter(text)
        .filter_map(|cap| {
            let (kind, name) = match cap.get(1) {
                Some(name) => ("function", name),
                None => ("policy", cap.get(2)?),
            };
            Some((kind, name.as_str(), cap.get(0)?.range()))
        })
        .collect()
}

// The header pattern takes all text before the parenthesis as the name. Only
// one name can stand there, its parts joined by dots. Two dots skip a schema.
fn one_name(text: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        let part = r#"(?:(?:u&|:)?"(?:[^"]|"")+"|`[^`]+`|\[[^\]]+\]|(?:\{[^}]*\}+|<[^>]*>|[^\s."`\[\]{}<>])+)"#;
        Regex::new(&format!(r"(?i)^\s*{part}(?:\s*\.(?:\s*\.)?\s*{part})*\s*$"))
    });
    NAME.is_match(text)
}

fn whole_ddl(text: &str) -> Ddl<'_> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)\bcreate\s+(?:(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?([^;(]+)\([^;]*?\bas\s+(?:(\$(?:[a-z_][a-z0-9_]*)?\$)|'[^']+'(?:\s*,\s*'[^']+')?)|policy\s+("[^"]+"|[^\s;]+)(?:[^;']|'(?:[^']|'')*')*)"#,
        )
    });
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?is)^(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?\s*;",
        )
    });
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(cap) = HEAD.captures_at(text, from) {
        let Some(head) = cap.get(0) else {
            break;
        };
        // Only its own tag closes a dollar quote.
        let body = match cap.get(2) {
            Some(tag) => text[head.end()..]
                .find(tag.as_str())
                .map(|at| head.end() + at + tag.len()),
            None => Some(head.end()),
        };
        let end = body.and_then(|at| TAIL.find(&text[at..]).map(|m| at + m.end()));
        let found = match (cap.get(1), cap.get(3)) {
            (Some(name), _) if !one_name(name.as_str()) => Some((DAMAGED, name.as_str())),
            (Some(name), _) => Some(("function", name.as_str())),
            (None, name) => name.map(|name| ("policy", name.as_str())),
        };
        if let (Some(end), Some((kind, name))) = (end, found) {
            out.push((kind, name, head.start()..end));
        }
        from = end.unwrap_or(head.end());
    }
    out
}

fn project_do(dialect: SqlDialect, masked: &mut [u8]) {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bdo\s+(?:language\s+(['"\w]+)\s+)?(\$[\w]*\$|e?')"#));
    static SUFFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)^\s*(?:language\s+(['"\w]+)\s*)?;"#));
    static DDL: LazyLock<bytes::Regex> = LazyLock::new(|| {
        bytes::Regex::new(
            r"(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:unlogged|temporary|temp|unique)\s+)?(?:table|index|view|materialized\s+view|type|schema|function|procedure|trigger|policy)\b[^;]*;",
        )
    });
    let original = masked.to_vec();
    let Ok(text) = std::str::from_utf8(&original) else {
        return;
    };
    let search = dialect.scan(&original, Mask::Literals);
    let mut cursor = 0;
    for cap in PREFIX.captures_iter(text) {
        let Some(cap_match0) = cap.get(0) else {
            continue;
        };
        let start = cap_match0.start();
        if start < cursor || search[start] == b' ' {
            continue;
        }
        let Some(tag) = cap.get(2) else {
            continue;
        };
        let (end, tail) = if tag.as_str().ends_with(39 as char) {
            // A quoted DO body uses doubled quotes and, for E strings,
            // backslash escapes. Do not consume an unterminated literal.
            let mut pos = tag.end();
            let escaped = tag.len() == 2;
            while pos < original.len() {
                if escaped && original[pos] == 92 {
                    pos += 2;
                } else if original[pos] == 39 {
                    if original.get(pos + 1) != Some(&39) {
                        break;
                    }
                    pos += 2;
                } else {
                    pos += 1
                }
            }
            if pos >= original.len() {
                break;
            }
            (pos, pos + 1)
        } else {
            let Some(rel) = text[tag.end()..].find(tag.as_str()) else {
                continue;
            };
            let end = tag.end() + rel;
            (end, end + tag.len())
        };
        let Some(suffix) = SUFFIX.captures(&text[tail..]) else {
            continue;
        };
        if cap.get(1).is_some() && suffix.get(1).is_some() {
            continue;
        }
        cursor = tail + suffix[0].len();
        blank(&mut masked[start..cursor]);
        if cap.get(1).or_else(|| suffix.get(1)).is_some_and(|m| {
            !m.as_str()
                .trim_matches([39 as char, '"'])
                .eq_ignore_ascii_case("plpgsql")
        }) {
            continue;
        }
        let source = dialect.scan(&original[tag.end()..end], Mask::Comments);
        let visible = dialect.scan(&source, Mask::Literals);
        let projection = &mut masked[tag.end()..end];
        let mut any = false;
        for m in DDL.find_iter(&visible) {
            projection[m.range()].copy_from_slice(&source[m.range()]);
            any = true
        }
        if any {
            let sql = prepared(projection, projection.to_vec(), dialect, true);
            if sql.tree.is_none() && clean_tree(&sql.masked).is_none() {
                blank(projection)
            }
        }
    }
}

// The regexes mix standard SQL with PostgreSQL inside one alternation, and a
// later rule overwrites an earlier one where their matches overlap. Splitting
// or reordering this list changes the output, so it stays whole.
// PARTITION BY belongs to a table only after its columns. Inside parentheses it
// is part of a window, and what follows it is the rest of a query.
fn partitions_a_window(search: &[u8], clause: &std::ops::Range<usize>) -> bool {
    static BY: LazyLock<bytes::Regex> =
        LazyLock::new(|| bytes::Regex::new(r"(?i-u)^\s+partition\s+by\b"));
    static CREATE: LazyLock<bytes::Regex> = LazyLock::new(|| {
        bytes::Regex::new(r"(?i-u)\bcreate\s+(?:\w+\s+){0,4}(?:table|index|view)\b")
    });
    if !BY.is_match(&search[clause.clone()]) {
        return false;
    }
    let before = &search[..clause.start];
    let statement = before
        .iter()
        .rposition(|c| *c == b';')
        .map_or(0, |at| at + 1);
    let Some(create) = CREATE.find_iter(&before[statement..]).last() else {
        return true;
    };
    let count = |c| {
        before[statement + create.end()..]
            .iter()
            .filter(|b| **b == c)
            .count()
    };
    count(b'(') != count(b')')
}

fn clauses(masked: &mut [u8], search: &[u8]) -> Option<usize> {
    static RULES: LazyLock<Vec<(bytes::Regex, &'static [u8])>> = LazyLock::new(|| {
        let rules: &[(&str, &[u8])] = &[
            (r"\bvector\s*\([^)]*\)", b"text"),
            (r"\btimestamptz\b", b"timestamp"),
            (r"\bbigserial\b", b"bigint"),
            (r"\bcurrent_date\b", b"now()"),
            (r"\bis\s+distinct\s+from\b", b"<>"),
            (r"\bcross\s+join\s+lateral\b", b"cross join"),
            (r"\bexplain\s*\([^)]*\)", b""),
            (r"\s+partition\s+of\b[^;]*", b" (partition_dummy int)"),
            (r"\s+partition\s+by\b[^;]*", b""),
            (r"\bgenerated\s+always\s+as\s*\([^;]*?\)\s+stored", b""),
            (
                r"\bcreate\s+(?:access\s+method|operator|type|aggregate|text\s+search|collation|statistics|transform|domain|cast)\b[^;]*;",
                b"",
            ),
            (
                r"\balter\s+(?:default\s+privileges|operator|extension|text\s+search|table|function)\b[^;]*;",
                b"",
            ),
            (
                r"\b(?:create|alter|drop)\s+(?:foreign\s+data\s+wrapper|server|user\s+mapping|event\s+trigger|publication|subscription)\b[^;]*;",
                b"",
            ),
            (
                r"\bcomment\s+on\s+(?:(?:access\s+method|operator(?:\s+(?:family|class))?|aggregate|type|domain|collation|text\s+search\s+\w+|transform|extension|cast|function|procedure|language|server|publication|subscription)\b[^;]*|(?:constraint|conversion|policy|rule|statistics|event\s+trigger|foreign\s+(?:data\s+wrapper|table)|large\s+object|procedural\s+language|routine)\s+[^;\s][^;]*?\s+is\s+(?:null|(?:e|u&)?'\s*'|\$[a-z_0-9]*\$\s*\$[a-z_0-9]*\$)\s*);",
                b"",
            ),
            (
                r"\b(?:grant|revoke|notify|delete\s+from|drop\s+(?:function|trigger|policy))\b[^;]*;",
                b"",
            ),
            (
                r"\bdrop\s+(?:collation|domain|extension|foreign\s+table|index|materialized\s+view|schema|sequence|statistics|table|type|view)\b[^;,]*,[^;]*;",
                b"",
            ),
            (r"(?m)^[ \t]*(?:copy|set\s+search_path|load)\b[^;]*;", b""),
            (r"(?m)^[ \t]*\\[a-z]+[^\n]*", b""),
            (
                r"\\(?:gset|gexec|gdesc|watch|if|elif|else|endif|quit|q)\b[^\n\r]*",
                b"",
            ),
            (r"\bon\s+conflict\b[^;]*", b""),
            (
                r"\s+(?:using\s+[a-z0-9_]+|vector_[a-z0-9_]+_ops|with\s+ordinality)\b",
                b"",
            ),
            (r"::\s*[a-z_][a-z0-9_]*(?:\[\])?", b""),
        ];
        rules
            .iter()
            .map(|(p, r)| (bytes::Regex::new(&format!("(?is-u){p}")), *r))
            .collect()
    });
    // MERGE requires its USING source. The USING mask below is for
    // index methods, not the join clause in a MERGE statement.
    static MERGE: LazyLock<bytes::Regex> =
        LazyLock::new(|| bytes::Regex::new(r"(?i)\bmerge\s+into\b[^;]*"));
    let merges: Vec<_> = MERGE.find_iter(search).collect();
    let sql = crate::next::use_family("SQL");
    for (rule, sub) in RULES.iter() {
        for m in rule.find_iter(search) {
            if sql && partitions_a_window(search, &m.range()) {
                continue;
            }
            if m.as_bytes()
                .trim_ascii_start()
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"using"))
                && merges
                    .get(merges.partition_point(|q| q.end() <= m.start()))
                    .is_some_and(|q| q.range().contains(&m.start()))
            {
                continue;
            }
            replacement(&mut masked[m.range()], sub)
        }
    }
    static KEY: LazyLock<bytes::Regex> =
        LazyLock::new(|| bytes::Regex::new(r"(?im)^[ \t]*(key)\s+[a-z]"));
    for m in KEY.captures_iter(search) {
        let Some(m_group1) = m.get(1) else {
            continue;
        };
        masked[m_group1.range()].copy_from_slice(b"ky_")
    }
    None
}

#[test]
fn valid_tokens_survive_the_other_dialects() {
    for src in [
        "CREATE VIEW v AS SELECT\n go\n FROM t;",
        "CREATE VIEW v AS SELECT items [idx] FROM t;",
        "CREATE VIEW v AS SELECT cardinality(ARRAY [foo]) FROM t;",
    ] {
        let p = super::prepare(src.as_bytes(), SqlDialect::Generic);
        assert_eq!(p.masked, src.as_bytes(), "{src}");
        assert!(p.tree.is_some(), "{src}");
    }
}

#[test]
fn copy_rows_and_policy_literals_do_not_hide_later_declarations() {
    let sql = "CREATE POLICY read ON x USING (v = 'a;b');\nCOPY data FROM stdin;\n1\t'unterminated\n\\.\nCREATE TABLE tail (id integer);\n";
    let inv = inventory(sql);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let found: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.signature.as_str(), s.start_line))
        .collect();
    assert_eq!(
        found,
        [
            ("CREATE POLICY read ON x USING (v = 'a;b')", 1),
            ("CREATE TABLE tail (id integer)", 5)
        ]
    );
}

#[test]
fn routine_bodies_in_literals_are_declarations() {
    let sql = "CREATE OR REPLACE FUNCTION \"app\".run(a int) RETURNS int AS $f$\nSELECT ';';\n$f$ LANGUAGE SQL IMMUTABLE;\nCREATE PROCEDURE job() LANGUAGE SQL AS 'SELECT 1;';";
    let p = super::prepare(sql.as_bytes(), SqlDialect::Generic);
    let found: Vec<_> = p
        .ddl
        .iter()
        .map(|e| (e.kind.as_str(), e.name.as_str(), e.start_line, e.end_line))
        .collect();
    assert_eq!(
        found,
        [("function", "app.run", 1, 3), ("function", "job", 4, 4)]
    );
    assert!(p.masked.trim_ascii().is_empty());
}

#[test]
fn do_blocks_project_static_plpgsql_declarations() {
    for (sql, expected) in [
        (
            "DO $$ BEGIN CREATE TABLE IF NOT EXISTS a (id int); EXECUTE 'CREATE TABLE b (id int);'; END $$;",
            &["table a"][..],
        ),
        ("DO LANGUAGE plpgsql 'BEGIN CREATE TABLE a (id int); END';", &["table a"]),
        ("DO $$ CREATE TABLE a (id int); $$ LANGUAGE plpython3u;", &[]),
    ] {
        assert_symbols(sql, expected);
    }
    // An invalid declaration hides its block, not the rest of the file.
    let sql = "DO $$ BEGIN CREATE TABLE a (; END $$;\nCREATE TABLE b (id int);";
    let masked = super::prepare(sql.as_bytes(), SqlDialect::Generic).masked;
    assert_eq!(
        String::from_utf8_lossy(&masked).trim(),
        "CREATE TABLE b (id int);"
    );
    assert_rejects(SqlDialect::PostgreSql, sql);
}

// Each rule keeps offsets, so compare without the padding.
#[test]
fn clauses_project_onto_the_grammar() {
    for (sql, expected) in [
        ("SELECT a::text[], b::int;", "SELECT a, b;"),
        ("SELECT now() - current_date;", "SELECT now() - now();"),
        (
            "SELECT * FROM a WHERE x IS DISTINCT FROM y;",
            "SELECT * FROM a WHERE x <> y;",
        ),
        (
            "CREATE TABLE a (id bigserial, t timestamptz, v vector(3));",
            "CREATE TABLE a (id bigint, t timestamp, v text);",
        ),
        (
            "CREATE TABLE a PARTITION OF b FOR VALUES IN (1);",
            "CREATE TABLE a (partition_dummy int);",
        ),
        (
            "CREATE TABLE a (id int) PARTITION BY LIST (id);",
            "CREATE TABLE a (id int);",
        ),
        (
            "CREATE INDEX i ON a USING gin (b);",
            "CREATE INDEX i ON a (b);",
        ),
        (
            "INSERT INTO a VALUES (1) ON CONFLICT DO NOTHING;",
            "INSERT INTO a VALUES (1);",
        ),
        ("EXPLAIN (ANALYZE) SELECT 1;", "SELECT 1;"),
        (
            "CREATE EXTENSION x;\n\\set a 1\nSELECT 1 \\gset",
            "CREATE EXTENSION x; SELECT 1",
        ),
        (
            "GRANT SELECT ON a TO b; DELETE FROM a; SELECT 1;",
            "SELECT 1;",
        ),
        ("SELECT 'x::int; GRANT';", "SELECT 'x::int; GRANT';"),
        (
            "CREATE TABLE a (\n key text);",
            "CREATE TABLE a ( ky_ text);",
        ),
        // A later rule wins where two overlap.
        ("DELETE FROM a WHERE d = current_date;", ""),
        ("COPY a TO 'x' WITH (d timestamptz);", ""),
    ] {
        let masked = super::prepare(sql.as_bytes(), SqlDialect::Generic).masked;
        assert_eq!(masked.len(), sql.len());
        let text = String::from_utf8(masked).expect("SQL");
        let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let compact = compact
            .replace(" ,", ",")
            .replace(" ;", ";")
            .replace(" )", ")");
        assert_eq!(compact, expected, "{sql}");
    }
}

#[test]
fn merge_keeps_its_source_when_index_methods_are_hidden() {
    assert_symbols(
        "CREATE TABLE dst (id INT); MERGE INTO dst d USING src s ON d.id = s.id WHEN MATCHED THEN UPDATE SET name = s.name WHEN NOT MATCHED THEN INSERT (id) VALUES (s.id);",
        &["table dst"],
    );
    assert_invalid("MERGE INTO dst USING src ON WHEN MATCHED THEN DELETE;");
}

#[test]
fn copy_rows_do_not_hide_later_table_references() {
    let inv = inventory(
        "CREATE TABLE a (id text);\nCOPY a FROM stdin;\nit's\n\\.\nCREATE VIEW v AS SELECT * FROM a;",
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut sites = Vec::new();
    assert!(tables::references(&inv.files[0], |s| sites.push((s.table.join("."), s.line))).is_ok());
    // The rows are written to the table.
    assert_eq!(sites, [("a".to_owned(), 2), ("a".to_owned(), 5)]);
}

// Pins current behaviour for a malformed block in an undetermined file. The
// inner DO stays visible while the body is checked, so the body is invalid and
// hidden as a whole. The PostgreSQL reader reports it.
#[test]
fn do_block_does_not_project_another() {
    let sql = "DO $a$ BEGIN CREATE TABLE t (id int) DO $$ x $$; END $a$;";
    assert_reads(SqlDialect::Generic, sql, &[]);
    assert_rejects(SqlDialect::PostgreSql, sql);
}

#[cfg(test)]
fn read_as(dialect: SqlDialect, sql: &str) -> (Vec<String>, String) {
    let p = super::prepare(sql.as_bytes(), dialect);
    assert_eq!(p.masked.len(), sql.len(), "{sql}");
    let lines = |text: &[u8]| text.iter().filter(|c| **c == b'\n').count();
    assert_eq!(lines(&p.masked), lines(sql.as_bytes()), "{sql}");
    (
        p.ddl
            .iter()
            .map(|e| format!("{} {}", e.kind, e.name))
            .collect(),
        String::from_utf8_lossy(&p.masked)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// The dialect accepts all of `sql` and declares `expected`.
#[cfg(test)]
pub(super) fn assert_reads(dialect: SqlDialect, sql: &str, expected: &[&str]) {
    let (found, left) = read_as(dialect, sql);
    assert_eq!(found, expected, "{sql}");
    assert!(left.trim_matches([';', ' ']).is_empty(), "{sql}: {left}");
}

/// The grammar decides about `sql`, and rejects it.
#[cfg(test)]
pub(super) fn assert_rejects(dialect: SqlDialect, sql: &str) {
    let masked = super::prepare(sql.as_bytes(), dialect).masked;
    assert!(
        clean_tree(&masked).is_none(),
        "{sql}: {}",
        String::from_utf8_lossy(&masked)
    );
}

#[cfg(test)]
pub(super) fn site_names(sites: Vec<tables::Site>) -> Vec<String> {
    let owner = |s: &tables::Site| {
        s.alter
            .as_ref()
            .map_or(String::new(), |a| format!("{} ", a.join(".")))
    };
    sites
        .iter()
        .map(|s| {
            format!(
                "{}{} {}:{}",
                owner(s),
                &s.kind[4..],
                s.table.join("."),
                s.line
            )
        })
        .collect()
}

#[test]
fn postgresql_reads_every_form_of_a_table() {
    use SqlDialect::PostgreSql;
    for (sql, expected) in [
        ("CREATE UNLOGGED TABLE IF NOT EXISTS a.b (c d.e[] COLLATE \"C\" DEFAULT (1), EXCLUDE USING gist (c WITH &&)) WITH (x = 1);", &["table a.b"][..]),
        ("CREATE TABLE a PARTITION OF b (c DEFAULT 0) DEFAULT PARTITION BY HASH (c);", &["table a"]),
        ("CREATE TABLE a OF b (c NOT NULL); CREATE TABLE d (); CREATE TABLE e (LIKE a INCLUDING ALL);", &["table a", "table d", "table e"]),
        ("CREATE TABLE a (b) AS SELECT 1 WITH NO DATA; SELECT 1 INTO TEMP c FROM a;", &["table a", "table c"]),
        ("CREATE FOREIGN TABLE a (b int OPTIONS (c 'd')) SERVER e;", &["table a"]),
        (";; CREATE TABLE U&\"a!0062\" UESCAPE '!' (b int);;\nCREATE TABLE c (d int); ;", &["table ab", "table c"]),
        ("CREATE SCHEMA s CREATE TABLE t (a int) CREATE VIEW v AS TABLE t;", &["table s.t", "view s.v"]),
        ("DO $$ BEGIN IF a THEN CREATE TABLE b (c int); END IF; EXECUTE 'CREATE TABLE d ()'; END $$;", &["table b"]),
    ] {
        assert_reads(PostgreSql, sql, expected);
    }
}

#[test]
fn postgresql_reads_routines_views_and_triggers() {
    use SqlDialect::PostgreSql;
    for (sql, expected) in [
        // A literal in another tag does not end the body.
        ("CREATE FUNCTION f() RETURNS int AS $f$ SELECT $$a;b$$ $f$ LANGUAGE sql; CREATE TABLE t (a int);", &["function f", "table t"][..]),
        ("CREATE PROCEDURE p() BEGIN ATOMIC SELECT CASE WHEN a THEN 1 END; SELECT 2; END; SELECT 1;", &["function p"]),
        ("CREATE FUNCTION f(a int) RETURNS int RETURN a + 1;", &["function f"]),
        ("CREATE AGGREGATE a(int) (SFUNC = f, STYPE = int);", &["function a"]),
        ("CREATE RECURSIVE VIEW v (a) AS SELECT 1 UNION ALL SELECT a @> '{}' FROM v;", &["view v"]),
        ("CREATE MATERIALIZED VIEW v USING heap AS SELECT extract(year FROM a) FROM b WITH NO DATA;", &["view v"]),
        ("CREATE CONSTRAINT TRIGGER t AFTER INSERT ON a DEFERRABLE FOR EACH ROW EXECUTE FUNCTION f();", &["trigger t"]),
        ("CREATE EVENT TRIGGER t ON ddl_command_end EXECUTE PROCEDURE f();", &["trigger t"]),
        ("CREATE RULE r AS ON DELETE TO a DO ALSO (INSERT INTO b VALUES (1); NOTIFY c); SELECT 1;", &[]),
        ("CREATE POLICY p ON a USING (b = 'c;d');", &["policy p"]),
    ] {
        assert_reads(PostgreSql, sql, expected);
    }
    // The body keeps the whole range of its function.
    let sql = "CREATE FUNCTION f() RETURNS int AS $f$\nSELECT $$a$$\n$f$ LANGUAGE sql;";
    let p = super::prepare(sql.as_bytes(), PostgreSql);
    assert_eq!((p.ddl[0].start_line, p.ddl[0].end_line), (1, 3));
}

#[test]
fn postgresql_leaves_client_text_to_psql() {
    for (sql, expected) in [
        ("\\echo it's \"half\n\\set a 'b\nSELECT 1 \\gset\nCREATE TABLE t (a int);", &["table t"][..]),
        ("SELECT 1 \\; SELECT :a, :'b', a[1:2] FROM :\"c\".d WHERE e = :f;", &[]),
        (":explain SELECT 1; CREATE TABLE :name (a int); CREATE TABLE :\"s\".t (a int);", &["table :s.t"]),
        ("COPY t FROM stdin;\nit's (\n\\.\n\\COPY t from STDIN\n\"x\n\\.\nCREATE TABLE u (a int);", &["table u"]),
        ("#include <a.sql>\n#include \"b.sql\";\nCREATE TABLE c (d int);", &["table c"]),
        ("#include \"it's.sql\"\nCREATE TABLE @extschema@.t (a @extschema:b@.c);", &["table @extschema@.t"]),
    ] {
        assert_reads(SqlDialect::PostgreSql, sql, expected);
    }
}

#[test]
fn postgresql_keeps_the_diagnostics_of_broken_statements() {
    for sql in [
        "CREATE TABLE t (a int,);",
        "CREATE TABLE t (a int; SELECT 1;",
        "CREATE VIEW v AS SELECT a FROM t WHERE;",
        "SELECT * FROM t WHERE a = ;",
        "SELECT 'open;",
        "CREATE FUNCTION f() RETURNS int AS $$ SELECT 1;",
        "MERGE INTO a USING b ON WHEN MATCHED THEN DELETE;",
        "bogus words here;",
    ] {
        assert_rejects(SqlDialect::PostgreSql, sql);
    }
    // One of them does not hide its neighbours.
    let (found, _) = read_as(
        SqlDialect::PostgreSql,
        "CREATE TABLE a (b int; CREATE TABLE c (d int);",
    );
    assert!(found.contains(&"table c".to_owned()), "{found:?}");
}

#[test]
fn postgresql_sites_follow_queries_and_bodies() {
    let sql = "CREATE TABLE a.b (c int REFERENCES d);
CREATE VIEW v AS WITH t AS (SELECT 1 FROM t) SELECT extract(x FROM y) FROM t, ONLY \"Q\" JOIN (e CROSS JOIN g(1)) USING (z);
CREATE FUNCTION f(o h) RETURNS SETOF i AS $$ DECLARE r j%ROWTYPE; s text := 'FROM no';
BEGIN SELECT CASE WHEN p THEN 1 ELSE 2 END INTO r FROM k; IF l THEN DELETE FROM m USING n; END IF;
UPDATE o SET p = 1; EXECUTE 'SELECT 1 FROM no'; END $$ LANGUAGE plpgsql;
CREATE TRIGGER t AFTER UPDATE OF c ON a.b EXECUTE FUNCTION f();
ALTER TABLE ONLY q ADD FOREIGN KEY (a) REFERENCES r (b);
ALTER TABLE s ATTACH PARTITION u DEFAULT;
GRANT SELECT, UPDATE ON no TO no;";
    assert_eq!(
        site_names(sites(sql.as_bytes()).sites),
        [
            "foreign_key d:1",
            "read t:2",
            "read Q:2",
            "read e:2",
            "read h:3",
            "read i:3",
            "read j:3",
            "read k:4",
            "write m:4",
            "read n:4",
            "write o:5",
            "trigger_table b:6",
            "read a.b:6",
            "q foreign_key r:7",
            "u read s:8",
        ]
    );
}

#[test]
fn postgresql_calls_leave_out_signatures_and_literals() {
    let sql = "CREATE FUNCTION f() RETURNS int AS $f$ SELECT $$no()$$, yes1('no()') $f$ LANGUAGE sql;
CREATE AGGREGATE a(int) (SFUNC = s.yes2, STYPE = int); CREATE OPERATOR + (FUNCTION = yes3);
DROP FUNCTION IF EXISTS no(int), no(text); COMMENT ON FUNCTION no(int) IS 'no()'; INSERT INTO no (b) VALUES (yes4());
CREATE FUNCTION g() RETURNS int AS 'no()' LANGUAGE plpython3u;
\\echo no()
CREATE TRIGGER t AFTER INSERT ON b EXECUTE FUNCTION yes5(); DO $$ BEGIN PERFORM yes6(); END $$;";
    let text = script::calls(sql);
    assert_eq!(text.len(), sql.len());
    let text = text.replace(' ', "");
    assert!(!text.contains("no("), "{text}");
    for n in 1..=6 {
        assert!(text.contains(&format!("yes{n}(")), "{n}: {text}");
    }
}

#[test]
fn routines_end_at_their_own_tag() {
    let sql = "CREATE FUNCTION a() RETURNS text AS $f$ SELECT $$x;$$ $f$ LANGUAGE sql;
CREATE FUNCTION b() RETURNS int AS $$ SELECT 1 $$\n;
CREATE POLICY p ON t USING (c = ';');";
    let names = |ddl: Ddl| -> Vec<_> {
        ddl.into_iter()
            .map(|(_, name, range)| (name.to_owned(), sql[range].lines().count()))
            .collect()
    };
    let expected = [("a", 1), ("b", 2), ("p", 1)].map(|(n, lines)| (n.to_owned(), lines));
    assert_eq!(names(whole_ddl(sql)), expected);
    // The engine in production does neither, and the gate keeps it that way.
    assert_ne!(names(production_ddl(sql)), expected);
    let spaced = "CREATE FUNCTION b() RETURNS int AS $$ SELECT 1 $$ ;";
    assert_eq!(production_ddl(spaced).len(), 0);
    assert_eq!(whole_ddl(spaced).len(), 1);
}

#[test]
fn postgresql_reports_the_damage_an_edit_does() {
    for (sql, declared) in [
        // A missing token, a repeated one, a misspelt keyword, a cut.
        ("CREATE TABLE a (b int NOT NUL);", 1),
        ("CREATE TABLE a (b int, , c int);", 1),
        ("CREATE TABLE a (b int) INHERIT (c);", 1),
        ("CREATE TABLE a (b int", 1),
        ("CREATE INDEX a ON b USING btree c;", 1),
        ("SELECT a b c FROM d;", 0),
        ("SELECT a:: :timestamp FROM d;", 0),
        ("CREATE FUNCTION a..b() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;", 1),
        ("SELECT sum(a) OVER (PARTITION PARTITION BY b) FROM c;", 0),
        ("SELECT 1 FROM a WHERE b = ;", 0),
        ("CREATE FUNCTION a() RETURNS int LANGUAGE sql AS $$ SELECT 1 FROM b WHERE $$;", 1),
        ("CREATE FUNCTION a() RETURNS int LANGUAGE plpgsql AS $$ BEGIN IF b THEN RETURN 1; END; $$;", 1),
        ("DO $$ BEGIN PERFROM a(); END $$;", 0),
        ("SELECT 1; /* open", 0),
        ("SELECT U&'\\00';", 0),
        ("#include\nSELECT 1;", 0),
        ("#include include \"a.sql\"\nSELECT 1;", 0),
        // What the break swallows is read all the same.
        ("CREATE TABLE a (b int\nCREATE TABLE c (d int);\nCREATE VIEW e AS SELECT 1;", 3),
        ("CREATE TABLE a (b text DEFAULT 'x);\nCREATE TABLE c (d text DEFAULT 'y');", 2),
        ("CREATE FUNCTION a() RETURNS int LANGUAGE sql AS $$ SELECT 1;\nCREATE TABLE c (d int);", 2),
    ] {
        assert_rejects(SqlDialect::PostgreSql, sql);
        let ddl = super::prepare(sql.as_bytes(), SqlDialect::PostgreSql).ddl;
        assert_eq!(ddl.len(), declared, "{sql}");
    }
}

#[test]
fn postgresql_signatures_reach_the_body_of_a_c_function() {
    let sql = "CREATE FUNCTION a(b int)\n RETURNS int\n LANGUAGE C STRICT\n AS 'c', $$d$$;
CREATE FUNCTION e()\n RETURNS int AS 'SELECT ''f''' LANGUAGE sql;
CREATE FUNCTION g()\n RETURNS int AS $$ SELECT 1 $$ LANGUAGE sql;
CREATE FUNCTION h()\n RETURNS int\n RETURN 1;
CREATE FUNCTION i(j int)\n RETURNS int\n BEGIN ATOMIC SELECT 1 AS k; END;
CREATE FUNCTION l()\n RETURNS int\n AS :'m', 'n' LANGUAGE c;
CREATE FUNCTION o()\n RETURNS void AS '' LANGUAGE sql;
CREATE FUNCTION p() RETURNS int RETURN 1;
CREATE FUNCTION q() RETURNS int BEGIN ATOMIC SELECT 1; END;";
    let ddl = super::prepare(sql.as_bytes(), SqlDialect::PostgreSql).ddl;
    let signatures: Vec<_> = ddl.iter().map(|e| e.signature.as_str()).collect();
    assert_eq!(
        signatures,
        [
            "CREATE FUNCTION a(b int) RETURNS int LANGUAGE C STRICT",
            "CREATE FUNCTION e() RETURNS int",
            "CREATE FUNCTION g()",
            "CREATE FUNCTION h() RETURNS int",
            "CREATE FUNCTION i(j int) RETURNS int",
            "CREATE FUNCTION l() RETURNS int",
            "CREATE FUNCTION o() RETURNS void",
            "CREATE FUNCTION p() RETURNS int RETURN 1",
            "CREATE FUNCTION q() RETURNS int BEGIN ATOMIC SELECT 1; END",
        ]
    );
}

#[test]
fn postgresql_sites_of_copies_types_policies_and_indexes() {
    let sql = "COPY a (b) FROM 'c'; COPY BINARY d TO 'e'; COPY (SELECT 1 FROM f) TO 'g';
CREATE FUNCTION h(i j.k.l%TYPE, m n%ROWTYPE) RETURNS o.p%TYPE LANGUAGE plpgsql AS $$
DECLARE q r.s%TYPE; t q%TYPE; BEGIN COPY u FROM 'v'; END $$;
CREATE UNIQUE INDEX w ON ONLY x (y); CREATE POLICY z ON aa USING (EXISTS (SELECT 1 FROM ab));";
    assert_eq!(
        site_names(sites(sql.as_bytes()).sites),
        [
            "write a:1",
            "read d:1",
            "read f:1",
            "read j.k:2",
            "read n:2",
            "read o:2",
            "read r:3",
            "write u:3",
            "read x:4",
            "read aa:4",
            "read ab:4",
        ]
    );
}

#[test]
fn postgresql_branches_of_a_script_declare_a_name_once() {
    let sql = "\\if :new
CREATE FUNCTION a(int) RETURNS int LANGUAGE sql AS 'SELECT 1 FROM b';
CREATE TABLE c (d int);
\\else
CREATE FUNCTION a(int) RETURNS int LANGUAGE sql AS 'SELECT 2 FROM e';
CREATE FUNCTION a(text) RETURNS int LANGUAGE sql AS 'SELECT 3';
\\endif
CREATE TABLE c (d int);";
    assert_reads(
        SqlDialect::PostgreSql,
        sql,
        &["function a", "table c", "function a", "table c"],
    );
    // What the other branch uses belongs to the declaration that stays.
    let owners: Vec<_> = sites(sql.as_bytes())
        .sites
        .iter()
        .filter(|s| !matches!(s.table[0].as_str(), "int" | "text"))
        .map(|s| {
            (
                s.table.join("."),
                s.line,
                sql[..s.offset].matches('\n').count() + 1,
            )
        })
        .collect();
    assert_eq!(owners, [("b".into(), 2, 2), ("e".into(), 5, 2)]);
}

#[test]
fn postgresql_reads_routines_in_strings_and_bodies() {
    let sql = "SELECT run($r$ CREATE FUNCTION a() RETURNS int AS $$ SELECT b() FROM c $$ LANGUAGE sql $r$);
SELECT run('CREATE POLICY d ON e USING (true);'); SELECT run($$CREATE TABLE f (g int)$$);
SELECT run('CREATE FUNCTION h() RETURNS int AS ''SELECT 1'' LANGUAGE', 'CREATE FUNCTION %I() IS');
CREATE FUNCTION i() RETURNS void LANGUAGE plpgsql AS $f$ BEGIN CREATE TEMP TABLE j (k int); IF l THEN
  CREATE FUNCTION m() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$; END IF; END $f$;
DO $$ BEGIN EXECUTE $e$ CREATE TABLE n (o int) $e$; END $$;";
    assert_reads(
        SqlDialect::PostgreSql,
        sql,
        &[
            "function a",
            "policy d",
            "function i",
            "function m",
            "table n",
        ],
    );
    let code = (BASE.calls)(sql);
    assert!(
        !code.contains("b()"),
        "the undetermined dialect is as before"
    );
    let code = script::calls(sql);
    assert!(
        code.contains("SELECT b() FROM c") && !code.contains("h()"),
        "{code}"
    );
    assert!(site_names(sites(sql.as_bytes()).sites).contains(&"read c:1".to_owned()));
}

#[test]
fn a_damaged_routine_header_is_not_a_name() {
    let body = "RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;";
    for name in ["FUNCTION hr.f", "hr.g g", "hr.", ".f", " ", "\"hr\"f"] {
        let sql = format!("CREATE FUNCTION {name}() {body}");
        // Production takes all of it as the name.
        assert_eq!(production_ddl(&sql).len(), 1, "{sql}");
        assert_eq!(whole_ddl(&sql)[0].0, DAMAGED, "{sql}");
        for dialect in [SqlDialect::Generic, SqlDialect::PostgreSql] {
            assert_rejects(dialect, &sql);
            assert_eq!(
                super::prepare(sql.as_bytes(), dialect).ddl.len(),
                0,
                "{sql}"
            );
        }
    }
    for name in [
        "f",
        "hr . f",
        "\"h r\".\"f\"\"g\"",
        "`hr`.f",
        "[h r].[f]",
        "U&\"f\\0061\"",
        ":\"s\".f",
        ":s.f",
        "@extschema@.f",
        "{{ schema }}.f",
        "${s}.f",
        "db..f",
        "größe",
    ] {
        let sql = format!("CREATE OR REPLACE FUNCTION {name}() {body}");
        assert_eq!(whole_ddl(&sql)[0].0, "function", "{sql}");
    }
}

#[test]
fn a_window_keeps_its_partition() {
    let window = |sql: &str| {
        let at = sql.to_lowercase().find("partition by").unwrap();
        let start = sql[..at].trim_end().len();
        partitions_a_window(sql.as_bytes(), &(start..sql.len()))
    };
    for sql in [
        "SELECT sum(a) OVER (\n  PARTITION BY b ORDER BY c) FROM t",
        "SELECT sum(a) OVER w FROM t WINDOW w AS (\n  PARTITION BY b)",
        "CREATE VIEW v AS SELECT sum(a) OVER ( PARTITION BY b) FROM t",
        "CREATE TABLE u AS SELECT sum(a) OVER (ORDER BY c\n PARTITION BY b) FROM t",
    ] {
        assert!(window(sql), "{sql}");
    }
    for sql in [
        "CREATE TABLE t (a int, b numeric(1, 2)) PARTITION BY RANGE (a)",
        "SELECT 1; CREATE UNLOGGED TABLE t (a int)\nPARTITION BY LIST (a)",
        "BEGIN CREATE TABLE IF NOT EXISTS t (a int) PARTITION BY HASH (a)",
    ] {
        assert!(!window(sql), "{sql}");
    }
    // The rest of the statement stays, and with it a mistake in it.
    let sql = "CREATE VIEW v AS SELECT sum(a) OVER (\n  PARTITION BY b ORDER BY c) AS s FROM t;";
    assert_symbols(sql, &["view v"]);
    assert_invalid(&sql.replace("FROM t;", "FROM t WHERE;"));
    assert_symbols(
        "CREATE TABLE t (a int) PARTITION BY RANGE (a);",
        &["table t"],
    );
}

#[test]
fn an_attached_partition_depends_on_its_table() {
    let sql = "CREATE TABLE p (a int) PARTITION BY RANGE (a);\nCREATE TABLE c (a int);\nALTER TABLE p ATTACH PARTITION c DEFAULT;";
    assert_eq!(table_edges("postgresql/a.sql", sql), ["c > p"]);
}

#[test]
fn both_readers_end_a_routine_at_its_own_tag() {
    for dialect in [SqlDialect::Generic, SqlDialect::PostgreSql] {
        for sql in [
            "CREATE FUNCTION f() RETURNS text AS $f$ SELECT $$a;b$$ $f$ LANGUAGE sql;",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$ \n ;",
            "CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT 1'\n;",
        ] {
            assert_reads(dialect, sql, &["function f"]);
        }
    }
}
