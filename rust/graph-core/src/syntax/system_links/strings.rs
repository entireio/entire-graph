//! String literals of a file that begin like a SQL statement, with the parts
//! the source leaves open marked and with what the string is used for.
use super::statement::HOLE;
use super::*;

/// What the code around a string says it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Use {
    Unknown,
    /// Handed to a query call, or named after SQL.
    Query,
    /// Handed to a call named after a verb, such as `update`.
    Verb,
    /// A query over mapped classes (JPQL, HQL), whose names are no tables.
    Entity,
    /// A message, a label, documentation or an expected text.
    Prose,
}

pub(super) struct Literal {
    pub text: String,
    /// The source offset of each byte of `text`.
    offsets: Vec<u32>,
    pub used: Use,
}

impl Literal {
    pub(super) fn source_offset(&self, at: usize) -> usize {
        self.offsets.get(at).map_or(0, |&o| o as usize)
    }
}

const VERBS: [&[u8]; 11] = [
    b"create",
    b"select",
    b"insert",
    b"update",
    b"delete",
    b"with",
    b"merge",
    b"replace",
    b"truncate",
    b"explain",
    b"begin",
];

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn verb_at(src: &[u8], at: usize) -> bool {
    VERBS.iter().any(|v| {
        src.get(at..at + v.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(v))
            && !src.get(at + v.len()).copied().is_some_and(word)
    })
}

/// Whether some string of the file can begin a statement: a verb that
/// follows a quote, a comment or the opening line of a heredoc. Read from the
/// bytes, so a file without one is never parsed again.
pub(super) fn mentions(src: &[u8]) -> bool {
    let mut previous = 0u8;
    let mut heredoc = false;
    let mut line = 0;
    // Only spaces so far on this line.
    let mut blank = true;
    for (i, &b) in src.iter().enumerate() {
        if b == b'\n' {
            heredoc = src[line..i].windows(2).any(|w| w == b"<<" || w == b"--");
            line = i + 1;
            blank = true;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        if (matches!(previous, b'"' | b'\'' | b'`' | b'(' | b'/')
            || heredoc && blank
            // An escaped line break before the statement.
            || previous == b'\\'
            || i > 1 && src[i - 2] == b'\\')
            && b.is_ascii_alphabetic()
            && verb_at(src, i)
        {
            return true;
        }
        previous = b;
        blank = false;
    }
    false
}

/// Whether the text begins with a statement verb, past SQL comments.
fn begins(text: &[u8]) -> bool {
    let mut i = 0;
    loop {
        let Some(rest) = text.get(i..) else {
            return false;
        };
        match rest.first() {
            Some(b) if b.is_ascii_whitespace() || *b == b'(' => i += 1,
            Some(b'-') if rest.starts_with(b"--") => {
                let Some(end) = rest.iter().position(|&b| b == b'\n') else {
                    return false;
                };
                i += end;
            }
            Some(b'/') if rest.starts_with(b"/*") => {
                let Some(end) = rest[2..].windows(2).position(|w| w == b"*/") else {
                    return false;
                };
                i += end + 4;
            }
            _ => return verb_at(text, i),
        }
    }
}

#[derive(Default)]
struct Text {
    bytes: Vec<u8>,
    offsets: Vec<u32>,
}

impl Text {
    fn push(&mut self, byte: u8, at: usize) {
        self.bytes.push(byte);
        self.offsets.push(at as u32);
    }
    fn hole(&mut self, at: usize) {
        self.push(HOLE as u8, at);
    }
    fn literal(self, used: Use) -> Option<Literal> {
        begins(&self.bytes).then_some(())?;
        Some(Literal {
            text: String::from_utf8(self.bytes).ok()?,
            offsets: self.offsets,
            used,
        })
    }
}

fn is_string(node: Node) -> bool {
    matches!(
        node.ty(),
        b"string"
            | b"template_string"
            | b"interpreted_string_literal"
            | b"raw_string_literal"
            | b"string_literal"
            | b"verbatim_string_literal"
            | b"interpolated_string_expression"
            | b"text_block"
    )
}

/// Append the value of one string literal.
fn append(node: Node, src: &[u8], out: &mut Text) {
    let (base, text) = (node.start(), node.text(src));
    let Some(open) = text
        .iter()
        .position(|b| matches!(b, b'"' | b'\'' | b'`' | b'%'))
    else {
        return;
    };
    let prefix = &text[..open];
    let quote = text[open];
    let (start, end, triple) = if quote == b'%' {
        // Ruby's %q(...), %Q[...] and %(...).
        let size = text[open + 1..].iter().take_while(|&&b| word(b)).count();
        (open + size + 2, text.len().saturating_sub(1), false)
    } else {
        let size = text[open..].iter().take_while(|&&b| b == quote).count();
        let hashes = prefix.iter().filter(|&&b| b == b'#').count();
        // "" is empty, and a run of three or more delimits the text itself.
        let size = if size >= 3 { size } else { 1 };
        (
            open + size,
            text.len().saturating_sub(size + hashes),
            size >= 3,
        )
    };
    if start >= end {
        return;
    }
    let has = |b: u8| prefix.iter().any(|c| c.eq_ignore_ascii_case(&b));
    let verbatim = has(b'@');
    // Go's backquotes, C# raw strings and the r prefix of Python and Rust
    // keep a backslash. JavaScript templates and Java text blocks do not.
    let raw = has(b'r') || verbatim || node.ty() == b"raw_string_literal";
    let holes: Vec<(usize, usize)> = node
        .children()
        .into_iter()
        .filter(|c| matches!(c.ty(), b"interpolation" | b"template_substitution"))
        .map(|c| (c.start() - base, c.end() - base))
        .collect();
    copy(text, base, start..end, &holes, raw, verbatim, triple, out);
}

#[allow(clippy::too_many_arguments)]
fn copy(
    text: &[u8],
    base: usize,
    span: std::ops::Range<usize>,
    holes: &[(usize, usize)],
    raw: bool,
    verbatim: bool,
    triple: bool,
    out: &mut Text,
) {
    let mut holes = holes.iter().peekable();
    let mut i = span.start;
    while i < span.end {
        while holes.peek().is_some_and(|h| h.1 <= i) {
            holes.next();
        }
        if let Some(&&(from, to)) = holes.peek().filter(|h| h.0 <= i) {
            out.hole(base + from);
            i = to;
            continue;
        }
        let b = text[i];
        if verbatim && !triple && b == b'"' {
            // A doubled quote is one.
            out.push(b, base + i);
            i += 2;
        } else if b == b'\\' && !raw {
            let next = text.get(i + 1).copied().unwrap_or(0);
            let value = match next {
                b'n' => Some(b'\n'),
                b't' | b'r' => Some(b' '),
                b'\n' | b'\r' => None,
                b'\\' | b'\'' | b'"' | b'`' | b'$' | b'#' | b'/' | b' ' => Some(next),
                _ => Some(b'\\'),
            };
            if let Some(value) = value {
                out.push(value, base + i);
            } else {
                // A continued line; Rust also drops the indentation.
                out.push(b' ', base + i);
            }
            i += 2;
        } else {
            out.push(b, base + i);
            i += 1;
        }
    }
}

fn operator(node: Node, src: &[u8], op: &[u8]) -> bool {
    matches!(
        node.ty(),
        b"binary_expression" | b"binary_operator" | b"binary"
    ) && node.field(b"operator").is_some_and(|o| o.text(src) == op)
}

/// The operands of a `+` chain, or the pieces of adjacent literals, in order.
fn operands(node: Node, src: &[u8]) -> Vec<Node> {
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if operator(n, src, b"+") {
            stack.extend(n.field(b"right"));
            stack.extend(n.field(b"left"));
        } else if matches!(
            n.ty(),
            b"concatenated_string" | b"chained_string" | b"parenthesized_expression"
        ) {
            stack.extend(n.children().into_iter().rev().filter(|c| !comment(*c)));
        } else {
            out.push(n);
        }
    }
    out
}

fn comment(node: Node) -> bool {
    matches!(node.ty(), b"comment" | b"line_comment" | b"block_comment")
}

/// The last name of a callee: `query` of `self.db.query::<User>`.
fn last_name(text: &[u8]) -> String {
    let mut end = text.len();
    let mut depth = 0usize;
    while end > 0 {
        match text[end - 1] {
            b'>' => depth += 1,
            b'<' => depth = depth.saturating_sub(1),
            b if depth == 0 && word(b) => break,
            _ => {}
        }
        end -= 1;
    }
    let start = text[..end]
        .iter()
        .rposition(|&b| !word(b))
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&text[start..end]).to_ascii_lowercase()
}

/// Whether a call or annotation of this name takes JPQL or HQL.
fn entity_query(name: &str) -> bool {
    matches!(
        name,
        "createquery" | "namedquery" | "createselectionquery" | "createmutationquery"
    )
}

/// The names of the file given to a call that takes JPQL.
fn entity_names(root: Node, src: &[u8]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if !contains(&src.to_ascii_lowercase(), b"query(") {
        return out;
    }
    walk(root, &mut |n| {
        let callee = match n.ty() {
            b"method_invocation" => n.field(b"name"),
            b"invocation_expression" | b"call_expression" => n.field(b"function"),
            _ => None,
        };
        if callee.is_none_or(|c| !entity_query(&last_name(c.text(src)))) {
            return;
        }
        if let Some(first) = n
            .field(b"arguments")
            .and_then(|a| a.children().first().copied())
        {
            walk(first, &mut |c| {
                if c.ty() == b"identifier" {
                    out.insert(c.text_str(src).to_ascii_lowercase());
                }
            });
        }
    });
    out
}

/// What a call or annotation of this name does with a string.
fn called(name: &str, language: &str, outer: Use) -> Use {
    match name {
        // These hand the text on to whatever takes their result.
        "format" | "sprintf" | "strip" | "stripmargin" | "stripindent" | "trim" | "trimspace"
        | "dedent" | "cleandoc" | "squish" | "text" | "join" | "concat" | "to_string"
        | "to_owned" | "string" | "into" | "replace" | "formatted" | "freeze" | "tostring" => {
            return outer
        }
        name if entity_query(name) => return Use::Entity,
        "_" | "t" | "tr" | "gettext" | "i18n" | "translate" | "describe" | "it" | "test"
        | "context" | "info" | "infof" | "infow" | "debug" | "debugf" | "debugw" | "warn"
        | "warnf" | "warning" | "trace" | "tracef" | "fatal" | "fatalf" | "critical" | "notice"
        | "puts" | "panic" | "panicf" | "fail" | "echo" | "fprintf" | "fprintln" | "fprint"
        | "writeline" | "tobe" | "toequal" | "tostrictequal" | "tocontain" | "equal" | "equals"
        | "require" | "skip" | "todo" | "help" | "alert" | "abort" | "raise" | "contains"
        | "deprecated" => return Use::Prose,
        // Go: errors.New and the subtests of testing.T.
        "new" | "run" if language == "Go" => return Use::Prose,
        _ => {}
    }
    if name.ends_with("error") || name.ends_with("exception") || name.ends_with("errorf") {
        return Use::Prose;
    }
    if ["quer", "exec", "sql", "prepare", "statement", "stmt"]
        .iter()
        .any(|part| name.contains(part))
        || name == "raw"
    {
        return Use::Query;
    }
    if matches!(name, "select" | "insert" | "update" | "delete") {
        return Use::Verb;
    }
    if name.starts_with("print")
        || name.starts_with("assert")
        || name.starts_with("log") && !name.starts_with("logi")
        || name.starts_with("loginfo")
        || name.starts_with("expect")
    {
        return Use::Prose;
    }
    Use::Unknown
}

/// What a variable, key or parameter of this name holds.
fn named(name: &str, outer: Use) -> Use {
    if [
        "message",
        "msg",
        "error",
        "label",
        "title",
        "help",
        "usage",
        "description",
        "summary",
        "example",
        "comment",
        "placeholder",
        "tooltip",
        "__doc__",
        "short",
        "reason",
    ]
    .iter()
    .any(|part| name.ends_with(part))
        || name == "long"
        || name == "desc"
    {
        Use::Prose
    } else if name.contains("jpql") || name.contains("hql") {
        Use::Entity
    } else if ["sql", "query", "queries", "stmt", "statement", "dml"]
        .iter()
        .any(|part| name.contains(part))
        && outer != Use::Entity
    {
        Use::Query
    } else {
        outer
    }
}

/// Visit every string of the tree that begins like a statement.
pub(super) fn collect(f: &File, root: Node, visit: &mut dyn FnMut(Literal)) {
    let src = f.content.as_slice();
    let language = f.language.as_str();
    let jdbc = [
        b"springframework.data.jdbc".as_slice(),
        b"springframework.data.r2dbc",
    ]
    .iter()
    .any(|n| contains(src, n));
    let entities = if matches!(language, "Java" | "C#") {
        entity_names(root, src)
    } else {
        Default::default()
    };
    let mut openings = Vec::new();
    let mut bodies = Vec::new();
    let mut stack = vec![(root, Use::Unknown)];
    while let Some((node, used)) = stack.pop() {
        let ty = node.ty();
        if comment(node) {
            continue;
        }
        if is_string(node)
            || matches!(ty, b"concatenated_string" | b"chained_string")
            || operator(node, src, b"+")
        {
            let parts = operands(node, src);
            if parts.iter().any(|p| is_string(*p)) {
                let mut text = Text::default();
                for part in parts {
                    if is_string(part) {
                        append(part, src, &mut text);
                    } else {
                        text.hole(part.start());
                        stack.push((part, Use::Unknown));
                    }
                }
                if used != Use::Prose {
                    if let Some(literal) = text.literal(used) {
                        visit(literal);
                    }
                }
                // Code inside an interpolation holds strings of its own.
                if is_string(node) {
                    stack.extend(
                        node.children()
                            .into_iter()
                            .filter(|c| {
                                matches!(c.ty(), b"interpolation" | b"template_substitution")
                            })
                            .map(|c| (c, Use::Unknown)),
                    );
                }
                continue;
            }
            if operator(node, src, b"+") {
                // Each shorter sum of a chain has only these operands too.
                stack.extend(parts.into_iter().rev().map(|part| (part, used)));
                continue;
            }
        }
        match ty {
            b"heredoc_beginning" => {
                openings.push((node, used));
                continue;
            }
            b"heredoc_body" => bodies.push(node),
            _ => {}
        }
        let children = node.children();
        // A string that stands alone as a statement documents the code.
        if ty == b"expression_statement"
            && children.len() == 1
            && (is_string(children[0]) || children[0].ty() == b"concatenated_string")
        {
            continue;
        }
        let callee = match ty {
            b"call" => node.field(b"function").or_else(|| node.field(b"method")),
            b"call_expression" | b"invocation_expression" => node.field(b"function"),
            b"method_invocation" | b"annotation" => node.field(b"name"),
            b"attribute" if language == "C#" => node.field(b"name"),
            b"new_expression" => node.field(b"constructor"),
            b"object_creation_expression" => node.field(b"type"),
            b"macro_invocation" => node.field(b"macro"),
            _ => None,
        };
        if let Some(callee) = callee {
            let name = last_name(callee.text(src));
            let mut inner = called(&name, language, used);
            if ty == b"annotation" && name == "query" && !jdbc {
                // Spring Data JPA reads JPQL unless told otherwise.
                let native = node.text(src);
                if !(contains(native, b"nativeQuery") && contains(native, b"true")) {
                    inner = Use::Entity;
                }
            }
            for child in children.into_iter().rev() {
                let receiver = child.end() <= callee.end();
                stack.push((child, if receiver { used } else { inner }));
            }
            continue;
        }
        let name = match ty {
            b"pair" | b"element_value_pair" => node.field(b"key"),
            b"keyword_argument"
            | b"variable_declarator"
            | b"const_spec"
            | b"var_spec"
            | b"public_field_definition"
            | b"field_definition"
            | b"const_item"
            | b"static_item"
            | b"let_declaration" => node.field(b"name").or_else(|| node.field(b"pattern")),
            b"assignment"
            | b"assignment_expression"
            | b"assignment_statement"
            | b"short_var_declaration"
            | b"augmented_assignment"
            | b"augmented_assignment_expression"
            | b"operator_assignment" => node.field(b"left"),
            b"keyed_element" | b"field_initializer" | b"jsx_attribute" => children.first().copied(),
            _ => None,
        };
        let inner = if let Some(name) = name {
            let outer = match ty {
                b"pair"
                | b"element_value_pair"
                | b"keyword_argument"
                | b"keyed_element"
                | b"field_initializer" => used,
                b"jsx_attribute" => Use::Prose,
                _ => Use::Unknown,
            };
            let name = last_name(name.text(src));
            if entities.contains(&name) {
                Use::Entity
            } else {
                named(&name, outer)
            }
        } else {
            match ty {
                b"throw_statement" | b"raise_statement" | b"jsx_text" | b"assert_statement" => {
                    Use::Prose
                }
                // A text the code compares with is expected, not run.
                b"comparison_operator" => Use::Prose,
                _ if [b"==".as_slice(), b"!=", b"===", b"!=="]
                    .iter()
                    .any(|op| operator(node, src, op)) =>
                {
                    Use::Prose
                }
                b"argument_list"
                | b"arguments"
                | b"argument"
                | b"parenthesized_expression"
                | b"token_tree"
                | b"annotation_argument_list"
                | b"attribute_argument_list"
                | b"attribute_argument"
                | b"binary_operator"
                | b"binary_expression"
                | b"binary"
                | b"attribute"
                | b"member_expression"
                | b"field_expression"
                | b"selector_expression"
                | b"member_access_expression"
                | b"dictionary"
                | b"object"
                | b"hash"
                | b"composite_literal"
                | b"literal_value"
                | b"literal_element"
                | b"expression_list"
                | b"list"
                | b"array"
                | b"reference_expression"
                | b"conditional_expression"
                | b"ternary_expression"
                | b"equals_value_clause"
                | b"await_expression"
                | b"await"
                | b"as_expression"
                | b"non_null_expression"
                | b"satisfies_expression"
                | b"element_value_array_initializer"
                | b"variable_declarator" => used,
                _ => Use::Unknown,
            }
        };
        stack.extend(children.into_iter().rev().map(|c| (c, inner)));
    }
    // The n-th opening of a file reads the n-th body.
    for ((opening, used), body) in openings.into_iter().zip(bodies) {
        let label = opening.text(src);
        let used = if used == Use::Unknown && contains(&label.to_ascii_lowercase(), b"sql") {
            Use::Query
        } else {
            used
        };
        if used == Use::Prose {
            continue;
        }
        let text = body.text(src);
        let children = body.children();
        let end = children
            .iter()
            .find(|c| c.ty() == b"heredoc_end")
            .map_or(text.len(), |c| c.start() - body.start());
        let holes: Vec<_> = children
            .iter()
            .filter(|c| c.ty() == b"interpolation")
            .map(|c| (c.start() - body.start(), c.end() - body.start()))
            .collect();
        let raw = label.contains(&b'\'');
        let mut out = Text::default();
        copy(
            text,
            body.start(),
            0..end,
            &holes,
            raw,
            false,
            true,
            &mut out,
        );
        if let Some(literal) = out.literal(used) {
            visit(literal);
        }
    }
}
