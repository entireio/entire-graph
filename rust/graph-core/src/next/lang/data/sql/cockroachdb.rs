//! CockroachDB: index hints (`table@index`) and `LOCALITY`.
use super::*;
use crate::next::pattern::bytes::Regex;

pub(super) const RULES: SqlRules = SqlRules {
    clauses,
    ..SqlRules::DEFAULT
};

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
