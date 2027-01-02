//! PostgreSQL functions and policies can contain bodies which are not SQL.
//! Mask those spans before parsing and recover their original declaration text.
use super::*;
#[path = "dialects.rs"]
mod dialects;
use crate::next::pattern::Regex;
use std::sync::LazyLock;
fn blank(bytes: &mut [u8]) {
    for c in bytes {
        if *c != b'\n' && *c != b'\r' {
            *c = b' '
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mask {
    Comments,
    Literals,
    Calls,
    RoutineBody,
}

pub(super) fn calls(src: &str) -> String {
    String::from_utf8(scan(src.as_bytes(), Mask::Calls)).unwrap_or_else(|_| src.to_owned())
}

// A routine body is executable SQL even when delimited as a literal.
// Scan it once more, treating its own literals as data.
fn routine(prefix: &[u8]) -> bool {
    // Work backwards over three adjacent tokens at most. Validating the
    // entire prefix for every literal makes a long INSERT list quadratic.
    fn last_word(prefix: &[u8]) -> (&[u8], &[u8]) {
        let prefix = prefix.trim_ascii_end();
        let pos = prefix
            .iter()
            .rposition(|b| !b.is_ascii_alphanumeric() && *b != b'_')
            .map_or(0, |i| i + 1);
        prefix.split_at(pos)
    }
    let prefix = prefix.trim_ascii_end();
    let (before, keyword) = last_word(prefix);
    if keyword.eq_ignore_ascii_case(b"as") || keyword.eq_ignore_ascii_case(b"do") {
        return true;
    }
    let before = match prefix.last() {
        Some(quote @ (b'\'' | b'"')) => {
            let Some(start) = prefix[..prefix.len() - 1].iter().rposition(|b| b == quote) else {
                return false;
            };
            &prefix[..start]
        }
        _ if keyword.is_empty() => return false,
        _ => before,
    };
    let (before, language) = last_word(before);
    language.eq_ignore_ascii_case(b"language") && last_word(before).1.eq_ignore_ascii_case(b"do")
}

fn scan(src: &[u8], mode: Mask) -> Vec<u8> {
    let mut masked = src.to_vec();
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        if rest.starts_with(b"--") {
            let end = i + rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            blank(&mut masked[i..end]);
            i = end;
        } else if rest.starts_with(b"/*") {
            let start = i;
            let mut depth = 1;
            i += 2;
            while i < src.len() && depth > 0 {
                if src[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2
                } else if src[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2
                } else {
                    i += 1
                }
            }
            blank(&mut masked[start..i])
        } else if matches!(rest[0], 39 | 34) {
            let start = i;
            let quote = rest[0];
            let escape = i > 0 && matches!(src[i - 1], b'e' | b'E') && quote == 39;
            i += 1;
            while i < src.len() {
                if escape && src[i] == 92 && i + 1 < src.len() {
                    i += 2;
                    continue;
                }
                i += 1;
                if src[i - 1] == quote {
                    if src.get(i) != Some(&quote) {
                        break;
                    }
                    i += 1;
                }
            }
            if i > start + 1 && (mode == Mask::Literals || mode != Mask::Comments && quote == 39) {
                let body = start + 1..i - usize::from(src[i - 1] == quote);
                // E immediately before a quote introduces an escape string.
                let prefix_end = start
                    - usize::from(
                        escape
                            && (start == 1
                                || !src[start - 2].is_ascii_alphanumeric()
                                    && src[start - 2] != b'_'),
                    );
                if mode == Mask::Calls && routine(&masked[..prefix_end]) {
                    // Collapse doubled delimiters without shifting later sites.
                    let mut inner = src[body.clone()].to_vec();
                    let mut j = 0;
                    while j + 1 < inner.len() {
                        if inner[j..].starts_with(b"''") {
                            inner[j] = b' ';
                            j += 1;
                        }
                        j += 1;
                    }
                    masked[body].copy_from_slice(&scan(&inner, Mask::RoutineBody));
                } else {
                    blank(&mut masked[body]);
                }
            }
        } else if rest[0] == b'$' {
            let end = rest
                .iter()
                .skip(1)
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count()
                + 1;
            if rest.get(end) == Some(&b'$') {
                let delim = &rest[..=end];
                i += delim.len();
                let start = i;
                let end = src[i..]
                    .windows(delim.len())
                    .position(|s| s == delim)
                    .map_or(src.len(), |pos| start + pos);
                i = (end + delim.len()).min(src.len());
                if mode == Mask::Calls && routine(&masked[..start - delim.len()]) {
                    masked[start..end].copy_from_slice(&scan(&src[start..end], Mask::RoutineBody));
                } else if mode != Mask::Comments {
                    blank(&mut masked[start..end]);
                }
            } else {
                i += 1
            }
        } else {
            i += 1
        }
    }
    masked
}

#[path = "tables.rs"]
pub(crate) mod tables;

fn without_copy_data(src: &[u8]) -> Vec<u8> {
    static COPY: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?ims)^[ \t]*copy\b[^\n]*\bfrom\s+stdin\b[^\n]*;[^\n]*\n.*?^\\\.[ \t]*\r?$",
        )
    });
    let mut raw = src.to_vec();
    for m in COPY.find_iter(src) {
        blank(&mut raw[m.range()])
    }
    raw
}

pub(super) struct Prepared {
    pub masked: Vec<u8>,
    pub ddl: Vec<Entity>,
    pub invalid_hint: Option<usize>,
    pub tree: Option<Tree>,
}

fn clean_tree(sql: &[u8]) -> Option<Tree> {
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    let tree = parser.parse(sql)?;
    let tree = reparse::recover(&mut parser, tree, sql, Language::Sql);
    (!unsafe { ts_tree_root_node(tree.0) }.has_error()).then_some(tree)
}

pub(super) fn prepare(src: &[u8]) -> Prepared {
    prepared(src, true)
}
fn prepared(src: &[u8], project: bool) -> Prepared {
    static DDL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?is)\bcreate\s+(?:(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?([^;(]+)\([^;]*?\bas\s+(?:\$[a-z0-9_]*\$.*?\$[a-z0-9_]*\$|'[^']+'(?:\s*,\s*'[^']+')?)(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?|policy\s+("[^"]+"|[^\s;]+)(?:[^;']|'(?:[^']|'')*')*);"#,
        )
    });
    let raw = without_copy_data(src);
    let mut masked = scan(&raw, Mask::Comments);
    if project {
        project_do(&mut masked)
    }
    let mut result = Vec::new();
    let Ok(text) = std::str::from_utf8(&masked) else {
        return Prepared {
            masked,
            ddl: result,
            invalid_hint: None,
            tree: None,
        };
    };
    let mut offset = 0;
    let mut line = 1;
    for cap in DDL.captures_iter(text) {
        let Some(found) = cap.get(0) else {
            continue;
        };
        let start = found.start();
        let end = found.end();
        let block = found.as_str();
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
        result.push(e)
    }
    for e in &result {
        blank(&mut masked[e.source_start_byte..e.source_end_byte])
    }
    // The grammar's identifiers stop at Latin Extended-A.
    if !masked.is_ascii() {
        super::mask::identifiers(&mut masked, super::mask::Names::Sql);
    }
    // GO and square brackets also occur in ordinary PostgreSQL. Try
    // the grammar with the original tokens before rewriting for T-SQL.
    let ambiguous = masked.contains(&b'[')
        || masked
            .split(|&c| c == b'\n')
            .any(|line| line.trim_ascii().eq_ignore_ascii_case(b"go"));
    if ambiguous {
        let mut original = masked.clone();
        let hint = clauses(&mut original);
        if let Some(tree) = clean_tree(&original) {
            return Prepared {
                masked: original,
                ddl: result,
                invalid_hint: hint,
                tree: Some(tree),
            };
        }
    }
    dialects::prepare(src, &mut masked, &mut result);
    // SQLite accepts referential actions after a foreign key. Preserve
    // them if projecting the trigger headers was sufficient for parsing.
    if result.iter().any(|ddl| ddl.kind == "trigger") {
        if let Some(tree) = clean_tree(&masked) {
            return Prepared {
                masked,
                ddl: result,
                invalid_hint: None,
                tree: Some(tree),
            };
        }
    }
    let invalid_hint = clauses(&mut masked);
    Prepared {
        masked,
        ddl: result,
        invalid_hint,
        tree: None,
    }
}

fn replacement(span: &mut [u8], text: &[u8]) {
    blank(span);
    for (a, b) in span
        .iter_mut()
        .filter(|c| !matches!(**c, b'\n' | b'\r'))
        .zip(text)
    {
        *a = *b
    }
}

fn project_do(masked: &mut [u8]) {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bdo\s+(?:language\s+(['"\w]+)\s+)?(\$[\w]*\$|e?')"#));
    static SUFFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)^\s*(?:language\s+(['"\w]+)\s*)?;"#));
    static DDL: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:unlogged|temporary|temp|unique)\s+)?(?:table|index|view|materialized\s+view|type|schema|function|procedure|trigger|policy)\b[^;]*;",
        )
    });
    let original = masked.to_vec();
    let Ok(text) = std::str::from_utf8(&original) else {
        return;
    };
    let search = scan(&original, Mask::Literals);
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
        let source = scan(&original[tag.end()..end], Mask::Comments);
        let visible = scan(&source, Mask::Literals);
        let projection = &mut masked[tag.end()..end];
        let mut any = false;
        for m in DDL.find_iter(&visible) {
            projection[m.range()].copy_from_slice(&source[m.range()]);
            any = true
        }
        if any {
            let sql = prepared(projection, false);
            if sql.tree.is_none() && clean_tree(&sql.masked).is_none() {
                blank(projection)
            }
        }
    }
}

fn clauses(masked: &mut [u8]) -> Option<usize> {
    static RULES: LazyLock<Vec<(crate::next::pattern::bytes::Regex, &'static [u8])>> =
        LazyLock::new(|| {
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
                .map(|(p, r)| {
                    (
                        crate::next::pattern::bytes::Regex::new(&format!("(?is-u){p}")),
                        *r,
                    )
                })
                .collect()
        });
    let search = scan(masked, Mask::Literals);
    // Match sized Oracle types in column declarations, never the table
    // or column identifier itself.
    static ORACLE: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r#"(?i)(?:\(|,)\s*(?:\w+|"\s+")\s+(varchar2)\s*\(\s*\d+\s*\)"#,
        )
    });
    for cap in ORACLE.captures_iter(&search) {
        let Some(cap_group1) = cap.get(1) else {
            continue;
        };
        replacement(&mut masked[cap_group1.range()], b"varchar");
    }
    // MERGE requires its USING source. The USING mask below is for
    // index methods, not the join clause in a MERGE statement.
    static MERGE: LazyLock<crate::next::pattern::bytes::Regex> =
        LazyLock::new(|| crate::next::pattern::bytes::Regex::new(r"(?i)\bmerge\s+into\b[^;]*"));
    let merges: Vec<_> = MERGE.find_iter(&search).collect();
    for (rule, sub) in RULES.iter() {
        for m in rule.find_iter(&search) {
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
    static KEY: LazyLock<crate::next::pattern::bytes::Regex> =
        LazyLock::new(|| crate::next::pattern::bytes::Regex::new(r"(?im)^[ \t]*(key)\s+[a-z]"));
    for m in KEY.captures_iter(&search) {
        let Some(m_group1) = m.get(1) else {
            continue;
        };
        masked[m_group1.range()].copy_from_slice(b"ky_")
    }
    let invalid_hint = mask_cockroachdb(masked, &search);
    mask_constraints(masked, &search);
    invalid_hint
}

fn keyword_char(c: u8) -> bool {
    c == b'$' || c == b'_' || c.is_ascii_alphanumeric() || !c.is_ascii()
}

// The search view has comments and literals blanked. A malformed clause
// must not eat the following statement or suppress its diagnostic.
fn paren_end(search: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in search.iter().enumerate().skip(open) {
        match *c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b';' => return None,
            _ => {}
        }
    }
    None
}

// Only project complete CockroachDB clauses. The grammar still checks the
// index operation, column list, and query, using the original byte offsets.
fn mask_cockroachdb(masked: &mut [u8], search: &[u8]) -> Option<usize> {
    use crate::next::pattern::bytes::Regex;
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

fn mask_constraints(masked: &mut [u8], search: &[u8]) {
    static IDENTITY: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?i)\bgenerated\s+(?:always|by\s+default)\s+as\s+identity\b",
        )
    });
    static CHECK: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r#"(?i)\b(?:constraint\s+(?:"(?:[^"]|"")*"|[a-z_\x{80}-\x{10ffff}][a-z0-9_$\x{80}-\x{10ffff}]*)\s+)?check\s*\("#,
        )
    });
    let valid_start = |start: usize| start == 0 || !keyword_char(search[start - 1]);
    for m in IDENTITY.find_iter(search) {
        if !valid_start(m.start()) || search.get(m.end()).is_some_and(|c| keyword_char(*c)) {
            continue;
        }
        let tail = search[m.end()..].trim_ascii_start();
        let end = if tail.starts_with(b"(") {
            let Some(end) = paren_end(search, search.len() - tail.len()) else {
                continue;
            };
            end
        } else {
            m.end()
        };
        blank(&mut masked[m.start()..end]);
    }
    let mut last = 0;
    for m in CHECK.find_iter(search) {
        if m.start() < last || !valid_start(m.start()) {
            continue;
        }
        let Some(end) = paren_end(search, m.end() - 1) else {
            continue;
        };
        last = end;
        let before = search[..m.start()].trim_ascii_end().last();
        let rep: &[u8] = if matches!(before, Some(b',' | b'(')) {
            b"_ int"
        } else {
            b""
        };
        replacement(&mut masked[m.start()..end], rep);
    }
    // Table-level constraints remain after the CHECK pass. The grammar
    // accepts a dummy column at the same position as their original text.
    static TABLE: LazyLock<crate::next::pattern::bytes::Regex> = LazyLock::new(|| {
        crate::next::pattern::bytes::Regex::new(
            r"(?i)\b(?:primary key|foreign key|unique|constraint)\b",
        )
    });
    let search = scan(masked, Mask::Literals);
    let mut last = 0;
    for m in TABLE.find_iter(&search) {
        let start = m.start();
        if start < last
            || search.get(m.end()).is_some_and(|c| keyword_char(*c))
            || !matches!(
                search[..start].trim_ascii_end().last(),
                None | Some(b',' | b'(')
            )
        {
            continue;
        }
        let mut end = search.len();
        for (i, c) in search.iter().enumerate().skip(m.end()) {
            match *c {
                b'(' => {
                    end = paren_end(&search, i).unwrap_or(search.len());
                    break;
                }
                b',' => {
                    end = i + 1;
                    break;
                }
                b'\n' | b'\r' => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        last = end;
        replacement(&mut masked[start..end], b"constraint_dummy text");
    }
}

#[cfg(test)]
mod call_tests {
    use super::calls;

    #[test]
    fn preserve_routine_bodies_and_hide_their_literals() {
        for sql in [
            "CREATE FUNCTION run() RETURNS int AS $f$ SELECT $$fake()$$, real() $f$ LANGUAGE SQL;",
            "CREATE FUNCTION run() RETURNS int AS 'SELECT ''fake()'', real()' LANGUAGE SQL;",
            "DO LANGUAGE plpgsql $$ BEGIN /* fake() */ PERFORM real(); END $$;",
            "DO $$ BEGIN /* fake() */ PERFORM real(); END $$;",
            "SELECT real(), 'fake()é",
        ] {
            let code = calls(sql);
            assert_eq!(code.len(), sql.len());
            assert!(
                code.contains("real()") && !code.contains("fake()"),
                "{code}"
            );
        }
    }
}

#[test]
fn valid_postgres_tokens_survive_dialect_recovery() {
    for src in [
        "CREATE VIEW v AS SELECT\n go\n FROM t;",
        "CREATE VIEW v AS SELECT items [idx] FROM t;",
        "CREATE VIEW v AS SELECT cardinality(ARRAY [foo]) FROM t;",
    ] {
        assert_eq!(prepare(src.as_bytes()).masked, src.as_bytes(), "{src}");
    }
}
