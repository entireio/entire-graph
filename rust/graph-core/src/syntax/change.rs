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

// Close markers are byte 1, so the placeholder uses byte 2.
const NESTED: &str = "\u{2}";

fn tree_grammar(language: &str, path: &str, src: &[u8]) -> Option<*const c_void> {
    unsafe {
        Some(match language {
            "C" => tree_sitter_c(),
            "C++" => tree_sitter_cpp(),
            "Solidity" => tree_sitter_solidity::LANGUAGE.into_raw()().cast(),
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

/// Keys for one parsed file, aligned with `entities`. `None` means the file
/// could not be keyed, and the host falls back to its text comparison.
pub(crate) fn keys(path: &str, language: &str, src: &[u8], entities: &[Entity]) -> Option<Change> {
    let mut starts = Vec::new();
    let ranges: Vec<Range<usize>> = entities.iter().map(|e| span(e, src, &mut starts)).collect();
    match tree_grammar(language, path, src) {
        Some(grammar) => {
            let mut parser = Parser::new(grammar);
            let tree = parser.parse(src)?;
            let root = unsafe { ts_tree_root_node(tree.0) };
            Some(tree_keys(root, language, src, entities, &ranges))
        }
        None => {
            lexical::syntax(language).map(|syntax| lexical_keys(&syntax, src, entities, &ranges))
        }
    }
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
fn comments_in(node: Node, src: &[u8], language: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if is_comment(n.ty()) {
            if !directive(n.text(src), n.start(), src, language) {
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

// Comments that tools read: they change what is built or how, so they stay
// in every key. A shebang, Go build constraints and cgo directives, the cgo
// preamble (the comment right before `import "C"`), TypeScript triple-slash
// references and checker pragmas, Flow and JSX pragmas, and Python encoding
// declarations.
fn directive(text: &[u8], start: usize, src: &[u8], language: &str) -> bool {
    if start == 0 && text.starts_with(b"#!") {
        return true;
    }
    let has = |prefixes: &[&str]| prefixes.iter().any(|p| text.starts_with(p.as_bytes()));
    match language {
        "Go" => {
            has(&["//go:", "// +build", "//line ", "//export ", "//extern "])
                || cgo_preamble(start + text.len(), src)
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
        "Python" => {
            src[..start].iter().filter(|&&b| b == b'\n').count() < 2
                && text.windows(6).any(|w| w == b"coding")
        }
        _ => false,
    }
}

// Whether only whitespace and comments separate `end` from `import "C"`.
fn cgo_preamble(end: usize, src: &[u8]) -> bool {
    let mut rest = &src[end.min(src.len())..];
    loop {
        rest = rest.trim_ascii_start();
        if rest.starts_with(b"//") {
            let line = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            rest = &rest[line..];
        } else if rest.starts_with(b"/*") {
            match rest.windows(2).position(|w| w == b"*/") {
                Some(close) => rest = &rest[close + 2..],
                None => return false,
            }
        } else {
            return rest.starts_with(b"import \"C\"") || rest.starts_with(b"import \"C\"\n");
        }
    }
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
    // Skipped without a trace: decorations and comments.
    skip: Vec<Range<usize>>,
    // Replaced by one placeholder each: nested declarations.
    nested: Vec<Range<usize>>,
    out: Vec<u8>,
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
        let src = self.src;
        for piece in src[range].split(|b| b.is_ascii_whitespace()) {
            self.token(piece);
        }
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
            if (is_comment(ty) && !directive(n.text(self.src), start, self.src, self.language))
                || self.skip.iter().any(|r| r.start <= start && end <= r.end)
            {
                continue;
            }
            if let Some(i) = self
                .nested
                .iter()
                .position(|r| r.start <= start && end <= r.end)
            {
                if !placed[i] {
                    placed[i] = true;
                    self.token(NESTED.as_bytes());
                }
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
        if is_decoration(n.ty(), language) {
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
// declaration `i`. Of two declarations with the same span, such as a file's
// document entity and the one root element it holds, the later one is the
// inner one, so exactly one of them carries the content.
fn contains(
    outer: &Range<usize>,
    extent: &Range<usize>,
    i: usize,
    j: usize,
    span: &Range<usize>,
) -> bool {
    outer.start <= extent.start && extent.end <= outer.end && (span != outer || j > i)
}

fn tree_keys(
    root: Node,
    language: &str,
    src: &[u8],
    entities: &[Entity],
    ranges: &[Range<usize>],
) -> Change {
    let mut walk = Walk {
        src,
        language,
        skip: Vec::new(),
        nested: Vec::new(),
        out: Vec::new(),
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
                return Shape {
                    header: None,
                    decorations: Vec::new(),
                    extent: range.clone(),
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
                    signature_end(src, range, &entity.signature, &[])
                        .or_else(|| {
                            let comments = comments_in(outer, src, language);
                            signature_end(src, range, &entity.signature, &comments)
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
        walk.nested = starting_within(&order, range)
            .filter(|&j| j != i && contains(range, &shapes[j].extent, i, j, &ranges[j]))
            .map(|j| shapes[j].extent.clone())
            .collect();
        walk.skip = shape.decorations.clone();
        for decoration in &shape.decorations {
            walk.gap_free(root, decoration);
        }
        let decoration = walk.take();
        let signature = match &shape.header {
            Some(header) => {
                walk.node(root, header);
                walk.take()
            }
            // No declaration node, or a signature that spells no source:
            // keep the parser's own signature.
            None => hash(&entity.signature),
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
) -> Change {
    let tokens = lexical::tokens(syntax, src);
    let join = |selected: &mut dyn Iterator<Item = &[u8]>| {
        let mut out = Vec::new();
        for t in selected {
            out.extend_from_slice(t);
            out.push(0);
        }
        hash(&String::from_utf8_lossy(&out))
    };
    let module = join(&mut tokens.iter().map(|t| &src[t.clone()]));
    let order = by_start(ranges.iter().map(|r| r.start));
    let mut keys = Vec::with_capacity(entities.len());
    for (i, (entity, range)) in entities.iter().zip(ranges).enumerate() {
        let nested: Vec<&Range<usize>> = starting_within(&order, range)
            .filter(|&j| j != i && contains(range, &ranges[j], i, j, &ranges[j]))
            .map(|j| &ranges[j])
            .collect();
        let mut placed = vec![false; nested.len()];
        let mut selected: Vec<&[u8]> = Vec::new();
        // Tokens are in source order, so the declaration's run is one slice.
        let first = tokens.partition_point(|t| t.start < range.start);
        for t in tokens[first..]
            .iter()
            .take_while(|t| t.start < range.end)
            .filter(|t| t.end <= range.end)
        {
            match nested
                .iter()
                .position(|r| r.start <= t.start && t.end <= r.end)
            {
                Some(n) if !placed[n] => {
                    placed[n] = true;
                    selected.push(NESTED.as_bytes());
                }
                Some(_) => {}
                None => selected.push(&src[t.clone()]),
            }
        }
        let body = join(&mut selected.into_iter());
        let signature_tokens = lexical::tokens(syntax, entity.signature.as_bytes());
        let signature = join(
            &mut signature_tokens
                .iter()
                .map(|t| &entity.signature.as_bytes()[t.clone()]),
        );
        keys.push(Keys {
            signature,
            body,
            decoration: String::new(),
        });
    }
    Change {
        module,
        entities: keys,
    }
}

/// A comment- and string-aware tokenizer for semantic languages that the diff
/// cannot hand to a Tree-sitter grammar.
pub(crate) mod lexical {
    use std::ops::Range;

    #[derive(Default)]
    pub(crate) struct Syntax {
        pub line: &'static [&'static str],
        pub block: &'static [(&'static str, &'static str)],
        pub strings: &'static [&'static str],
        /// A line comment marker counts only at a line or cell start.
        pub line_at_start: bool,
        /// Newlines separate statements.
        pub lines: bool,
        /// Leading indentation is structure.
        pub indent: bool,
        /// Two or more spaces separate cells.
        pub cells: bool,
        /// Fixed-form column-7 comment lines (COBOL).
        pub column7: bool,
        /// Comment markers that count only inside the file's script regions,
        /// so `//` in markup text (a URL, say) stays content.
        pub script_line: &'static [&'static str],
        pub script_block: &'static [(&'static str, &'static str)],
        pub regions: Option<fn(&[u8]) -> Vec<Range<usize>>>,
        /// A comment that opens with one of these is a directive and stays
        /// a token (PowerShell `#Requires`, Pascal `{$IFDEF}`).
        pub directives: &'static [&'static str],
        /// Literals with distinct open and close delimiters, kept byte for
        /// byte like `strings` (Groovy `$/.../$`).
        pub delimited: &'static [(&'static str, &'static str)],
        /// Spans where nothing is a comment, such as Markdown code.
        pub literal_regions: Option<fn(&[u8]) -> Vec<Range<usize>>>,
        /// Block comments nest (Common Lisp `#| #| |# |#`).
        pub nested_blocks: bool,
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

    // Markdown code: fenced blocks (``` or ~~~ lines) and inline code spans
    // (a backtick run closed by an equal run on the same line).
    fn markdown_code(src: &[u8]) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut fence: Option<(usize, &[u8])> = None;
        let mut at = 0;
        while at < src.len() {
            let end = src[at..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(src.len(), |p| at + p);
            let line = &src[at..end];
            let trimmed = line.trim_ascii_start();
            let marker: &[u8] = if trimmed.starts_with(b"```") {
                b"```"
            } else if trimmed.starts_with(b"~~~") {
                b"~~~"
            } else {
                b""
            };
            match fence {
                Some((start, open)) if marker == open => {
                    out.push(start..end);
                    fence = None;
                }
                Some(_) => {}
                None if !marker.is_empty() => fence = Some((at, marker)),
                None => {
                    let mut i = 0;
                    while i < line.len() {
                        if line[i] != b'`' {
                            i += 1;
                            continue;
                        }
                        let run = line[i..].iter().take_while(|&&b| b == b'`').count();
                        let ticks = &line[i..i + run];
                        let close = (i + run..line.len().saturating_sub(run - 1)).find(|&j| {
                            &line[j..j + run] == ticks && line.get(j + run) != Some(&b'`')
                        });
                        match close {
                            Some(j) => {
                                out.push(at + i..at + j + run);
                                i = j + run;
                            }
                            None => i += run,
                        }
                    }
                }
            }
            at = end + 1;
        }
        if let Some((start, _)) = fence {
            out.push(start..src.len());
        }
        out
    }

    // The bodies of `<script>` elements.
    fn script_elements(src: &[u8]) -> Vec<Range<usize>> {
        let lower = src.to_ascii_lowercase();
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(open) = find(&lower[at..], b"<script").map(|p| at + p) {
            let Some(body) = find(&lower[open..], b">").map(|p| open + p + 1) else {
                break;
            };
            let end = find(&lower[body..], b"</script").map_or(src.len(), |p| body + p);
            out.push(body..end);
            at = end;
        }
        out
    }

    // Astro: the leading `---` frontmatter fence plus `<script>` elements.
    fn astro_regions(src: &[u8]) -> Vec<Range<usize>> {
        let mut out = script_elements(src);
        let trimmed = src.len() - src.trim_ascii_start().len();
        if src[trimmed..].starts_with(b"---") {
            let body = trimmed + 3;
            let end = find(&src[body..], b"\n---").map_or(src.len(), |p| body + p);
            out.push(body..end);
        }
        out
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    pub(crate) fn syntax(language: &str) -> Option<Syntax> {
        const C: &[&str] = &["//"];
        const CB: &[(&str, &str)] = &[("/*", "*/")];
        const HTML: &[(&str, &str)] = &[("<!--", "-->")];
        const Q: &[&str] = &["\"", "'"];
        Some(match language {
            "Apex" => Syntax {
                line: C,
                block: CB,
                strings: &["'"],
                ..Default::default()
            },
            "Groovy" => Syntax {
                line: C,
                block: CB,
                strings: &["\"\"\"", "'''", "\"", "'"],
                delimited: &[("$/", "/$")],
                ..Default::default()
            },
            "Verilog" | "SystemVerilog" => Syntax {
                line: C,
                block: CB,
                strings: &["\""],
                ..Default::default()
            },
            "DreamMaker" => Syntax {
                line: C,
                block: CB,
                strings: Q,
                delimited: &[("{\"", "\"}")],
                indent: true,
                lines: true,
                ..Default::default()
            },
            "PowerShell" => Syntax {
                line: &["#"],
                block: &[("<#", "#>")],
                strings: Q,
                directives: &["#requires", "#Requires", "#REQUIRES"],
                ..Default::default()
            },
            "GDScript" => Syntax {
                line: &["#"],
                strings: &["\"\"\"", "\'\'\'", "\"", "'"],
                lines: true,
                indent: true,
                ..Default::default()
            },
            "Common Lisp" => Syntax {
                line: &[";"],
                block: &[("#|", "|#")],
                strings: &["\""],
                nested_blocks: true,
                ..Default::default()
            },
            "Pascal" => Syntax {
                line: C,
                block: &[("(*", "*)"), ("{", "}")],
                strings: &["'"],
                directives: &["{$", "(*$"],
                ..Default::default()
            },
            "Fortran" => Syntax {
                line: &["!"],
                strings: Q,
                lines: true,
                ..Default::default()
            },
            "COBOL" => Syntax {
                line: &["*>"],
                strings: Q,
                lines: true,
                column7: true,
                ..Default::default()
            },
            "Visual Basic .NET" => Syntax {
                line: &["'"],
                strings: &["\""],
                lines: true,
                ..Default::default()
            },
            "Robot Framework" => Syntax {
                line: &["#"],
                line_at_start: true,
                lines: true,
                cells: true,
                ..Default::default()
            },
            "Markdown" => Syntax {
                block: HTML,
                literal_regions: Some(markdown_code),
                ..Default::default()
            },
            "MSBuild Project" | "XAML" => Syntax {
                block: HTML,
                strings: Q,
                delimited: &[("<![CDATA[", "]]>")],
                ..Default::default()
            },
            "Liquid" => Syntax {
                block: &[
                    ("{% comment %}", "{% endcomment %}"),
                    ("{% #", "%}"),
                    ("<!--", "-->"),
                ],
                strings: Q,
                ..Default::default()
            },
            "Blade" => Syntax {
                block: &[("{{--", "--}}"), ("<!--", "-->")],
                strings: Q,
                ..Default::default()
            },
            // Razor mixes C# into markup without a cheap boundary, so only its
            // own and HTML comments are dropped; a C# `//` comment counts.
            "Razor" => Syntax {
                block: &[("@*", "*@"), ("<!--", "-->")],
                strings: &["\""],
                ..Default::default()
            },
            "Vue" | "Svelte" | "Astro" => Syntax {
                block: HTML,
                script_line: C,
                script_block: CB,
                regions: Some(if language == "Astro" {
                    astro_regions
                } else {
                    script_elements
                }),
                strings: &["`", "\"", "'"],
                ..Default::default()
            },
            _ => return None,
        })
    }

    fn word(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
    }

    fn bracket(b: u8) -> bool {
        matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b';')
    }

    /// Byte ranges of the tokens, comments dropped. A string is one token,
    /// a run of operator characters is one token, and so is each bracket.
    pub(crate) fn tokens(syntax: &Syntax, src: &[u8]) -> Vec<Range<usize>> {
        let regions = syntax.regions.map_or_else(Vec::new, |find| find(src));
        let in_script = |at: usize| regions.iter().any(|r| r.contains(&at));
        let literals = syntax
            .literal_regions
            .map_or_else(Vec::new, |find| find(src));
        // A marker is a comment only where the tokenizer is sure a token
        // starts: at the start, after whitespace or after a bracket, and
        // outside a literal region. Anywhere else (`#\;` in Lisp, `://` in
        // a literal the table does not model) the bytes count as code, so an
        // edit there is reported rather than hidden.
        let sure = |at: usize| {
            (at == 0 || src[at - 1].is_ascii_whitespace() || bracket(src[at - 1]))
                && !literals.iter().any(|r| r.contains(&at))
        };
        let line_marker = |at: usize| {
            let rest = &src[at..];
            sure(at)
                && syntax
                    .line
                    .iter()
                    .chain(if in_script(at) {
                        syntax.script_line
                    } else {
                        &[]
                    })
                    .any(|m| rest.starts_with(m.as_bytes()))
        };
        let block_marker = |at: usize| {
            let rest = &src[at..];
            if !sure(at) {
                return None;
            }
            syntax
                .block
                .iter()
                .chain(if in_script(at) {
                    syntax.script_block
                } else {
                    &[]
                })
                .find(|(o, _)| rest.starts_with(o.as_bytes()))
                .copied()
                // An unclosed comment is not one the tokenizer can be sure of.
                .filter(|(o, c)| block_end(src, at + o.len(), o, c, syntax.nested_blocks).is_some())
        };
        let mut out = Vec::new();
        let mut i = 0;
        let mut line_start = true;
        let mut cell_start = true;
        // A run of newlines (blank lines included) is one token.
        let mut newline: Option<usize> = None;
        while i < src.len() {
            let rest = &src[i..];
            let b = src[i];
            if b == b'\n' {
                if syntax.lines && !out.is_empty() && newline.is_none() {
                    newline = Some(i);
                }
                line_start = true;
                cell_start = true;
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                let run = rest
                    .iter()
                    .take_while(|c| **c == b' ' || **c == b'\t' || **c == b'\r')
                    .count();
                // Whitespace before a line end or a comment carries nothing.
                let at = i + run;
                let carries = src.get(at).is_some_and(|c| !matches!(c, b'\n' | b'\r'))
                    && !line_marker(at)
                    && block_marker(at).is_none();
                let cell = syntax.cells && (run >= 2 || rest.starts_with(b"\t"));
                if cell {
                    cell_start = true;
                }
                if carries && ((line_start && syntax.indent) || cell) {
                    if let Some(at) = newline.take() {
                        out.push(at..at + 1);
                    }
                    out.push(i..i + if cell { run.min(2) } else { run });
                }
                i += run.max(1);
                continue;
            }
            if syntax.column7 && line_start {
                let col = src[..i].iter().rev().take_while(|c| **c != b'\n').count();
                if col == 6 && matches!(b, b'*' | b'/') {
                    while i < src.len() && src[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
            }
            let at_start = line_start || cell_start;
            line_start = false;
            cell_start = false;
            if line_marker(i) && (!syntax.line_at_start || at_start) {
                let start = i;
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
                // A shebang or a directive is read by a tool, so it stays.
                let comment = &src[start..i];
                if (start == 0 && comment.starts_with(b"#!"))
                    || syntax
                        .directives
                        .iter()
                        .any(|d| comment.starts_with(d.as_bytes()))
                {
                    out.push(start..i);
                }
                continue;
            }
            if let Some((open, close)) = block_marker(i) {
                let end = block_end(src, i + open.len(), open, close, syntax.nested_blocks)
                    .unwrap_or(src.len());
                if syntax
                    .directives
                    .iter()
                    .any(|d| src[i..end].starts_with(d.as_bytes()))
                {
                    if let Some(at) = newline.take() {
                        out.push(at..at + 1);
                    }
                    out.push(i..end);
                }
                i = end;
                continue;
            }
            if let Some(at) = newline.take() {
                out.push(at..at + 1);
            }
            if let Some((open, close)) = syntax
                .delimited
                .iter()
                .find(|(o, _)| rest.starts_with(o.as_bytes()))
            {
                let body = i + open.len();
                let end = find(&src[body..], close.as_bytes())
                    .map_or(src.len(), |p| body + p + close.len());
                out.push(i..end);
                i = end;
                continue;
            }
            if let Some(q) = syntax
                .strings
                .iter()
                .find(|q| rest.starts_with(q.as_bytes()))
            {
                let multiline = q.len() == 3 || *q == "`";
                let mut j = i + q.len();
                while j < src.len() && !src[j..].starts_with(q.as_bytes()) {
                    if src[j] == b'\n' && !multiline {
                        break;
                    }
                    if src[j] == b'\\' && j + 1 < src.len() {
                        j += 1;
                    }
                    j += 1;
                }
                let end = if src[j.min(src.len())..].starts_with(q.as_bytes()) {
                    j + q.len()
                } else {
                    j
                };
                out.push(i..end.min(src.len()));
                i = end.max(i + 1);
                continue;
            }
            let start = i;
            if word(b) {
                while i < src.len() && word(src[i]) {
                    i += 1;
                }
            } else if bracket(b) {
                i += 1;
            } else {
                while i < src.len()
                    && !word(src[i])
                    && !bracket(src[i])
                    && !src[i].is_ascii_whitespace()
                    && !syntax
                        .delimited
                        .iter()
                        .any(|(o, _)| src[i..].starts_with(o.as_bytes()))
                    && !syntax
                        .strings
                        .iter()
                        .any(|q| src[i..].starts_with(q.as_bytes()))
                    && !line_marker(i)
                    && block_marker(i).is_none()
                {
                    i += 1;
                }
                i = i.max(start + 1);
            }
            out.push(start..i);
        }
        out
    }
}
