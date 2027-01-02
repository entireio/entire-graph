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
    /// A message, a label, documentation or an expected text.
    Prose,
    /// A statement name, bind value or option, including nested containers.
    Data,
}

struct Literal {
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

fn bounds(node: Node, src: &[u8]) -> Option<std::ops::Range<usize>> {
    let text = node.text(src);
    if node.ty() != b"string" {
        return None;
    }
    let open = match text.first()? {
        b'%' if matches!(text.get(1), Some(b'q' | b'Q')) => 3,
        b'%' => 2,
        _ => 1,
    };
    (text.len() > open).then(|| open..text.len() - 1)
}

pub(super) fn plain(node: Node, src: &[u8]) -> Option<std::borrow::Cow<'_, str>> {
    let span = bounds(node, src)?;
    let bytes = &node.text(src)[span.clone()];
    if node
        .children()
        .iter()
        .any(|n| !matches!(n.ty(), b"string_content" | b"escape_sequence"))
    {
        return None;
    }
    if !bytes.contains(&b'\\') {
        return Some(std::str::from_utf8(bytes).ok()?.into());
    }
    let mut out = Text::default();
    append(node, src, span, false, &mut out);
    if out.bytes.contains(&(HOLE as u8)) {
        return None;
    }
    Some(String::from_utf8(out.bytes).ok()?.into())
}

fn append(node: Node, src: &[u8], span: std::ops::Range<usize>, raw_heredoc: bool, out: &mut Text) {
    let text = node.text(src);
    // Single quotes and %q only consume escapes for a backslash
    // or a delimiter. A single-quoted heredoc keeps every backslash.
    let single = node.ty() == b"string" && (text.starts_with(b"'") || text.starts_with(b"%q"));
    let base = node.start();
    let holes: Vec<_> = node
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"interpolation")
        .collect();
    let mut holes = holes.iter().peekable();
    let mut i = span.start;
    while i < span.end {
        if let Some(n) = holes.peek().filter(|n| n.start() == base + i) {
            out.hole(base + i);
            i = n.end() - base;
            holes.next();
            continue;
        }
        let b = text[i];
        if b == b'\\' && single && i + 1 < span.end {
            let next = text[i + 1];
            if next == b'\\' || next == text[span.start - 1] || next == text[span.end] {
                out.push(next, base + i);
                i += 2;
            } else {
                out.push(b, base + i);
                i += 1;
            }
        } else if b == b'\\' && !raw_heredoc && !single {
            let next = text.get(i + 1).copied().unwrap_or(0);
            let at = base + i;
            i += 2;
            match next {
                b'\n' => {}
                b'\r' if text.get(i) == Some(&b'\n') => i += 1,
                b'n' => out.push(b'\n', at),
                b't' => out.push(b'\t', at),
                b'r' => out.push(b'\r', at),
                b's' => out.push(b' ', at),
                b'v' => out.push(11, at),
                b'f' => out.push(12, at),
                b'x' | b'0'..=b'7' => {
                    let (radix, max) = if next == b'x' {
                        (16, 2)
                    } else {
                        i -= 1;
                        (8, 3)
                    };
                    let start = i;
                    let mut value = 0u8;
                    while i < span.end && i - start < max {
                        let Some(digit) = (text[i] as char).to_digit(radix) else {
                            break;
                        };
                        value = value.wrapping_mul(radix as u8).wrapping_add(digit as u8);
                        i += 1;
                    }
                    if start == i {
                        out.hole(at)
                    } else {
                        out.push(value, at)
                    }
                }
                b'u' => {
                    let braced = text.get(i) == Some(&b'{');
                    let start = i + usize::from(braced);
                    let end = if braced {
                        text[start..span.end]
                            .iter()
                            .position(|&b| b == b'}')
                            .map(|n| start + n)
                    } else {
                        Some(start + 4)
                    };
                    let Some(end) = end.filter(|&end| end <= span.end) else {
                        out.hole(at);
                        continue;
                    };
                    let digits = std::str::from_utf8(&text[start..end]).unwrap_or_default();
                    for code in digits.split_ascii_whitespace() {
                        if let Some(c) = u32::from_str_radix(code, 16).ok().and_then(char::from_u32)
                        {
                            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                                out.push(b, at);
                            }
                        } else {
                            out.hole(at);
                        }
                    }
                    i = end + usize::from(braced);
                }
                b'a' | b'b' | b'e' | b'c' | b'C' | b'M' => out.hole(at),
                // Ruby discards the slash for ordinary unrecognized escapes.
                _ => out.push(next, at),
            }
        } else {
            out.push(b, base + i);
            i += 1;
        }
    }
}

fn operator(node: Node, src: &[u8], op: &[u8]) -> bool {
    matches!(node.ty(), b"binary") && node.field(b"operator").is_some_and(|o| o.text(src) == op)
}

fn comment(node: Node) -> bool {
    matches!(node.ty(), b"comment" | b"line_comment" | b"block_comment")
}

fn log_method(name: &str) -> bool {
    matches!(
        name,
        "info"
            | "debug"
            | "warn"
            | "warning"
            | "trace"
            | "fatal"
            | "critical"
            | "notice"
            | "error"
            | "log"
    )
}

// Follow only receivers. Passing a logger to a tracer does not turn
// the tracer's block into a lazy message.
fn logger(mut node: Node, src: &[u8]) -> bool {
    loop {
        let name = match node.ty() {
            b"identifier" | b"instance_variable" | b"class_variable" | b"global_variable"
            | b"constant" => node,
            b"call" => {
                let Some(method) = node.field(b"method") else {
                    return false;
                };
                method
            }
            b"parenthesized_statements" => {
                let mut values = node.children().into_iter().filter(|c| !comment(*c));
                let Some(value) = values.next() else {
                    return false;
                };
                if values.next().is_some() {
                    return false;
                }
                node = value;
                continue;
            }
            _ => return false,
        };
        let name = name.text_str(src).trim_start_matches(['@', '$']);
        if name.eq_ignore_ascii_case("logger")
            || name.eq_ignore_ascii_case("log")
            || name.ends_with("_logger")
            || matches!(name, "log_for" | "logger_for")
        {
            return true;
        }
        let Some(receiver) = node.field(b"receiver") else {
            return false;
        };
        node = receiver;
    }
}

/// A test description is prose, but its block contains ordinary code.
/// Only a lazy logger treats the block result as its message.
pub(super) fn block_context(call: Node, src: &[u8]) -> Use {
    if call
        .field(b"method")
        .is_some_and(|m| statement_wrapper(m.text(src)))
    {
        return Use::Data;
    }
    if call
        .field(b"method")
        .is_some_and(|m| log_method(m.text_str(src)))
        && call
            .field(b"receiver")
            .is_some_and(|receiver| logger(receiver, src))
    {
        Use::Prose
    } else {
        Use::Unknown
    }
}

/// Decide whether the argument carries a query or a message.
fn called(name: &str, outer: Use) -> Use {
    if log_method(name) {
        return Use::Prose;
    }
    match name {
        "exec_prepared"
        | "execute_prepared"
        | "async_exec_prepared"
        | "sync_exec_prepared"
        | "send_query_prepared" => return Use::Data,
        // These hand the text on to whatever takes their result.
        "format" | "sprintf" | "join" | "concat" | "replace" => return outer,
        // String cleanup can pass on its receiver, never the arguments.
        _ if statement_wrapper(name.as_bytes()) => return Use::Data,
        "_" | "t" | "gettext" | "translate" | "describe" | "it" | "test" | "context" | "puts"
        | "p" | "pp" | "fail" | "equal" | "require" | "skip" | "abort" | "raise" | "deprecated" => {
            return Use::Prose
        }
        _ => {}
    }
    if name.ends_with("error") || name.ends_with("exception") {
        return Use::Prose;
    }
    if ["quer", "exec", "sql", "prepare", "statement", "stmt"]
        .iter()
        .any(|part| name.contains(part))
        || matches!(
            name,
            "raw" | "select_all" | "select_rows" | "select_one" | "select_value" | "select_values"
        )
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
    if matches!(outer, Use::Prose | Use::Data) {
        outer
    } else {
        Use::Unknown
    }
}

// A query-like name alone does not tell us the argument order. Only
// known signatures reserve the first slot even when the SQL is dynamic.
fn statement_first(method: &[u8]) -> bool {
    matches!(
        method,
        b"query"
            | b"send_query"
            | b"send_query_params"
            | b"exec"
            | b"exec_params"
            | b"async_exec"
            | b"async_exec_params"
            | b"sync_exec"
            | b"sync_exec_params"
            | b"execute"
            | b"execute2"
            | b"execute_batch"
            | b"execute_batch2"
            | b"exec_query"
            | b"exec_insert"
            | b"exec_insert_all"
            | b"exec_delete"
            | b"exec_update"
            | b"internal_execute"
            | b"internal_exec_query"
            | b"find_by_sql"
            | b"count_by_sql"
            | b"async_find_by_sql"
            | b"async_count_by_sql"
            | b"sanitize_sql"
            | b"sanitize_sql_array"
            | b"raw"
            | b"select_all"
            | b"select_rows"
            | b"select_one"
            | b"select_value"
            | b"select_values"
    )
}

fn statement_keyword(n: Node, src: &[u8]) -> bool {
    n.ty() == b"pair"
        && n.field(b"key").is_some_and(|k| {
            k.ty() == b"hash_key_symbol"
                && matches!(k.text(src), b"sql" | b"query" | b"statement" | b"stmt")
        })
}

fn statement_wrapper(method: &[u8]) -> bool {
    matches!(
        method,
        b"freeze"
            | b"strip"
            | b"squish"
            | b"to_s"
            | b"strip_heredoc"
            | b"chomp"
            | b"lstrip"
            | b"rstrip"
            | b"dup"
            | b"clone"
            | b"gsub"
            | b"sub"
            | b"tr"
    )
}

// Work on decoded bytes before SQL tokenization. Even a space replacing
// a newline can extend a line comment or change a quoted identifier.
enum Cleanup<'a> {
    Identity,
    Trim(bool, bool),
    Chomp,
    Dedent,
    Squish,
    Translate(std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>),
    Replace(Pattern<'a>, std::borrow::Cow<'a, str>, bool),
}

enum Pattern<'a> {
    Literal(std::borrow::Cow<'a, str>),
    // None represents the Ruby whitespace class. The flag means one or more.
    Space(Option<u8>, bool),
}

fn space(b: u8) -> bool {
    b == b' ' || (b'\t'..=b'\r').contains(&b)
}

fn cleanup<'a>(call: Node, method: &[u8], src: &'a [u8]) -> Option<Cleanup<'a>> {
    if !matches!(method, b"gsub" | b"sub" | b"tr") {
        if !empty_call(call) {
            return None;
        }
        return Some(match method {
            b"strip" | b"lstrip" | b"rstrip" => {
                Cleanup::Trim(method != b"rstrip", method != b"lstrip")
            }
            b"chomp" => Cleanup::Chomp,
            b"strip_heredoc" => Cleanup::Dedent,
            b"squish" => Cleanup::Squish,
            b"to_s" | b"freeze" | b"dup" | b"clone" => Cleanup::Identity,
            _ => return None,
        });
    }
    if call.has_error() || call.field(b"block").is_some() {
        return None;
    }
    let mut args = call
        .field(b"arguments")?
        .children()
        .into_iter()
        .filter(|n| !comment(*n));
    let (pattern, replacement) = (args.next()?, args.next()?);
    if args.next().is_some() {
        return None;
    }
    let whitespace = |n| plain(n, src).filter(|s| !s.is_empty() && s.bytes().all(space));
    let replacement = whitespace(replacement)?;
    if method == b"tr" {
        return Some(Cleanup::Translate(whitespace(pattern)?, replacement));
    }
    let pattern = if pattern.ty() == b"regex" {
        let mut parts = pattern.children().into_iter();
        let escape = parts.next().filter(|n| n.ty() == b"escape_sequence")?;
        let byte = match escape.text(src) {
            br"\s" => None,
            br"\t" => Some(b'\t'),
            br"\r" => Some(b'\r'),
            br"\n" => Some(b'\n'),
            _ => return None,
        };
        let repeat = match parts.next() {
            None => false,
            Some(p)
                if p.ty() == b"string_content" && p.text(src) == b"+" && parts.next().is_none() =>
            {
                true
            }
            _ => return None,
        };
        Pattern::Space(byte, repeat)
    } else {
        Pattern::Literal(whitespace(pattern)?)
    };
    Some(Cleanup::Replace(pattern, replacement, method == b"sub"))
}

impl Text {
    fn truncate(&mut self, len: usize) {
        self.bytes.truncate(len);
        self.offsets.truncate(len);
    }

    // Operate only on the current receiver, never on earlier operands of +.
    fn apply(&mut self, start: usize, op: Cleanup, budget: &mut usize) -> Option<()> {
        if matches!(op, Cleanup::Identity) {
            return Some(());
        }
        *budget = budget.checked_sub(self.bytes.len() - start)?;
        let bytes = &self.bytes[start..];
        match op {
            Cleanup::Identity => {}
            Cleanup::Chomp => {
                let count = if bytes.ends_with(b"\r\n") {
                    2
                } else {
                    usize::from(matches!(bytes.last(), Some(b'\n' | b'\r')))
                };
                self.truncate(self.bytes.len() - count);
            }
            Cleanup::Trim(left, right) => {
                let trim = |b: &u8| space(*b) || *b == 0;
                let from = if left {
                    bytes.iter().take_while(|b| trim(b)).count()
                } else {
                    0
                };
                let to = if right {
                    bytes.iter().rposition(|b| !trim(b)).map_or(0, |i| i + 1)
                } else {
                    bytes.len()
                };
                self.truncate(start + to.max(from));
                self.bytes.drain(start..start + from);
                self.offsets.drain(start..start + from);
            }
            Cleanup::Translate(from, to) => {
                let mut map = std::array::from_fn::<_, 128, _>(|i| i as u8);
                for (i, b) in from.bytes().enumerate() {
                    map[b as usize] = to.as_bytes()[i.min(to.len() - 1)];
                }
                for b in &mut self.bytes[start..] {
                    if b.is_ascii() {
                        *b = map[*b as usize];
                    }
                }
            }
            Cleanup::Dedent => {
                let indent = bytes
                    .split(|b| *b == b'\n')
                    .filter_map(|line| {
                        line.iter()
                            .position(|b| !matches!(b, b' ' | b'\t'))
                            .map(|end| &line[..end])
                    })
                    .min_by_key(|s| s.len())
                    .unwrap_or_default();
                if !indent.is_empty() {
                    let mut out = Text::default();
                    let mut pos = start;
                    for line in bytes.split_inclusive(|b| *b == b'\n') {
                        let keep = line.strip_prefix(indent).unwrap_or(line);
                        out.bytes.extend_from_slice(keep);
                        pos += line.len();
                        out.offsets
                            .extend_from_slice(&self.offsets[pos - keep.len()..pos]);
                    }
                    self.truncate(start);
                    self.bytes.extend(out.bytes);
                    self.offsets.extend(out.offsets);
                }
            }
            Cleanup::Squish => {
                self.apply(
                    start,
                    Cleanup::Replace(Pattern::Space(None, true), " ".into(), false),
                    budget,
                )?;
                self.apply(start, Cleanup::Trim(true, true), budget)?;
            }
            Cleanup::Replace(pattern, replacement, first) => {
                let mut out = Text::default();
                let mut cursor = 0;
                let mut replace = |at: usize, end: usize| {
                    *budget = budget.checked_sub(replacement.len())?;
                    out.bytes.extend_from_slice(&bytes[cursor..at]);
                    out.offsets
                        .extend_from_slice(&self.offsets[start + cursor..start + at]);
                    for b in replacement.bytes() {
                        out.push(b, self.offsets[start + at] as usize);
                    }
                    cursor = end;
                    Some(())
                };
                match pattern {
                    Pattern::Literal(value) => {
                        let text = std::str::from_utf8(bytes).ok()?;
                        for (at, hit) in text.match_indices(value.as_ref()) {
                            replace(at, at + hit.len())?;
                            if first {
                                break;
                            }
                        }
                    }
                    Pattern::Space(byte, repeat) => {
                        let matches = |b: u8| byte.map_or_else(|| space(b), |c| c == b);
                        let mut i = 0;
                        while i < bytes.len() {
                            let at = i;
                            i += 1;
                            if !matches(bytes[at]) {
                                continue;
                            }
                            while repeat && i < bytes.len() && matches(bytes[i]) {
                                i += 1;
                            }
                            replace(at, i)?;
                            if first {
                                break;
                            }
                        }
                    }
                }
                if cursor != 0 {
                    out.bytes.extend_from_slice(&bytes[cursor..]);
                    out.offsets
                        .extend_from_slice(&self.offsets[start + cursor..]);
                    self.truncate(start);
                    self.bytes.extend(out.bytes);
                    self.offsets.extend(out.offsets);
                }
            }
        }
        Some(())
    }
}

// Only known string wrappers preserve the statement in a query position.
// Continue visiting other receivers as data so nested queries still run.
pub(super) fn receiver_context(call: Node, src: &[u8], outer: Use) -> Use {
    let Some(method) = call.field(b"method") else {
        return outer;
    };
    let name = method.text(src);
    if statement_wrapper(name) {
        // Valid wrappers are consumed by expression. Never fall back
        // to the unmodified receiver of an unsupported transformation.
        Use::Data
    } else if matches!(outer, Use::Query | Use::Verb)
        && !matches!(name, b"join" | b"concat" | b"format" | b"sprintf")
    {
        Use::Data
    } else {
        outer
    }
}

// Inspect only direct arguments. A later array or hash can carry binds,
// including SQL-looking text. Nested calls get their own context on visit.
fn wrapper_statement(mut n: Node, src: &[u8]) -> bool {
    loop {
        match n.ty() {
            b"pair" => return statement_keyword(n, src),
            b"heredoc_beginning" => return true,
            b"string" => {
                return bounds(n, src).is_some_and(|span| begins(&n.text(src)[span]));
            }
            b"parenthesized_statements" | b"chained_string" => {
                let Some(first) = n.children().into_iter().find(|c| !comment(*c)) else {
                    return false;
                };
                n = first;
            }
            b"binary" if operator(n, src, b"+") => {
                let Some(left) = n.field(b"left") else {
                    return false;
                };
                n = left;
            }
            b"call" => {
                let Some((receiver, _)) = wrapper(n, src) else {
                    return false;
                };
                n = receiver;
            }
            _ => return false,
        }
    }
}

/// A query call consumes one statement. Other arguments may contain calls
/// of their own, so keep visiting them in source order with a data context.
pub(super) fn query_arguments(
    call: Node,
    args: Node,
    src: &[u8],
    used: Use,
    stack: &mut Vec<(Node, Use)>,
) -> bool {
    if !matches!(used, Use::Query | Use::Verb) || args.ty() != b"argument_list" {
        return false;
    }
    let children = args.children();
    let mut values = children.iter().copied().filter(|n| !comment(*n));
    let first = values.next();
    let method = call.field(b"method").map_or(&b""[..], |m| m.text(src));
    let query = if first.is_some_and(|n| n.ty() == b"pair") {
        first
            .into_iter()
            .chain(values)
            .find(|n| statement_keyword(*n, src))
    } else if matches!(
        method,
        b"prepare" | b"send_prepare" | b"async_prepare" | b"sync_prepare"
    ) {
        // Named preparation takes (name, statement), anonymous preparation
        // takes (statement) with optional keyword options.
        values.next().filter(|n| n.ty() != b"pair").or(first)
    } else if used == Use::Verb
        || children.len() == 1
        || statement_first(method)
        || first.is_some_and(|n| n.ty() == b"array")
    {
        first
    } else {
        first
            .into_iter()
            .chain(values)
            .find(|n| wrapper_statement(*n, src))
            .or(first)
    };
    for arg in children.into_iter().rev() {
        let role = if query.is_some_and(|q| q.start() == arg.start()) {
            used
        } else {
            Use::Data
        };
        if arg.ty() == b"array" && role != Use::Data {
            // In a template array only the first element is SQL.
            let parts = arg.children();
            let template = parts.iter().find(|v| !comment(**v)).map(|v| v.start());
            for part in parts.into_iter().rev() {
                stack.push((
                    part,
                    if Some(part.start()) == template && !matches!(part.ty(), b"array" | b"hash") {
                        role
                    } else {
                        Use::Data
                    },
                ));
            }
        } else {
            stack.push((arg, if arg.ty() == b"hash" { Use::Data } else { role }));
        }
    }
    true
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
    } else if ["sql", "query", "queries", "stmt", "statement", "dml"]
        .iter()
        .any(|part| name.contains(part))
    {
        Use::Query
    } else {
        outer
    }
}

pub(super) fn context(node: Node, src: &[u8], outer: Use) -> Use {
    match node.ty() {
        b"call" => node.field(b"method").map_or(outer, |m| {
            // Expectations pass their arguments to matchers. A nested
            // query call still supplies its own context.
            if matches!(m.text(src), b"to" | b"not_to" | b"to_not")
                && node.field(b"receiver").is_some_and(|receiver| {
                    (receiver.ty() == b"identifier" && receiver.text(src) == b"is_expected")
                        || receiver.field(b"method").is_some_and(|method| {
                            matches!(method.text(src), b"expect" | b"is_expected")
                        })
                })
            {
                Use::Prose
            } else {
                called(&m.text_str(src).to_ascii_lowercase(), outer)
            }
        }),
        _ if outer == Use::Data => Use::Data,
        b"assignment" => node.field(b"left").map_or(outer, |n| {
            named(&n.text_str(src).to_ascii_lowercase(), outer)
        }),
        b"pair" => node.field(b"key").map_or(outer, |n| {
            named(&n.text_str(src).to_ascii_lowercase(), outer)
        }),
        b"binary"
            if node
                .field(b"operator")
                .is_some_and(|o| matches!(o.text(src), b"==" | b"===" | b"!=" | b"=~")) =>
        {
            Use::Prose
        }
        b"block"
        | b"do_block"
        | b"block_body"
        | b"body_statement"
        | b"argument_list"
        | b"array"
        | b"hash"
        | b"binary"
        | b"parenthesized_statements" => outer,
        _ => Use::Unknown,
    }
}

fn record(out: Text, used: Use, created: &mut Vec<(usize, Vec<String>)>, links: &mut Vec<Site>) {
    let Some(literal) = out.literal(used) else {
        return;
    };
    let Some(sql) = statement::read(&literal.text) else {
        return;
    };
    let accepted = match literal.used {
        Use::Query => true,
        Use::Unknown => sql.strong,
        Use::Verb => {
            let mut letters = literal.text.trim_start().chars();
            sql.strong
                || !(letters.next().is_some_and(char::is_uppercase)
                    && letters.next().is_some_and(char::is_lowercase))
        }
        Use::Prose | Use::Data => false,
    };
    if !accepted {
        return;
    }
    for (offset, name) in sql.created {
        created.push((literal.source_offset(offset), name));
    }
    for site in sql.sites {
        links.push(Site {
            table: site.table,
            kind: if site.write { "sql_write" } else { "sql_read" },
            at: literal.source_offset(site.offset),
        });
    }
}

// Record the order of concatenations and wrappers without recursing into
// arbitrary Ruby code. Heredoc bodies arrive after the enclosing call.
enum Piece<'a> {
    Value(Node),
    Begin,
    Apply(Cleanup<'a>),
}

pub(super) struct Expression<'a> {
    pieces: Vec<Piece<'a>>,
    bodies: Vec<Node>,
    missing: usize,
    used: Use,
}

fn wrapper(node: Node, src: &[u8]) -> Option<(Node, Cleanup<'_>)> {
    let name = node.field(b"method")?.text(src);
    if !statement_wrapper(name) {
        return None;
    }
    Some((node.field(b"receiver")?, cleanup(node, name, src)?))
}

pub(super) fn expression<'a>(
    node: Node,
    src: &'a [u8],
    used: Use,
    stack: &mut Vec<(Node, Use)>,
    pending: &mut std::collections::VecDeque<Expression<'a>>,
    created: &mut Vec<(usize, Vec<String>)>,
    links: &mut Vec<Site>,
) -> bool {
    if node.ty() == b"heredoc_body" {
        if let Some(expr) = pending.front_mut() {
            expr.bodies.push(node);
            expr.missing -= 1;
            if expr.missing == 0 {
                if let Some(expr) = pending.pop_front() {
                    expr.finish(src, created, links);
                }
            }
        }
        return false;
    }
    if !matches!(
        node.ty(),
        b"string" | b"chained_string" | b"heredoc_beginning"
    ) && !operator(node, src, b"+")
        && !(node.ty() == b"call" && wrapper(node, src).is_some())
    {
        return false;
    }
    let mut expr = Expression {
        pieces: Vec::new(),
        bodies: Vec::new(),
        missing: 0,
        used,
    };
    let mut nested = Vec::new();
    let mut todo = vec![Piece::Value(node)];
    while let Some(step) = todo.pop() {
        let Piece::Value(part) = step else {
            expr.pieces.push(step);
            continue;
        };
        if operator(part, src, b"+") {
            todo.extend(part.field(b"right").map(Piece::Value));
            todo.extend(part.field(b"left").map(Piece::Value));
            continue;
        }
        if matches!(part.ty(), b"chained_string" | b"parenthesized_statements") {
            todo.extend(
                part.children()
                    .into_iter()
                    .rev()
                    .filter(|c| !comment(*c))
                    .map(Piece::Value),
            );
            continue;
        }
        if part.ty() == b"call" {
            if let Some((receiver, op)) = wrapper(part, src) {
                expr.pieces.push(Piece::Begin);
                todo.push(Piece::Apply(op));
                todo.push(Piece::Value(receiver));
                continue;
            }
        }
        match part.ty() {
            b"string" => nested.extend(
                part.children()
                    .into_iter()
                    .filter(|n| n.ty() == b"interpolation")
                    .map(|n| {
                        (
                            n,
                            if used == Use::Data {
                                used
                            } else {
                                Use::Unknown
                            },
                        )
                    }),
            ),
            b"heredoc_beginning" => expr.missing += 1,
            _ => nested.push((part, used)),
        }
        expr.pieces.push(Piece::Value(part));
    }
    stack.extend(nested.into_iter().rev());
    if expr.missing == 0 {
        expr.finish(src, created, links);
    } else {
        pending.push_back(expr);
    }
    true
}

impl Expression<'_> {
    fn finish(self, src: &[u8], created: &mut Vec<(usize, Vec<String>)>, links: &mut Vec<Site>) {
        let mut used = self.used;
        if matches!(used, Use::Data | Use::Prose) {
            return;
        }
        let mut out = Text::default();
        let mut starts = Vec::new();
        let mut bodies = self.bodies.into_iter();
        // Charge every rewritten byte to the literal. Cap both repeated
        // passes and expansion from a chain of doubling substitutions.
        let mut budget = 8192usize;
        for piece in self.pieces {
            match piece {
                Piece::Begin => starts.push(out.bytes.len()),
                Piece::Apply(op) => {
                    let Some(start) = starts.pop() else {
                        return;
                    };
                    if out.apply(start, op, &mut budget).is_none() {
                        return;
                    }
                }
                Piece::Value(part) if part.ty() == b"heredoc_beginning" => {
                    let Some(body) = bodies.next() else {
                        return;
                    };
                    let label = part.text(src);
                    if used == Use::Unknown
                        && label.windows(3).any(|w| w.eq_ignore_ascii_case(b"sql"))
                    {
                        used = Use::Query;
                    }
                    let Some(end) = body
                        .children()
                        .into_iter()
                        .find(|c| c.ty() == b"heredoc_end")
                    else {
                        return;
                    };
                    let raw = &body.text(src)[..end.start() - body.start()];
                    // Neither the opening newline nor the indentation of the
                    // closing label is part of the Ruby string.
                    let from = raw.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
                    let to = raw
                        .iter()
                        .rposition(|b| *b == b'\n')
                        .map_or(raw.len(), |i| i + 1);
                    let start = out.bytes.len();
                    append(body, src, from..to, label.contains(&b'\''), &mut out);
                    budget = budget.saturating_add(raw.len().saturating_mul(16));
                    if label.starts_with(b"<<~")
                        && out.apply(start, Cleanup::Dedent, &mut budget).is_none()
                    {
                        return;
                    }
                }
                Piece::Value(part) => {
                    if let Some(span) = bounds(part, src) {
                        budget = budget.saturating_add(span.len().saturating_mul(16));
                        append(part, src, span, false, &mut out);
                    } else {
                        out.hole(part.start());
                    }
                }
            }
        }
        record(out, used, created, links);
    }
}
