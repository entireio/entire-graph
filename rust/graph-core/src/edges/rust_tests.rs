//! Rust test code by scope. A function inside a `#[cfg(test)]` module lives in
//! a production file such as `src/lib.rs`, so no path convention can tell it is
//! test code. Membership is a property of where a function is declared, not of
//! what it calls, so this pass marks every function declared in test scope with
//! one TESTS relation to the file it is in, whose first evidence item names the
//! scope. Its kind is `test_scope` for a test (an item with a `#[test]`-style
//! attribute) and `test_support` for any other function there, such as a setup
//! helper: test code, never a production caller, but not a test to run.
//! Consumers read those evidence kinds to classify the source.
//!
//! A test also gets a `test_scope` TESTS relation for each resolved call it
//! makes to a symbol outside test scope: the test exercises that unit. A helper
//! gets none, so it is never suggested as a covering test.
//!
//! The scopes come from the source text, not from the parse, because a file
//! whose symbols were reused from a cache is not reparsed.
use crate::model::*;
use std::collections::{HashMap, HashSet};

pub(crate) const TEST_SCOPE: &str = "test_scope";
pub(crate) const TEST_SUPPORT: &str = "test_support";

/// A function declared inside a cfg(test) item.
struct Member {
    path: String,
    start: usize,
    end: usize,
    test: bool,
}

pub(crate) struct Scopes {
    /// Function id -> its cfg(test) item and whether it is a test.
    members: HashMap<String, Member>,
    seen: HashSet<(String, String)>,
    pending: Vec<Relation>,
}

impl Scopes {
    pub(crate) fn new(inv: &Inventory) -> Self {
        let mut members = HashMap::new();
        let mut pending = Vec::new();
        for f in inv.files.iter().filter(|f| !f.skip && f.language == "Rust") {
            if !f.content.windows(4).any(|w| w == b"test") {
                continue;
            }
            let code = mask(&f.content);
            let ranges = ranges_in(&code);
            if ranges.is_empty() {
                continue;
            }
            let tests = test_item_lines(&code);
            for s in &f.symbols {
                if !matches!(s.kind.as_str(), "function" | "method") {
                    continue;
                }
                let Some(&GatedItem {
                    lines: (start, end),
                    ..
                }) = ranges.iter().find(|r| r.contains(s))
                else {
                    continue;
                };
                let line = s.relation_start();
                let header = s.name_line.max(line);
                let test = tests.iter().any(|&l| s.start_line <= l && l <= header);
                let (kind, reason) = if test {
                    (TEST_SCOPE, "test in a #[cfg(test)] module")
                } else {
                    (
                        TEST_SUPPORT,
                        "test-support function in a #[cfg(test)] module",
                    )
                };
                pending.push(Relation {
                    record_type: "relation",
                    from_id: s.id.clone(),
                    to_id: f.id.clone(),
                    kind: "TESTS".into(),
                    confidence: 1.0,
                    reason: reason.into(),
                    relation_scope: "module".into(),
                    resolution: "exact".into(),
                    target_kind: "file".into(),
                    evidence: vec![Evidence::new(kind, &f.path, start, end, "#[cfg(test)]")],
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
                members.insert(
                    s.id.clone(),
                    Member {
                        path: f.path.clone(),
                        start,
                        end,
                        test,
                    },
                );
            }
        }
        Self {
            members,
            seen: HashSet::new(),
            pending,
        }
    }

    /// Records a TESTS relation for a resolved call from a test to a symbol
    /// outside test scope. A name-only or inferred call can name the wrong
    /// target, and a TESTS edge would carry that guess into covering-test
    /// suggestions. The relation keeps the call's resolution and confidence.
    pub(crate) fn observe(&mut self, r: &Relation) {
        if self.members.is_empty()
            || !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
            || !matches!(
                r.resolution.as_str(),
                "exact" | "import_resolved" | "package"
            )
            || r.target_kind != "symbol"
            || r.to_id.starts_with("external:")
            || self.members.contains_key(&r.to_id)
        {
            return;
        }
        let Some(member) = self.members.get(&r.from_id).filter(|m| m.test) else {
            return;
        };
        if !self.seen.insert((r.from_id.clone(), r.to_id.clone())) {
            return;
        }
        let mut evidence = vec![Evidence::new(
            TEST_SCOPE,
            &member.path,
            member.start,
            member.end,
            "#[cfg(test)]",
        )];
        evidence.extend(r.evidence.iter().cloned());
        self.pending.push(Relation {
            flow_file: 0,
            kind: "TESTS".into(),
            reason: "function in a #[cfg(test)] module calls the unit under test".into(),
            evidence,
            ..r.clone()
        });
    }

    pub(crate) fn finish(self, emit: &mut dyn FnMut(Relation)) {
        self.pending.into_iter().for_each(emit);
    }
}

/// An item gated by cfg(test): one-based, inclusive lines and byte offsets.
#[derive(Clone, Copy)]
struct GatedItem {
    lines: (usize, usize),
    bytes: (usize, usize),
}

impl GatedItem {
    /// Whether a function is declared in this item. Its last byte decides
    /// when the symbol has a byte span: lines alone would take in
    /// `#[cfg(test)] mod tests {} pub fn prod() {}`, written on one line, and
    /// the last byte is inside the item whether or not the span starts at
    /// the function's own attributes.
    fn contains(&self, s: &Symbol) -> bool {
        if s.source_start_byte < s.source_end_byte {
            let last = s.source_end_byte - 1;
            return self.bytes.0 <= last && last <= self.bytes.1;
        }
        let line = s.relation_start();
        self.lines.0 <= line && line <= self.lines.1
    }
}

/// One-based, inclusive line ranges of items gated by `#[cfg(test)]` (or
/// `cfg(all(test, ...))`), and for an inner `#![cfg(test)]` the block it is in,
/// or the whole file at the root.
/// An item without a body, such as `mod tests;`, has no range here.
#[cfg(test)]
fn test_ranges(src: &[u8]) -> Vec<(usize, usize)> {
    ranges_in(&mask(src)).iter().map(|r| r.lines).collect()
}

fn ranges_in(code: &[u8]) -> Vec<GatedItem> {
    let newlines: Vec<usize> = code
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let line = |pos: usize| newlines.partition_point(|&n| n < pos) + 1;
    let range = |from: usize, to: usize| GatedItem {
        lines: (line(from), line(to)),
        bytes: (from, to),
    };
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if code[i] != b'#' {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = skip_space(code, i + 1);
        let inner = code.get(j) == Some(&b'!');
        if inner {
            j = skip_space(code, j + 1);
        }
        if code.get(j) != Some(&b'[') {
            i += 1;
            continue;
        }
        let Some(close) = matching(code, j, b'[', b']') else {
            break;
        };
        let attribute: Vec<u8> = code[j + 1..close]
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        i = close + 1;
        if !is_test_cfg(&attribute) {
            continue;
        }
        if inner {
            // At the root an inner attribute gates the whole file; inside an
            // inline module or other block, only that block.
            match enclosing_brace(code, start) {
                None => ranges.push(range(0, code.len().saturating_sub(1))),
                Some(open) => {
                    if let Some(end) = matching(code, open, b'{', b'}') {
                        ranges.push(range(open, end));
                    }
                }
            }
            continue;
        }
        if let Some(end) = item_end(code, close + 1) {
            ranges.push(range(start, end));
        }
    }
    ranges
}

/// One-based lines on which an item carrying a test attribute starts: the
/// first token after the attribute run, so `#[test] fn t()` on one line and a
/// `#[test]` line above `fn t()` both name the `fn` line.
fn test_item_lines(code: &[u8]) -> Vec<usize> {
    let mut lines = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if code[i] != b'#' || code.get(skip_space(code, i + 1)) != Some(&b'[') {
            i += 1;
            continue;
        }
        // An attribute run: this attribute and any that follow it.
        let mut test = false;
        let mut j = i;
        while code.get(j) == Some(&b'#') {
            let open = skip_space(code, j + 1);
            if code.get(open) != Some(&b'[') {
                break;
            }
            let Some(close) = matching(code, open, b'[', b']') else {
                return lines;
            };
            test |= is_test_attribute(&code[open + 1..close]);
            j = skip_space(code, close + 1);
        }
        if test && j < code.len() {
            lines.push(code[..j].iter().filter(|&&b| b == b'\n').count() + 1);
        }
        i = j.max(i + 1);
    }
    lines
}

/// `#[test]`, a runner's `#[tokio::test(...)]`-style attribute, `#[rstest]` or
/// `#[test_case(...)]`: the attribute path, ignoring arguments.
pub(crate) fn is_test_attribute(attribute: &[u8]) -> bool {
    let path: Vec<u8> = attribute
        .iter()
        .copied()
        .take_while(|b| !matches!(b, b'(' | b'=' | b'['))
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let last = path.rsplit(|&b| b == b':').next().unwrap_or_default();
    matches!(last, b"test" | b"rstest" | b"test_case")
}

fn is_test_cfg(attribute: &[u8]) -> bool {
    if attribute == b"cfg(test)" {
        return true;
    }
    let Some(args) = attribute
        .strip_prefix(b"cfg(all(")
        .and_then(|rest| rest.strip_suffix(b"))"))
    else {
        return false;
    };
    let mut depth = 0usize;
    let mut from = 0;
    for (i, &b) in args.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if &args[from..i] == b"test" {
                    return true;
                }
                from = i + 1;
            }
            _ => {}
        }
    }
    &args[from..] == b"test"
}

/// The closing brace of the item an outer attribute ends before, skipping any
/// further attributes; None when the item ends at `;` first.
fn item_end(code: &[u8], mut i: usize) -> Option<usize> {
    loop {
        i = skip_space(code, i);
        if code.get(i) != Some(&b'#') {
            break;
        }
        let open = skip_space(code, i + 1);
        if code.get(open) != Some(&b'[') {
            break;
        }
        i = matching(code, open, b'[', b']')? + 1;
    }
    let mut depth = 0usize;
    while i < code.len() {
        match code[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return None,
            b'{' if depth == 0 => return matching(code, i, b'{', b'}'),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The innermost `{` still open at `at`, if any.
fn enclosing_brace(code: &[u8], at: usize) -> Option<usize> {
    let mut open = Vec::new();
    for (i, &b) in code[..at].iter().enumerate() {
        match b {
            b'{' => open.push(i),
            b'}' => {
                open.pop();
            }
            _ => {}
        }
    }
    open.pop()
}

fn skip_space(code: &[u8], mut i: usize) -> usize {
    while code.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

fn matching(code: &[u8], open: usize, left: u8, right: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &b) in code.iter().enumerate().skip(open) {
        if b == left {
            depth += 1;
        } else if b == right {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Blanks comments and string and character literals, keeping offsets and
/// newlines, so brackets and attributes inside them are not read as code.
pub(super) fn mask(src: &[u8]) -> Vec<u8> {
    let mut out = src.to_vec();
    let blank = |out: &mut [u8], from: usize, to: usize| {
        for b in &mut out[from..to.min(src.len())] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    };
    let mut i = 0;
    while i < src.len() {
        let b = src[i];
        let next = src.get(i + 1).copied();
        if b == b'/' && next == Some(b'/') {
            let end = src[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(src.len(), |p| i + p);
            blank(&mut out, i, end);
            i = end;
        } else if b == b'/' && next == Some(b'*') {
            let mut depth = 0usize;
            let mut j = i;
            while j < src.len() {
                if src[j] == b'/' && src.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else if src[j] == b'*' && src.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            blank(&mut out, i, j);
            i = j;
        } else if (b == b'r' || (b == b'b' && next == Some(b'r')))
            && (i == 0 || !ident(src[i - 1]))
            && raw_open(src, i + if b == b'b' { 2 } else { 1 }).is_some()
        {
            let (hashes, quote) = raw_open(src, i + if b == b'b' { 2 } else { 1 }).unwrap();
            let mut closing = vec![b'#'; hashes + 1];
            closing[0] = b'"';
            let end = src[quote + 1..]
                .windows(closing.len())
                .position(|w| w == closing.as_slice())
                .map_or(src.len(), |p| quote + 1 + p + closing.len());
            blank(&mut out, i, end);
            i = end;
        } else if b == b'"' {
            let mut j = i + 1;
            while j < src.len() && src[j] != b'"' {
                j += if src[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i, j + 1);
            i = j + 1;
        } else if b == b'\'' {
            // A character literal is one (possibly escaped) character between
            // quotes; anything else is a lifetime or a label.
            // The escaped character itself may be a quote, as in '\''.
            let end = if next == Some(b'\\') {
                src.get(i + 3..)
                    .unwrap_or_default()
                    .iter()
                    .take(12)
                    .position(|&c| c == b'\'')
                    .map(|p| i + 3 + p + 1)
            } else {
                let width = next.map_or(1, |c| match c {
                    0xF0.. => 4,
                    0xE0.. => 3,
                    0xC0.. => 2,
                    _ => 1,
                });
                (src.get(i + 1 + width) == Some(&b'\'')).then_some(i + 2 + width)
            };
            match end {
                Some(end) => {
                    blank(&mut out, i, end);
                    i = end;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    out
}

/// For a raw string body starting at `i` (after `r`/`br`), the number of `#`
/// and the offset of the opening quote.
fn raw_open(src: &[u8], i: usize) -> Option<(usize, usize)> {
    let hashes = src[i.min(src.len())..]
        .iter()
        .take_while(|&&c| c == b'#')
        .count();
    (src.get(i + hashes) == Some(&b'"')).then_some((hashes, i + hashes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(id: &str, kind: &str, line: usize) -> Symbol {
        Symbol {
            id: id.into(),
            kind: kind.into(),
            name: id.into(),
            start_line: line,
            end_line: line,
            ..Default::default()
        }
    }

    fn call(from: &str, to: &str) -> Relation {
        Relation {
            from_id: from.into(),
            to_id: to.into(),
            kind: "CALLS".into(),
            confidence: 0.95,
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new("call_site", "src/lib.rs", 18, 20, "target")],
            ..Default::default()
        }
    }

    #[test]
    fn inline_test_modules_and_items_are_ranges() {
        let src = b"pub fn target() {}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn inline_test() { target(); }\n}\n\n#[cfg(all(feature = \"x\", test))]\n#[allow(dead_code)]\nfn helper() {\n}\n";
        assert_eq!(test_ranges(src), vec![(3, 8), (10, 13)]);
    }

    #[test]
    fn non_test_cfgs_bodyless_modules_and_literals_are_not_ranges() {
        let src = br##"#[cfg(not(test))]
mod real { fn a() {} }
#[cfg(any(test, feature = "x"))]
mod maybe { fn b() {} }
#[cfg(test)]
mod tests_file;
const S: &str = "#[cfg(test)] mod fake { }";
const R: &str = r#"#[cfg(test)] mod fake { }"#;
// #[cfg(test)] mod commented { }
/* #[cfg(test)] /* nested */ mod commented { } */
fn lifetimes<'a>(x: &'a str) -> char { let _ = x; '{' }
"##;
        assert!(test_ranges(src).is_empty(), "{:?}", test_ranges(src));
    }

    #[test]
    fn braces_in_literals_inside_a_test_module_do_not_end_it() {
        let src = b"#[cfg(test)]\nmod tests {\n    const S: &str = \"}\";\n    const C: char = '}';\n    fn t() {}\n}\nfn after() {}\n";
        assert_eq!(test_ranges(src), vec![(1, 6)]);
    }

    #[test]
    fn an_inner_cfg_test_attribute_covers_the_whole_file() {
        assert_eq!(
            test_ranges(b"#![cfg(test)]\nuse super::*;\nfn t() {}\n"),
            vec![(1, 3)]
        );
    }

    #[test]
    fn an_inner_cfg_test_attribute_in_a_module_covers_only_that_module() {
        let src =
            b"pub fn prod() {}\nmod tests {\n    #![cfg(test)]\n    fn t() {}\n}\nfn after() {}\n";
        assert_eq!(test_ranges(src), vec![(2, 5)]);
    }

    fn rust_file(content: &[u8], symbols: Vec<Symbol>) -> Inventory {
        let mut f = File {
            id: "file:src/lib.rs".into(),
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            content: content.to_vec(),
            ..Default::default()
        };
        f.symbols = symbols;
        Inventory {
            files: vec![f],
            ..Default::default()
        }
    }

    fn run(inv: &Inventory, calls: Vec<Relation>) -> Vec<Relation> {
        let mut scopes = Scopes::new(inv);
        for r in &calls {
            scopes.observe(r);
        }
        let mut out = Vec::new();
        scopes.finish(&mut |r| out.push(r));
        out
    }

    fn summary(out: &[Relation]) -> Vec<(&str, &str, &str)> {
        out.iter()
            .map(|r| {
                (
                    r.from_id.as_str(),
                    r.to_id.as_str(),
                    r.evidence[0].kind.as_str(),
                )
            })
            .collect()
    }

    /// A symbol with the byte span the parser gives it: from `start` to the end
    /// of the first `}` after it.
    fn spanned(src: &[u8], id: &str, start: &str) -> Symbol {
        let from = src
            .windows(start.len())
            .position(|w| w == start.as_bytes())
            .unwrap();
        let to = from + src[from..].iter().position(|&b| b == b'}').unwrap() + 1;
        let line = src[..from].iter().filter(|&&b| b == b'\n').count() + 1;
        Symbol {
            source_start_byte: from,
            source_end_byte: to,
            ..symbol(id, "function", line)
        }
    }

    /// A production function written on the same line as the end of a gated
    /// module is outside it, and so is one on the line the module starts.
    #[test]
    fn scope_membership_follows_bytes_not_lines() {
        let src = b"pub fn target() {}\npub fn before() { target(); } #[cfg(test)] mod tests { #[test] fn t() { super::target(); } } pub fn prod() { target(); }\n";
        let inv = rust_file(
            src,
            vec![
                spanned(src, "target", "pub fn target"),
                spanned(src, "before", "pub fn before"),
                spanned(src, "t", "fn t()"),
                spanned(src, "prod", "pub fn prod"),
            ],
        );
        let out = run(
            &inv,
            vec![
                call("before", "target"),
                call("t", "target"),
                call("prod", "target"),
            ],
        );
        assert_eq!(
            summary(&out),
            vec![
                ("t", "file:src/lib.rs", TEST_SCOPE),
                ("t", "target", TEST_SCOPE),
            ]
        );
    }

    #[test]
    fn calls_from_test_scope_become_tests_relations() {
        let inv = rust_file(
            b"pub fn target() {}\npub fn prod() { target() }\n#[cfg(test)]\nmod tests {\n    fn helper() {}\n    #[test]\n    fn inline_test() { super::target(); helper(); }\n}\n",
            vec![
                symbol("target", "function", 1),
                symbol("prod", "function", 2),
                symbol("helper", "function", 5),
                symbol("inline_test", "function", 7),
            ],
        );
        let mut guessed = call("inline_test", "prod");
        guessed.resolution = "name_only".into();
        let out = run(
            &inv,
            vec![
                call("prod", "target"),
                guessed,
                call("inline_test", "target"),
                call("inline_test", "target"),
                call("inline_test", "helper"),
                call("inline_test", "external:std::assert"),
            ],
        );
        assert_eq!(
            summary(&out),
            vec![
                ("helper", "file:src/lib.rs", TEST_SUPPORT),
                ("inline_test", "file:src/lib.rs", TEST_SCOPE),
                ("inline_test", "target", TEST_SCOPE),
            ]
        );
        let r = &out[2];
        assert_eq!(r.kind, "TESTS");
        assert_eq!((r.resolution.as_str(), r.confidence), ("exact", 0.95));
        assert_eq!((r.evidence[0].start_line, r.evidence[0].end_line), (3, 8));
        assert_eq!(r.evidence[1].kind, "call_site");
        let marker = &out[0];
        assert_eq!(
            (marker.kind.as_str(), marker.target_kind.as_str()),
            ("TESTS", "file")
        );
        assert_eq!(
            (marker.evidence[0].start_line, marker.evidence[0].end_line),
            (3, 8)
        );
    }

    /// Being test code is a matter of where a function is declared. A test that
    /// reaches the unit only through a helper in its own module is still a
    /// test, and the helper is test support whatever it calls; a production
    /// function that calls through a production helper stays production code.
    #[test]
    fn every_function_in_test_scope_is_marked_whatever_it_calls() {
        let inv = rust_file(
            b"pub fn target(x: i32) -> i32 { x + 1 }\nfn prod_helper() -> i32 { target(7) }\npub fn prod_indirect() -> i32 { prod_helper() }\n#[cfg(test)]\nmod tests {\n    use super::*;\n    fn setup() -> i32 { target(5) }\n    #[test]\n    fn indirect_test() { assert_eq!(setup(), 6); }\n    #[tokio::test(flavor = \"multi_thread\")]\n    #[should_panic]\n    async fn async_test() {}\n    #[test] fn same_line_test() {}\n}\n",
            vec![
                symbol("target", "function", 1),
                symbol("prod_helper", "function", 2),
                symbol("prod_indirect", "function", 3),
                symbol("setup", "function", 7),
                symbol("indirect_test", "function", 9),
                symbol("async_test", "function", 12),
                symbol("same_line_test", "function", 13),
            ],
        );
        let out = run(
            &inv,
            vec![
                call("prod_helper", "target"),
                call("prod_indirect", "prod_helper"),
                call("setup", "target"),
                call("indirect_test", "setup"),
            ],
        );
        assert_eq!(
            summary(&out),
            vec![
                ("setup", "file:src/lib.rs", TEST_SUPPORT),
                ("indirect_test", "file:src/lib.rs", TEST_SCOPE),
                ("async_test", "file:src/lib.rs", TEST_SCOPE),
                ("same_line_test", "file:src/lib.rs", TEST_SCOPE),
            ]
        );
    }

    #[test]
    fn test_attributes_name_the_item_line() {
        let src = b"#[test]\nfn a() {}\n#[cfg(test)]\nfn b() {}\n#[test] /* x */ #[ignore]\npub fn c() {}\n#[rstest]\nfn d() {}\n#[testing]\nfn e() {}\n";
        assert_eq!(test_item_lines(&mask(src)), vec![2, 6, 8]);
    }

    /// The fixture from trail #3454 plus a helper in the test module and a
    /// plain module without #[cfg(test)], parsed and resolved from a
    /// committed repository as the standalone command does.
    fn snapshot_tests(profile: crate::Profile) -> Vec<(String, String, Vec<String>)> {
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp = Temp(std::env::temp_dir().join(format!(
            "graph-rust-tests-{}-{profile:?}-{id}",
            std::process::id()
        )));
        let root = temp.0.clone();
        std::fs::create_dir_all(root.join("src")).unwrap();
        for (path, text) in [
            ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n"),
            (
                "src/lib.rs",
                "pub fn target(x: i32) -> i32 {\n    x + 1\n}\n\npub fn prod_caller() -> i32 {\n    target(1)\n}\n\nmod plain {\n    pub fn plain_caller() -> i32 {\n        super::target(5)\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    fn setup_helper() -> i32 {\n        target(4)\n    }\n\n    #[test]\n    fn inline_test() {\n        assert_eq!(target(1), 2);\n        assert_eq!(setup_helper(), 5);\n    }\n}\n",
            ),
        ] {
            std::fs::write(root.join(path), text).unwrap();
        }
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &[
                "-c",
                "user.name=Graph Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "fixture",
            ],
        ] {
            let status = std::process::Command::new("git")
                .current_dir(&root)
                .args(args)
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
        let mut out = Vec::new();
        crate::snapshot(&root, profile, &mut out).unwrap();
        let mut tests = Vec::new();
        let mut call_evidence = false;
        for line in String::from_utf8(out).unwrap().lines() {
            let r: serde_json::Value = serde_json::from_str(line).unwrap();
            if r["record_type"] != "relation" {
                continue;
            }
            let evidence: Vec<String> = r["evidence"]
                .as_array()
                .map(|e| {
                    e.iter()
                        .map(|e| e["kind"].as_str().unwrap().into())
                        .collect()
                })
                .unwrap_or_default();
            if r["type"] == "CALLS" {
                call_evidence |= !evidence.is_empty();
            }
            if r["type"] == "TESTS" {
                let name = |id: &serde_json::Value| {
                    id.as_str().unwrap().rsplit(':').next().unwrap().to_owned()
                };
                tests.push((name(&r["from_id"]), name(&r["to_id"]), evidence));
            }
        }
        // The control: call evidence is the profile's, kept by full only.
        assert_eq!(call_evidence, profile == crate::Profile::Full);
        tests.sort();
        tests
    }

    #[test]
    fn fast_profile_marks_the_same_test_scopes_as_full() {
        let fast = snapshot_tests(crate::Profile::Fast);
        let marker = |kind: &str| vec![kind.to_owned()];
        assert_eq!(
            fast,
            vec![
                (
                    "inline_test".into(),
                    "src/lib.rs".into(),
                    marker(TEST_SCOPE)
                ),
                ("inline_test".into(), "target".into(), marker(TEST_SCOPE)),
                (
                    "setup_helper".into(),
                    "src/lib.rs".into(),
                    marker(TEST_SUPPORT)
                ),
            ]
        );
        // Full keeps every evidence item; the pairs and first kinds match.
        let full = snapshot_tests(crate::Profile::Full);
        let firsts: Vec<_> = full
            .iter()
            .map(|(from, to, evidence)| (from.clone(), to.clone(), vec![evidence[0].clone()]))
            .collect();
        assert_eq!(firsts, fast);
        assert!(full.iter().any(|(_, _, evidence)| evidence.len() > 1));
    }
}
