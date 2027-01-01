//! PostgreSQL: COPY data, routines and policies whose bodies are literals,
//! DO blocks, and the clauses the grammar rejects.
use super::*;
use crate::next::pattern::{bytes, Regex};

pub(super) const BASE: BaseRules = BaseRules {
    inline_data,
    routines,
    calls: shared::calls,
};

pub(super) const RULES: SqlRules = SqlRules {
    clauses,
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
    static DDL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)\bcreate\s+(?:(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?([^;(]+)\([^;]*?\bas\s+(?:\$[a-z0-9_]*\$.*?\$[a-z0-9_]*\$|'[^']+'(?:\s*,\s*'[^']+')?)(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?|policy\s+("[^"]+"|[^\s;]+)(?:[^;']|'(?:[^']|'')*')*);"#,
        )
    });
    if !view.in_do_block {
        project_do(view.dialect, view.masked)
    }
    let Ok(text) = std::str::from_utf8(view.masked) else {
        return;
    };
    let mut found = Vec::new();
    let mut offset = 0;
    let mut line = 1;
    for cap in DDL.captures_iter(text) {
        let Some(m) = cap.get(0) else {
            continue;
        };
        let start = m.start();
        let end = m.end();
        let block = m.as_str();
        let (kind, name) = if let Some(name) = cap.get(1) {
            ("function", name.as_str())
        } else {
            ("policy", &cap[2])
        };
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
    view.declarations.append(&mut found);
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
    for (rule, sub) in RULES.iter() {
        for m in rule.find_iter(search) {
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
        // An invalid declaration hides its block, not the rest of the file.
        ("DO $$ BEGIN CREATE TABLE a (; END $$;\nCREATE TABLE b (id int);", &["table b"]),
    ] {
        assert_symbols(sql, expected);
    }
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
    assert_eq!(sites, [("a".to_owned(), 5)]);
}

// Pins current behaviour for a malformed block. The inner DO stays visible
// while the body is checked, so the body is invalid and hidden as a whole.
#[test]
fn do_block_does_not_project_another() {
    assert_symbols(
        "DO $a$ BEGIN CREATE TABLE t (id int) DO $$ x $$; END $a$;",
        &[],
    );
}
