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
            // A tree with errors may have taken code for a comment.
            if root.has_error() {
                return None;
            }
            Some(tree_keys(root, language, src, entities, &ranges))
        }
        None => {
            // Fixed-form Fortran gives column 6 and column 1 meanings the
            // free-form table does not model, so it keeps the text comparison.
            let lower = path.to_ascii_lowercase();
            let fixed_form = language == "Fortran"
                && [".f", ".for", ".ftn", ".f77", ".fpp"]
                    .iter()
                    .any(|ext| lower.ends_with(ext));
            if fixed_form {
                return None;
            }
            lexical::syntax(language)
                .and_then(|syntax| lexical_keys(&syntax, src, entities, &ranges))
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
    if (start == 0 && text.starts_with(b"#!")) || tool_comment(text) {
        return true;
    }
    // An inner doc comment (`//!`, `/*!`) documents its enclosing module or
    // crate; it belongs to no declaration's decorations, so it stays in the
    // keys of whatever contains it, the module key at least.
    if language == "Rust" && (text.starts_with(b"//!") || text.starts_with(b"/*!")) {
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

// Comment openers, longest first, for finding what follows the leader.
const COMMENT_LEADERS: &[&str] = &[
    "<!--", "///", "//!", "/**", "/*!", "/*+", "--+", "//", "/*", "*>", "--", "(*", "{-", "#|",
    "#=", "#", ";", "%", "'", "!", "{",
];

// Colon-less words that tell a tool what to do, matched case-insensitively
// against the first word up to any punctuation (`NOLINT(...)`, `noqa`).
const TOOL_WORDS: &[&str] = &[
    "noqa",
    "nolint",
    "nolintnextline",
    "nolintbegin",
    "nolintend",
    "nosec",
    "nocover",
    "eslint",
    "eslint-disable",
    "eslint-disable-line",
    "eslint-disable-next-line",
    "eslint-enable",
    "eslint-env",
    "jshint",
    "jscs",
    "jslint",
    "tslint",
    "prettier-ignore",
    "istanbul",
    "c8",
    "rustfmt",
    "clang-format",
    "noinspection",
    "shellcheck",
    "sourcemappingurl",
    "rubocop",
    "pylint",
    "mypy",
    "pyright",
    "flake8",
    "yapf",
    "isort",
    "pytype",
    "ruff",
    "swiftlint",
    "ktlint",
    "detekt",
    "phpcs",
    "codecov",
    "lcov_excl_line",
    "lcov_excl_start",
    "lcov_excl_stop",
    "gcovr",
    "nocheck",
    "global",
    "globals",
    "exported",
    "nosonar",
    "resharper",
    "lgtm",
    "codeql",
    "coverity",
    "nosemgrep",
    "semgrep",
    "cspell",
    "jsx",
    "jsximportsource",
    "flow",
];

// Families of tool words matched by prefix (`eslint-disable-line`,
// `ktlint-disable`, `deno-lint-ignore`, `biome-ignore`).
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
    "sonar",
    "nosonar",
    "phpstan",
    "psalm",
    "phpcs",
    "clang-",
    "markdownlint",
    "prettier-",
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
            if is_comment(ty) {
                // A comment a tool reads is kept whole: its own children
                // (Rust's doc_comment) are comment-typed too.
                if directive(n.text(self.src), start, self.src, self.language) {
                    let text = &self.src[start.max(window.start)..end.min(window.end)];
                    self.token(text.trim_ascii());
                }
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
) -> Option<Change> {
    let tokens = lexical::tokens(syntax, src)?;
    let join = |selected: &mut dyn Iterator<Item = &[u8]>| {
        let mut out = Vec::new();
        for t in selected {
            if t.is_empty() {
                // A separator token: whitespace between two tokens.
                out.push(3);
            } else {
                out.extend_from_slice(t);
            }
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
        let signature = match lexical::tokens(syntax, entity.signature.as_bytes()) {
            Some(tokens) => join(
                &mut tokens
                    .iter()
                    .map(|t| &entity.signature.as_bytes()[t.clone()]),
            ),
            // A signature cut through a literal: compare it as written.
            None => hash(&entity.signature),
        };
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
/// input it cannot read with certainty (an unclosed literal or comment, a
/// construct listed as ambiguous), gets no keys, so the diff compares that
/// file as it always did.
pub(crate) mod lexical {
    use std::ops::Range;

    #[derive(Clone, Copy, PartialEq)]
    pub(crate) enum Escape {
        /// `\` escapes the next byte.
        Backslash,
        /// A doubled closing quote stands for one; `\` is an ordinary byte.
        Doubled,
    }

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
        /// Leading indentation is structure.
        pub indent: bool,
        /// Two or more spaces separate cells.
        pub cells: bool,
        /// Fixed-form column-7 comment lines (COBOL, unless free format).
        pub column7: bool,
        /// A character literal prefix: it and the next byte are one token
        /// (Common Lisp `#\;`, `#\"`).
        pub char_prefix: Option<&'static str>,
        /// `\` starts an escaped identifier that runs to whitespace (Verilog).
        pub escaped_identifiers: bool,
        /// Bytes that are part of a name, beyond letters, digits, `_` and `$`
        /// (`foo-bar` is one Lisp symbol and one COBOL name).
        pub word_extra: &'static [u8],
        /// Source this table cannot read with certainty; such a file gets no
        /// keys.
        pub ambiguous: fn(&[u8]) -> bool,
    }

    const NONE: &[&str] = &[];
    const C: &[&str] = &["//"];
    const CB: &[(&str, &str)] = &[("/*", "*/")];

    fn never(_: &[u8]) -> bool {
        false
    }

    // Robot Framework: a backslash escapes spaces and `#`, which moves cell
    // and comment boundaries in ways this table does not model.
    fn robot_ambiguous(src: &[u8]) -> bool {
        src.contains(&b'\\')
    }

    // Visual Basic: interpolated strings hold code with their own quotes,
    // curly quotes are also quote and comment characters, and XML literals
    // hold text where an apostrophe is not a comment.
    fn visual_basic_ambiguous(src: &[u8]) -> bool {
        let text = String::from_utf8_lossy(src);
        text.contains("$\"")
            || text.contains(['\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}'])
            || src.windows(2).any(|w| {
                w[0] == b'<' && (w[1].is_ascii_alphabetic() || matches!(w[1], b'?' | b'!' | b'/'))
            })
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
            indent: false,
            cells: false,
            column7: false,
            char_prefix: None,
            escaped_identifiers: false,
            word_extra: b"",
            ambiguous: never,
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
                ..base
            },
            // '...' and "..." with doubled quotes; ! comments (!$omp and
            // !DIR$ are directives). Fixed-form column-1 comments stay code.
            "Fortran" => Syntax {
                line: &["!"],
                strings: &[("'", "'", false), ("\"", "\"", false)],
                escape: Escape::Doubled,
                lines: true,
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
                ..base
            },
            // "..." with doubled quotes; ' comments (REM is left as code).
            "Visual Basic .NET" => Syntax {
                line: &["'"],
                strings: &[("\"", "\"", false)],
                escape: Escape::Doubled,
                lines: true,
                ambiguous: visual_basic_ambiguous,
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
                ..base
            },
            // No literals; # starts a comment only at a cell start, and `\#`
            // is an escaped hash; cells are separated by two or more spaces.
            "Robot Framework" => Syntax {
                line: &["#"],
                line_at_start: true,
                lines: true,
                cells: true,
                ambiguous: robot_ambiguous,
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

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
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

    // The end of a literal whose body starts at `body`, or None when it is
    // never closed (or breaks at a line end it may not span).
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
                if escape == Escape::Doubled && src[j + close.len()..].starts_with(close) {
                    j += 2 * close.len();
                    continue;
                }
                return Some(j + close.len());
            }
            if src[j] == b'\n' && !multiline {
                return None;
            }
            if escape == Escape::Backslash && src[j] == b'\\' {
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
        if (syntax.ambiguous)(src) {
            return None;
        }
        let column7 = syntax.column7 && {
            let upper = src.to_ascii_uppercase();
            !(find(&upper, b">>SOURCE").is_some() && find(&upper, b"FREE").is_some())
        };
        let sure = |at: usize| at == 0 || src[at - 1].is_ascii_whitespace() || bracket(src[at - 1]);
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
            let keep = if prev_literal || next_literal {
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
                if syntax.lines && !out.is_empty() && newline.is_none() {
                    newline = Some(i);
                }
                if !syntax.lines {
                    space = true;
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
            if column7 && line_start {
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
            if line_marker(i).is_some() && (!syntax.line_at_start || at_start) {
                let start = i;
                while i < src.len() && src[i] != b'\n' {
                    i += 1;
                }
                // A shebang or a directive is read by a tool, so it stays.
                let comment = &src[start..i];
                if (start == 0 && comment.starts_with(b"#!")) || super::tool_comment(comment) {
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
                if super::tool_comment(&src[i..end]) {
                    flush(&mut out, &mut newline, &mut space);
                    separate(&mut out, &mut space, i);
                    out.push(i..end);
                } else {
                    space = true;
                }
                i = end;
                continue;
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
                let end = literal_end(src, i + open.len(), close, *multiline, syntax.escape)?;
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
            if word(b) || syntax.word_extra.contains(&b) {
                // A name runs over its language's name bytes, so Lisp's
                // `foo-bar` is one token and `foo - bar` three.
                while i < src.len() && name_byte(syntax, src[i]) {
                    i += 1;
                }
            } else if bracket(b) {
                i += 1;
            } else {
                while i < src.len()
                    && !word(src[i])
                    && !bracket(src[i])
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
}
