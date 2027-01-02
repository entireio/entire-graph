//! Parts of the SQL reader that no dialect owns: the scan for comments and
//! literals, edits that keep every byte offset, and the constraints that the
//! grammar lacks in any dialect.
use super::*;
use crate::next::pattern::bytes::Regex;

#[cfg(test)]
thread_local! {
    static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Called with the bytes or tokens that a scan looks at, so that a test can
/// count the work instead of the time.
#[inline(always)]
pub(super) fn visited(_count: usize) {
    #[cfg(test)]
    VISITED.with(|v| v.set(v.get() + _count));
}

/// Hold `run` to work that grows with the text: at most `limit` visits for each
/// byte, at one size and at four times that size.
#[cfg(test)]
pub(super) fn assert_linear(piece: &str, limit: usize, run: impl Fn(&str)) {
    for bytes in [20_000, 80_000] {
        let text = piece.repeat(bytes / piece.len());
        let before = VISITED.get();
        run(&text);
        let work = VISITED.get() - before;
        assert!(work > 0, "{piece:?}: nothing counted");
        assert!(
            work <= limit * text.len(),
            "{piece:?}: {work} visits in {} bytes",
            text.len()
        );
    }
}

/// Every text of up to `len` of these pieces, to compare a fast scan with a
/// plain one.
#[cfg(test)]
pub(super) fn texts(pieces: &[&str], len: usize) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut from = 0;
    for _ in 0..len {
        let last = all.len();
        for i in from..last {
            for piece in pieces {
                all.push(format!("{}{piece}", all[i]));
            }
        }
        from = last;
    }
    all
}

pub(super) fn blank(bytes: &mut [u8]) {
    for c in bytes {
        if *c != b'\n' && *c != b'\r' {
            *c = b' '
        }
    }
}

pub(super) fn replacement(span: &mut [u8], text: &[u8]) {
    blank(span);
    for (a, b) in span
        .iter_mut()
        .filter(|c| !matches!(**c, b'\n' | b'\r'))
        .zip(text)
    {
        *a = *b
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mask {
    Comments,
    Literals,
    Calls,
    RoutineBody,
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

// Every file still gets the union of the dialects' comments and literals.
// Escape strings, dollar quotes and the routine bodies inside them come from
// PostgreSQL.
pub(super) fn scan(src: &[u8], mode: Mask) -> Vec<u8> {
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

// Calls in a routine body count even when the body is a quoted literal.
pub(super) fn calls(src: &str) -> String {
    String::from_utf8(scan(src.as_bytes(), Mask::Calls)).unwrap_or_else(|_| src.to_owned())
}

pub(super) fn clean_tree(sql: &[u8]) -> Option<Tree> {
    let mut parser = Parser::new(unsafe { tree_sitter_sql() });
    let tree = parser.parse(sql)?;
    let tree = reparse::recover(&mut parser, tree, sql, Language::Sql);
    (!unsafe { ts_tree_root_node(tree.0) }.has_error()).then_some(tree)
}

pub(super) fn keyword_char(c: u8) -> bool {
    c == b'$' || c == b'_' || c.is_ascii_alphanumeric() || !c.is_ascii()
}

// The search view has comments and literals blanked. A malformed clause
// must not eat the following statement or suppress its diagnostic.
pub(super) fn paren_end(search: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in search.iter().enumerate().skip(open) {
        visited(1);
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

/// The same for every parenthesis at once. Asking `paren_end` for each of many
/// takes the square of the text where they are nested or never closed.
struct ParenEnds(Vec<(usize, usize)>);

impl ParenEnds {
    fn new(search: &[u8]) -> Self {
        let (mut open, mut ends) = (Vec::new(), Vec::new());
        for (i, c) in search.iter().enumerate() {
            visited(1);
            match *c {
                b'(' => open.push(i),
                b')' => ends.extend(open.pop().map(|start| (start, i + 1))),
                b';' => open.clear(),
                _ => {}
            }
        }
        ends.sort_unstable();
        Self(ends)
    }

    fn get(&self, open: usize) -> Option<usize> {
        let found = self.0.binary_search_by_key(&open, |(start, _)| *start);
        found.ok().map(|i| self.0[i].1)
    }
}

pub(super) fn entity(src: &[u8], start: usize, end: usize, kind: &str, name: String) -> Entity {
    let line = 1 + src[..start].iter().filter(|b| **b == b'\n').count();
    entity_at(src, start, end, line, kind, name)
}

pub(super) fn entity_at(
    src: &[u8],
    start: usize,
    end: usize,
    line: usize,
    kind: &str,
    name: String,
) -> Entity {
    let block = String::from_utf8_lossy(&src[start..end]);
    let text = normalize(&block);
    // The whole statement declares a table, a view or an index, as where the
    // grammar reads it: a new column changes the signature. A routine's body is
    // not part of it, and neither is the text of a template block.
    let whole = matches!(kind, "table" | "view" | "index") && !text.starts_with("{%");
    let signature = if whole {
        text.trim_end_matches([';', ' '])
    } else {
        let first = block.lines().next().unwrap_or_default();
        first.trim_end_matches(';')
    };
    let mut e = Entity {
        kind: kind.into(),
        name,
        signature: signature.into(),
        start_line: line,
        end_line: line + block.bytes().filter(|b| *b == b'\n').count(),
        source_start_byte: start,
        source_end_byte: end,
        body_hash: hash(&text),
        // Without this the linker takes the first parenthesis of the signature
        // for a list of parameters, as in `CREATE VIEW v AS SELECT f(a)`.
        parameter_names: whole.then(Vec::new),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    e
}

/// Where the header of a routine ends and its body starts.
#[derive(Clone, Copy, Debug)]
pub(super) struct Header {
    pub end: usize,
    pub body: usize,
}

/// Sign a routine with its whole header, as where the grammar reads it: another
/// return type changes the signature, whichever line it is on. A body that
/// starts on the first line stays in the signature.
pub(super) fn sign_header(e: &mut Entity, src: &[u8], header: Header) {
    let start = e.source_start_byte;
    let line = src.get(start..header.body).unwrap_or_default();
    if let Some(text) = src.get(start..header.end).filter(|_| line.contains(&b'\n')) {
        e.signature = normalize(&String::from_utf8_lossy(text)).trim().to_owned();
    }
}

/// Whether the body of a routine is a literal without a quote inside. The
/// production route signs such a routine with its first line.
pub(super) fn plain_literal(body: &[u8]) -> bool {
    let inner = body.strip_prefix(b"'").and_then(|b| b.strip_suffix(b"'"));
    body.starts_with(b"$") || inner.is_some_and(|b| !b.is_empty() && !b.contains(&b'\''))
}

pub(super) fn mask_constraints(masked: &mut [u8], search: &[u8], dialect: SqlDialect) {
    project_constraints(masked, search, dialect, crate::next::use_family("SQL"))
}

// Production cuts the dummy column off where the constraint is shorter, which
// can take its type. `whole` avoids that.
fn project_constraints(masked: &mut [u8], search: &[u8], dialect: SqlDialect, whole: bool) {
    static IDENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bgenerated\s+(?:always|by\s+default)\s+as\s+identity\b")
    });
    static CHECK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)\b(?:constraint\s+(?:"(?:[^"]|"")*"|[a-z_\x{80}-\x{10ffff}][a-z0-9_$\x{80}-\x{10ffff}]*)\s+)?check\s*\("#,
        )
    });
    let ends = std::cell::LazyCell::new(|| ParenEnds::new(search));
    let mut last = 0;
    let valid_start = |start: usize| start == 0 || !keyword_char(search[start - 1]);
    for m in IDENTITY.find_iter(search) {
        if !valid_start(m.start()) || search.get(m.end()).is_some_and(|c| keyword_char(*c)) {
            continue;
        }
        let tail = search[m.end()..].trim_ascii_start();
        let end = if tail.starts_with(b"(") {
            let Some(end) = ends.get(search.len() - tail.len()) else {
                continue;
            };
            end
        } else {
            m.end()
        };
        // One inside another is blank already.
        if end > last {
            visited(end - m.start());
            blank(&mut masked[m.start()..end]);
            last = end;
        }
    }
    let mut last = 0;
    for m in CHECK.find_iter(search) {
        if m.start() < last || !valid_start(m.start()) {
            continue;
        }
        let Some(end) = ends.get(m.end() - 1) else {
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
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:primary key|foreign key|unique|constraint)\b"));
    let search = dialect.scan(masked, Mask::Literals);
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
        let dummy: &[u8] = b"constraint_dummy text";
        let span = &mut masked[start..end];
        let room = span.iter().filter(|c| !matches!(c, b'\n' | b'\r')).count();
        let short = whole && room < dummy.len();
        replacement(span, if short { b"_ text" } else { dummy });
    }
}

#[test]
fn calls_see_routine_bodies_but_not_their_literals() {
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

#[test]
fn a_short_constraint_keeps_its_table_valid() {
    for constraint in [
        "UNIQUE(a)",
        "PRIMARY KEY (a)",
        "FOREIGN KEY (a) REFERENCES b (a)",
    ] {
        assert_symbols(
            &format!("CREATE TABLE t (a int, {constraint});"),
            &["table t"],
        );
    }
    assert_invalid("CREATE TABLE t (a int UNIQUE(a));");
}

#[test]
fn short_constraints_keep_the_type_of_their_dummy() {
    for (whole, dummy) in [(false, "constraint_dummy"), (true, "_ text          ")] {
        let mut sql = b"CREATE TABLE t (id int, FOREIGN KEY (id) REFERENCES o (id));".to_vec();
        let search = sql.clone();
        project_constraints(&mut sql, &search, SqlDialect::Generic, whole);
        assert_eq!(
            String::from_utf8_lossy(&sql),
            format!("CREATE TABLE t (id int, {dummy} REFERENCES o (id));")
        );
    }
    assert_symbols(
        "CREATE TABLE t (id int, UNIQUE (id), FOREIGN KEY (id) REFERENCES o (id));",
        &["table t"],
    );
}

#[test]
fn constraint_projection_requires_complete_clauses() {
    assert_symbols(
        "CREATE TABLE t (id int, CONSTRAINT valid$检查1 CHECK (id > 0), label text, PRIMARY KEY (id, label));",
        &["table t"],
    );
    for sql in [
        "CREATE TABLE t (id bigint GENERATED BY DEFAULT AS IDENTITY (START WITH 7;",
        "CREATE TABLE t (id int, CONSTRAINT positive CHECK (id > 0;",
    ] {
        assert_invalid(sql);
        assert_eq!(symbols(&inventory(sql)), ["table t"]);
    }
}

#[test]
fn unclosed_constraints_take_work_that_grows_with_the_text() {
    for piece in [
        "check (",
        "a int check (b), check (",
        "generated always as identity (",
        "constraint a check (",
        "unique (",
    ] {
        for close in ["", ")"] {
            assert_linear(piece, 8, |text| {
                let text = text.to_owned() + &close.repeat(text.len() / piece.len());
                let mut masked = text.clone().into_bytes();
                project_constraints(&mut masked, text.as_bytes(), SqlDialect::Generic, true);
            });
        }
    }
}

#[test]
fn every_parenthesis_ends_where_a_search_from_it_ends() {
    for text in ["(a (b) c) (d", ")) (a) ((b;c) (d)) (", "((a) (b)", ""] {
        let ends = ParenEnds::new(text.as_bytes());
        for open in text.match_indices('(').map(|(i, _)| i) {
            assert_eq!(
                ends.get(open),
                paren_end(text.as_bytes(), open),
                "{text} {open}"
            );
        }
    }
}

/// Only what declares columns has its whole text. A body is not a signature.
#[test]
fn a_routine_and_a_template_block_keep_their_first_line() {
    for (kind, sql, expected) in [
        (
            "function",
            "CREATE PROCEDURE p\nAS\nSELECT 1;",
            "CREATE PROCEDURE p",
        ),
        (
            "trigger",
            "CREATE TRIGGER g ON t\nAS\nSELECT 1;",
            "CREATE TRIGGER g ON t",
        ),
        (
            "table",
            "{% snapshot s %}\nSELECT 1\n{% endsnapshot %}",
            "{% snapshot s %}",
        ),
        (
            "table",
            "CREATE TABLE t\n(a INT) ; ",
            "CREATE TABLE t (a INT)",
        ),
    ] {
        let e = entity(sql.as_bytes(), 0, sql.len(), kind, "x".into());
        assert_eq!(e.signature, expected);
    }
}
