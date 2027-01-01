//! Change keys for the raw diff worker. A key is a hash of the source tokens
//! that can change behaviour: comments and the whitespace between tokens are
//! left out, string literals keep every byte, and the tree's node structure is
//! kept so an indentation change that moves a statement still counts. A
//! container's body key replaces each nested declaration with one placeholder,
//! so an edit inside a method changes the method's key only. Attributes,
//! decorators, annotations and doc comments get their own key. Snapshots never
//! read these keys, so symbol records and IDs are unaffected.
use super::*;
use serde::Serialize;
use std::ops::Range;

extern "C" {
    fn tree_sitter_c() -> *const c_void;
    fn tree_sitter_cpp() -> *const c_void;
    fn ts_node_prev_sibling(n: Node) -> Node;
    fn ts_node_descendant_for_byte_range(n: Node, start: u32, end: u32) -> Node;
    fn ts_tree_language(tree: *const c_void) -> *const c_void;
}

// The smallest node spanning `range`. Starting each walk there instead of at
// the root means a walk never enumerates the siblings of its ancestors.
fn spanning(root: Node, range: &Range<usize>) -> Node {
    let (Ok(start), Ok(end)) = (u32::try_from(range.start), u32::try_from(range.end)) else {
        return root;
    };
    let n = unsafe { ts_node_descendant_for_byte_range(root, start, end) };
    if n.id.is_null() {
        root
    } else {
        n
    }
}

#[derive(Serialize, Default, Clone, Debug, PartialEq)]
pub(crate) struct Keys {
    pub signature: String,
    pub body: String,
    pub decoration: String,
}

#[derive(Serialize, Default, Debug)]
pub(crate) struct Change {
    pub module: String,
    pub entities: Vec<Keys>,
}

impl Change {
    /// Folds the source's original encoding into the module key, so that
    /// re-saving a decoded file (UTF-16, UTF-32, Windows-1252) in another
    /// encoding is still reported.
    pub(crate) fn mark_encoding(&mut self, original: &[u8]) {
        // The decoder's own order: a UTF-32 mark, a UTF-16 mark, or no mark
        // (Windows-1252). Only the encoding is folded in, not content.
        let encoding = if original.starts_with(&[0xFF, 0xFE, 0, 0]) {
            "UTF-32LE"
        } else if original.starts_with(&[0, 0, 0xFE, 0xFF]) {
            "UTF-32BE"
        } else if original.starts_with(&[0xFF, 0xFE]) {
            "UTF-16LE"
        } else if original.starts_with(&[0xFE, 0xFF]) {
            "UTF-16BE"
        } else {
            "Windows-1252"
        };
        self.module = hash(&format!("{}\u{3}{encoding}", self.module));
    }
}

// Close markers are byte 1, so the placeholder uses byte 2.
const NESTED: &str = "\u{2}";

// A nested declaration's placeholder in its container's keys: its kind and
// name, so reordering members changes the container while an edit inside a
// member does not.
fn placeholder(entity: &Entity) -> Vec<u8> {
    format!("{NESTED}{}\u{2}{}", entity.kind, entity.name).into_bytes()
}

fn tree_grammar(language: &str, path: &str, src: &[u8]) -> Option<*const c_void> {
    unsafe {
        Some(match language {
            "C" => tree_sitter_c(),
            "C++" => tree_sitter_cpp(),
            "Solidity" => tree_sitter_solidity::LANGUAGE.into_raw()().cast(),
            "Blood" => tree_sitter_blood(),
            "YAML" => tree_sitter_yaml(),
            "Protocol Buffers" => tree_sitter_proto(),
            _ => {
                let flow = language == "JavaScript" && flow::detected(src);
                let tsx = path.to_ascii_lowercase().ends_with(".tsx");
                grammar_for(language, path, flow, tsx)?.1
            }
        })
    }
}

fn comment_with_unicode_escape(root: Node, src: &[u8]) -> bool {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if is_comment(n.ty()) {
            if n.text(src).windows(2).any(|w| w == b"\\u") {
                return true;
            }
            continue;
        }
        stack.extend(n.all_children());
    }
    false
}

#[cfg(test)]
thread_local! {
    // Sources `keys` parsed itself on this thread, rather than reusing the
    // tree it was given.
    pub(crate) static KEY_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keys for one parsed file, aligned with `entities`. `None` means the file
/// could not be keyed, and the host falls back to its text comparison.
/// `parsed` is the declaration parser's tree of these same bytes, when it
/// kept one; it is used when its grammar is the one the keys read with, and
/// the source is parsed again otherwise.
pub(crate) fn keys(
    path: &str,
    language: &str,
    src: &[u8],
    entities: &[Entity],
    parsed: Option<Tree>,
) -> Option<Change> {
    let mut starts = Vec::new();
    let mut ranges: Vec<Range<usize>> =
        entities.iter().map(|e| span(e, src, &mut starts)).collect();
    match tree_grammar(language, path, src) {
        Some(grammar) => {
            let tree = match parsed.filter(|t| unsafe { ts_tree_language(t.0) } == grammar) {
                Some(tree) => tree,
                None => {
                    #[cfg(test)]
                    KEY_PARSES.with(|n| n.set(n.get() + 1));
                    Parser::new(grammar).parse(src)?
                }
            };
            let root = unsafe { ts_tree_root_node(tree.0) };
            // A tree with errors may have taken code for a comment.
            if root.has_error() {
                return None;
            }
            // Java and Scala 2 decode `\u` escapes before they read comments,
            // so one in a comment may end it (`// \u000a return 1;`).
            if matches!(language, "Java" | "Scala") && comment_with_unicode_escape(root, src) {
                return None;
            }
            if language == "Python" {
                python_fields::field_values(root, entities, &mut ranges);
            }
            Some(tree_keys(root, language, src, entities, &ranges))
        }
        None => {
            if let Some(flavor) = markup::Flavor::of(language) {
                let tokens = markup_tokens(flavor, src)?;
                return token_keys(&tokens, entities, &ranges, |e| hash(written(e)));
            }
            if language == "Markdown" {
                let tokens = markdown::tokens(path, src)?;
                return token_keys(&tokens, entities, &ranges, |e| hash(written(e)));
            }
            let lower = path.to_ascii_lowercase();
            let fixed_form = language == "Fortran"
                && [".f", ".for", ".ftn", ".f77", ".fpp"]
                    .iter()
                    .any(|ext| lower.ends_with(ext));
            if fixed_form {
                let tokens = owned(src, &lexical::fixed_form(src)?);
                return token_keys(&tokens, entities, &ranges, |e| hash(written(e)));
            }
            lexical::syntax(language)
                .and_then(|syntax| lexical_keys(&syntax, src, entities, &ranges))
        }
    }
}

#[path = "change_markup.rs"]
mod markup;

#[path = "change_markdown.rs"]
mod markdown;

// How whitespace in markup is keyed: kept byte for byte (template output,
// raw elements, code blocks), reduced to one separator (HTML text), reduced
// to one separator unless it touches `=`, `/`, `<` or `>` (tag interiors),
// or dropped between two tags (XML).
#[derive(Clone, Copy, PartialEq)]
enum Space {
    Verbatim,
    Separator,
    Tag,
    BetweenTags,
}

// Whether one of a Svelte file's `<svelte:options>` tags (as the markup scan
// found them) sets `preserveWhitespace`, bare or with a value other than
// false. Each tag is read once.
fn svelte_preserves_whitespace(src: &[u8], tags: &[Range<usize>]) -> bool {
    const NAME: &[u8] = b"preserveWhitespace";
    tags.iter()
        .map(|t| &src[t.clone()])
        .filter(|tag| tag.starts_with(b"<svelte:options"))
        .any(|tag| {
            tag.windows(NAME.len()).enumerate().any(|(k, w)| {
                if w != NAME {
                    return false;
                }
                let rest = tag[k + NAME.len()..].trim_ascii_start();
                match rest.strip_prefix(b"=") {
                    None => true,
                    Some(value) => {
                        let value = value.trim_ascii_start();
                        let end = value
                            .iter()
                            .position(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
                            .unwrap_or(value.len());
                        !value[..end].windows(5).any(|v| v == b"false")
                    }
                }
            })
        })
}

// The index of the range in `list` (sorted by start, not overlapping) that
// holds `at`.
fn holding(list: &[Range<usize>], at: usize) -> Option<usize> {
    let k = list.partition_point(|r| r.start <= at);
    (k > 0 && at < list[k - 1].end).then(|| k - 1)
}

// Tokens of a markup file: dropped comments leave nothing, script regions
// are keyed through their grammar with its node structure, attribute values,
// raw regions and code blocks keep every byte, and text follows the
// flavor's whitespace rule. Text on both sides of a dropped comment joins:
// whitespace into one run, and `a<!-- c -->b` into the one token `ab`.
fn markup_tokens(flavor: markup::Flavor, src: &[u8]) -> Option<Vec<(Range<usize>, Vec<u8>)>> {
    let mut scan = markup::scan(flavor, src)?;
    for list in [&mut scan.drops, &mut scan.raw, &mut scan.tags] {
        list.retain(|r| !r.is_empty());
        list.sort_by_key(|r| r.start);
    }
    scan.scripts.retain(|(r, _)| !r.is_empty());
    let scripts: Vec<Range<usize>> = scan.scripts.iter().map(|(r, _)| r.clone()).collect();
    // Every place where a token must end.
    let mut bounds: Vec<usize> = [&scan.drops, &scan.raw, &scan.tags, &scripts]
        .iter()
        .flat_map(|list| list.iter().flat_map(|r| [r.start, r.end]))
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let text_space = match flavor {
        // `xml:space="preserve"` makes whitespace between tags significant.
        markup::Flavor::Xml if preserves_space(src) => Space::Verbatim,
        markup::Flavor::Xml => Space::BetweenTags,
        // Svelte's `preserveWhitespace` option keeps template whitespace.
        markup::Flavor::Svelte if svelte_preserves_whitespace(src, &scan.tags) => Space::Verbatim,
        markup::Flavor::Vue | markup::Flavor::Svelte | markup::Flavor::Astro => Space::Separator,
        _ => Space::Verbatim,
    };
    let mut out: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    let mut ws: Option<(usize, Vec<u8>, Space)> = None;
    // The last token is text that a dropped comment ended, so text right
    // after the comment continues it.
    let mut glue = false;
    // The last text token holds `&`, read once per byte as it grows.
    let mut amp = false;
    let flush = |out: &mut Vec<(Range<usize>, Vec<u8>)>,
                 ws: &mut Option<(usize, Vec<u8>, Space)>,
                 next: Option<u8>,
                 next_at: usize| {
        let Some((start, bytes, rule)) = ws.take() else {
            return;
        };
        let prev = out.last().and_then(|(_, t)| t.last().copied());
        match rule {
            Space::Verbatim => out.push((start..start + 1, bytes)),
            Space::Separator => {
                if !out.is_empty() {
                    out.push((start..start, Vec::new()));
                }
            }
            Space::Tag => {
                let joins =
                    |b: Option<u8>| b.is_some_and(|b| matches!(b, b'=' | b'/' | b'>' | b'<'));
                if !(joins(prev) || joins(next)) && !out.is_empty() {
                    out.push((start..start, Vec::new()));
                }
            }
            Space::BetweenTags => {
                // Layout only between a real tag (or dropped comment) and the
                // next one: a `>` in text (`a> <Run/>`) is text.
                // Tags and comments are sorted and do not overlap, so their
                // ends are sorted too.
                let ends_at = |list: &[Range<usize>], at: usize| {
                    list.binary_search_by_key(&at, |r| r.end).is_ok()
                };
                let starts_at = |list: &[Range<usize>], at: usize| {
                    list.binary_search_by_key(&at, |r| r.start).is_ok()
                };
                let after_tag = ends_at(&scan.tags, start) || ends_at(&scan.drops, start);
                let before_tag = next.is_none()
                    || starts_at(&scan.tags, next_at)
                    || starts_at(&scan.drops, next_at);
                if !(prev == Some(b'>') && after_tag && before_tag) {
                    out.push((start..start + 1, bytes));
                }
            }
        }
    };
    let mut i = 0;
    while i < src.len() {
        if let Some(d) = holding(&scan.drops, i) {
            // Join only plain text on both sides: a comment against a tag, a
            // raw region or a script leaves the tokens apart, as without it.
            let plain = |at: usize| {
                holding(&scan.tags, at).is_none()
                    && holding(&scan.raw, at).is_none()
                    && holding(&scripts, at).is_none()
            };
            let end = scan.drops[d].end;
            glue = ws.is_none()
                && i > 0
                && plain(i - 1)
                && !src[i - 1].is_ascii_whitespace()
                && out.last().is_some_and(|(_, t)| !t.is_empty())
                && end < src.len()
                && plain(end)
                && !src[end].is_ascii_whitespace();
            // Text joined across a comment could form a character reference
            // (`&a<!-- -->mp;` against `&amp;`), which this scan does not
            // model: no keys.
            if glue && amp {
                return None;
            }
            i = end;
            continue;
        }
        if let Some(k) = holding(&scripts, i) {
            let (range, ts) = scan.scripts[k].clone();
            flush(&mut out, &mut ws, None, i);
            glue = false;
            // A script region that does not parse may have ended in the
            // wrong place (an Astro template literal holding `---`), which
            // puts its code in markup: the file gets no keys.
            out.extend(script_tokens(src, range.start.max(i)..range.end, ts)?);
            i = range.end;
            continue;
        }
        let raw = holding(&scan.raw, i);
        let tag = holding(&scan.tags, i);
        if let (Some(r), Some(_)) = (raw, tag) {
            // A quoted attribute value or attribute expression is one token.
            let end = scan.raw[r].end;
            flush(&mut out, &mut ws, Some(src[i]), i);
            glue = false;
            out.push((i..end, src[i..end].to_vec()));
            i = end;
            continue;
        }
        let rule = if raw.is_some() {
            Space::Verbatim
        } else if tag.is_some() {
            Space::Tag
        } else {
            text_space
        };
        let b = src[i];
        if b.is_ascii_whitespace() {
            match &mut ws {
                Some((_, bytes, _)) => bytes.push(b),
                None => ws = Some((i, vec![b], rule)),
            }
            glue = false;
            i += 1;
            continue;
        }
        flush(&mut out, &mut ws, Some(b), i);
        let start = i;
        i += 1;
        while i < src.len() && !src[i].is_ascii_whitespace() && bounds.binary_search(&i).is_err() {
            i += 1;
        }
        let has_amp = src[start..i].contains(&b'&');
        match out.last_mut().filter(|_| glue) {
            Some((range, text)) => {
                range.end = i;
                text.extend_from_slice(&src[start..i]);
                amp |= has_amp;
            }
            None => {
                out.push((start..i, src[start..i].to_vec()));
                amp = has_amp;
            }
        }
        glue = false;
    }
    flush(&mut out, &mut ws, None, src.len());
    Some(out)
}

// Whether any `xml:space` attribute in an XML file (whitespace allowed
// around `=`) has a value other than `default`; one that cannot be read
// counts as preserving.
fn preserves_space(src: &[u8]) -> bool {
    let name = b"xml:space";
    let mut from = 0;
    while let Some(p) = src[from..].windows(name.len()).position(|w| w == name) {
        let at = from + p + name.len();
        from = at;
        let rest = src[at..].trim_ascii_start();
        let Some(rest) = rest.strip_prefix(b"=") else {
            return true;
        };
        let rest = rest.trim_ascii_start();
        let Some((&quote, value)) = rest
            .split_first()
            .filter(|(q, _)| matches!(q, b'"' | b'\''))
        else {
            return true;
        };
        let Some(end) = value.iter().position(|&b| b == quote) else {
            return true;
        };
        if value[..end].trim_ascii() != b"default" {
            return true;
        }
    }
    false
}

// Grammar tokens of a script region, in file coordinates: leaves and string
// literals, each named node's type where it opens and a close marker where
// it ends (so `return\n1` and `return 1` differ, as in the tree walk), and
// comments a tool does not read dropped. None when the region does not parse
// cleanly or holds text no node covers.
fn script_tokens(
    src: &[u8],
    range: Range<usize>,
    ts: bool,
) -> Option<Vec<(Range<usize>, Vec<u8>)>> {
    let language = if ts { "TypeScript" } else { "JavaScript" };
    let body = &src[range.clone()];
    let grammar = tree_grammar(language, if ts { "a.ts" } else { "a.js" }, body)?;
    let mut parser = Parser::new(grammar);
    let tree = parser.parse(body)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let at = |p: usize| range.start + p;
    let source = Source::new(body, language);
    let mut out = Vec::new();
    enum Step {
        Visit(Node),
        Close(usize),
    }
    let mut stack = vec![Step::Visit(root)];
    while let Some(step) = stack.pop() {
        let n = match step {
            Step::Close(end) => {
                out.push((at(end)..at(end), vec![1]));
                continue;
            }
            Step::Visit(n) => n,
        };
        let (start, end) = (n.start(), n.end());
        if start == end {
            continue;
        }
        let ty = n.ty();
        if is_comment(ty) {
            if source.directive(n.text(body), start) {
                out.push((at(start)..at(end), n.text(body).to_vec()));
            }
            continue;
        }
        let children = n.all_children();
        if children.is_empty() || is_atomic(ty) {
            if !n.text(body).iter().all(u8::is_ascii_whitespace) {
                out.push((at(start)..at(end), n.text(body).to_vec()));
            }
            continue;
        }
        if unsafe { ts_node_is_named(n) } && n.id != root.id {
            out.push((at(start)..at(start), [&[2u8][..], ty].concat()));
            stack.push(Step::Close(end));
        }
        let mut next = end;
        for child in children.iter().rev() {
            if body[child.end()..next]
                .iter()
                .any(|b| !b.is_ascii_whitespace())
            {
                return None;
            }
            stack.push(Step::Visit(*child));
            next = child.start();
        }
        if body[start..next].iter().any(|b| !b.is_ascii_whitespace()) {
            return None;
        }
    }
    Some(out)
}

// The exact declaration bytes when the parser recorded them, else its lines.
// `starts` caches the line-start index across a file's entities.
fn span(e: &Entity, src: &[u8], starts: &mut Vec<usize>) -> Range<usize> {
    if e.source_end_byte > e.source_start_byte && e.source_end_byte <= src.len() {
        return e.source_start_byte..e.source_end_byte;
    }
    if starts.is_empty() {
        starts.push(0);
        starts.extend(
            src.iter()
                .enumerate()
                .filter(|(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        );
    }
    let line = |n: usize| {
        starts
            .get(n.saturating_sub(1))
            .copied()
            .unwrap_or(src.len())
    };
    let start = line(e.start_line.max(1));
    let end = starts
        .get(e.end_line.max(e.start_line).max(1))
        .copied()
        .unwrap_or(src.len());
    start.min(src.len())..end.min(src.len()).max(start.min(src.len()))
}

// The signature as written: a displayed signature can show redacted values
// (secrets::redact_defaults), and a change to one, password="a" to
// password="b", is still a signature change. Only the keys' hashes leave
// this module, so the values are never shown.
fn written(entity: &Entity) -> &str {
    entity.id_signature.as_deref().unwrap_or(&entity.signature)
}

// Where the parser's signature ends in the source, matching it from the
// declaration start while ignoring whitespace on both sides and the source's
// comments. None when the source does not spell it.
fn signature_end(
    src: &[u8],
    range: &Range<usize>,
    signature: &str,
    comments: &[Range<usize>],
) -> Option<usize> {
    let sig = signature.as_bytes();
    let (mut i, mut j) = (range.start, 0);
    while j < sig.len() {
        if let Some(comment) = comments.iter().find(|c| c.start == i) {
            // A comment the parser kept out of its signature, like Go's
            // `B /* c */ []int`, is skipped like whitespace.
            i = comment.end;
        } else if sig[j].is_ascii_whitespace() {
            j += 1;
        } else if i < range.end && src[i].is_ascii_whitespace() {
            i += 1;
        } else if i < range.end && src[i] == sig[j] {
            i += 1;
            j += 1;
        } else {
            return None;
        }
    }
    (i > range.start).then_some(i)
}

// The comment spans under `node` that keys leave out (not directives).
fn comments_in(node: Node, source: &Source) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if is_comment(n.ty()) {
            if !source.directive(n.text(source.src), n.start()) {
                found.push(n.start()..n.end());
            }
        } else {
            stack.extend(n.all_children());
        }
    }
    found
}

fn is_comment(ty: &[u8]) -> bool {
    ty.ends_with(b"comment") || ty == b"haddock" || ty == b"marginalia"
}

// One source's comment checks, with the scans they share computed at most
// once for the source rather than once per comment.
struct Source<'a> {
    src: &'a [u8],
    language: &'a str,
    // Where the source's second line ends: a Python encoding declaration
    // counts only on the first two lines.
    coding_end: std::cell::OnceCell<usize>,
    // Whether only whitespace and comments separate a position from
    // `import "C"`, by position.
    cgo: std::cell::RefCell<std::collections::HashMap<usize, bool>>,
    // Whether the source names `"C"` at all.
    has_c: std::cell::OnceCell<bool>,
}

#[cfg(test)]
thread_local! {
    // Bytes the coding-line check has read, and steps the cgo scan has
    // taken, on this thread: tests bound the work per file with them.
    pub(crate) static CODING_BYTES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static CGO_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> Source<'a> {
    fn new(src: &'a [u8], language: &'a str) -> Self {
        Source {
            src,
            language,
            coding_end: Default::default(),
            cgo: Default::default(),
            has_c: Default::default(),
        }
    }

    // Comments that tools read: they change what is built or how, so they
    // stay in every key. A shebang, Go build constraints and cgo directives,
    // the cgo preamble (the comment right before `import "C"`), TypeScript
    // triple-slash references and checker pragmas, Flow and JSX pragmas, and
    // Python encoding declarations.
    fn directive(&self, text: &[u8], start: usize) -> bool {
        if (start == 0 && text.starts_with(b"#!")) || tool_comment(text) {
            return true;
        }
        // An inner doc comment (`//!`, `/*!`) documents its enclosing module
        // or crate; it belongs to no declaration's decorations, so it stays in
        // the keys of whatever contains it, the module key at least.
        if self.language == "Rust" && (text.starts_with(b"//!") || text.starts_with(b"/*!")) {
            return true;
        }
        let has = |prefixes: &[&str]| prefixes.iter().any(|p| text.starts_with(p.as_bytes()));
        match self.language {
            "Go" => {
                has(&["//go:", "// +build", "//line ", "//export ", "//extern "])
                    || self.cgo_preamble(start + text.len())
            }
            "TypeScript" | "JavaScript" => has(&[
                "/// <reference",
                "/// <amd-",
                "// @ts-",
                "/* @ts-",
                "// @flow",
                "/* @flow",
                "/** @flow",
                "/** @jsx",
                "/* @jsx",
            ]),
            "Python" => text.windows(6).any(|w| w == b"coding") && start < self.coding_end(),
            _ => false,
        }
    }

    // The end of the second line, found by one scan that stops there.
    fn coding_end(&self) -> usize {
        *self.coding_end.get_or_init(|| {
            let src = self.src;
            let mut newlines = 0;
            src.iter()
                .inspect(|_| {
                    #[cfg(test)]
                    CODING_BYTES_READ.with(|n| n.set(n.get() + 1));
                })
                .position(|&b| {
                    newlines += usize::from(b == b'\n');
                    newlines == 2
                })
                .unwrap_or(src.len())
        })
    }

    // Whether only whitespace and comments separate `end` from `import "C"`.
    // Each position the scan passes is remembered, so a run of comments
    // before an import is read once, not once per comment in it.
    fn cgo_preamble(&self, end: usize) -> bool {
        let src = self.src;
        if !*self
            .has_c
            .get_or_init(|| src.windows(3).any(|w| w == b"\"C\""))
        {
            return false;
        }
        let mut known = self.cgo.borrow_mut();
        let mut passed = Vec::new();
        let mut at = end.min(src.len());
        let answer = loop {
            if let Some(&answer) = known.get(&at) {
                break answer;
            }
            #[cfg(test)]
            CGO_STEPS.with(|n| n.set(n.get() + 1));
            passed.push(at);
            let rest = src[at..].trim_ascii_start();
            match go_comment(rest) {
                Some(Some(len)) => at = src.len() - rest.len() + len,
                Some(None) => break imports_c(rest),
                None => break false,
            }
        };
        for at in passed {
            known.insert(at, answer);
        }
        answer
    }
}

// Comment openers, longest first, for finding what follows the leader.
const COMMENT_LEADERS: &[&str] = &[
    "<!--", "///", "//!", "/**", "/*!", "/*+", "--+", "//", "/*", "*>", "--", "(*", "{-", "#|",
    "#=", "#", ";", "%", "'", "!", "{",
];

// Colon-less words that tell a tool what to do, matched case-insensitively
// against the first word up to any punctuation (`NOLINT(...)`, `noqa`).
const TOOL_WORDS: &[&str] = &[
    "nosec",
    "nocover",
    "jscs",
    "jslint",
    "istanbul",
    "c8",
    "rustfmt",
    "noinspection",
    "shellcheck",
    "sourcemappingurl",
    "flake8",
    "yapf",
    "isort",
    "pytype",
    "ruff",
    "swiftlint",
    "detekt",
    "codecov",
    "gcovr",
    "nocheck",
    "resharper",
    "lgtm",
    "codeql",
    "coverity",
    "nosemgrep",
    "semgrep",
    "cspell",
];

// Families of tool words matched by prefix (`eslint-disable-line`,
// `ktlint-disable`, `deno-lint-ignore`, `biome-ignore`, `NOLINTNEXTLINE`).
const TOOL_PREFIXES: &[&str] = &[
    "eslint",
    "stylelint",
    "ktlint",
    "tslint",
    "jshint",
    "deno-",
    "biome-",
    "oxlint",
    "nolint",
    "noqa",
    "rubocop",
    "pylint",
    "mypy",
    "pyright",
    "nosonar",
    "phpstan",
    "psalm",
    "phpcs",
    "clang-",
    "markdownlint",
    "prettier-",
    "lcov_excl",
];

// Lowercase synthesis and tool pragmas that read as a single word.
const PRAGMAS: &[&str] = &[
    "synopsys",
    "synthesis",
    "pragma",
    "cadence",
    "ambit",
    "xilinx",
    "altera",
    "verilator",
    "translate_off",
    "translate_on",
    "lint_off",
    "lint_on",
];

// Lowercase `word:` openers that are prose, not tool keys.
const PROSE_LABELS: &[&str] = &[
    "todo",
    "note",
    "nb",
    "fixme",
    "xxx",
    "hack",
    "bug",
    "warning",
    "warn",
    "important",
    "caution",
    "tip",
    "info",
    "example",
    "examples",
    "see",
    "usage",
    "returns",
    "return",
    "args",
    "arguments",
    "params",
    "parameters",
    "raises",
    "throws",
    "eg",
    "ie",
    "why",
    "safety",
    "summary",
    "rationale",
    "reason",
    "context",
    "background",
    "invariant",
];

// Whether a comment (with or without its leader) reads as an instruction to a
// tool rather than prose. Such a comment stays in every key. It is one when:
// a symbol follows its leader directly (`/*!80000`, `/*+ hint`, `--+`,
// `//+build`); after the leader and the `*` that opens each block-comment
// line it opens with a symbol (`@ts-check`, `+build`, `$IFDEF`,
// `<reference`, `#__PURE__`); its first word joins two parts with a colon
// (`go:build`, `coverage:ignore`, `rustfmt::skip`) or carries `$ @ + =`; its
// first word is a lowercase key ending in a colon that is not a prose label
// (`type:`, `typed:`, `pyright:`, but not `SAFETY:` or `Why:`); or its first
// word is a known tool word or a lowercase synthesis pragma. Prose that does
// match is reported, which is the safe direction.
pub(crate) fn tool_comment(text: &[u8]) -> bool {
    let text = text.trim_ascii_start();
    // ESLint and JSHint globals: `/* global window */`, `/*exported foo */`.
    // Only the lowercase block form, so prose such as `// Global cache` is not.
    if let Some(rest) = text.strip_prefix(b"/*") {
        let word = rest.trim_ascii_start();
        if [&b"global "[..], b"global\n", b"globals ", b"exported "]
            .iter()
            .any(|w| word.starts_with(w))
        {
            return true;
        }
    }
    if let Some(leader) = COMMENT_LEADERS
        .iter()
        .find(|l| text.starts_with(l.as_bytes()))
    {
        if text[leader.len()..]
            .first()
            .is_some_and(|b| matches!(b, b'!' | b'+' | b'@' | b'$'))
            || matches!(*leader, "/*!" | "/*+" | "--+")
        {
            return true;
        }
    }
    let mut body = text;
    loop {
        let trimmed = body.trim_ascii_start();
        let stripped: &[u8] = match trimmed.split_first() {
            Some((&b, rest)) if b"/*#;%-!'{([=|>".contains(&b) => rest,
            _ => trimmed,
        };
        if stripped.len() == body.len() {
            break;
        }
        body = stripped;
    }
    let Some(&first) = body.first() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return true;
    }
    let word = body
        .iter()
        .position(|b| b.is_ascii_whitespace())
        .map_or(body, |end| &body[..end]);
    let joined_colon = word
        .windows(2)
        .any(|w| w[0] == b':' && (w[1].is_ascii_alphanumeric() || w[1] == b':'))
        && !word.windows(3).any(|w| w == b"://");
    let key = word.strip_suffix(b":").filter(|k| {
        !k.is_empty()
            && k.iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
            && !PROSE_LABELS.iter().any(|p| p.as_bytes() == *k)
    });
    let stem: Vec<u8> = word
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        .map(u8::to_ascii_lowercase)
        .collect();
    joined_colon
        || key.is_some()
        || word.iter().any(|b| matches!(b, b'$' | b'@' | b'+' | b'='))
        || TOOL_WORDS.iter().any(|t| t.as_bytes() == stem.as_slice())
        || TOOL_PREFIXES.iter().any(|t| stem.starts_with(t.as_bytes()))
        || PRAGMAS.iter().any(|p| p.as_bytes() == word)
}

// Standard C and POSIX functions: functions, not stringifying macros.
const C_LIBRARY_FUNCTIONS: &[&str] = &[
    "printf",
    "fprintf",
    "sprintf",
    "snprintf",
    "vprintf",
    "vfprintf",
    "vsprintf",
    "vsnprintf",
    "scanf",
    "fscanf",
    "sscanf",
    "puts",
    "fputs",
    "putchar",
    "fputc",
    "getchar",
    "fgetc",
    "fgets",
    "fopen",
    "fclose",
    "fread",
    "fwrite",
    "fflush",
    "fseek",
    "ftell",
    "rewind",
    "remove",
    "rename",
    "malloc",
    "calloc",
    "realloc",
    "free",
    "memcpy",
    "memmove",
    "memset",
    "memcmp",
    "memchr",
    "strlen",
    "strcpy",
    "strncpy",
    "strcat",
    "strncat",
    "strcmp",
    "strncmp",
    "strchr",
    "strrchr",
    "strstr",
    "strtok",
    "strdup",
    "strndup",
    "strtol",
    "strtoul",
    "strtoll",
    "strtoull",
    "strtod",
    "atoi",
    "atol",
    "atof",
    "abs",
    "labs",
    "exit",
    "abort",
    "atexit",
    "getenv",
    "system",
    "qsort",
    "bsearch",
    "rand",
    "srand",
    "time",
    "clock",
    "sleep",
    "usleep",
    "open",
    "close",
    "read",
    "write",
    "lseek",
    "fork",
    "waitpid",
    "kill",
    "signal",
    "pthread_create",
    "pthread_join",
    "pthread_mutex_lock",
    "pthread_mutex_unlock",
    "perror",
    "strerror",
    "isalpha",
    "isdigit",
    "isspace",
    "isupper",
    "islower",
    "toupper",
    "tolower",
    "sqrt",
    "pow",
    "sin",
    "cos",
    "tan",
    "floor",
    "ceil",
    "fabs",
    "log",
    "exp",
];

// The function-like macros the repository's headers define, read from the
// file the host names in ENTIRE_GRAPH_HEADER_MACROS_FILE (one per line).
// None when the host sent no list.
fn header_macros() -> Option<&'static std::collections::HashSet<Vec<u8>>> {
    static MACROS: std::sync::OnceLock<Option<std::collections::HashSet<Vec<u8>>>> =
        std::sync::OnceLock::new();
    MACROS
        .get_or_init(|| {
            let path = std::env::var_os("ENTIRE_GRAPH_HEADER_MACROS_FILE")?;
            let list = std::fs::read(path).ok()?;
            Some(
                list.split(|&b| b == b'\n')
                    .map(<[u8]>::trim_ascii)
                    .filter(|n| !n.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect(),
            )
        })
        .as_ref()
}

// Word parts of macros that commonly stringify their arguments (assertion,
// test and precondition macros, `stringify`).
const STRINGIFYING_WORDS: &[&str] = &[
    "assert",
    "stringify",
    "stringize",
    "check",
    "expect",
    "require",
    "verify",
    "ensure",
    "fail",
];

// Whether a callee name is spelled like a macro that may stringify its
// arguments: all capitals (the C macro convention), `str`/`xstr`, or a name
// with a stringifying word part (split at `_` and at a lowercase-uppercase
// change: `ck_assert`, `assertEquals`, `g_return_if_fail`, not `checksum`).
fn macro_like(name: &[u8]) -> bool {
    let caps = name.iter().any(u8::is_ascii_uppercase) && !name.iter().any(u8::is_ascii_lowercase);
    if caps || matches!(name, b"str" | b"xstr") {
        return true;
    }
    let mut parts: Vec<Vec<u8>> = vec![Vec::new()];
    for (i, &b) in name.iter().enumerate() {
        let split =
            b == b'_' || (i > 0 && b.is_ascii_uppercase() && name[i - 1].is_ascii_lowercase());
        if split {
            parts.push(Vec::new());
        }
        if b != b'_' {
            parts.last_mut().unwrap().push(b.to_ascii_lowercase());
        }
    }
    parts.iter().any(|p| {
        STRINGIFYING_WORDS
            .iter()
            .any(|w| w.as_bytes() == p.as_slice())
    })
}

// Names a C-family file defines or declares (prototypes included) as
// functions, plus the standard library functions.
fn declared_functions(root: Node, src: &[u8], entities: &[Entity]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = C_LIBRARY_FUNCTIONS
        .iter()
        .map(|f| f.as_bytes().to_vec())
        .collect();
    out.extend(
        entities
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "function" | "method"))
            .map(|e| {
                e.name
                    .rsplit(['.', ':'])
                    .next()
                    .unwrap_or(&e.name)
                    .as_bytes()
                    .to_vec()
            }),
    );
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.ty() == b"function_declarator" {
            if let Some(name) = n.field(b"declarator").filter(|d| d.ty() == b"identifier") {
                out.push(trim(name.text(src)).to_vec());
            }
        }
        stack.extend(n.all_children());
    }
    out
}

// Names defined as function-like macros (`#define NAME(`) in a C-family
// file.
fn function_macros(src: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for line in src.split(|&b| b == b'\n') {
        let line = line.trim_ascii_start();
        let Some(rest) = line.strip_prefix(b"#") else {
            continue;
        };
        let Some(rest) = rest.trim_ascii_start().strip_prefix(b"define") else {
            continue;
        };
        let rest = rest.trim_ascii_start();
        let len = rest
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        if len > 0 && rest.get(len) == Some(&b'(') {
            out.push(rest[..len].to_vec());
        }
    }
    out
}

// Names of the `macro_rules!` macros in a Rust file whose definition (the
// text up to the next `macro_rules!`) uses `stringify!`.
fn stringifying_macro_rules(src: &[u8]) -> Vec<Vec<u8>> {
    const MARK: &[u8] = b"macro_rules!";
    let starts: Vec<usize> = src
        .windows(MARK.len())
        .enumerate()
        .filter(|(_, w)| *w == MARK)
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for (k, &start) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(src.len());
        let rest = src[start + MARK.len()..end].trim_ascii_start();
        let len = rest
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        if len > 0 && rest.windows(10).any(|w| w == b"stringify!") {
            out.push(rest[..len].to_vec());
        }
    }
    out
}

// The length of the Go comment `rest` opens with: Some(None) when it opens
// with no comment, None when it opens an unclosed block comment.
fn go_comment(rest: &[u8]) -> Option<Option<usize>> {
    if rest.starts_with(b"//") {
        Some(Some(
            rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len()),
        ))
    } else if rest.starts_with(b"/*") {
        Some(Some(rest.windows(2).position(|w| w == b"*/")? + 2))
    } else {
        Some(None)
    }
}

// The source after leading whitespace and comments; None inside an
// unclosed block comment.
fn skip_go_comments(mut rest: &[u8]) -> Option<&[u8]> {
    loop {
        rest = rest.trim_ascii_start();
        match go_comment(rest)? {
            Some(len) => rest = &rest[len..],
            None => return Some(rest),
        }
    }
}

// Whether `rest`, which starts past whitespace and comments, is `"C"` itself
// (a comment inside an import group), or `import`, optional whitespace, an
// optional `(` and more whitespace or comments, then `"C"` (`import "C"`,
// `import"C"`, `import ("C")`, `import (\n/* ... */\n"C"\n)`).
fn imports_c(rest: &[u8]) -> bool {
    if rest.starts_with(b"\"C\"") {
        return true;
    }
    let Some(after) = rest.strip_prefix(b"import") else {
        return false;
    };
    if after
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    let after = after.trim_ascii_start();
    let after = after.strip_prefix(b"(").unwrap_or(after);
    skip_go_comments(after).is_some_and(|r| r.starts_with(b"\"C\""))
}

fn is_decoration(ty: &[u8], language: &str) -> bool {
    if ty.windows(4).any(|w| w == b"type") || ty.starts_with(b"inner") {
        return false;
    }
    ty.ends_with(b"decorator")
        || ty.ends_with(b"attribute_item")
        || ty.ends_with(b"attribute_list")
        || ty.ends_with(b"annotation")
        || ty == b"attribute_declaration"
        || ty == b"attribute_specifier"
        || (language == "Swift" && ty == b"attribute")
        || (language == "Blood" && matches!(ty, b"attribute" | b"pin"))
}

// String-like nodes keep their exact text, including inner whitespace that
// some grammars leave between child nodes.
fn is_atomic(ty: &[u8]) -> bool {
    ["string", "heredoc", "nowdoc", "char", "rune", "regex"]
        .iter()
        .any(|t| ty.windows(t.len()).any(|w| w == t.as_bytes()))
}

fn doc_comment(text: &[u8], language: &str) -> bool {
    let text = text.trim_ascii_start();
    (text.starts_with(b"///") && !text.starts_with(b"////"))
        || (text.starts_with(b"/**") && !text.starts_with(b"/**/"))
        || text.starts_with(b"/*!")
        || text.starts_with(b"(**")
        || text.starts_with(b"{-|")
        || text.starts_with(b"-- |")
        || (language == "Lua" && text.starts_with(b"---"))
        || (language == "R" && text.starts_with(b"#'"))
        || (language == "Go" && text.starts_with(b"//"))
}

struct Walk<'a> {
    src: &'a [u8],
    language: &'a str,
    source: &'a Source<'a>,
    // Skipped without a trace: decorations and comments.
    skip: Vec<Range<usize>>,
    // Replaced by one placeholder each: nested declarations, and each one's
    // placeholder (its kind and name, so a reorder still shows).
    nested: Vec<Range<usize>>,
    nested_labels: Vec<Vec<u8>>,
    out: Vec<u8>,
    // Names a C-family file defines as function-like macros.
    macros: Vec<Vec<u8>>,
    // Names a C-family file defines or declares as functions.
    functions: Vec<Vec<u8>>,
}

impl Walk<'_> {
    fn token(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.out.extend_from_slice(bytes);
            self.out.push(0);
        }
    }

    fn gap(&mut self, range: Range<usize>) {
        if range.start >= range.end {
            return;
        }
        // Text no child node covers is something the grammar left
        // unclassified, so all of it but its outer whitespace is content.
        let src = self.src;
        self.token(src[range].trim_ascii());
    }

    // Tokens of `node` clipped to `window`, in source order.
    fn node(&mut self, root: Node, window: &Range<usize>) {
        // Explicit stack: a generated file can nest far deeper than recursion allows.
        enum Step {
            Visit(Node),
            Close,
            Gap(usize, usize),
        }
        // Ancestors of the spanning node add nothing inside the window.
        let mut stack = vec![Step::Visit(spanning(root, window))];
        let mut placed = vec![false; self.nested.len()];
        while let Some(step) = stack.pop() {
            let n = match step {
                Step::Close => {
                    self.out.push(1);
                    continue;
                }
                Step::Gap(a, b) => {
                    self.gap(a.max(window.start)..b.min(window.end));
                    continue;
                }
                Step::Visit(n) => n,
            };
            let (start, end) = (n.start(), n.end());
            if end <= window.start || start >= window.end || start == end {
                continue;
            }
            let ty = n.ty();
            if self.skip.iter().any(|r| r.start <= start && end <= r.end) {
                continue;
            }
            // A member's doc comment belongs to the member's placeholder, so it
            // never shows in its container's keys.
            if let Some(i) = self
                .nested
                .iter()
                .position(|r| r.start <= start && end <= r.end)
            {
                if !placed[i] {
                    placed[i] = true;
                    let label = self
                        .nested_labels
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| NESTED.as_bytes().to_vec());
                    self.token(&label);
                }
                continue;
            }
            if is_comment(ty) {
                // A comment a tool reads is kept whole: its own children
                // (Rust's doc_comment) are comment-typed too.
                if self.source.directive(n.text(self.src), start) {
                    let text = &self.src[start.max(window.start)..end.min(window.end)];
                    self.token(text.trim_ascii());
                }
                continue;
            }
            if ty == b"argument_list"
                && matches!(self.language, "C" | "C++" | "Objective-C")
                && self.may_be_macro_call(n)
            {
                self.c_arguments(n, window);
                continue;
            }
            if ty == b"token_tree" && self.language == "Rust" && self.may_stringify_tokens(n) {
                self.c_arguments(n, window);
                continue;
            }
            let children = n.all_children();
            if children.is_empty() || is_atomic(ty) {
                let text = &self.src[start.max(window.start)..end.min(window.end)];
                if text.iter().all(u8::is_ascii_whitespace) {
                    // A newline token terminates a statement (Go, Python);
                    // how many blank lines it spans does not matter.
                    if text.contains(&b'\n') {
                        self.token(b"\n");
                    }
                } else {
                    self.token(text);
                }
                continue;
            }
            // Structure counts only for nodes wholly inside the window, so a
            // wrapper such as a decorated definition or a block holding just
            // this declaration leaves no trace.
            if unsafe { ts_node_is_named(n) }
                && window.start <= start
                && end <= window.end
                && (start, end) != (window.start, window.end)
            {
                self.token(ty);
                stack.push(Step::Close);
            }
            // Pushed in reverse so the stack pops them in source order.
            let mut at = end;
            for child in children.iter().rev() {
                stack.push(Step::Gap(child.end(), at));
                stack.push(Step::Visit(*child));
                at = child.start();
            }
            stack.push(Step::Gap(start, at));
        }
    }

    // Whether a C-family argument list belongs to a call whose callee may be
    // a function-like macro that stringifies its arguments. Only a plain name
    // can be one (`a.f()`, `p->f()` and `ns::f()` cannot). A name counts when
    // the file or a header in the repository defines it as a function-like
    // macro (the host lists those), or when the file does not define or
    // declare it as a function and spells it like a macro (all capitals) or
    // like a stringifying one (`assert`, `ck_assert`, `g_return_if_fail`).
    // Any other lowercase call is taken to be a function: a header outside
    // the repository may still define it as one, a limit the documentation
    // states.
    fn may_be_macro_call(&self, list: Node) -> bool {
        let Some(call) = list.parent() else {
            return false;
        };
        let Some(callee) = call.field(b"function") else {
            return false;
        };
        let text = trim(callee.text(self.src));
        let known = |name: &[u8]| {
            self.macros.iter().any(|m| m == name)
                || header_macros().is_some_and(|m| m.contains(name))
        };
        if callee.ty() != b"identifier" {
            // The preprocessor expands a macro name after `::`, `.` or `->`
            // too, so a known macro there still counts.
            let word = text
                .iter()
                .rev()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            return word > 0 && known(&text[text.len() - word..]);
        }
        let declared = self.functions.iter().any(|f| f == text);
        known(text) || (!declared && macro_like(text))
    }

    // Whether a Rust macro invocation's token tree may be stringified:
    // `stringify!`, `assert!` and other names spelled like stringifying
    // macros, and `macro_rules!` macros of this file that use `stringify!`,
    // also when the call is nested in another macro's tokens.
    fn may_stringify_tokens(&self, tree: Node) -> bool {
        let name = match tree.parent() {
            Some(call) if call.ty() == b"macro_invocation" => call.field(b"macro"),
            // A macro call inside another macro's tokens is not parsed as
            // one: it is a name, `!` and a token tree.
            Some(outer) if outer.ty() == b"token_tree" => prev_sibling(tree)
                .filter(|bang| bang.text(self.src) == b"!")
                .and_then(prev_sibling)
                .filter(|name| name.ty() == b"identifier"),
            _ => None,
        };
        let Some(name) = name else {
            return false;
        };
        let text = trim(name.text(self.src));
        let word = text
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
            .count();
        let name = &text[text.len() - word..];
        word > 0 && (self.macros.iter().any(|m| m == name) || macro_like(name))
    }

    // The arguments of a possible macro call: a macro may stringify them, and
    // stringification keeps whether tokens were separated (collapsing runs
    // and trimming each argument's ends), so whitespace or a comment between
    // two tokens of an argument leaves a separator. Comments a tool reads
    // stay as tokens.
    fn c_arguments(&mut self, list: Node, window: &Range<usize>) {
        // Each leaf, and whether it is one of the list's own outer
        // parentheses or top-level commas: stringification trims only the
        // ends of each argument, so only whitespace beside those is free.
        let mut leaves: Vec<(Range<usize>, bool)> = Vec::new();
        let mut stack = vec![(list, false)];
        while let Some((n, top)) = stack.pop() {
            let (start, end) = (n.start(), n.end());
            if start == end || end <= window.start || start >= window.end {
                continue;
            }
            if self.skip.iter().any(|r| r.start <= start && end <= r.end) {
                continue;
            }
            let clipped = start.max(window.start)..end.min(window.end);
            if is_comment(n.ty()) {
                if self.source.directive(n.text(self.src), start) {
                    leaves.push((clipped, false));
                }
                continue;
            }
            let children = n.all_children();
            if children.is_empty() || is_atomic(n.ty()) {
                let edge = top
                    && matches!(
                        n.text(self.src),
                        b"(" | b")" | b"[" | b"]" | b"{" | b"}" | b","
                    );
                leaves.push((clipped, edge));
            } else {
                let direct = n.id == list.id;
                stack.extend(children.into_iter().rev().map(|c| (c, direct)));
            }
        }
        let src = self.src;
        let mut previous: Option<(usize, bool)> = None;
        for (leaf, edge) in &leaves {
            if let Some((previous_end, previous_edge)) = previous {
                if previous_end < leaf.start && !previous_edge && !edge {
                    self.out.extend_from_slice(&[3, 0]);
                }
            }
            self.token(&src[leaf.clone()]);
            previous = Some((leaf.end, *edge));
        }
    }

    fn take(&mut self) -> String {
        let key = hash(&String::from_utf8_lossy(&self.out));
        self.out.clear();
        key
    }
}

// Every node with exactly this byte range, outermost first.
fn exact_nodes(root: Node, range: &Range<usize>) -> Vec<Node> {
    let mut found = Vec::new();
    let mut n = spanning(root, range);
    while n.start() == range.start && n.end() == range.end {
        found.push(n);
        match n.parent() {
            Some(p) => n = p,
            None => break,
        }
    }
    found.reverse();
    found
}

// Decorations inside the header, and those attached in front of the
// declaration: preceding attributes, decorators and doc comments.
fn decorations(
    node: Node,
    header_end: usize,
    root: Node,
    src: &[u8],
    language: &str,
) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.start() >= header_end {
            continue;
        }
        // A doc comment the grammar placed inside the declaration's own
        // span (Dart's `///` before a method signature) decorates it too.
        if is_decoration(n.ty(), language)
            || (is_comment(n.ty()) && doc_comment(n.text(src), language))
        {
            found.push(n.start()..n.end());
        } else {
            stack.extend(n.all_children());
        }
    }
    let mut current = node;
    for _ in 0..4 {
        let Some(parent) = parent_of(root, current) else {
            break;
        };
        let mut next_start = current.start();
        let mut reached_first = true;
        let mut previous = prev_sibling(current);
        while let Some(sibling) = previous {
            let ty = sibling.ty();
            let named = unsafe { ts_node_is_named(sibling) };
            if is_decoration(ty, language) {
                found.push(sibling.start()..sibling.end());
            } else if is_comment(ty) && doc_comment(sibling.text(src), language) {
                // A Go doc comment must touch the declaration.
                if language == "Go"
                    && src[sibling.end()..next_start]
                        .iter()
                        .filter(|&&b| b == b'\n')
                        .count()
                        > 1
                {
                    reached_first = false;
                    break;
                }
                found.push(sibling.start()..sibling.end());
            } else if !named && sibling.text(src).iter().all(|b| b.is_ascii_alphabetic()) {
                // A keyword such as `export` or `default` wraps the declaration.
            } else {
                reached_first = false;
                break;
            }
            next_start = sibling.start();
            previous = prev_sibling(sibling);
        }
        if !reached_first || parent.id == root.id {
            break;
        }
        current = parent;
    }
    found
}

fn prev_sibling(n: Node) -> Option<Node> {
    let p = unsafe { ts_node_prev_sibling(n) };
    (!p.id.is_null()).then_some(p)
}

fn parent_of(root: Node, target: Node) -> Option<Node> {
    if target.id == root.id {
        return None;
    }
    target.parent()
}

// Declaration indexes sorted by start offset, so the candidates nested in a
// range are found by binary search instead of a scan of every declaration.
fn by_start(starts: impl Iterator<Item = usize>) -> Vec<(usize, usize)> {
    let mut order: Vec<(usize, usize)> = starts.enumerate().map(|(i, s)| (s, i)).collect();
    order.sort_unstable();
    order
}

fn starting_within<'a>(
    order: &'a [(usize, usize)],
    range: &Range<usize>,
) -> impl Iterator<Item = usize> + 'a {
    let first = order.partition_point(|&(start, _)| start < range.start);
    let end = range.end;
    order[first..]
        .iter()
        .take_while(move |&&(start, _)| start <= end)
        .map(|&(_, j)| j)
}

// Whether declaration `j` (its extent, and its own span) nests inside
// declaration `i`. Two declarations with the same span are co-declared (Go's
// `var A, B int`), not nested: each keeps the shared text in its own keys, so
// an edit there reports both.
fn contains(
    outer: &Range<usize>,
    extent: &Range<usize>,
    span: &Range<usize>,
    outer_kind: &str,
    inner_kind: &str,
) -> bool {
    // A file-level container whose only member spans the same lines (a
    // GDScript file holding one function) holds that member.
    const CONTAINERS: &[&str] = &[
        "class",
        "module",
        "document",
        "program",
        "unit",
        "namespace",
        "package",
    ];
    let wraps = CONTAINERS.contains(&outer_kind) && !CONTAINERS.contains(&inner_kind);
    outer.start <= extent.start && extent.end <= outer.end && (span != outer || wraps)
}

fn tree_keys(
    root: Node,
    language: &str,
    src: &[u8],
    entities: &[Entity],
    ranges: &[Range<usize>],
) -> Change {
    let source = Source::new(src, language);
    let mut walk = Walk {
        src,
        language,
        source: &source,
        skip: Vec::new(),
        nested: Vec::new(),
        nested_labels: Vec::new(),
        out: Vec::new(),
        macros: match language {
            "C" | "C++" | "Objective-C" => function_macros(src),
            "Rust" => stringifying_macro_rules(src),
            _ => Vec::new(),
        },
        functions: if matches!(language, "C" | "C++" | "Objective-C") {
            declared_functions(root, src, entities)
        } else {
            Vec::new()
        },
    };
    let whole = 0..src.len();
    walk.node(root, &whole);
    let module = walk.take();

    // First pass: where each declaration's header ends and what decorates it.
    struct Shape {
        header: Option<Range<usize>>,
        decorations: Vec<Range<usize>>,
        extent: Range<usize>,
    }
    let shapes: Vec<Shape> = ranges
        .iter()
        .zip(entities)
        .map(|(range, entity)| {
            let nodes = exact_nodes(root, range);
            let Some(&outer) = nodes.first() else {
                // No node has exactly this span (Dart splits a method into
                // sibling signature and body nodes): the node that starts
                // it still carries the decorations in front of it.
                let first = spanning(root, range)
                    .all_children()
                    .into_iter()
                    .find(|c| c.start() == range.start && c.end() <= range.end);
                let decorations = first
                    .map(|n| decorations(n, n.start(), root, src, language))
                    .unwrap_or_default();
                let extent_start = decorations
                    .iter()
                    .map(|r| r.start)
                    .chain([range.start])
                    .min()
                    .unwrap_or(range.start);
                return Shape {
                    header: None,
                    decorations,
                    extent: extent_start..range.end,
                };
            };
            let declaration = nodes
                .iter()
                .copied()
                .find(|n| n.header_end(src) < n.end())
                .unwrap_or(outer);
            let header_end = declaration.header_end(src);
            let decorations = decorations(outer, header_end, root, src, language);
            let extent_start = decorations
                .iter()
                .map(|r| r.start)
                .chain([range.start])
                .min()
                .unwrap_or(range.start);
            Shape {
                // Without a body the header would be the whole declaration
                // and a value edit would read as a signature change. Use the
                // source prefix that spells the parser's signature instead.
                // A synthetic signature (YAML's `section server`) spells no
                // source, so the parser's signature is compared as before.
                header: if header_end < range.end {
                    Some(range.start..header_end)
                } else {
                    // Some parsers keep comments in the signature (CUE, R),
                    // others leave them out (a Go field): try both.
                    signature_end(src, range, written(entity), &[])
                        .or_else(|| {
                            let comments = comments_in(outer, &source);
                            signature_end(src, range, written(entity), &comments)
                        })
                        .map(|end| range.start..end)
                },
                decorations,
                extent: extent_start..range.end,
            }
        })
        .collect();

    let order = by_start(shapes.iter().map(|shape| shape.extent.start));
    let mut keys = Vec::with_capacity(entities.len());
    for (i, (entity, range)) in entities.iter().zip(ranges).enumerate() {
        let shape = &shapes[i];
        // A Python target mapped to its value has no header there. In
        // pair = x, y = (1, 2), x and y are declared outside pair's value
        // even though the ranges used to compare their values lie inside it.
        let field_value = language == "Python"
            && entity.kind == "field"
            && range.start != entity.source_start_byte;
        let nested_ids: Vec<usize> = starting_within(&order, range)
            .filter(|&j| {
                j != i
                    && (!field_value || range.contains(&entities[j].source_start_byte))
                    && contains(
                        range,
                        &shapes[j].extent,
                        &ranges[j],
                        &entities[i].kind,
                        &entities[j].kind,
                    )
            })
            .collect();
        walk.nested = nested_ids
            .iter()
            .map(|&j| shapes[j].extent.clone())
            .collect();
        walk.nested_labels = nested_ids
            .iter()
            .map(|&j| placeholder(&entities[j]))
            .collect();
        walk.skip = shape.decorations.clone();
        for decoration in &shape.decorations {
            walk.gap_free(root, decoration);
        }
        let decoration = walk.take();
        let signature = match &shape.header {
            Some(header) if !field_value => {
                walk.node(root, header);
                walk.take()
            }
            // No declaration node, or a signature that spells no source:
            // keep the parser's own signature.
            _ => hash(written(entity)),
        };
        walk.node(root, range);
        let body = walk.take();
        keys.push(Keys {
            signature,
            body,
            decoration,
        });
    }
    Change {
        module,
        entities: keys,
    }
}

impl Walk<'_> {
    // A decoration's own tokens, ignoring the skip list that hides it elsewhere.
    fn gap_free(&mut self, root: Node, range: &Range<usize>) {
        let skip = std::mem::take(&mut self.skip);
        let nested = std::mem::take(&mut self.nested);
        let nested_labels = std::mem::take(&mut self.nested_labels);
        if is_comment_range(root, range) {
            // A doc comment's words are its content; whitespace is not.
            let src = self.src;
            for piece in src[range.clone()].split(|b| b.is_ascii_whitespace()) {
                self.token(piece);
            }
        } else {
            self.node(root, range);
        }
        self.skip = skip;
        self.nested = nested;
        self.nested_labels = nested_labels;
    }
}

fn is_comment_range(root: Node, range: &Range<usize>) -> bool {
    exact_nodes(root, range).iter().any(|n| is_comment(n.ty()))
}

fn lexical_keys(
    syntax: &lexical::Syntax,
    src: &[u8],
    entities: &[Entity],
    ranges: &[Range<usize>],
) -> Option<Change> {
    let tokens = owned(src, &lexical::tokens(syntax, src)?);
    token_keys(&tokens, entities, ranges, |entity| {
        match lexical::tokens(syntax, written(entity).as_bytes()) {
            Some(tokens) => join_tokens(
                &mut tokens
                    .iter()
                    .map(|t| &written(entity).as_bytes()[t.clone()]),
            ),
            // A signature cut through a literal: compare it as written.
            None => hash(written(entity)),
        }
    })
}

// Token texts from source ranges; an empty range is a separator.
fn owned(src: &[u8], tokens: &[Range<usize>]) -> Vec<(Range<usize>, Vec<u8>)> {
    tokens
        .iter()
        .map(|t| (t.clone(), src[t.clone()].to_vec()))
        .collect()
}

// The hash of a token sequence; an empty token is a whitespace separator.
fn join_tokens(selected: &mut dyn Iterator<Item = &[u8]>) -> String {
    let mut out = Vec::new();
    for t in selected {
        if t.is_empty() {
            out.push(3);
        } else {
            out.extend_from_slice(t);
        }
        out.push(0);
    }
    hash(&String::from_utf8_lossy(&out))
}

// Keys from a file's token ranges (in source order): the module key over
// all of them, and per entity its tokens with nested entities replaced by a
// placeholder. `signature` keys an entity's signature.
fn token_keys(
    tokens: &[(Range<usize>, Vec<u8>)],
    entities: &[Entity],
    ranges: &[Range<usize>],
    signature: impl Fn(&Entity) -> String,
) -> Option<Change> {
    // A token that crosses a declaration's boundary (Razor's `1;}int` in
    // `int M(){return 1;}int F()`) belongs to neither side: not modelled.
    for range in ranges {
        for at in [range.start, range.end] {
            let k = tokens.partition_point(|(t, _)| t.start < at);
            if k > 0 && tokens[k - 1].0.end > at {
                return None;
            }
        }
    }
    let module = join_tokens(&mut tokens.iter().map(|(_, text)| text.as_slice()));
    let order = by_start(ranges.iter().map(|r| r.start));
    let mut keys = Vec::with_capacity(entities.len());
    for (i, (entity, range)) in entities.iter().zip(ranges).enumerate() {
        let nested: Vec<(&Range<usize>, Vec<u8>)> = starting_within(&order, range)
            .filter(|&j| {
                j != i
                    && contains(
                        range,
                        &ranges[j],
                        &ranges[j],
                        &entities[i].kind,
                        &entities[j].kind,
                    )
            })
            .map(|j| (&ranges[j], placeholder(&entities[j])))
            .collect();
        let mut placed = vec![false; nested.len()];
        let mut selected: Vec<&[u8]> = Vec::new();
        // Tokens are in source order, so the declaration's run is one slice.
        let first = tokens.partition_point(|(t, _)| t.start < range.start);
        for token in tokens[first..]
            .iter()
            .take_while(|(t, _)| t.start < range.end)
            .filter(|(t, _)| t.end <= range.end)
        {
            let (t, text) = (&token.0, &token.1);
            match nested
                .iter()
                .position(|(r, _)| r.start <= t.start && t.end <= r.end)
            {
                Some(n) if !placed[n] => {
                    placed[n] = true;
                    selected.push(nested[n].1.as_slice());
                }
                Some(_) => {}
                None => selected.push(text.as_slice()),
            }
        }
        let body = join_tokens(&mut selected.into_iter());
        let signature = signature(entity);
        keys.push(Keys {
            signature,
            body,
            decoration: String::new(),
        });
    }
    Some(Change {
        module,
        entities: keys,
    })
}

/// A comment- and literal-aware tokenizer for the semantic languages the diff
/// cannot hand to a Tree-sitter grammar. It keys only languages whose literal,
/// escape and comment rules are listed here; any other language, and any
/// input it cannot read with certainty (an unclosed literal or comment, or a
/// construct its `unmodelled` guard lists), gets no keys, so the diff
/// compares that file's definitions by their bytes.
pub(crate) mod lexical {
    use std::ops::Range;

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Escape {
        /// `\` escapes the next byte.
        Backslash,
        /// A doubled closing quote stands for one; `\` is an ordinary byte.
        Doubled,
        /// `` ` `` escapes the next byte, and a doubled closing quote stands
        /// for one (PowerShell `"a`"b"`, `"a""b"`).
        Backtick,
        /// Nothing escapes: the literal ends at its first closer.
        Verbatim,
    }

    const VERILOG_DIRECTIVES: &[&str] = &[
        "begin_keywords",
        "default_nettype",
        "define",
        "elsif",
        "ifdef",
        "ifndef",
        "include",
        "line",
        "pragma",
        "timescale",
        "undef",
        "unconnected_drive",
    ];

    pub(crate) struct Syntax {
        pub line: &'static [&'static str],
        pub block: &'static [(&'static str, &'static str)],
        /// Block comments nest (Common Lisp `#| #| |# |#`).
        pub nested_blocks: bool,
        /// Literal forms: open, close, may span lines.
        pub strings: &'static [(&'static str, &'static str, bool)],
        pub escape: Escape,
        /// A line comment marker counts only at a line or cell start.
        pub line_at_start: bool,
        /// Newlines separate statements.
        pub lines: bool,
        /// Backtick directives that run to their line end (a line ending
        /// in `\` continues one): only those line ends are kept.
        pub directives: &'static [&'static str],
        /// Leading indentation is structure.
        pub indent: bool,
        /// Two or more spaces separate cells.
        pub cells: bool,
        /// Bytes that are not brackets in this language although they are
        /// elsewhere (Common Lisp `,` is the unquote reader macro, so `,@x`
        /// and `, @x` differ).
        pub not_brackets: &'static [u8],
        /// A character literal prefix: it and the next byte are one token
        /// (Common Lisp `#\;`, `#\"`).
        pub char_prefix: Option<&'static str>,
        /// `\` starts an escaped identifier that runs to whitespace (Verilog).
        pub escaped_identifiers: bool,
        /// Bytes that are part of a name, beyond letters, digits, `_` and `$`
        /// (`foo-bar` is one Lisp symbol and one COBOL name).
        pub word_extra: &'static [u8],
        /// The fail-safe guard: whether the source holds a construct this
        /// table does not model exactly (interpolation, regex or slashy
        /// literals, raw strings, macro stringification, ...). Such a file
        /// gets no keys, so each definition is compared by its bytes.
        pub unmodelled: fn(&[u8]) -> bool,
        /// `nH` starts a Hollerith constant of n bytes (fixed-form Fortran).
        pub hollerith: bool,
        /// `\\` escapes the next byte inside a name (Common Lisp `foo\\ bar`
        /// is one symbol).
        pub single_escape: bool,
        /// Whitespace between two tokens on a line always counts as one
        /// separator (PowerShell arguments: `a -b` passes a parameter where
        /// `a-b` passes one word, `a .b` two words where `a.b` one).
        pub spaced: bool,
        /// A comment marker counts only at the start or after whitespace
        /// that is not itself escaped by a backtick, not after a bracket.
        pub marker_after_space: bool,
        /// Comments the language's own tools read (PowerShell `#Requires`
        /// and comment-based help): they stay in the keys.
        pub kept: fn(&[u8]) -> bool,
        /// The fail-safe guard for one literal's text: a literal holding a
        /// construct the table does not model (an expression inside a
        /// string, whose quotes would end it early) gets the file no keys.
        pub literal_unmodelled: fn(&[u8]) -> bool,
    }

    const NONE: &[&str] = &[];
    const C: &[&str] = &["//"];
    const CB: &[(&str, &str)] = &[("/*", "*/")];

    fn never(_: &[u8]) -> bool {
        false
    }

    fn contains(src: &[u8], needle: &[u8]) -> bool {
        src.windows(needle.len()).any(|w| w == needle)
    }

    // DreamMaker: `[...]` expressions embedded in strings and raw strings
    // (`@"`, `@{`, `@|`, any delimiter after `@`) are not modelled.
    fn dream_maker_unmodelled(src: &[u8]) -> bool {
        src.contains(&b'[')
            || src
                .windows(2)
                .any(|w| w[0] == b'@' && !w[1].is_ascii_whitespace())
    }

    // Groovy: `\u` escapes (decoded before comments and literals are read),
    // `$` (GString interpolation and dollar-slashy strings) and any `/`
    // outside a `//` or `/* */` comment (a slashy string or a division, which
    // only the parser tells apart) are not modelled.
    fn groovy_unmodelled(src: &[u8]) -> bool {
        if contains(src, b"\\u") || src.contains(&b'$') {
            return true;
        }
        let mut i = 0;
        while i < src.len() {
            let rest = &src[i..];
            if rest.starts_with(b"//") {
                i += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            } else if rest.starts_with(b"/*") {
                match rest[2..].windows(2).position(|w| w == b"*/") {
                    Some(p) => i += p + 4,
                    None => return true,
                }
            } else if rest[0] == b'/' {
                return true;
            } else if rest[0] == b'"' || rest[0] == b'\'' {
                let quote = rest[0];
                let triple = rest.len() >= 3 && rest[1] == quote && rest[2] == quote;
                let close: &[u8] = if triple { &rest[..3] } else { &rest[..1] };
                let mut j = close.len();
                loop {
                    if j >= rest.len() || (!triple && rest[j] == b'\n') {
                        return true;
                    }
                    if rest[j] == b'\\' {
                        j += 2;
                    } else if rest[j..].starts_with(close) {
                        break;
                    } else {
                        j += 1;
                    }
                }
                i += j + close.len();
            } else {
                i += 1;
            }
        }
        false
    }

    // Fortran Hollerith constants (`5H !old` in a FORMAT) outside fixed form,
    // where the table reads `!` as a comment, are not modelled.
    fn fortran_unmodelled(src: &[u8]) -> bool {
        (0..src.len()).any(|i| {
            src[i].is_ascii_digit()
                && (i == 0 || !(src[i - 1].is_ascii_alphanumeric() || src[i - 1] == b'_'))
                && {
                    let digits = src[i..].iter().take_while(|b| b.is_ascii_digit()).count();
                    matches!(src.get(i + digits), Some(b'H' | b'h'))
                }
        })
    }

    // Pascal: whether comments nest depends on the compiler mode (Free
    // Pascal nests them in its own modes or with `{$nestedcomments on}`), so
    // a comment that holds another comment opener is not modelled.
    fn pascal_unmodelled(src: &[u8]) -> bool {
        let mut i = 0;
        while i < src.len() {
            let rest = &src[i..];
            let (body, end) = if rest.starts_with(b"//") {
                i += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
                continue;
            } else if rest[0] == b'{' {
                match rest.iter().position(|&b| b == b'}') {
                    Some(p) => (&rest[1..p], p + 1),
                    None => return true,
                }
            } else if rest.starts_with(b"(*") {
                match rest[2..].windows(2).position(|w| w == b"*)") {
                    Some(p) => (&rest[2..2 + p], p + 4),
                    None => return true,
                }
            } else if rest[0] == b'\'' {
                i += 1 + rest[1..]
                    .iter()
                    .position(|&b| b == b'\'' || b == b'\n')
                    .map_or(rest.len() - 1, |p| p + 1);
                continue;
            } else {
                i += 1;
                continue;
            };
            if body.contains(&b'{') || body.windows(2).any(|w| w == b"(*") {
                return true;
            }
            i += end;
        }
        false
    }

    // GDScript: `$Node/Path` and `%Unique` node paths and the `&"name"` and
    // `^"path"` literals, where spacing changes the meaning, are not modelled.
    fn gdscript_unmodelled(src: &[u8]) -> bool {
        src.contains(&b'$')
            || src.windows(2).any(|w| {
                (w[0] == b'%' && (w[1].is_ascii_alphabetic() || w[1] == b'"'))
                    || (matches!(w[0], b'&' | b'^') && matches!(w[1], b'"' | b'\''))
            })
    }

    // SystemVerilog macro stringification (`` `" ``, `` `\`" ``) and token
    // pasting (``` `` ```) make spacing in a macro body significant.
    fn verilog_unmodelled(src: &[u8]) -> bool {
        contains(src, b"`\"") || contains(src, b"``") || contains(src, b"`\\`\"")
    }

    // COBOL with `DECIMAL-POINT IS COMMA` writes `1,5` for one number, so a
    // comma there is not the separator this table reads it as.
    fn cobol_unmodelled(src: &[u8]) -> bool {
        let upper = src.to_ascii_uppercase();
        upper.windows(13).any(|w| w == b"DECIMAL-POINT")
    }

    // Robot Framework: a backslash escapes spaces and `#`, which moves cell
    // and comment boundaries in ways this table does not model.
    fn robot_unmodelled(src: &[u8]) -> bool {
        src.contains(&b'\\')
    }

    // Visual Basic: interpolated strings hold code with their own quotes,
    // curly quotes are also quote and comment characters, and XML literals
    // hold text where an apostrophe is not a comment.
    fn visual_basic_unmodelled(src: &[u8]) -> bool {
        let text = String::from_utf8_lossy(src);
        text.contains("$\"")
            || text.contains(['\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}'])
            || src.windows(2).any(|w| {
                w[0] == b'<' && (w[1].is_ascii_alphabetic() || matches!(w[1], b'?' | b'!' | b'/'))
            })
    }

    // PowerShell: a block comment holding another `<#`, whose nesting this
    // table does not model, curly quotes (PowerShell reads them as quotes),
    // braced variable names (`${a#b}` holds any byte), the stop-parsing token
    // `--%`, a here-string opener with text after it on its line, help
    // written as `#` comments (`# .SYNOPSIS`) and Authenticode signature
    // blocks, both read by tools line by line, are not modelled. Neither is
    // text that is not UTF-8, nor a carriage return without a line feed,
    // which PowerShell reads as a line end.
    fn powershell_unmodelled(src: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(src) else {
            return true;
        };
        if src.windows(2).any(|w| w[0] == b'\r' && w[1] != b'\n') || src.last() == Some(&b'\r') {
            return true;
        }
        if text.contains([
            '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}', '\u{201c}', '\u{201d}', '\u{201e}',
        ]) || text.contains("${")
            || text.contains("--%")
            || text.contains("# SIG # Begin signature block")
        {
            return true;
        }
        let mut rest = text;
        while let Some(open) = rest.find("<#") {
            let body = &rest[open + 2..];
            let close = body.find("#>").unwrap_or(body.len());
            if body[..close].contains("<#") {
                return true;
            }
            rest = &body[close..];
        }
        text.lines().any(|line| {
            let line = line.trim_start();
            line.strip_prefix('#').is_some_and(|rest| {
                let rest = rest.trim_start();
                rest.len() > 1 && rest.starts_with('.') && rest.as_bytes()[1].is_ascii_alphabetic()
            })
        }) || text.match_indices('@').any(|(i, _)| {
            matches!(src.get(i + 1), Some(b'"' | b'\''))
                && !src[i + 2..]
                    .iter()
                    .take_while(|&&b| b != b'\n')
                    .all(|&b| matches!(b, b' ' | b'\t' | b'\r'))
        })
    }

    // A PowerShell expandable string holding `$(`, whose subexpression may
    // hold quotes of its own, or a here-string whose closing line follows
    // a backtick.
    fn powershell_literal_unmodelled(text: &[u8]) -> bool {
        let expandable = text.starts_with(b"\"") || text.starts_with(b"@\"");
        (expandable && contains(text, b"$("))
            || (text.starts_with(b"@")
                && text.len() >= 4
                && text[..text.len() - 3].trim_ascii_end().ends_with(b"`"))
    }

    // `#Requires` and comment-based help in a block comment (`.SYNOPSIS`,
    // `.PARAMETER x`), which `Get-Help` shows.
    fn powershell_kept(comment: &[u8]) -> bool {
        let lower = comment.to_ascii_lowercase();
        let words = lower
            .strip_prefix(b"#")
            .unwrap_or(&lower)
            .trim_ascii_start();
        words.starts_with(b"requires")
            || (comment.starts_with(b"<#")
                && comment.split(|&b| b == b'\n').any(|line| {
                    let line = line.trim_ascii_start();
                    let line = line.strip_prefix(b"<#").unwrap_or(line).trim_ascii_start();
                    line.len() > 1 && line[0] == b'.' && line[1].is_ascii_alphabetic()
                }))
    }

    /// The verified table. Each entry lists every literal form, the escape
    /// rule, every comment form and whether it nests, as the language defines
    /// them; directives inside comments are kept by `super::tool_comment`.
    pub(crate) fn syntax(language: &str) -> Option<Syntax> {
        let base = Syntax {
            line: NONE,
            block: &[],
            nested_blocks: false,
            strings: &[],
            escape: Escape::Backslash,
            line_at_start: false,
            lines: false,
            directives: &[],
            indent: false,
            cells: false,
            not_brackets: b"",
            char_prefix: None,
            escaped_identifiers: false,
            word_extra: b"",
            unmodelled: never,
            hollerith: false,
            single_escape: false,
            spaced: false,
            marker_after_space: false,
            kept: never,
            literal_unmodelled: never,
        };
        Some(match language {
            // '...' only, backslash escapes; // and non-nesting /* */.
            "Apex" => Syntax {
                line: C,
                block: CB,
                strings: &[("'", "'", false)],
                ..base
            },
            // "..." and SystemVerilog """...""", backslash escapes; // and
            // /* */; `(* *)` is an attribute, not a comment; `\name` is an
            // escaped identifier ending at whitespace.
            "Verilog" | "SystemVerilog" => Syntax {
                line: C,
                block: CB,
                strings: &[("\"\"\"", "\"\"\"", true), ("\"", "\"", false)],
                escaped_identifiers: true,
                // A compiler directive (`define, `include) runs to its line end.
                directives: VERILOG_DIRECTIVES,
                unmodelled: verilog_unmodelled,
                ..base
            },
            // "..." and |...| (both backslash), #\x characters; ; and nesting
            // #| |#.
            "Common Lisp" => Syntax {
                line: &[";"],
                block: &[("#|", "|#")],
                nested_blocks: true,
                strings: &[("\"", "\"", true), ("|", "|", true)],
                char_prefix: Some("#\\"),
                not_brackets: b",",
                single_escape: true,
                word_extra: b"-*+/<>=!?%&:.~^",
                ..base
            },
            // '...' with doubled quotes and no backslash escape; //, { } and
            // (* *), which do not nest; {$ } and (*$ *) are directives.
            "Pascal" => Syntax {
                line: C,
                block: &[("{", "}"), ("(*", "*)")],
                strings: &[("'", "'", false)],
                escape: Escape::Doubled,
                unmodelled: pascal_unmodelled,
                ..base
            },
            // '...' and "..." with doubled quotes; ! comments (!$omp and
            // !DIR$ are directives). Fixed-form column-1 comments stay code.
            "Fortran" => Syntax {
                line: &["!"],
                strings: &[("'", "'", false), ("\"", "\"", false)],
                escape: Escape::Doubled,
                lines: true,
                unmodelled: fortran_unmodelled,
                ..base
            },
            // '...' and "..." with doubled quotes; *> comments. A column-7 *
            // or / line is a comment only in fixed format, and a free-format
            // file compiled with a flag gives no sign of which it is, so such
            // lines stay code. A literal continued onto the next line is
            // unclosed on its first line, so the file gets no keys.
            "COBOL" => Syntax {
                line: &["*>"],
                strings: &[("'", "'", false), ("\"", "\"", false)],
                escape: Escape::Doubled,
                lines: true,
                word_extra: b"-",
                unmodelled: cobol_unmodelled,
                ..base
            },
            // "..." with doubled quotes; ' comments (REM is left as code).
            "Visual Basic .NET" => Syntax {
                line: &["'"],
                strings: &[("\"", "\"", false)],
                escape: Escape::Doubled,
                lines: true,
                unmodelled: visual_basic_unmodelled,
                ..base
            },
            // """...""", '''...''', "..." and '...', backslash escapes (raw
            // r"..." strings too, as in Python); # comments; indentation is
            // structure.
            "GDScript" => Syntax {
                line: &["#"],
                strings: &[
                    ("\"\"\"", "\"\"\"", true),
                    ("'''", "'''", true),
                    ("\"", "\"", false),
                    ("'", "'", false),
                ],
                lines: true,
                indent: true,
                unmodelled: gdscript_unmodelled,
                ..base
            },
            // '...', "...", '''...''' and """...""", backslash escapes; // and
            // /* */ comments. GStrings with `$`, slashy and dollar-slashy
            // strings and `\u` escapes are not modelled (see
            // `groovy_unmodelled`).
            "Groovy" => Syntax {
                line: C,
                block: CB,
                strings: &[
                    ("\"\"\"", "\"\"\"", true),
                    ("'''", "'''", true),
                    ("\"", "\"", false),
                    ("'", "'", false),
                ],
                // A newline ends a Groovy statement (`return\n x` returns null).
                lines: true,
                unmodelled: groovy_unmodelled,
                ..base
            },
            // "..." and {"..."} text documents and '...' file references,
            // backslash escapes; // and nesting /* */ comments; indentation
            // is structure. Embedded `[...]` expressions and raw strings are
            // not modelled (see `dream_maker_unmodelled`).
            "DreamMaker" => Syntax {
                line: C,
                block: CB,
                nested_blocks: true,
                strings: &[("{\"", "\"}", true), ("\"", "\"", false), ("'", "'", false)],
                lines: true,
                indent: true,
                unmodelled: dream_maker_unmodelled,
                ..base
            },
            // '...' with doubled quotes and no escape; "..." with backtick
            // escapes and doubled quotes; here-strings @'...'@ and @"..."@,
            // whose closer opens a line; # and non-nesting <# #> comments,
            // starting only after whitespace; a backtick outside a literal
            // escapes the next byte (`` `# `` is no comment). Expressions in
            // strings, braced variable names and other constructs listed in
            // `powershell_unmodelled` are not modelled.
            "PowerShell" => Syntax {
                line: &["#"],
                block: &[("<#", "#>")],
                strings: &[
                    ("@\"", "\n\"@", true),
                    ("@'", "\n'@", true),
                    ("\"", "\"", true),
                    ("'", "'", true),
                ],
                escape: Escape::Backtick,
                lines: true,
                char_prefix: Some("`"),
                spaced: true,
                marker_after_space: true,
                kept: powershell_kept,
                unmodelled: powershell_unmodelled,
                literal_unmodelled: powershell_literal_unmodelled,
                ..base
            },
            // No literals; # starts a comment only at a cell start, and `\#`
            // is an escaped hash; cells are separated by two or more spaces.
            "Robot Framework" => Syntax {
                line: &["#"],
                line_at_start: true,
                lines: true,
                cells: true,
                unmodelled: robot_unmodelled,
                ..base
            },
            _ => return None,
        })
    }

    fn word(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
    }

    fn name_byte(syntax: &Syntax, b: u8) -> bool {
        word(b) || syntax.word_extra.contains(&b)
    }

    fn bracket(b: u8) -> bool {
        matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';')
    }

    // The end of a block comment whose body starts at `body`, or None when it
    // is never closed. Nested comments close only at their own depth.
    fn block_end(src: &[u8], body: usize, open: &str, close: &str, nested: bool) -> Option<usize> {
        let mut depth = 1;
        let mut j = body;
        while j < src.len() {
            if src[j..].starts_with(close.as_bytes()) {
                depth -= 1;
                j += close.len();
                if depth == 0 {
                    return Some(j);
                }
            } else if nested && src[j..].starts_with(open.as_bytes()) {
                depth += 1;
                j += open.len();
            } else {
                j += 1;
            }
        }
        None
    }

    // A literal's end, or None when it is never closed (or reaches a line
    // end that a single-line literal may not cross).
    fn literal_end(
        src: &[u8],
        body: usize,
        close: &str,
        multiline: bool,
        escape: Escape,
    ) -> Option<usize> {
        let close = close.as_bytes();
        let mut j = body;
        while j < src.len() {
            if src[j..].starts_with(close) {
                if matches!(escape, Escape::Doubled | Escape::Backtick)
                    && src[j + close.len()..].starts_with(close)
                {
                    j += 2 * close.len();
                    continue;
                }
                return Some(j + close.len());
            }
            if src[j] == b'\n' && !multiline {
                return None;
            }
            if (escape == Escape::Backslash && src[j] == b'\\')
                || (escape == Escape::Backtick && src[j] == b'`')
            {
                j += 1;
            }
            j += 1;
        }
        None
    }

    /// Byte ranges of the tokens, comments dropped, or None when the source
    /// cannot be read with certainty. A literal is one token, a run of
    /// operator characters is one token, and so is each bracket. A comment
    /// marker counts only where a token surely starts: at the start, after
    /// whitespace or after a bracket.
    pub(crate) fn tokens(syntax: &Syntax, src: &[u8]) -> Option<Vec<Range<usize>>> {
        let bracket = |b: u8| bracket(b) && !syntax.not_brackets.contains(&b);
        if (syntax.unmodelled)(src) {
            return None;
        }
        let sure = |at: usize| {
            if syntax.marker_after_space {
                // The whitespace must not be escaped: `` ` `` before a space,
                // a line feed, or a carriage return and line feed.
                let escaped = (at >= 2 && src[at - 2] == b'`')
                    || (at >= 3
                        && src[at - 1] == b'\n'
                        && src[at - 2] == b'\r'
                        && src[at - 3] == b'`');
                at == 0 || (src[at - 1].is_ascii_whitespace() && !escaped)
            } else {
                at == 0 || src[at - 1].is_ascii_whitespace() || bracket(src[at - 1])
            }
        };
        // A comment marker where the tokenizer cannot be sure a comment
        // starts (`1/* a // b */ + 2`) may hide code either way: no keys.
        let unsure = |at: usize| {
            !syntax.line_at_start
                && !sure(at)
                && (syntax
                    .line
                    .iter()
                    .any(|m| src[at..].starts_with(m.as_bytes()))
                    || syntax
                        .block
                        .iter()
                        .any(|(o, _)| src[at..].starts_with(o.as_bytes())))
        };
        let line_marker = |at: usize| {
            if !sure(at) {
                return None;
            }
            syntax
                .line
                .iter()
                .find(|m| src[at..].starts_with(m.as_bytes()))
        };
        let block_marker = |at: usize| {
            if !sure(at) {
                return None;
            }
            syntax
                .block
                .iter()
                .find(|(o, _)| src[at..].starts_with(o.as_bytes()))
        };
        let literal = |at: usize| {
            syntax
                .strings
                .iter()
                .find(|(o, _, _)| src[at..].starts_with(o.as_bytes()))
        };
        let mut out: Vec<Range<usize>> = Vec::new();
        let mut i = 0;
        let mut line_start = true;
        let mut cell_start = true;
        // The line holds a directive that runs to its line end.
        let mut directive_line = false;
        let mut line_begin = 0;
        // A run of newlines (blank lines included) is one token.
        let mut newline: Option<usize> = None;
        // Whitespace (or a dropped comment) since the last token.
        let mut space = false;
        let flush = |out: &mut Vec<Range<usize>>, newline: &mut Option<usize>, space: &mut bool| {
            if let Some(at) = newline.take() {
                out.push(at..at + 1);
                *space = false;
            }
        };
        // Whitespace between two tokens is kept as one empty separator token
        // only where removing it could merge or split tokens: between two
        // name bytes, two operator bytes, a name and one of the language's
        // extra name bytes (Lisp `* global*` against `*global*`, COBOL
        // `A - 1` against `A-1`), or a literal and a name or literal (Visual
        // Basic `"a"c`, doubled-quote `'a' 'b'`). Anywhere else, such as
        // `r = 1` against `r=1` or next to a bracket, it cannot change how
        // the source reads and leaves no trace.
        let separate = |out: &mut Vec<Range<usize>>, space: &mut bool, at: usize| {
            if !std::mem::take(space) {
                return;
            }
            let Some(prev) = out.last().filter(|t| !t.is_empty()) else {
                return;
            };
            if src[prev.clone()] == *b"\n" {
                return;
            }
            let name = |b: u8| name_byte(syntax, b) || matches!(b, b'#' | b'\\' | b'|');
            let extra = |b: u8| syntax.word_extra.contains(&b);
            let operator = |b: u8| !name(b) && !bracket(b) && !b.is_ascii_whitespace();
            let prev_literal = literal(prev.start).is_some();
            let next_literal = literal(at).is_some();
            let (last, next) = (src[prev.end - 1], src[at]);
            let keep = if syntax.spaced {
                true
            } else if prev_literal || next_literal {
                (prev_literal || name(last)) && (next_literal || name(next))
            } else {
                (name(last) && name(next))
                    || (operator(last) && operator(next))
                    || (name(last) && extra(next))
                    || (extra(last) && name(next))
            };
            if keep {
                out.push(at..at);
            }
        };
        while i < src.len() {
            let rest = &src[i..];
            let b = src[i];
            if b == b'\n' {
                let kept = syntax.lines || directive_line;
                if kept && !out.is_empty() && newline.is_none() {
                    newline = Some(i);
                }
                if !kept {
                    space = true;
                }
                directive_line =
                    directive_line && src[line_begin..i].trim_ascii_end().last() == Some(&b'\\');
                line_begin = i + 1;
                line_start = true;
                cell_start = true;
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                let run = rest
                    .iter()
                    .take_while(|c| **c == b' ' || **c == b'\t' || **c == b'\r')
                    .count()
                    .max(1);
                // Whitespace before a line end or a comment carries nothing.
                let at = i + run;
                let carries = src.get(at).is_some_and(|c| !matches!(c, b'\n' | b'\r'))
                    && line_marker(at).is_none()
                    && block_marker(at).is_none();
                let cell = syntax.cells && (run >= 2 || rest.starts_with(b"\t"));
                if cell {
                    cell_start = true;
                }
                if carries && ((line_start && syntax.indent) || cell) {
                    flush(&mut out, &mut newline, &mut space);
                    out.push(i..i + if cell { run.min(2) } else { run });
                    space = false;
                } else if !line_start || !syntax.lines {
                    space = true;
                }
                i += run;
                continue;
            }
            let at_start = line_start || cell_start;
            line_start = false;
            cell_start = false;
            if b == b'`' && !directive_line {
                let word = rest[1..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .count();
                directive_line = syntax
                    .directives
                    .iter()
                    .any(|d| d.as_bytes() == &rest[1..1 + word]);
            }
            if line_marker(i).is_some() && (!syntax.line_at_start || at_start) {
                let start = i;
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
                // A shebang or a directive is read by a tool, so it stays.
                let comment = &src[start..i];
                if (start == 0 && comment.starts_with(b"#!"))
                    || super::tool_comment(comment)
                    || (syntax.kept)(comment)
                {
                    flush(&mut out, &mut newline, &mut space);
                    separate(&mut out, &mut space, start);
                    out.push(start..i);
                } else {
                    space = true;
                }
                continue;
            }
            if let Some((open, close)) = block_marker(i) {
                let end = block_end(src, i + open.len(), open, close, syntax.nested_blocks)?;
                // PowerShell's `<#` reads as `#` to the tool-comment check.
                let leader = usize::from(*open == "<#");
                if super::tool_comment(&src[i + leader..end]) || (syntax.kept)(&src[i..end]) {
                    flush(&mut out, &mut newline, &mut space);
                    separate(&mut out, &mut space, i);
                    out.push(i..end);
                } else {
                    space = true;
                }
                i = end;
                continue;
            }
            if unsure(i) {
                return None;
            }
            flush(&mut out, &mut newline, &mut space);
            separate(&mut out, &mut space, i);
            if let Some(prefix) = syntax
                .char_prefix
                .filter(|p| rest.starts_with(p.as_bytes()))
            {
                // The prefix, the character, and a character name (#\Space).
                let mut end = (i + prefix.len() + 1).min(src.len());
                while end < src.len() && word(src[end]) {
                    end += 1;
                }
                out.push(i..end);
                i = end;
                continue;
            }
            if syntax.escaped_identifiers && b == b'\\' {
                let end = rest
                    .iter()
                    .position(|c| c.is_ascii_whitespace())
                    .map_or(src.len(), |p| i + p);
                out.push(i..end);
                i = end;
                continue;
            }
            if let Some((open, close, multiline)) = literal(i) {
                let escape = match (syntax.escape, *open) {
                    // PowerShell: a backtick is an ordinary byte in '...',
                    // and a here-string ends at its first closing line.
                    (Escape::Backtick, "'") => Escape::Doubled,
                    (Escape::Backtick, "@\"" | "@'") => Escape::Verbatim,
                    (escape, _) => escape,
                };
                let end = literal_end(src, i + open.len(), close, *multiline, escape)?;
                if (syntax.literal_unmodelled)(&src[i..end]) {
                    return None;
                }
                out.push(i..end);
                i = end;
                continue;
            }
            if syntax.cells {
                // A cell's text, single spaces included, is one token; two
                // spaces, a tab or a line end close it.
                let start = i;
                while i < src.len()
                    && !matches!(src[i], b'\n' | b'\t' | b'\r')
                    && !(src[i] == b' ' && src.get(i + 1).is_none_or(u8::is_ascii_whitespace))
                {
                    i += 1;
                }
                i = i.max(start + 1);
                out.push(start..i);
                continue;
            }
            let start = i;
            if syntax.hollerith && b.is_ascii_digit() && (i == 0 || !name_byte(syntax, src[i - 1]))
            {
                let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
                if matches!(src.get(i + digits), Some(b'H' | b'h')) {
                    // `nH` and the next n bytes form a Hollerith constant.
                    let n: usize = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
                    let end = (i + digits + 1).checked_add(n)?;
                    if end > src.len() || src[i + digits + 1..end].contains(&b'\n') {
                        return None;
                    }
                    out.push(i..end);
                    i = end;
                    continue;
                }
            }
            if syntax.single_escape && b == b'\\' || word(b) || syntax.word_extra.contains(&b) {
                // A name runs over its language's name bytes, so Lisp's
                // `foo-bar` is one token and `foo - bar` three.
                loop {
                    if syntax.single_escape && src.get(i) == Some(&b'\\') {
                        // The escaped byte, even a space, is part of the name.
                        i = (i + 2).min(src.len());
                    } else if i < src.len() && name_byte(syntax, src[i]) {
                        i += 1;
                    } else {
                        break;
                    }
                }
            } else if bracket(b) {
                i += 1;
            } else {
                while i < src.len()
                    && !word(src[i])
                    && !bracket(src[i])
                    && (i == start || !unsure(i))
                    && !src[i].is_ascii_whitespace()
                    && literal(i).is_none()
                    && syntax
                        .char_prefix
                        .is_none_or(|p| !src[i..].starts_with(p.as_bytes()))
                {
                    i += 1;
                }
                i = i.max(start + 1);
            }
            out.push(start..i);
        }
        Some(out)
    }

    /// Tokens of a fixed-form Fortran file, or None. Column 1 `C`, `c`, `*`
    /// or `!` makes a comment line (one whose text opens with `$` or a
    /// three-letter `XXX$` prefix, such as `C$OMP` or `CDIR$`, is a directive
    /// and stays); `D` debug lines stay whole; columns 1-5 hold a label;
    /// a column-6 character other than blank or `0` continues the previous
    /// line; the rest is read with doubled-quote literals, Hollerith
    /// constants and `!` comments. A tab or a non-ASCII byte (a byte order
    /// mark) in columns 1-6 is not modelled.
    pub(crate) fn fixed_form(src: &[u8]) -> Option<Vec<Range<usize>>> {
        let body = Syntax {
            line: &["!"],
            strings: &[("\'", "\'", false), ("\"", "\"", false)],
            escape: Escape::Doubled,
            hollerith: true,
            ..syntax("Pascal")?
        };
        let body = Syntax { block: &[], ..body };
        let mut out: Vec<Range<usize>> = Vec::new();
        let mut at = 0;
        let mut previous_end: Option<usize> = None;
        while at < src.len() {
            let end = src[at..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(src.len(), |p| at + p);
            let line = &src[at..end];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let next = (end + 1).min(src.len());
            // Columns are bytes only while they are ASCII: a tab, a byte
            // order mark or another multi-byte character there moves them.
            if line.iter().take(6).any(|&b| b == b'\t' || b >= 0x80) {
                return None;
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                at = next;
                continue;
            }
            let first = line[0];
            if matches!(first, b'C' | b'c' | b'*' | b'!') {
                let text = &line[1..];
                let directive = text.first() == Some(&b'$')
                    || (text.len() > 3
                        && text[..3].iter().all(u8::is_ascii_alphabetic)
                        && text[3] == b'$');
                if directive {
                    if let Some(p) = previous_end {
                        out.push(p..p + 1);
                    }
                    out.push(at..at + line.len());
                    previous_end = Some(end.min(src.len().saturating_sub(1)));
                }
                at = next;
                continue;
            }
            let continuation = line.len() > 5 && !matches!(line[5], b' ' | b'0');
            if !continuation {
                if let Some(p) = previous_end {
                    out.push(p..p + 1);
                }
            }
            if matches!(first, b'D' | b'd') {
                out.push(at..at + line.len());
            } else {
                let label = &line[..line.len().min(5)];
                let mut k = 0;
                while k < label.len() {
                    if label[k].is_ascii_whitespace() {
                        k += 1;
                        continue;
                    }
                    let start = k;
                    while k < label.len() && !label[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    out.push(at + start..at + k);
                }
                if continuation {
                    out.push(at + 5..at + 6);
                }
                if line.len() > 6 {
                    let offset = at + 6;
                    for t in tokens(&body, &line[6..])? {
                        out.push(offset + t.start..offset + t.end);
                    }
                }
            }
            previous_end = Some(end.min(src.len().saturating_sub(1)));
            at = next;
        }
        Some(out)
    }
}
