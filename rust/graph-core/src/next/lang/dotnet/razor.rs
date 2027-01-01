//! Razor member blocks, inline markup and offset-preserving C# views.
use super::*;
// A Razor inline template is a C# expression, but its body is markup.
// Consume nested elements with the same name before resuming C# scanning.
fn fragment(text: &str) -> Option<usize> {
    let markup = text.strip_prefix('@')?;
    let (name, attrs, mut pos) = vue::tag(markup, 0)?;
    if attrs.trim_end().ends_with('/') {
        return Some(pos + 1);
    }
    let close = format!("</{name}>");
    let mut depth = 1;
    while let Some(next) = markup[pos..].find('<') {
        pos += next;
        let rest = &markup[pos..];
        if rest.starts_with("<!--") {
            pos = vue::comment(markup, pos);
        } else if rest.starts_with(&close) {
            depth -= 1;
            pos += close.len();
            if depth == 0 {
                return Some(pos + 1);
            }
        } else if let Some((child, attrs, end)) = vue::tag(markup, pos) {
            if name == child && !attrs.trim_end().ends_with('/') {
                depth += 1;
            }
            pos = end;
        } else {
            pos += 1;
        }
    }
    None
}

fn non_string_trivia(text: &str) -> Option<usize> {
    if let Some(rest) = text.strip_prefix("@*") {
        return Some(2 + after(rest, "*@"));
    }
    if text.starts_with("@<") {
        return fragment(text);
    }
    if text.starts_with('\'') {
        // Only consume complete character literals. An apostrophe in
        // Razor markup (e.g. Don't) must not swallow a closing brace.
        return re!(r"^'(?:[^'\\\r\n]|\\(?:u[\da-fA-F]{4}|U[\da-fA-F]{8}|x[\da-fA-F]{1,4}|.))'")
            .find(text)
            .map(|m| m.end());
    }
    if text.starts_with("//") {
        return Some(after(text, "\n"));
    }
    if let Some(rest) = text.strip_prefix("/*") {
        return Some(2 + after(rest, "*/"));
    }
    None
}

struct Literal {
    quotes: usize,
    verbatim: bool,
    dollars: usize,
    depth: usize,
}

impl Literal {
    fn open(text: &str, i: usize) -> Option<(Self, usize)> {
        let tail = &text[i..];
        let prefix = if tail.starts_with("@$\"") {
            2
        } else if tail.starts_with("@\"") {
            1
        } else if tail.starts_with('"') {
            0
        } else {
            return None;
        };
        let verbatim = prefix != 0;
        let dollars = if prefix == 2 {
            1
        } else {
            text[..i].bytes().rev().take_while(|&b| b == b'$').count()
        };
        let quotes = if tail.starts_with("\"\"\"") {
            tail.bytes().take_while(|&b| b == b'"').count()
        } else {
            1
        };
        Some((
            Self {
                quotes,
                verbatim,
                dollars,
                depth: 0,
            },
            i + prefix + quotes,
        ))
    }
}

// Interpolation holes contain C# again, including nested strings and
// comments. Track suspended literals explicitly so nesting uses no recursion.
fn trivia(text: &str, start: usize) -> Option<usize> {
    if let Some(n) = non_string_trivia(&text[start..]) {
        return Some(n);
    }
    let (mut literal, mut i) = Literal::open(text, start)?;
    let mut parents = Vec::new();
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if literal.depth > 0 {
            let Some(next) = text[i..].find(['{', '}', '\'', '"', '/', '@']) else {
                break;
            };
            i += next;
            if let Some(n) = non_string_trivia(&text[i..]) {
                i += n;
            } else if let Some((child, body)) = Literal::open(text, i) {
                parents.push(literal);
                literal = child;
                i = body;
            } else {
                match bytes[i] {
                    b'{' => literal.depth += 1,
                    b'}' => literal.depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            continue;
        }
        let regular = !literal.verbatim && literal.quotes == 1;
        match bytes[i] {
            b'\n' if regular => return None,
            b'\\' if regular => i += 2,
            b'"' if literal.verbatim && bytes.get(i + 1) == Some(&b'"') => i += 2,
            b'"' => {
                let n = bytes[i..].iter().take_while(|&&b| b == b'"').count();
                if n < literal.quotes {
                    i += n;
                    continue;
                }
                i += literal.quotes;
                let Some(parent) = parents.pop() else {
                    return Some(i - start);
                };
                literal = parent;
            }
            b'{' if literal.dollars > 0 => {
                let n = bytes[i..].iter().take_while(|&&b| b == b'{').count();
                i += n;
                // Ordinary and verbatim strings escape braces in pairs.
                // Raw strings require as many braces as leading dollars.
                if (literal.quotes == 1 && n % 2 == 1)
                    || (literal.quotes > 1 && n >= literal.dollars)
                {
                    literal.depth = literal.dollars;
                }
            }
            _ => i += 1,
        }
    }
    Some(text.len() - start)
}

// Preserve offsets while removing Razor comments and replacing inline
// markup with a placeholder expression. For resolution, also hide C#
// comments and literals, including verbatim and raw multiline strings.
fn mask_csharp(text: &str, calls: bool) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    let mut i = 0;
    while let Some(next) = text[i..].find(['\'', '"', '/', '@']) {
        i += next;
        let Some(n) = trivia(text, i) else {
            i += 1;
            continue;
        };
        let markup = text[i..].starts_with("@<");
        if calls || markup || text[i..].starts_with("@*") {
            for b in &mut bytes[i..i + n] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            if markup {
                bytes[i] = b'0';
            }
        }
        i += n;
    }
    bytes
}

// The C# grammar needs complete literal expressions. Only replace Razor
// trivia, preserving byte offsets for both declarations and bindings.
pub(crate) fn member_syntax(text: &str) -> std::borrow::Cow<'_, [u8]> {
    if text.contains("@*") || text.contains("@<") {
        mask_csharp(text, false).into()
    } else {
        text.as_bytes().into()
    }
}

pub(crate) fn member_code(text: &str) -> String {
    String::from_utf8(mask_csharp(text, true)).unwrap_or_else(|_| " ".repeat(text.len()))
}

fn block_end(text: &str, mut i: usize) -> usize {
    let (open, close) = if text.as_bytes()[i - 1] == b'(' {
        ('(', ')')
    } else if text.as_bytes()[i - 1] == b'[' {
        ('[', ']')
    } else {
        ('{', '}')
    };
    let mut depth = 1;
    while let Some(next) = text[i..].find([open, close, '\'', '"', '/', '@']) {
        i += next;
        if let Some(n) = trivia(text, i) {
            i += n;
            continue;
        }
        match text.as_bytes()[i] as char {
            c if c == open => depth += 1,
            c if c == close && depth == 1 => return i,
            c if c == close => depth -= 1,
            _ => (),
        }
        i += 1;
    }
    text.len()
}

// Skip only the expression. In particular a control-flow header can be
// followed by a block of real component markup that still needs scanning.
fn implicit_expression(s: &str) -> usize {
    if let Some(line) = re!(r"^@(?:inherits|implements|typeparam)\b[^\n]*").find(s) {
        return line.end();
    }
    let Some(first) = re!(r"^@(?:await[ \t]+)?\w+").find(s) else {
        return 1;
    };
    let mut i = first.end();
    loop {
        let tail = &s[i..];
        if let Some(member) = re!(r"^\??\.\w+").find(tail) {
            i += member.end();
        } else if let Some(open) = re!(r"^[ \t]*(?:<[\w.?,<>\[\] \t]+>[ \t]*)?[(\[]").find(tail) {
            i = (block_end(s, i + open.end()) + 1).min(s.len());
        } else {
            return i;
        }
    }
}

fn component_tag<'a>(
    text: &'a str,
    pos: usize,
    visit: &mut impl FnMut(usize, Site<'a>),
) -> Option<(usize, bool)> {
    let s = &text[pos..];
    let tag = re!(r#"^<([A-Za-z][\w.-]*)(?:\s+(?:[^<>"']|"[^"]*"|'[^']*')*)?/?>"#).captures(s)?;
    let name = tag.get(1)?.as_str();
    let end = pos + tag.get(0)?.end();
    if name.as_bytes()[0].is_ascii_uppercase() {
        visit(pos, Site::Component(name));
    }
    if vue::void_element(name) || tag[0].ends_with("/>") {
        Some((end, false))
    } else if vue::raw_text(name) {
        Some((vue::raw_text_end(text, name, end), false))
    } else {
        Some((end, true))
    }
}

// Razor switches from C# to markup at a statement boundary. Keep tag
// offsets in the original document and skip C# literals and type arguments.
fn block_markup<'a>(
    text: &'a str,
    mut pos: usize,
    visit: &mut impl FnMut(usize, Site<'a>),
) -> usize {
    // Count braces and visit markup together. Searching for the closing
    // brace in a separate C# pass would treat URLs in HTML as comments.
    let mut saved = Vec::new();
    let mut markup = 0usize;
    let mut boundary = true;
    while let Some(next) = text[pos..].find(['<', '\'', '"', '/', '@', ';', '{', '}']) {
        let preceding = text[pos..pos + next].trim_end();
        if !preceding.is_empty() {
            boundary = preceding.ends_with(':');
        }
        pos += next;
        let tail = &text[pos..];
        if tail.starts_with("<!--") {
            pos = vue::comment(text, pos);
            continue;
        }
        if markup == 0 || tail.starts_with("@*") {
            if let Some(n) = trivia(text, pos) {
                if !tail.starts_with('/') && !tail.starts_with("@*") {
                    boundary = false;
                }
                pos += n;
                continue;
            }
        }
        if tail.starts_with("</") && markup > 0 {
            markup -= 1;
            pos += after(tail, ">");
            boundary = true;
            continue;
        }
        if tail.starts_with('<') && (markup > 0 || boundary) {
            if let Some((next, opens)) = component_tag(text, pos, visit) {
                if opens {
                    markup += 1;
                }
                pos = next;
                boundary = true;
                continue;
            }
        }
        if markup > 0 {
            if tail.starts_with("@{") {
                saved.push((markup, false));
                markup = 0;
                boundary = true;
                pos += 2;
            } else if tail.starts_with("@(") {
                pos = (block_end(text, pos + 2) + 1).min(text.len());
            } else if let Some(header) = control_header(tail) {
                pos = (block_end(text, pos + header) + 1).min(text.len());
                let rest = text[pos..].trim_start();
                if rest.starts_with('{') {
                    saved.push((markup, tail.starts_with("@if")));
                    markup = 0;
                    boundary = true;
                    pos = text.len() - rest.len() + 1;
                }
            } else if tail.starts_with('@') {
                pos += implicit_expression(tail);
            } else {
                pos += 1;
            }
            continue;
        }
        if tail.starts_with('{') {
            saved.push((0, false));
        } else if tail.starts_with('}') {
            let Some((previous, conditional)) = saved.pop() else {
                return pos + 1;
            };
            if conditional {
                if let Some((start, more)) = else_body(text, pos + 1) {
                    saved.push((previous, more));
                    pos = start;
                    boundary = true;
                    continue;
                }
            }
            markup = previous;
        }
        boundary = tail.starts_with([';', '{', '}']);
        pos += 1;
    }
    text.len()
}

fn control_header(s: &str) -> Option<usize> {
    re!(r"^@(?:if|for|foreach|while|switch|lock|using)\s*\(")
        .find(s)
        .map(|m| m.end())
}

// Foreach variables are visible in the body, not in the collection
// expression or the statement following the loop.
pub(crate) fn foreach_scopes(code: &str) -> impl Iterator<Item = (&str, Range<usize>)> {
    re!(r"\bforeach\s*\(\s*(?:ref\s+)?[\w.<>?,\[\]]+\s+@?(\w+)\s+in\b")
        .captures_iter(code)
        .filter_map(|m| {
            let start = m.get(0)?.start();
            let open = start + code[start..].find('(')?;
            let close = block_end(code, open + 1);
            let body = code.get(close + 1..)?.trim_start();
            let start = code.len() - body.len();
            let end = if body.starts_with('{') {
                block_end(code, start + 1)
            } else {
                start + body.find(';')?
            };
            Some((m.get(1)?.as_str(), start..end))
        })
}

// The same transition applies inside an element and at document scope.
// Return the body start and whether another branch may follow it.
fn else_body(text: &str, mut pos: usize) -> Option<(usize, bool)> {
    let next = re!(r"^\s*else\b(?:\s+if\s*\()?").find(&text[pos..])?;
    pos += next.end();
    let conditional = next.as_str().ends_with('(');
    if conditional {
        pos = (block_end(text, pos) + 1).min(text.len());
    }
    let rest = text[pos..].trim_start();
    rest.starts_with('{')
        .then(|| (text.len() - rest.len() + 1, conditional))
}

fn control<'a>(
    text: &'a str,
    pos: usize,
    mut conditional: bool,
    visit: &mut impl FnMut(usize, Site<'a>),
) -> usize {
    let rest = text[pos..].trim_start();
    if !rest.starts_with('{') {
        return pos;
    }
    let mut start = text.len() - rest.len() + 1;
    loop {
        let end = block_markup(text, start, visit);
        if !conditional {
            return end;
        }
        let Some(next) = else_body(text, end) else {
            return end;
        };
        (start, conditional) = next;
    }
}

pub(super) fn scan<'a>(text: &'a str, mut visit: impl FnMut(usize, Site<'a>)) {
    // A page-level statement block can bind a local delegate that shadows
    // the method. Leave those documents to the existing member resolver.
    let implicit_calls = !text.contains("@{");
    let mut pos = 0;
    while let Some(next) = text[pos..].find(['<', '@', '{']) {
        pos += next;
        let s = &text[pos..];
        if s.starts_with("<!--") {
            pos = vue::comment(text, pos);
        } else if s.starts_with("@@") {
            pos += 2;
        } else if s.starts_with('<') {
            pos = component_tag(text, pos, &mut visit).map_or(pos + 1, |(next, _)| next);
        } else if let Some(rest) = s.strip_prefix("@*") {
            pos += 2 + after(rest, "*@");
        } else if let Some(header) = control_header(s) {
            let end = block_end(text, pos + header);
            pos = control(
                text,
                (end + 1).min(text.len()),
                s.starts_with("@if"),
                &mut visit,
            );
        } else if s.starts_with("@{") {
            pos = block_markup(text, pos + 2, &mut visit);
        } else if s.starts_with("@(") {
            let end = block_end(text, pos + 2);
            if implicit_calls && end < text.len() {
                let body = text[pos + 2..end].trim();
                if let Some(name) = re!(r"^([A-Za-z_]\w*)\s*\(\s*\)$")
                    .captures(body)
                    .and_then(|m| m.get(1))
                {
                    visit(pos, Site::PageMethod(name.as_str()));
                }
            }
            pos = (end + 1).min(text.len());
        } else if let Some(open) = re!(r"^@(?:code|functions)\s*\{").find(s) {
            let start = pos + open.end();
            let end = block_end(text, start);
            visit(pos, Site::Code(start..end));
            pos = (end + 1).min(text.len());
        } else if let Some(d) =
            re!(r"^@(using|inject|model)[ \t]+([\w.]+)(?:<[^>\n]*>)?(?:[ \t]+(\w+))?").captures(s)
        {
            let (Some(full), Some(target)) = (d.get(0), d.get(2)) else {
                break;
            };
            let target = target.as_str();
            match &d[1] {
                "using" => visit(pos, Site::Using(target)),
                "model" => visit(pos, Site::Type(target, "Model")),
                _ => {
                    if let Some(name) = d.get(3) {
                        visit(pos, Site::Type(target, name.as_str()));
                    }
                }
            }
            pos += full.end();
        } else {
            let end = implicit_expression(s);
            // Razor transitions are not C# expressions inside email
            // addresses. Restrict this to a complete argument-free call.
            if implicit_calls
                && s.starts_with('@')
                && !text[..pos].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            {
                if let Some(call) = re!(r"^@([A-Za-z_]\w*)\([ \t]*\)$").captures(&s[..end]) {
                    if let Some(name) = call.get(1) {
                        visit(pos, Site::PageMethod(name.as_str()));
                    }
                }
            }
            pos += end;
        }
    }
}

pub(crate) fn razor(path: &str, text: &str, document: Entity) -> Parsed {
    let mut blocks = Vec::new();
    scan(text, |_, site| {
        if let Site::Code(range) = site {
            blocks.push(range);
        }
    });
    let mut parsed = Parsed::default();
    if !blocks.is_empty() {
        let prefix = b"class __Razor {\n";
        let mut source = prefix.to_vec();
        source.extend(text.bytes().map(|b| if b == b'\n' { b } else { b' ' }));
        for range in blocks {
            let block = &text[range.clone()];
            let dest = &mut source[prefix.len()..][range.clone()];
            dest.copy_from_slice(&member_syntax(block));
            // Leave an unmatched outer brace visible to tree-sitter.
            if range.end == text.len() {
                source[prefix.len() + range.start - 1] = b'{';
            }
        }
        source.extend_from_slice(b"\n}");
        parsed = crate::syntax::razor_members(path, &source);
        parsed.entities.retain_mut(|entity| {
            let Some(member) = entity.name.strip_prefix("__Razor.") else {
                return false;
            };
            entity.name = format!("{}.{member}", document.name);
            true
        });
    }
    parsed.entities.insert(0, document);
    parsed
}

#[test]
fn razor_implicit_calls_require_page_scope_and_no_arguments() {
    for (text, expected) in [
        (
            "@functions {int Pick(){return 1;}}\n<p>@Pick()</p>",
            vec!["Pick"],
        ),
        ("@(Pick()) @( Pick( ) )", vec!["Pick", "Pick"]),
        ("@* @Pick() *@ <!-- @Pick() --> @@Pick()", vec![]),
        ("@@(Pick()) @(other.Pick()) @(Pick(1)) @(Pick()", vec![]),
        ("@{Func<int> Pick = () => 2;} @(Pick())", vec![]),
        ("@{Func<int> Pick = () => 2;} @Pick()", vec![]),
        ("a@Pick() @model.Page.Pick() @Pick(1) @Pick<T>()", vec![]),
        ("@functions {int Run() {return Pick();}}", vec![]),
    ] {
        let mut names = Vec::new();
        scan(text, |_, site| {
            if let Site::PageMethod(name) = site {
                names.push(name);
            }
        });
        assert_eq!(names, expected, "{text}");
    }
}
