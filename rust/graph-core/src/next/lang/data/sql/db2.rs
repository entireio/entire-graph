//! Db2: SQL PL routines, statement terminators set by the script, materialized
//! query tables and aliases. A bare name folds to upper case.
use super::dialects::Pipeline;
use super::engines::{self, Doc, Engine, Grammar, Lexical};
use super::*;
use crate::next::pattern::bytes::Regex;

const BASE: BaseRules = BaseRules {
    inline_data: |_, _| {}, // `scan` has the whole text.
    routines: |view| engines::routines(view, &ENGINE),
    calls: shared::calls,
};

pub(super) const RULES: SqlRules = SqlRules {
    scan: Some(|src, mode| engines::scan(src, mode, &ENGINE)),
    tables: Some(|src| engines::sites(src, &ENGINE)),
    name: Some(name),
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
        backticks: false,
        dollar_quotes: false,
        names: b"@#$",
        // The command line processor runs !command in the shell.
        commands: b"!",
    },
    inline: |src, masked| {
        engines::lexical(src, masked, &ENGINE.lexical);
        terminators(src, masked);
    },
    blocks: true,
    utility: &[
        "activate",
        "add",
        "allocate",
        "alter",
        "archive",
        "associate",
        "attach",
        "audit",
        "autoconfigure",
        "backup",
        "bind",
        "call",
        "catalog",
        "change",
        "close",
        "complete",
        "db2start",
        "db2stop",
        "decompose",
        "deregister",
        "describe",
        "detach",
        "fetch",
        "force",
        "free",
        "get",
        "history",
        "initialize",
        "inspect",
        "list",
        "migrate",
        "open",
        "precompile",
        "prep",
        "prepare",
        "print",
        "prune",
        "query",
        "rebind",
        "recover",
        "redistribute",
        "register",
        "reset",
        "restart",
        "restore",
        "rewind",
        "rollforward",
        "run",
        "start",
        "stop",
        "takeover",
        "unbind",
        "unquiesce",
        "upgrade",
        "xquery",
        "comment",
        "commit",
        "connect",
        "db2",
        "deactivate",
        "disconnect",
        "drop",
        "echo",
        "explain",
        "export",
        "flush",
        "grant",
        "import",
        "ingest",
        "load",
        "lock",
        "quiesce",
        "quit",
        "reconcile",
        "refresh",
        "release",
        "rename",
        "reorg",
        "revoke",
        "rollback",
        "runstats",
        "savepoint",
        "set",
        "terminate",
        "transfer",
        "uncatalog",
        "values",
        "whenever",
    ],
    abbreviations: &[],
    clauses: &[
        ("FETCH FIRST|NEXT ?# ROW|ROWS ONLY", ""),
        (
            "WITH UR|CS|RS|RR ?USE ?AND ?KEEP ?SHARE|UPDATE|EXCLUSIVE ?LOCKS",
            "",
        ),
        ("FETCH FIRST|NEXT ()|@ ROW|ROWS ONLY", ""),
        ("OFFSET #|()|@ ROW|ROWS", ""),
        ("LATERAL ( VALUES ~ )", "_"),
        ("( VALUES ~ )", "_"),
        ("WHERE CURRENT OF @", ""),
        ("DROP|REUSE STORAGE", ""),
        ("PRESERVE|STRIP WHITESPACE", ""),
        ("ACCORDING TO XMLSCHEMA ID @", ""),
        ("IGNORE DELETE TRIGGERS", ""),
        ("RESTRICT WHEN DELETE TRIGGERS", ""),
        ("CONTINUE IDENTITY", ""),
        ("IMMEDIATE", ""),
        ("INCLUDE ()", ""),
        ("OPTIMIZE FOR # ROW|ROWS", ""),
        ("FOR READ|FETCH ONLY", ""),
        ("FOR UPDATE ?OF ~", ""),
        ("FOR SYSTEM_TIME|BUSINESS_TIME AS OF #|@ ?()", ""),
        (
            "CURRENT DATE|TIME|TIMESTAMP|USER|SCHEMA|SERVER|PATH|DEGREE|TIMEZONE|ISOLATION",
            "1",
        ),
        ("NEXT|PREVIOUS VALUE FOR @", "1"),
        ("NEXTVAL|PREVVAL FOR @", "1"),
        (
            "+ #|@|() YEAR|YEARS|MONTH|MONTHS|DAY|DAYS|HOUR|HOURS|MINUTE|MINUTES|SECOND|SECONDS",
            "+ 1",
        ),
        (
            "- #|@|() YEAR|YEARS|MONTH|MONTHS|DAY|DAYS|HOUR|HOURS|MINUTE|MINUTES|SECOND|SECONDS",
            "- 1",
        ),
        ("GROUPING SETS ()", "1"),
        ("GROUP BY ROLLUP|CUBE ()", "GROUP BY 1"),
        ("FINAL|NEW|OLD TABLE ()", "_"),
        ("TABLE &(", ""),
        ("TABLESAMPLE ~", ""),
        ("CONCAT &@|#", "||"),
        ("SET () = ()", "SET _ = 1"),
        ("SET () =", "SET _ ="),
        ("NULLS FIRST|LAST", ""),
        ("IS ?NOT DISTINCT FROM", "<>"),
        ("CAST ( ? AS @ ?() )", "1"),
        (": @", "_"),
        ("?", "1"),
    ],
    exotic: &[
        "=>", "both", "leading", "trailing", "strip", "for", "passing",
    ],
    readable: engines::plain_delete,
    statement,
    tree: false,
    grammar: LazyLock::new(|| {
        Grammar::new(&[
            include_str!("grammars/common.grammar"),
            include_str!("grammars/db2.grammar"),
        ])
    }),
};

// A script ends its statements with the character of `--#SET TERMINATOR`, or
// the one given to `db2 -td`. The second is not in the file. It shows where it
// follows the END of a routine or stands alone on a line.
fn terminators(src: &[u8], masked: &mut [u8]) {
    static SET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?im)^[ \t]*--[ \t]*#[ \t]*set[ \t]+(?:terminator|delimiter)[ \t]+(\S{1,2})[^\n]*",
        )
    });
    static USED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)(?:\bend(?:[ \t]+\w+)?|^)[ \t]*([@!/%#$^~|])[ \t]*\r?$")
    });
    static ECHO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^[ \t]*echo\b[^\n]*$"));
    // The text after ECHO is not SQL, and can look like a comment.
    for found in ECHO.find_iter(src) {
        if masked[found.range()]
            .trim_ascii_start()
            .get(..4)
            .is_some_and(|w| w.eq_ignore_ascii_case(b"echo"))
        {
            blank(&mut masked[found.range()]);
        }
    }
    let code = scan(masked, Mask::Literals);
    let mut changes: Vec<(usize, Vec<u8>)> = SET
        .captures_iter(src)
        .filter_map(|c| Some((c.get(0)?.end(), c.get(1)?.as_bytes().to_vec())))
        .collect();
    if changes.is_empty() {
        // No statement has @ at the end of a line. The others need a file
        // without semicolons.
        static AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)(@)[ \t]*\r?$"));
        static LAST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)([!#])[ \t]*\r?$"));
        let used = USED.captures(&code).or_else(|| AT.captures(&code));
        let used = used.or_else(|| LAST.captures(&code).filter(|_| !code.contains(&b';')));
        if let Some(mark) = used.and_then(|c| c.get(1)) {
            changes.push((0, mark.as_bytes().to_vec()));
        }
    }
    for (i, (start, mark)) in changes.iter().enumerate() {
        if mark == b";" {
            continue;
        }
        let end = changes.get(i + 1).map_or(code.len(), |c| c.0);
        let mut at = *start;
        while let Some(found) = code[at..end].windows(mark.len()).position(|w| w == mark) {
            let hit = at + found;
            at = hit + mark.len();
            // The processor looks for it at the end of a line only.
            let rest = code[at..].iter();
            let blanks = rest
                .take_while(|b| **b != b'\n' && b.is_ascii_whitespace())
                .count();
            visited(blanks + 1);
            if code.get(at + blanks).is_none_or(|b| *b == b'\n') {
                blank(&mut masked[hit..at]);
                masked[hit] = b';';
            }
        }
    }
}

// Unlike in most dialects, a bare name can contain `@`. At its end that is
// more likely the terminator of a script.
fn name(text: &str) -> Option<(Vec<String>, usize)> {
    static PART: LazyLock<crate::next::pattern::Regex> = LazyLock::new(|| {
        crate::next::pattern::Regex::new(
            r#"^(?:"(?:[^"\n]|"")+"|@*[\p{L}_$#](?:@*[\p{L}\p{N}_$#])*)"#,
        )
    });
    let (mut parts, mut at) = (Vec::new(), 0);
    loop {
        let Some(part) = PART.find(&text[at..]) else {
            // The name of a schema alone names nothing.
            parts.push(String::new());
            return (at > 0).then_some((parts, at));
        };
        parts.push(part.as_str().to_owned());
        let end = at + part.end();
        let rest = text[end..].trim_start();
        let Some(next) = rest.strip_prefix('.') else {
            return Some((parts, end));
        };
        at = text.len() - next.trim_start().len();
    }
}

fn statement(doc: &mut Doc, a: usize, b: usize) -> bool {
    if let Some(at) = doc.eat(a, "ALTER MODULE @ ADD|PUBLISH PROCEDURE|FUNCTION") {
        let (Some(module), Some(name)) = (doc.name(a + 2), doc.name(at)) else {
            return false;
        };
        return routine(doc, a, name.at, b, Some(module.at..module.end));
    }
    if doc.eat(a, "UPDATE COMMAND|DB|DBM|DATABASE|CLI|MONITOR|CONTACT|CONTACTGROUP|ALERT|HISTORY|ADMIN|NOTIFICATION").is_some()
        && doc.find(a, b, &["using", "add", "drop", "cfg", "to", "with"]).is_some()
    {
        doc.erase(a, b + 1);
        return true;
    }
    if doc.is(a, &["begin"]) || doc.eat(a, "@ : BEGIN").is_some() {
        doc.body(a, b);
        return true;
    }
    if doc
        .eat(a, "DECLARE @ ?ASENSITIVE|INSENSITIVE CURSOR")
        .is_some()
    {
        if let Some(select) = doc.find(a, b, &["for"]) {
            doc.keep_query(a, select + 1, b, b);
            return true;
        }
    }
    if let Some(at) = doc.eat(a, "DECLARE GLOBAL TEMPORARY TABLE") {
        return table(doc, a, at, b);
    }
    let Some(at) = doc.eat(a, "CREATE ?OR ?REPLACE ?PUBLIC") else {
        return false;
    };
    if let Some(at) = doc.eat(
        at,
        "?GLOBAL|HADOOP|EXTERNAL|SUMMARY ?TEMPORARY|HADOOP TABLE ?IF ?NOT ?EXISTS",
    ) {
        return table(doc, a, at, b);
    }
    if let Some(at) = doc.eat(at, "VIEW") {
        let (Some(name), Some(select)) = (doc.name(at), doc.as_query(at, b)) else {
            return false;
        };
        doc.declare("view", a, b, &name);
        let end = (select..b)
            .find(|i| {
                let check = doc.eat(*i, "WITH ?CASCADED|LOCAL CHECK OPTION");
                check
                    .or_else(|| doc.eat(*i, "WITH ?NO ROW MOVEMENT"))
                    .is_some()
            })
            .unwrap_or(b);
        doc.keep_query(a, select, end, b);
        return true;
    }
    if doc.eat(at, "ALIAS|SYNONYM").is_some() {
        // The linker follows it to the table or view it names.
        doc.erase(a, b + 1);
        return true;
    }
    if let Some(at) = doc.eat(at, "NICKNAME") {
        let Some(name) = doc.name(at).filter(|n| doc.is(n.end, &["for"])) else {
            return false;
        };
        doc.declare("table", a, b, &name);
        doc.erase(a, b + 1);
        return true;
    }
    if doc
        .eat(at, "INDEX EXTENSION @")
        .or_else(|| doc.eat(at, "FUNCTION MAPPING ?@ FOR"))
        .is_some()
    {
        doc.erase(a, b + 1);
        return true;
    }
    if let Some(at) = doc.eat(at, "TRIGGER") {
        return doc.trigger(a, at, b);
    }
    if let Some(at) = doc.eat(at, "PROCEDURE|FUNCTION") {
        return routine(doc, a, at, b, None);
    }
    for (pattern, kind) in [("MODULE", "module"), ("?UNIQUE INDEX", "index")] {
        if let Some(name) = doc.eat(at, pattern).and_then(|i| doc.name(i)) {
            if kind == "index" && !doc.is(name.end, &["on"]) {
                return false;
            }
            doc.declare(kind, a, b, &name);
            doc.erase(a, b + 1);
            return true;
        }
    }
    const OTHER: &[&str] = &[
        "audit",
        "bufferpool",
        "collection",
        "database",
        "db",
        "distinct",
        "event",
        "function",
        "histogram",
        "index",
        "large",
        "mask",
        "method",
        "permission",
        "regular",
        "role",
        "schema",
        "security",
        "sequence",
        "server",
        "service",
        "stogroup",
        "system",
        "tablespace",
        "temporary",
        "threshold",
        "transform",
        "trusted",
        "type",
        "usage",
        "user",
        "variable",
        "work",
        "workload",
        "wrapper",
        "xmlschema",
    ];
    if doc.is(at, OTHER) {
        doc.erase(a, b + 1);
        return true;
    }
    false
}

fn table(doc: &mut Doc, a: usize, at: usize, b: usize) -> bool {
    if let Some(file) = doc.eat(at, "#") {
        // An external table can be a file without a name, filled by a query.
        doc.keep_query(a, doc.as_query(file, b).unwrap_or(b), b, b);
        return true;
    }
    let Some(name) = doc.name(at) else {
        return false;
    };
    let select = doc.as_query(name.end, b);
    let like = doc
        .eat(name.end, "LIKE")
        .or_else(|| doc.eat(name.end, "?() FOR"));
    doc.declare("table", a, b, &name);
    if let Some(source) = like.and_then(|i| doc.name(i)) {
        doc.site("sql_read", &source);
    }
    if let Some(parent) = doc
        .find(name.end, b, &["under"])
        .and_then(|i| doc.name(i + 1))
    {
        doc.site("sql_read", &parent);
    }
    doc.foreign_keys(name.end, select.unwrap_or(b));
    // The query is in parentheses, and the options of the table follow.
    let (query, end) = match select {
        Some(open) if doc.open(open, b) => (open, doc.close(open) + 1),
        Some(open) => (open, b),
        None => (b, b),
    };
    doc.keep_query(a, query, end, b);
    true
}

fn routine(
    doc: &mut Doc,
    a: usize,
    at: usize,
    b: usize,
    module: Option<std::ops::Range<usize>>,
) -> bool {
    const STARTS: &[&str] = &[
        "begin", "return", "select", "insert", "update", "delete", "merge", "call", "set", "if",
        "while", "for", "signal", "execute", "truncate",
    ];
    let Some(name) = doc.name(at) else {
        return false;
    };
    let options = if doc.open(name.end, b) {
        doc.close(name.end) + 1
    } else {
        name.end
    };
    if options >= b && module.is_none() {
        return false;
    }
    let published = match module {
        Some(m) => {
            let m = engines::Name {
                at: m.start,
                end: m.end,
            };
            format!("{}.{}", doc.published(&m), doc.published(&name))
        }
        None => doc.published(&name),
    };
    doc.declare_as("function", a, b, published);
    let body = doc.find(options, b, STARTS).unwrap_or(b);
    doc.sign(options, body, b);
    doc.body(body, b);
    doc.erase(a, body);
    true
}

#[test]
fn routines_read_through_an_alternate_terminator() {
    let sql = r#"--#SET TERMINATOR @
CREATE TABLE "APP".ORDERS (id INTEGER NOT NULL GENERATED ALWAYS AS IDENTITY (START WITH 1), buyer INT REFERENCES app.buyers,
  CHECK (id > 0)) IN ts1 INDEX IN ts2 ORGANIZE BY ROW COMPRESS YES ADAPTIVE@
CREATE TABLE totals AS (SELECT id FROM app.orders) DATA INITIALLY DEFERRED REFRESH DEFERRED@
CREATE TABLE copied LIKE totals IN ts1@
CREATE TABLE staged FOR totals PROPAGATE IMMEDIATE@
CREATE ALIAS o FOR app.orders@
CREATE OR REPLACE VIEW v (a) AS SELECT id FROM app.orders WHERE d > CURRENT DATE - 30 DAYS FETCH FIRST 5 ROWS ONLY WITH CHECK OPTION@
CREATE OR REPLACE PROCEDURE helper (IN a INTEGER, OUT n INTEGER) LANGUAGE SQL MODIFIES SQL DATA
P1: BEGIN ATOMIC
  DECLARE done INT DEFAULT 0;
  DECLARE c1 CURSOR WITH RETURN FOR SELECT id FROM totals;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1;
  SELECT COUNT(*) INTO n FROM copied;
  IF a = 1 THEN DELETE FROM app.orders WHERE id = a; ELSEIF a = 2 THEN SET n = (SELECT max(id) FROM v); END IF;
  FOR r AS SELECT id FROM totals DO CALL other(r.id); END FOR;
  WHILE done = 0 DO SET done = CASE WHEN a = 1 THEN 1 ELSE 2 END; END WHILE;
END P1@
CREATE FUNCTION f (x INT) RETURNS INT LANGUAGE SQL READS SQL DATA RETURN SELECT max(id) FROM totals@
CREATE TRIGGER t1 AFTER UPDATE OF id ON app.orders REFERENCING NEW AS n FOR EACH ROW MODE DB2SQL
  WHEN (n.id > 1) BEGIN ATOMIC INSERT INTO copied VALUES (n.id); CALL helper(n.id, 1); END@
--#SET TERMINATOR ;
CALL helper(1, ?);
CREATE TABLE tail (id INT);"#;
    let (symbols, sites, clean) = engines::read(sql, SqlDialect::Db2);
    assert!(clean);
    assert_eq!(
        symbols,
        [
            "table APP.ORDERS",
            "table totals",
            "table copied",
            "table staged",
            "view v",
            "function helper",
            "function f",
            "trigger t1",
            "table tail",
        ]
    );
    assert_eq!(
        sites,
        [
            "APP.ORDERS foreign_key app.buyers",
            "totals read app.orders",
            "copied read totals",
            "staged read totals",
            "v read app.orders",
            "helper read totals",
            "helper read copied",
            "helper write app.orders",
            "helper read v",
            "helper read totals",
            "f read totals",
            "t1 trigger_table app.orders",
            "t1 write copied",
        ]
    );
}

#[test]
fn the_terminator_given_to_the_processor_is_inferred() {
    let sql =
        "CREATE PROCEDURE p ()\nBEGIN\n  DELETE FROM t;\nEND\n!\nCREATE TABLE t@x (id INT)!\n";
    let (symbols, _, clean) = engines::read(sql, SqlDialect::Db2);
    assert!(clean);
    assert_eq!(symbols, ["function p", "table t@x"]);
}

#[test]
fn an_unclosed_body_keeps_the_diagnostic() {
    let sql = "CREATE PROCEDURE p () BEGIN DELETE FROM t;\nCREATE TABLE u (id INT);";
    assert!(!engines::read(sql, SqlDialect::Db2).2);
}

#[test]
fn constructs_from_the_vendor_samples_are_read() {
    engines::check(
        SqlDialect::Db2,
        &[
            // ECHO takes the rest of its line, which can look like a comment.
            ("echo ------@\necho It's next@\nCREATE TABLE t (a INT)@\nSELECT a FROM t@", &["table t"], &["- read t"]),
            // No word is reserved, so a parameter can have any name.
            (
                "CREATE FUNCTION f (from DATE, to DATE) RETURNS INT RETURN (SELECT COUNT(*) FROM t WHERE d BETWEEN from AND to);",
                &["function f"],
                &["f read t"],
            ),
            ("CREATE FUNCTION MAPPING m FOR f (INT) SERVER s; CREATE INDEX EXTENSION e (a INT) x;", &[], &[]),
            ("DECLARE c CURSOR WITH HOLD FOR SELECT a FROM t;", &[], &["- read t"]),
            ("TRUNCATE TABLE t DROP STORAGE IMMEDIATE; DB2START; LIST TABLES;", &[], &["- write t"]),
            (
                "INSERT INTO t SELECT XMLVALIDATE(XMLPARSE(DOCUMENT a PRESERVE WHITESPACE) ACCORDING TO XMLSCHEMA ID x) FROM u;",
                &[],
                &["- write t", "- read u"],
            ),
            ("CREATE EXTERNAL TABLE '/tmp/a.dat' USING (FORMAT BINARY) AS SELECT a FROM t;", &[], &["- read t"]),
        ],
    );
}

/// A file can be one line, with `@` anywhere in it.
#[test]
fn terminators_on_one_line_take_work_that_grows_with_it() {
    for piece in ["a @ ", "@", "@      ", "@\n", "a@ @"] {
        for end in ["@", "\nEND@\n"] {
            assert_linear(piece, 4, |text| {
                let src = format!("SELECT {text}{end}").into_bytes();
                terminators(&src, &mut src.clone());
            });
        }
    }
}
