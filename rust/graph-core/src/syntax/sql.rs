//! PostgreSQL functions and policies can contain bodies which are not SQL.
//! Mask those spans before parsing and recover their original declaration text.
use super::*;
use regex::Regex;
use std::sync::LazyLock;
fn blank(bytes: &mut [u8]) {
    for c in bytes {
        if *c != b'\n' && *c != b'\r' {
            *c = b' '
        }
    }
}

fn scan(src: &[u8], literals: bool) -> Vec<u8> {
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
            if literals && i > start + 1 {
                blank(&mut masked[start + 1..i - 1])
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
                i += src[i..]
                    .windows(delim.len())
                    .position(|s| s == delim)
                    .map_or(src.len() - i, |pos| pos + delim.len());
                if literals && i >= start + delim.len() {
                    blank(&mut masked[start..i - delim.len()])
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

pub(super) fn prepare(src: &[u8]) -> (Vec<u8>, Vec<Entity>) {
    prepared(src, true)
}
fn prepared(src: &[u8], project: bool) -> (Vec<u8>, Vec<Entity>) {
    static DDL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)\bcreate\s+(?:(?:or\s+replace\s+)?(?:function|procedure)\s+(?:if\s+not\s+exists\s+)?([^;(]+)\([^;]*?\bas\s+(?:\$[a-z0-9_]*\$.*?\$[a-z0-9_]*\$|'[^']+'(?:\s*,\s*'[^']+')?)(?:\s+(?:language|set|immutable|stable|volatile|strict|called|returns|leakproof|not|external|security|parallel|cost|rows|window|support|transform)\b[^;]*)?|policy\s+("[^"]+"|[^\s;]+)(?:[^;']|'(?:[^']|'')*')*);"#).unwrap()
    });
    static COPY: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(
            r"(?ims)^[ \t]*copy\b[^\n]*\bfrom\s+stdin\b[^\n]*;[^\n]*\n.*?^\\\.[ \t]*\r?$",
        )
        .unwrap()
    });
    let mut raw = src.to_vec();
    for m in COPY.find_iter(src) {
        blank(&mut raw[m.range()])
    }
    let mut masked = scan(&raw, false);
    if project {
        project_do(&mut masked)
    }
    let mut result = Vec::new();
    let Ok(text) = std::str::from_utf8(&masked) else {
        return (masked, result);
    };
    let mut offset = 0;
    let mut line = 1;
    for cap in DDL.captures_iter(text) {
        let found = cap.get(0).unwrap();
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
    clauses(&mut masked);
    (masked, result)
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
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\bdo\s+(?:language\s+(['"\w]+)\s+)?(\$[\w]*\$)"#).unwrap()
    });
    static SUFFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)^\s*(?:language\s+(['"\w]+)\s*)?;"#).unwrap());
    static DDL: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?i)\bcreate\s+(?:or\s+replace\s+)?(?:(?:unlogged|temporary|temp|unique)\s+)?(?:table|index|view|materialized\s+view|type|schema|function|procedure|trigger|policy)\b[^;]*;").unwrap()
    });
    let original = masked.to_vec();
    let Ok(text) = std::str::from_utf8(&original) else {
        return;
    };
    let search = scan(&original, true);
    let mut cursor = 0;
    for cap in PREFIX.captures_iter(text) {
        let start = cap.get(0).unwrap().start();
        if start < cursor || search[start] == b' ' {
            continue;
        }
        let tag = cap.get(2).unwrap();
        let Some(rel) = text[tag.end()..].find(tag.as_str()) else {
            continue;
        };
        let end = tag.end() + rel;
        let tail = end + tag.len();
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
        let source = scan(&original[tag.end()..end], false);
        let visible = scan(&source, true);
        let projection = &mut masked[tag.end()..end];
        let mut any = false;
        for m in DDL.find_iter(&visible) {
            projection[m.range()].copy_from_slice(&source[m.range()]);
            any = true
        }
        if any {
            let (sql, _) = prepared(projection, false);
            let mut parser = Parser::new(unsafe { tree_sitter_sql() });
            if !parser
                .parse(&sql)
                .map(|tree| reparse::recover(&mut parser, tree, &sql, Language::Sql))
                .is_some_and(|tree| !unsafe { ts_tree_root_node(tree.0) }.has_error())
            {
                blank(projection)
            }
        }
    }
}

fn clauses(masked: &mut [u8]) {
    static RULES: LazyLock<Vec<(regex::bytes::Regex, &'static [u8])>> = LazyLock::new(|| {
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
                r"\b(?:comment\s+on|grant|revoke|notify|delete\s+from|drop\s+(?:function|trigger|policy))\b[^;]*;",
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
                    regex::bytes::Regex::new(&format!("(?is-u){p}")).unwrap(),
                    *r,
                )
            })
            .collect()
    });
    let search = scan(masked, true);
    for (rule, sub) in RULES.iter() {
        for m in rule.find_iter(&search) {
            replacement(&mut masked[m.range()], sub)
        }
    }
    static KEY: LazyLock<regex::bytes::Regex> =
        LazyLock::new(|| regex::bytes::Regex::new(r"(?im)^[ \t]*(key)\s+[a-z]").unwrap());
    for m in KEY.captures_iter(&search) {
        masked[m.get(1).unwrap().range()].copy_from_slice(b"ky_")
    }
    mask_constraints(masked, &search);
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

fn mask_constraints(masked: &mut [u8], search: &[u8]) {
    static IDENTITY: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?i)\bgenerated\s+(?:always|by\s+default)\s+as\s+identity\b")
            .unwrap()
    });
    static CHECK: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r#"(?i)\b(?:constraint\s+(?:"(?:[^"]|"")*"|[a-z_\x{80}-\x{10ffff}][a-z0-9_$\x{80}-\x{10ffff}]*)\s+)?check\s*\("#).unwrap()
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
    static TABLE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r"(?i)\b(?:primary key|foreign key|unique|constraint)\b").unwrap()
    });
    let search = scan(masked, true);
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
