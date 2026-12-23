//! Rust test code by scope. A function inside a `#[cfg(test)]` module lives in
//! a production file such as `src/lib.rs`, so no path convention can tell it is
//! a test. This pass finds those functions and, for each resolved call one
//! makes to a symbol outside test scope, emits a TESTS relation whose first evidence item
//! has kind `test_scope`: the test exercises that unit. Consumers read that
//! evidence kind to classify the source as test code, so a test is never
//! counted as a production caller.
//!
//! The scopes come from the source text, not from the parse, because a file
//! whose symbols were reused from a cache is not reparsed.
use crate::model::*;
use std::collections::{HashMap, HashSet};

pub(crate) const TEST_SCOPE: &str = "test_scope";

pub(crate) struct Scopes {
    /// Test function id -> (file path, first line, last line) of its cfg(test) item.
    tests: HashMap<String, (String, usize, usize)>,
    seen: HashSet<(String, String)>,
    pending: Vec<Relation>,
}

impl Scopes {
    pub(crate) fn new(inv: &Inventory) -> Self {
        let mut tests = HashMap::new();
        for f in inv.files.iter().filter(|f| !f.skip && f.language == "Rust") {
            if !f.content.windows(4).any(|w| w == b"test") {
                continue;
            }
            let ranges = test_ranges(&f.content);
            if ranges.is_empty() {
                continue;
            }
            for s in &f.symbols {
                if !matches!(s.kind.as_str(), "function" | "method") {
                    continue;
                }
                let line = s.relation_start();
                if let Some(&(start, end)) = ranges.iter().find(|(a, b)| *a <= line && line <= *b) {
                    tests.insert(s.id.clone(), (f.path.clone(), start, end));
                }
            }
        }
        Self {
            tests,
            seen: HashSet::new(),
            pending: Vec::new(),
        }
    }

    /// Records a TESTS relation for a resolved call from test scope to a symbol
    /// outside it. A name-only or inferred call can name the wrong target, and
    /// a TESTS edge would carry that guess into covering-test suggestions. The
    /// relation keeps the call's resolution and confidence.
    pub(crate) fn observe(&mut self, r: &Relation) {
        if self.tests.is_empty()
            || !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
            || !matches!(
                r.resolution.as_str(),
                "exact" | "import_resolved" | "package"
            )
            || r.target_kind != "symbol"
            || r.to_id.starts_with("external:")
            || self.tests.contains_key(&r.to_id)
        {
            return;
        }
        let Some((path, start, end)) = self.tests.get(&r.from_id) else {
            return;
        };
        if !self.seen.insert((r.from_id.clone(), r.to_id.clone())) {
            return;
        }
        let mut evidence = vec![Evidence::new(
            TEST_SCOPE,
            path,
            *start,
            *end,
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

/// One-based, inclusive line ranges of items gated by `#[cfg(test)]` (or
/// `cfg(all(test, ...))`), and the whole file for an inner `#![cfg(test)]`.
/// An item without a body, such as `mod tests;`, has no range here.
pub(crate) fn test_ranges(src: &[u8]) -> Vec<(usize, usize)> {
    let code = mask(src);
    let newlines: Vec<usize> = code
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i)
        .collect();
    let line = |pos: usize| newlines.partition_point(|&n| n < pos) + 1;
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if code[i] != b'#' {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = skip_space(&code, i + 1);
        let inner = code.get(j) == Some(&b'!');
        if inner {
            j = skip_space(&code, j + 1);
        }
        if code.get(j) != Some(&b'[') {
            i += 1;
            continue;
        }
        let Some(close) = matching(&code, j, b'[', b']') else {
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
            ranges.push((1, line(code.len().saturating_sub(1))));
            continue;
        }
        if let Some(end) = item_end(&code, close + 1) {
            ranges.push((line(start), line(end)));
        }
    }
    ranges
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
fn mask(src: &[u8]) -> Vec<u8> {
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
            let end = if next == Some(b'\\') {
                src[i + 2..]
                    .iter()
                    .take(12)
                    .position(|&c| c == b'\'')
                    .map(|p| i + 2 + p + 1)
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
    fn calls_from_test_scope_become_tests_relations() {
        let mut f = File {
            id: "file:src/lib.rs".into(),
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            content: b"pub fn target() {}\npub fn prod() { target() }\n#[cfg(test)]\nmod tests {\n    fn helper() {}\n    #[test]\n    fn inline_test() { super::target(); helper(); }\n}\n".to_vec(),
            ..Default::default()
        };
        f.symbols = vec![
            symbol("target", "function", 1),
            symbol("prod", "function", 2),
            symbol("helper", "function", 5),
            symbol("inline_test", "function", 7),
        ];
        let inv = Inventory {
            files: vec![f],
            ..Default::default()
        };
        let mut scopes = Scopes::new(&inv);
        let mut guessed = call("inline_test", "prod");
        guessed.resolution = "name_only".into();
        for r in [
            call("prod", "target"),
            guessed,
            call("inline_test", "target"),
            call("inline_test", "target"),
            call("inline_test", "helper"),
            call("inline_test", "external:std::assert"),
        ] {
            scopes.observe(&r);
        }
        let mut out = Vec::new();
        scopes.finish(&mut |r| out.push(r));
        assert_eq!(out.len(), 1, "{out:?}");
        let r = &out[0];
        assert_eq!(
            (r.from_id.as_str(), r.to_id.as_str(), r.kind.as_str()),
            ("inline_test", "target", "TESTS")
        );
        assert_eq!((r.resolution.as_str(), r.confidence), ("exact", 0.95));
        assert_eq!(r.evidence[0].kind, TEST_SCOPE);
        assert_eq!((r.evidence[0].start_line, r.evidence[0].end_line), (3, 8));
        assert_eq!(r.evidence[1].kind, "call_site");
    }
}
