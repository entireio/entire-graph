//! Position-preserving parser input rewrites. All extraction still uses the
//! original bytes, so each match must preserve offsets and line endings.
use super::Node;
use regex::bytes::Regex;
use std::sync::LazyLock;

macro_rules! pattern {
    ($id:ident, $pat:literal) => {
        static $id: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("(?-u)", $pat)).unwrap());
    };
}
pattern!(
    BARE_IMPORT,
    r#"(import\([ \t]*(?:"[^"\n]*"|'[^'\n]*')[ \t]*\))[ \t]*[.\[]"#
);
pattern!(
    TYPE_IMPORT,
    r#"typeof[ \t\r\n]+import\([ \t\r\n]*(?:"(?:\\[^\r\n]|[^"\\\r\n])*"|'(?:\\[^\r\n]|[^'\\\r\n])*')[ \t\r\n]*\)"#
);
pattern!(UNIQUE, r"<[ \t]*(unique)[ \t]*[.\[),;]");
pattern!(EXPORT, r"(?m)^(\s*export\s+)(type)(\s+\*)");
pattern!(KEYWORD, r"^(\s*)in((?:_[A-Za-z0-9_]*)?\??\s*:)");
pattern!(ACCESSOR, r"(\bstatic\s+accesso)r(\s*\()");
pattern!(
    REFERENCE,
    r"^&(#([xX][0-9a-fA-F]{1,6}|[0-9]{1,5})|[A-Za-z]{1,30});"
);

pub(super) fn typescript(input: &[u8], tsx: bool) -> Vec<u8> {
    let mut masked = input.to_vec();
    for m in BARE_IMPORT.captures_iter(input) {
        masked[m.get(1).unwrap().range()].fill(b'_');
    }
    for m in UNIQUE.captures_iter(input) {
        masked[m.get(1).unwrap().end() - 1] = b'E';
    }
    let imports: Vec<_> = TYPE_IMPORT.find_iter(&masked).map(|m| m.range()).collect();
    for range in imports {
        let span = &mut masked[range];
        for b in span.iter_mut() {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' '
            }
        }
        span[..3].copy_from_slice(b"any");
    }
    let exports: Vec<_> = EXPORT
        .captures_iter(&masked)
        .map(|m| m.get(2).unwrap().range())
        .collect();
    for range in exports {
        masked[range].fill(b' ');
    }
    let mut generic = false;
    let mut ret = false;
    for raw in masked.split_mut(|&b| b == b'\n') {
        let len = raw.len() - usize::from(raw.ends_with(b"\r"));
        let line = &mut raw[..len];
        if generic {
            let t = super::trim(line);
            if t.is_empty() || ends(t, ret) {
                generic = false;
                ret = false;
                if t.is_empty() {
                    continue;
                }
            } else if t.starts_with(b"):") || t.starts_with(b") =>") {
                ret = true
            }
            line.fill(b' ');
            continue;
        }
        if let Some(m) = KEYWORD.captures(line) {
            let pos = m.get(1).unwrap().end();
            line[pos + 1] = b'i';
        }
        if tsx {
            continue;
        }
        if line.windows(8).any(|s| s == b"accessor") {
            let positions: Vec<_> = ACCESSOR
                .captures_iter(line)
                .map(|m| m.get(1).unwrap().end())
                .collect();
            for pos in positions {
                line[pos] = b'R';
            }
        }
        let t = super::trim(line);
        if t == b"<" || (t.starts_with(b"<") && t.ends_with(b"(")) {
            generic = true;
            line.fill(b' ');
        }
    }
    masked
}

fn ends(t: &[u8], ret: bool) -> bool {
    if ret && t == b">" {
        return true;
    }
    if t.ends_with(b"<") || t.ends_with(b",") {
        return false;
    }
    t.starts_with(b"):") && !t.ends_with(b"(") || t.starts_with(b") =>")
}

pub(super) fn jsx(root: Node, src: &mut [u8]) -> bool {
    if !src.contains(&b'&') {
        return false;
    }
    let mut stack = vec![(root, 0)];
    let mut changed = false;
    let mut scanned = vec![false; src.len()];
    while let Some((parent, depth)) = stack.pop() {
        if depth >= super::LIMIT {
            continue;
        }
        for n in parent.all_children() {
            if n.has_error() {
                stack.push((n, depth + 1));
            }
            let (mut i, end) = match n.ty() {
                b"string" if parent.ty() == b"jsx_attribute" && n.has_error() => {
                    let begin = n.start();
                    let Some(&quote @ (b'\'' | b'"')) = src.get(begin) else {
                        continue;
                    };
                    if n.end() <= begin + 1 {
                        continue;
                    }
                    let body = &src[begin + 1..n.end()];
                    let size = body.iter().position(|&b| b == quote).unwrap_or(body.len());
                    (begin + 1, begin + 1 + size)
                }
                ty if matches!(ty, b"jsx_text" | b"jsx_opening_element")
                    || parent.ty() == b"jsx_element"
                        && matches!(
                            ty,
                            b"jsx_element"
                                | b"jsx_self_closing_element"
                                | b"jsx_expression"
                                | b"html_character_reference"
                        ) =>
                {
                    let mut pos = n.end();
                    while pos < src.len() && src[pos].is_ascii_whitespace() {
                        pos += 1
                    }
                    if src.get(pos) != Some(&b'&') {
                        continue;
                    }
                    let mut end = pos;
                    while end < src.len()
                        && !scanned[end]
                        && !matches!(src[end], b'<' | b'>' | b'{' | b'}')
                    {
                        scanned[end] = true;
                        end += 1;
                    }
                    (pos, end)
                }
                _ => continue,
            };
            while i < end {
                if src[i] == b'&' && !REFERENCE.is_match(&src[i..]) {
                    src[i] = b' ';
                    changed = true
                }
                i += 1;
            }
        }
    }
    changed
}

pattern!(COMMAND, r"\$\{[A-Za-z_][A-Za-z0-9_]*:\+[^}\n;]+;[^}\n]*\}");
pattern!(
    SUBSTRING,
    r"\$\{[A-Za-z_][A-Za-z0-9_]*:[ \t]*[^-=+?}\n][^}\n]*\}"
);
pattern!(VARIABLE, r"\$[A-Za-z_][A-Za-z0-9_]*");
pattern!(SPLICE, r#"\[ [^\]\[\n]+ ("\$@") \]"#);
pattern!(DUPLEX, r"[0-9]<>");
pattern!(BASE, r"\b([0-9]+#)[0-9a-zA-Z_$]");
pattern!(
    GLOB,
    r"\$\{(?:\([^}\n]*\))?[@A-Za-z_][^}\n]*:#\([^}\n]*\)\}"
);
pattern!(NESTED, r"\$\{#[^}\n]*\$\{[^}\n]+\}[^}\n]*\}");
pattern!(HEREDOC, r#"<<-?['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?\|"#);

fn pad(span: &mut [u8], replacement: &[u8]) {
    let len = span.len().min(replacement.len());
    span[..len].copy_from_slice(&replacement[..len]);
    span[len..].fill(b' ');
}

fn replace(src: &mut [u8], re: &Regex, rep: &[u8]) {
    let positions: Vec<_> = re.find_iter(src).map(|m| m.range()).collect();
    for pos in positions {
        pad(&mut src[pos], rep)
    }
}

pub(super) fn bash(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    replace(&mut src, &COMMAND, b"\"\"");
    let mut offsets = Vec::new();
    for m in SUBSTRING.find_iter(&src) {
        let start = m.start() + m.as_bytes().iter().position(|&b| b == b':').unwrap() + 1;
        offsets.extend(
            VARIABLE
                .find_iter(&src[start..m.end()])
                .map(|v| start + v.start()..start + v.end()),
        );
    }
    for pos in offsets {
        src[pos].fill(b'0')
    }
    let positions: Vec<_> = SPLICE
        .captures_iter(&src)
        .filter_map(|m| {
            let prev = super::trim(&src[m.get(0)?.start()..m.get(1)?.start()]);
            let word = prev.rsplit(u8::is_ascii_whitespace).next()?;
            (!word.starts_with(b"-")).then_some(m.get(1)?.range())
        })
        .collect();
    for pos in positions {
        pad(&mut src[pos], b"= xx")
    }
    replace(&mut src, &DUPLEX, b"");
    let positions: Vec<_> = BASE
        .captures_iter(&src)
        .map(|m| m.get(1).unwrap().range())
        .collect();
    for pos in positions {
        src[pos].fill(b' ')
    }
    replace(&mut src, &GLOB, b"\"x\"");
    replace(&mut src, &NESTED, b"\"1\"");
    let mut skip = Vec::new();
    for raw in src.split_mut(|&b| b == b'\n') {
        let len = raw.len() - usize::from(raw.ends_with(b"\r"));
        let text = &mut raw[..len];
        if !skip.is_empty() {
            if super::trim(text) == skip {
                skip.clear()
            }
            text.fill(b' ');
            continue;
        }
        let indent = text
            .iter()
            .take_while(|&&b| matches!(b, b' ' | b'\t'))
            .count();
        if let Some(m) = HEREDOC.captures(text) {
            skip = m[1].to_owned();
            let paren = super::trim(text).starts_with(b"(");
            pad(
                &mut text[indent..],
                if paren { b"(true) || true" } else { b"true" },
            );
        }
        let pattern = b"${(@f)\"$(";
        if text.windows(pattern.len()).any(|s| s == pattern) {
            pad(&mut text[indent..], b"completions=(\"x\")")
        }
    }
    src
}

pattern!(CFG_HINT, r"\bcfg_[A-Za-z0-9_]*\s*!\s*\{");
pattern!(CFG_NAME, r"^cfg_[A-Za-z0-9_]*$");
pattern!(CFG_IF, r"^\s*if\b");

fn first_token(src: &[u8]) -> usize {
    let mut i = if src.starts_with(b"\xef\xbb\xbf") {
        3
    } else {
        0
    };
    while i < src.len() {
        if src[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if src[i..].starts_with(b"//") {
            i += src[i..]
                .iter()
                .position(|&b| b == b'\n')
                .unwrap_or(src.len() - i);
        } else if src[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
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
        } else {
            break;
        }
    }
    i
}

fn blank(src: &mut [u8]) {
    for b in src {
        if !matches!(*b, b'\n' | b'\r') {
            *b = b' '
        }
    }
}

fn unwrap_macro(n: Node, src: &mut [u8]) -> bool {
    let Some(name) = n.field(b"macro") else {
        return false;
    };
    let name = name
        .text(src)
        .rsplit(|&b| b == b':')
        .next()
        .unwrap_or_default();
    if !CFG_NAME.is_match(name) {
        return false;
    }
    let Some(body) = n
        .children()
        .into_iter()
        .rev()
        .find(|c| c.ty() == b"token_tree")
    else {
        return false;
    };
    if body.end() <= body.start() + 1 || src[body.start()] != b'{' {
        return false;
    }
    let mut pos = n.start();
    if CFG_IF.is_match(&src[body.start() + 1..body.end() - 1]) {
        for branch in body.children() {
            if branch.ty() == b"token_tree"
                && branch.end() > branch.start() + 1
                && src[branch.start()] == b'{'
            {
                blank(&mut src[pos..branch.start() + 1]);
                pos = branch.end() - 1;
            }
        }
    } else {
        blank(&mut src[pos..body.start() + 1]);
        pos = body.end() - 1;
    }
    blank(&mut src[pos..n.end()]);
    true
}

pub(super) fn rust(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    let i = first_token(input);
    if input[i..].starts_with(b"#!") {
        let start = i + 2;
        let gap = input[start..]
            .iter()
            .take_while(|c| c.is_ascii_whitespace())
            .count();
        if input.get(start + gap) == Some(&b'[') && input[start..start + gap].contains(&b'\n') {
            src[i..start + gap].rotate_left(2);
        }
    }
    if !CFG_HINT.is_match(input) {
        return src;
    }
    let mut parser = super::Parser::new(unsafe { super::tree_sitter_rust() });
    for _ in 0..8 {
        let Some(tree) = parser.parse(&src) else {
            break;
        };
        let root = unsafe { super::ts_tree_root_node(tree.0) };
        let mut stack = vec![(root, 0)];
        let mut changed = false;
        while let Some((n, depth)) = stack.pop() {
            if depth >= super::LIMIT {
                continue;
            }
            let item_position = matches!(n.ty(), b"source_file" | b"declaration_list");
            for child in n.children() {
                if item_position
                    && child.ty() == b"macro_invocation"
                    && unwrap_macro(child, &mut src)
                {
                    changed = true
                } else {
                    stack.push((child, depth + 1))
                }
            }
        }
        if !changed {
            break;
        }
    }
    src
}

pattern!(
    OBJC_AUDIT,
    r"^NS_(?:ASSUME_NONNULL_(?:BEGIN|END)|HEADER_AUDIT_(?:BEGIN|END)\s*\([^)]*\))$"
);
pub(super) fn objc(input: &[u8]) -> Vec<u8> {
    let mut src = input.to_vec();
    for line in src.split_mut(|&b| b == b'\n') {
        if OBJC_AUDIT.is_match(super::trim(line)) {
            blank(line)
        }
    }
    src
}
