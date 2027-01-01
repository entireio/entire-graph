//! SQLite: columns without a type, triggers and the clauses around them.
use super::*;
#[path = "sqlite_script.rs"]
mod script;
use dialects::Pipeline;
use statements::Flavor;

/// For a file known to be SQLite. The rules below also read undetermined files.
pub(super) const PIPELINE: Pipeline = Pipeline {
    base: &BaseRules {
        inline_data: |src, masked| statements::client(src, masked, Flavor::Sqlite, script::fault),
        routines: |view| statements::project(view, Flavor::Sqlite, script::fault, script::declared),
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

pub(super) const RULES: SqlRules = SqlRules {
    routines,
    tables: Some(sites),
    ..SqlRules::DEFAULT
};

// A mixed request also reads SQL here when the data family is not selected,
// and must then match the production engine, which has none of these rules.
fn routines(view: &mut SqlView) {
    if !crate::next::use_family("SQL") {
        return;
    }
    let SqlView {
        src,
        masked,
        code,
        declarations,
        ..
    } = view;
    columns(src, code, masked, declarations);
    let (mut cursor, mut line) = (0, 1);
    schema(code, masked, |start, end, name, _| {
        line += src[cursor..start].iter().filter(|b| **b == b'\n').count();
        cursor = start;
        declarations.push(entity_at(
            src,
            start,
            end,
            line,
            "trigger",
            String::from_utf8_lossy(name).into_owned(),
        ));
    });
}

// SQLite allows columns without a type. In the grammar view only, give
// a list of bare names the shape of a single name and type. SQL extraction
// consumes the table, never individual columns. Keep its authored body,
// closing delimiter and all following reference offsets intact.
fn columns(src: &[u8], code: &[u8], masked: &mut [u8], result: &mut Vec<Entity>) {
    // A single untyped column has no spare token for a type. Handle this
    // complete declaration directly, with the same source range as a
    // parsed CREATE TABLE. Do not consume a trailing clause or any DML.
    use regex::bytes::Regex;
    static SINGLE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
          (?:^|;)\s*(create\s+(?:temp(?:orary)?\s+)?table\s+
          (?:if\s+not\s+exists\s+)?([a-z_]\w*)\s*\(\s*[a-z_]\w*\s*\))",
        )
    });
    let (mut cursor, mut line) = (0, 1);
    let Ok(pattern) = &*SINGLE else { return };
    for m in pattern.captures_iter(code) {
        let (Some(decl), Some(name)) = (m.get(1), m.get(2)) else {
            continue;
        };
        let tail = code[decl.end()..].trim_ascii_start();
        if !tail.is_empty() && !tail.starts_with(b";") {
            continue;
        }
        line += src[cursor..decl.start()]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        cursor = decl.start();
        result.push(entity_at(
            src,
            decl.start(),
            decl.end(),
            line,
            "table",
            String::from_utf8_lossy(&src[name.range()]).into_owned(),
        ));
        let end =
            decl.end() + code[decl.end()..].len() - tail.len() + usize::from(!tail.is_empty());
        blank(&mut masked[decl.start()..end]);
    }

    // Integer primary keys followed by untyped fields are common in
    // SQLite. Require the entire list to have this simple shape. In
    // particular never discard a REFERENCES clause, CHECK or subquery.
    static BARE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        \bcreate\s+(?:temp(?:orary)?\s+)?table\s+(?:if\s+not\s+exists\s+)?
        (?:[a-z_]\w*\s*\.\s*)?[a-z_]\w*\s*\(\s*
        ([a-z_]\w*(?:\s+(?:integer|int))?(?:\s+(?:(primary\s+key)|unique))?
        (?:\s*,\s*[a-z_]\w*(?:\s+default\s+[-+]?\d+)?)+)\s*\)
        (\s*without\s+rowid\b)?
    ",
        )
    });
    let Ok(pattern) = &*BARE else { return };
    for m in pattern.captures_iter(code) {
        if let Some(suffix) = m.get(3) {
            if m.get(2).is_none() {
                continue;
            }
            blank(&mut masked[suffix.range()]);
        }
        if let Some(columns) = m.get(1) {
            replacement(&mut masked[columns.range()], b"x y");
        }
    }
}

// SQLite runs the DML between BEGIN and END for every affected row.
// Leave that DML visible to both syntax validation and the dependency
// walker. A terminator must follow a statement delimiter, so CASE ... END
// and words in comments or string literals cannot close the trigger.
pub(super) fn schema(
    code: &[u8],
    masked: &mut [u8],
    mut trigger: impl FnMut(usize, usize, &[u8], std::ops::Range<usize>),
) {
    use regex::bytes::Regex;
    static TRIGGER: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)
        (?P<head>\bcreate\s+(?:temp(?:orary)?\s+)?trigger\s+(?:if\s+not\s+exists\s+)?
          (?:[a-z_]\w*\s*\.\s*)?(?P<name>[a-z_]\w*)\s+
          (?:(?:before|after|instead\s+of)\s+)?
          (?:insert|delete|update(?:\s+of\s+[a-z_]\w*(?:\s*,\s*[a-z_]\w*)*)?)
          \s+on\s+(?P<table>[a-z_]\w*|"\s+")\s+(?:for\s+each\s+row\s+)?begin\b)
        | ;\s*(?P<end>end\s*;)
    "#,
        )
    });
    static COLUMN_TYPE: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)\bblob(\s+sub_type\s+text)\b"));
    // A default literal followed by NOT NULL is legal in SQLite.
    // The grammar otherwise reads NOT as part of the default expression
    // and inserts a missing LIKE token. Keep the literal and its offsets.
    static DEFAULT_NULL: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(r"(?i)\bdefault\s+(?:'\s*'|[-+]?\d+(?:\.\d+)?)\s+(not\s+null)\b")
    });
    static NAMED_FK: LazyLock<Result<Regex, regex::Error>> =
        LazyLock::new(|| Regex::new(r"(?i)\b(constraint\s+[a-z_]\w*\s+)foreign\s+key\s*\("));
    // The grammar accepts the foreign key itself without the optional
    // constraint name. Preserve its REFERENCES target and actions.
    for pattern in [&*NAMED_FK, &*COLUMN_TYPE, &*DEFAULT_NULL]
        .into_iter()
        .flatten()
    {
        for m in pattern.captures_iter(code) {
            if let Some(text) = m.get(1) {
                blank(&mut masked[text.range()]);
            }
        }
    }
    let mut pending = None;
    let Ok(boundaries) = &*TRIGGER else { return };
    for m in boundaries.captures_iter(code) {
        if let (Some(head), Some(name), Some(table)) =
            (m.name("head"), m.name("name"), m.name("table"))
        {
            pending = Some((head.range(), name.range(), table.range()));
        } else if let (Some((head, name, table)), Some(end)) = (pending.take(), m.name("end")) {
            if code[head.end..end.start()].trim_ascii() == b";" {
                continue;
            }
            trigger(head.start, end.end(), &code[name], table);
            // REPLACE INTO is SQLite shorthand for INSERT OR REPLACE INTO.
            // The insert grammar reads the same destination and values.
            static REPLACE: LazyLock<Result<Regex, regex::Error>> =
                LazyLock::new(|| Regex::new(r"(?i)\b(replace)\s+into\b"));
            if let Ok(pattern) = &*REPLACE {
                for cap in pattern.captures_iter(&code[head.end..end.start()]) {
                    if let Some(verb) = cap.get(1) {
                        let range = head.end + verb.start()..head.end + verb.end();
                        let prefix = code[head.end..range.start].trim_ascii_end();
                        if prefix.is_empty() || prefix.ends_with(b";") {
                            replacement(&mut masked[range], b"insert");
                        }
                    }
                }
            }
            blank(&mut masked[head]);
            blank(&mut masked[end.range()]);
        }
    }
}

#[test]
fn sqlite_bare_columns_preserve_following_views_and_reject_empty_slots() {
    let src = b"CREATE TABLE t1(a,b,\n c); CREATE VIEW v AS SELECT * FROM t1;";
    let p = super::prepare(src, SqlDialect::Generic);
    assert!(clean_tree(&p.masked).is_some());
    assert_eq!(&p.masked[23..], &src[23..]);
    assert_eq!(p.masked[20], b'\n');
    let bad = b"CREATE TABLE bad(a,,b);";
    assert_eq!(super::prepare(bad, SqlDialect::Generic).masked, bad);
}

#[test]
fn sqlite_trigger_keeps_dml_visible_and_closes_before_following_view() {
    let src = br#"CREATE TABLE audit(id INTEGER);
CREATE TRIGGER track AFTER INSERT ON items BEGIN
  UPDATE audit SET id=CASE WHEN new.id>0 THEN new.id ELSE 0 END;
  INSERT INTO audit VALUES ('; END;');
END;
CREATE VIEW saved AS SELECT id FROM audit;"#;
    let p = super::prepare(src, SqlDialect::Generic);
    assert_eq!(p.ddl.len(), 1);
    assert_eq!(
        (
            p.ddl[0].name.as_str(),
            p.ddl[0].start_line,
            p.ddl[0].end_line
        ),
        ("track", 2, 5)
    );
    assert!(clean_tree(&p.masked).is_some());
    let s = std::str::from_utf8(&p.masked).expect("SQL");
    assert!(s.contains("UPDATE audit") && s.contains("CREATE VIEW saved"));
    assert!(super::prepare(
        b"CREATE TRIGGER broken AFTER INSERT ON items BEGIN UPDATE a SET b=1;",
        SqlDialect::Generic
    )
    .ddl
    .is_empty());
}

#[test]
fn sqlite_column_update_trigger_preserves_foreign_key_actions() {
    let src = br#"CREATE TABLE child (a INT DEFAULT 1 NOT NULL, b CHAR(1) DEFAULT 'N' NOT NULL,
        CONSTRAINT fk_child FOREIGN KEY (a) REFERENCES parent (id) ON DELETE NO ACTION ON UPDATE CASCADE);
CREATE TRIGGER main.save BEFORE UPDATE OF a, b ON "child" FOR EACH ROW BEGIN
    INSERT INTO history VALUES (new.a, new.b);
END;"#;
    let p = super::prepare(src, SqlDialect::Generic);
    assert_eq!(p.ddl[0].name, "save");
    assert!(clean_tree(&p.masked).is_some());
    assert!(String::from_utf8_lossy(&p.masked).contains("ON UPDATE CASCADE"));
}

#[test]
fn sqlite_single_bare_column_keeps_declaration_and_following_dml() {
    let src =
        b"CREATE TABLE first(x);\nCREATE TABLE second(y);\nINSERT INTO second SELECT x FROM first;";
    let p = super::prepare(src, SqlDialect::Generic);
    assert_eq!(p.ddl.len(), 2);
    assert_eq!(p.ddl[0].signature, "CREATE TABLE first(x)");
    assert_eq!((p.ddl[1].name.as_str(), p.ddl[1].start_line), ("second", 2));
    assert!(clean_tree(&p.masked).is_some());
    assert!(String::from_utf8_lossy(&p.masked).contains("SELECT x FROM first"));
    assert!(
        super::prepare(b"CREATE TABLE broken(x) bogus;", SqlDialect::Generic)
            .ddl
            .is_empty()
    );
}

#[test]
fn sqlite_mixed_column_types_preserve_other_constraints() {
    for source in [
        "CREATE TABLE a(id INTEGER PRIMARY KEY, x, y) WITHOUT ROWID;",
        "CREATE TABLE b(id UNIQUE, y DEFAULT 0);",
        "CREATE TABLE c(id PRIMARY KEY, x);",
    ] {
        assert!(
            clean_tree(&super::prepare(source.as_bytes(), SqlDialect::Generic).masked).is_some(),
            "{source}"
        );
    }
    let src = b"CREATE TABLE t(id INT PRIMARY KEY, a INT REFERENCES other(x));";
    let mut masked = src.to_vec();
    columns(src, src, &mut masked, &mut Vec::new());
    assert_eq!(masked, src);
}

#[test]
fn sqlite_trigger_owns_header_table_and_replace_body() {
    let src = br#"CREATE TRIGGER log AFTER INSERT ON "orders"
      BEGIN REPLACE INTO events VALUES (new.id); END;"#;
    let mut masked = src.to_vec();
    let code = scan(src, Mask::Literals);
    let mut tables = Vec::new();
    schema(&code, &mut masked, |_, _, _, r| tables.push(&src[r]));
    assert_eq!(tables, [br#""orders""#.as_slice()]);
    assert!(String::from_utf8_lossy(&masked).contains("insert  INTO events"));
    assert!(clean_tree(&masked).is_some());
}

#[test]
fn sqlite_reads_its_own_statements() {
    use postgresql::assert_reads;
    for (sql, expected) in [
        ("CREATE TABLE a (b INT) STRICT; CREATE TABLE c (d, e DEFAULT -1 DEFAULT -'x', PRIMARY KEY (d)) WITHOUT ROWID, STRICT;", &["table a", "table c"][..]),
        ("CREATE TABLE [a b] (c AS (d * 2) STORED, `e` TEXT, 'f'); CREATE TEMP TABLE main.g AS SELECT 1;", &["table a b", "table main.g"]),
        ("CREATE VIRTUAL TABLE IF NOT EXISTS a USING fts5(b, tokenize = 'x y'); CREATE VIRTUAL TABLE c USING d;;", &["table a", "table c"]),
        ("CREATE TRIGGER main.a INSTEAD OF DELETE ON b WHEN old.c > 1 BEGIN REPLACE INTO d VALUES ('; END;'); SELECT CASE 1 WHEN 1 THEN 2 END; END; CREATE VIEW e AS SELECT 1;", &["trigger a", "view e"]),
        (".mode csv\n.print it's\n# (\nPRAGMA a = b;\nATTACH 'x' AS y;\nSELECT ?1, :a, @b, $c\nGO\nCREATE UNIQUE INDEX i ON t (a) WHERE b;", &["index i"]),
    ] {
        assert_reads(SqlDialect::Sqlite, sql, expected);
    }
    for sql in [
        "CREATE TABLE a (b) WITHOUT bogus;",
        "CREATE TABLE a (b) STRICT,;",
        "CREATE TABLE a (b,, c);",
        "CREATE TRIGGER a INSERT ON b BEGIN SELECT * FROM; END;",
        "CREATE VIEW a AS SELECT b FROM c WHERE;",
        "CREATE TABLE a (b INTEGER PRIMARY KYE);",
        "CREATE TABLE a (b INTEGER",
        "CREATE VIEW a AS SELECT b c d FROM e;",
        "CREATE INDEX a ON ON b (c);",
        "SELECT 'a' LIKE;",
        "CREATE VIEW a (b DESC) AS SELECT 1;",
        "CREATE TABLE a (b, FOREIGN KEY (b COLLATE nocase) REFERENCES c (d));",
        "SELECT 1; /* /* open */ SELECT 'open;",
    ] {
        postgresql::assert_rejects(SqlDialect::Sqlite, sql);
    }
}

#[test]
fn sqlite_sites_follow_trigger_bodies() {
    let sql = "CREATE TRIGGER t UPDATE OF a ON main.B BEGIN
UPDATE OR IGNORE c SET a = 1 FROM d; INSERT OR REPLACE INTO [E f] SELECT 1 FROM 'g', h('x'); END;
CREATE TABLE i (a REFERENCES j); CREATE INDEX k ON l (m);
CREATE VIRTUAL TABLE n USING fts5(o, content='p'); CREATE VIRTUAL TABLE q USING fts5(r, content='');
CREATE VIRTUAL TABLE s USING fts5vocab(main, 'n', row);";
    assert_eq!(
        postgresql::site_names(sites(sql.as_bytes()).sites),
        [
            "trigger_table b:1",
            "read main.b:1",
            "write c:2",
            "read d:2",
            "write E f:2",
            "read g:2",
            "read h:2",
            "foreign_key j:3",
            "read l:3",
            "read p:4",
            "read main.n:5"
        ]
    );
}
