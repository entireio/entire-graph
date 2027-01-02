//! Oracle: PL/SQL packages and `VARCHAR2`.
use super::*;
use crate::next::pattern::bytes::Regex;

pub(super) const RULES: SqlRules = SqlRules {
    routines: packages,
    clauses,
    ..SqlRules::DEFAULT
};

// Validate each supported statement as an expression, without projecting
// the package first. Literal contents and comments are already blanked so
// embedded semicolons are not statement boundaries.
fn valid_statements(body: &[u8]) -> bool {
    let mut query = Vec::new();
    for statement in body.split(|&b| b == b';').map(<[u8]>::trim_ascii) {
        if statement.is_empty() || statement.eq_ignore_ascii_case(b"null") {
            continue;
        }
        let expr = if statement
            .get(..6)
            .is_some_and(|keyword| keyword.eq_ignore_ascii_case(b"return"))
            && statement.get(6).is_some_and(u8::is_ascii_whitespace)
        {
            statement[6..].trim_ascii()
        } else {
            statement
        };
        if expr.is_empty() {
            return false;
        }
        query.extend_from_slice(b"SELECT (");
        query.extend_from_slice(expr);
        query.extend_from_slice(b");\n");
    }
    query.is_empty() || clean_tree(&query).is_some()
}

// The Oracle package grammar has no corresponding tree-sitter node. Only
// project a complete package of named routine declarations or definitions.
// Unrecognized statements keep the original parser diagnostic.
fn packages(view: &mut SqlView) {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\bcreate\s+(?:or\s+replace\s+)?package\s+(body\s+)?(\w+(?:\.\w+)?)\s+(?:is|as)\b",
        )
    });
    static ROUTINE: LazyLock<Regex> = LazyLock::new(|| {
        let parameter = r"[a-z_][\w$]*\s+(?:(?:in(?:\s+out)?|out)\s+)?(?:nocopy\s+)?[a-z_][\w$]*(?:\.[\w$]+)*(?:%(?:rowtype|type))?";
        Regex::new(&format!(
            r"(?ix)
            ^\s*((procedure|function)\s+(\w+)\s*
                (?:\(\s*{parameter}(?:\s*,\s*{parameter})*\s*\))?\s*(return\s+[\w.%]+)?\s*
                (?:(?:is|as)\s+begin\s+
                    ((?:(?:return\s+[^;]+|null|[\w.]+\s*\([^;]*\))\s*;\s*)+)
                    end(?:\s+(\w+))?\s*)?;)
        ",
        ))
    });
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*end(?:\s+(\w+))?\s*;"));
    static SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*/[ \t]*\r?(?:\n|$)"));
    for cap in START.captures_iter(&view.code) {
        let Some(header) = cap.get(0) else {
            continue;
        };
        let package = String::from_utf8_lossy(&cap[2]);
        let mut pos = header.end();
        let mut routines = Vec::new();
        while let Some(r) = ROUTINE.captures(&view.code[pos..]) {
            if r[2].eq_ignore_ascii_case(b"function") != r.get(4).is_some()
                || r.get(6)
                    .is_some_and(|m| !m.as_bytes().eq_ignore_ascii_case(&r[3]))
                || r.get(5)
                    .is_some_and(|body| !valid_statements(body.as_bytes()))
            {
                break;
            }
            let Some(span) = r.get(1) else {
                break;
            };
            routines.push((
                pos + span.start(),
                pos + span.end(),
                format!("{package}.{}", String::from_utf8_lossy(&r[3])),
            ));
            pos += span.end();
        }
        let Some(end) = END.captures(&view.code[pos..]) else {
            continue;
        };
        if routines.is_empty()
            || end.get(1).is_some_and(|n| {
                !n.as_bytes()
                    .eq_ignore_ascii_case(package.rsplit('.').next().unwrap_or_default().as_bytes())
            })
        {
            continue;
        }
        pos += end[0].len();
        view.declarations.push(entity(
            view.src,
            header.start(),
            pos,
            "module",
            package.into_owned(),
        ));
        for (start, end, name) in routines {
            view.declarations
                .push(entity(view.src, start, end, "function", name));
        }
        if let Some(slash) = SLASH.find(&view.code[pos..]) {
            pos += slash.end();
        }
        blank(&mut view.masked[header.start()..pos]);
    }
}

fn clauses(masked: &mut [u8], search: &[u8]) -> Option<usize> {
    // Match sized Oracle types in column declarations, never the table
    // or column identifier itself.
    static ORACLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:\(|,)\s*(?:\w+|"\s+")\s+(varchar2)\s*\(\s*\d+\s*\)"#)
    });
    for cap in ORACLE.captures_iter(search) {
        let Some(cap_group1) = cap.get(1) else {
            continue;
        };
        replacement(&mut masked[cap_group1.range()], b"varchar");
    }
    None
}

#[test]
fn packages_own_their_routines() {
    for (sql, expected) in [
        (
            "CREATE PACKAGE p AS PROCEDURE f(x IN NUMBER, y IN OUT VARCHAR2); END p;",
            &["module p", "function p.f"][..],
        ),
        (
            "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 + 2; END f; END p;",
            &["module p", "function p.f"],
        ),
        (
            "CREATE OR REPLACE PACKAGE BODY hr.util AS FUNCTION id(x VARCHAR2) RETURN VARCHAR2 IS BEGIN RETURN x; END id; PROCEDURE run IS BEGIN id('a;b'); NULL; END; END util;\n/\nCREATE TABLE tail (id INT);",
            &["module hr.util", "function hr.util.id", "function hr.util.run", "table tail"],
        ),
    ] {
        assert_symbols(sql, expected);
    }
}

#[test]
fn incomplete_packages_keep_the_parser_diagnostic() {
    for sql in [
        "CREATE PACKAGE p AS PROCEDURE f(x NUMBER y NUMBER); END p;",
        "CREATE PACKAGE BODY p AS FUNCTION f RETURN NUMBER IS BEGIN RETURN 1 +; END f; END p;",
        "CREATE OR REPLACE PACKAGE pkg AS PROCEDURE f(); END other;\n/",
        // A procedure cannot return, and END must name its own routine.
        "CREATE PACKAGE p AS PROCEDURE f RETURN NUMBER; END p;",
        "CREATE PACKAGE BODY p AS PROCEDURE f IS BEGIN NULL; END g; END p;",
    ] {
        assert_invalid(sql);
    }
}

#[test]
fn package_range_includes_end_but_not_the_slash() {
    let sql = "-- spec\nCREATE PACKAGE pkg AS\n  PROCEDURE get_it(x IN VARCHAR2);\nEND pkg;\n/\n";
    let inv = inventory(sql);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = &inv.files[0].symbols;
    let text = |i: usize| &sql[symbols[i].source_start_byte..symbols[i].source_end_byte];
    assert!(text(0).starts_with("CREATE PACKAGE") && text(0).ends_with("END pkg;"));
    assert_eq!((symbols[0].start_line, symbols[0].end_line), (2, 4));
    assert_eq!(text(1), "PROCEDURE get_it(x IN VARCHAR2);");
    assert_eq!(symbols[1].container_id, symbols[0].id);
}

#[test]
fn sized_varchar2_is_a_column_type_only() {
    let sql = b"CREATE TABLE varchar2 (varchar2 VARCHAR2(50), \"b\" varchar2 (9));";
    let p = super::prepare(sql, SqlDialect::Generic);
    assert_eq!(
        String::from_utf8_lossy(&p.masked),
        "CREATE TABLE varchar2 (varchar2 varchar (50), \"b\" varchar  (9));"
    );
    assert!(clean_tree(&p.masked).is_some());
}
