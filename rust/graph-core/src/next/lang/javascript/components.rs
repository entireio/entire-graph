//! Svelte and Astro separate executable scripts from markup. Keep every byte
//! offset stable so the JS parser and relation pass share source locations.
use super::{vue, *};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct View {
    script: Vec<u8>,
    client: Vec<Range<usize>>,
    tags: Vec<(usize, usize, String)>,
    values: Vec<(usize, String)>,
    typed: bool,
    module: Option<Range<usize>>,
    module_typed: bool,
    instance: bool,
    unsupported: bool,
    unterminated: bool,
    expression_failure: Option<&'static str>,
}

impl View {
    pub fn apply(self, f: &mut File) {
        f.content = self.script;
        f.template_tags = self.tags;
        f.template_values = self.values;
        if self.instance && !f.content.is_empty() {
            f.svelte_module = self.module;
        }
    }
}

// Svelte module and instance imports may share a spelling. Keep their
// original byte positions while giving each scan its own source and symbols.
fn masked_scope(src: &[u8], module: &Range<usize>, in_module: bool) -> Vec<u8> {
    let mut out = src.to_vec();
    for (i, b) in out.iter_mut().enumerate() {
        if module.contains(&i) != in_module && !matches!(*b, b'\n' | b'\r') {
            *b = b' ';
        }
    }
    out
}

pub(crate) fn scope(file: &File, module: &Range<usize>, in_module: bool) -> File {
    let mut import_sites = file.import_sites.clone();
    if let Some(sites) = &mut import_sites {
        sites
            .declarations
            .retain(|at, _| module.contains(at) == in_module);
        sites
            .loaders
            .retain(|at, _| module.contains(at) == in_module);
        sites
            .locations
            .retain(|at, _| module.contains(at) == in_module);
    }
    File {
        path: file.path.clone(),
        id: file.id.clone(),
        language: file.language.clone(),
        content: masked_scope(&file.content, module, in_module),
        import_sites,
        symbols: file
            .symbols
            .iter()
            .filter(|s| s.kind == "component" || module.contains(&s.source_start_byte) == in_module)
            .cloned()
            .collect(),
        template_tags: if in_module {
            Vec::new()
        } else {
            file.template_tags.clone()
        },
        template_values: if in_module {
            Vec::new()
        } else {
            file.template_values.clone()
        },
        ..Default::default()
    }
}

pub(super) enum ScriptType {
    JavaScript,
    TypeScript,
}

pub(super) fn script_type(value: &str) -> Option<ScriptType> {
    match value
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        ""
        | "module"
        | "text/javascript"
        | "application/javascript"
        | "application/ecmascript"
        | "text/ecmascript" => Some(ScriptType::JavaScript),
        "application/typescript" | "text/typescript" => Some(ScriptType::TypeScript),
        _ => None,
    }
}

fn script_attributes(attrs: &str) -> Option<(bool, bool, bool)> {
    let (mut module, mut typed, mut unsupported) = (false, false, false);
    for attr in vue::attributes().captures_iter(attrs) {
        let value = attr
            .iter()
            .skip(2)
            .flatten()
            .next()
            .map_or("", |m| m.as_str());
        match &attr[1] {
            "module" => module = true,
            "context" if value == "module" => module = true,
            "lang" => match value {
                "js" | "javascript" => (),
                "ts" | "typescript" => typed = true,
                _ => unsupported = true,
            },
            "type" => typed |= matches!(script_type(value)?, ScriptType::TypeScript),
            _ => (),
        }
    }
    Some((module, typed, unsupported))
}

fn void_element(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[derive(Default)]
struct AstroSites<'a> {
    tags: Vec<(usize, &'a str)>,
    raw: Vec<Range<usize>>,
    calls: Vec<Range<usize>>,
}

// Only tag boundaries matter in raw content. Braces, including unmatched
// ones, are text. Consume quoted attributes and comments as whole spans so
// a literal closing tag inside one cannot end the block early.
fn astro_raw_end(src: &str, name: &str, mut pos: usize) -> Option<Range<usize>> {
    let mut depth = 1;
    while let Some(offset) = src[pos..].find('<') {
        pos += offset;
        let rest = &src[pos..];
        if rest.starts_with("<!--") {
            pos = vue::comment(src, pos);
            continue;
        }
        let Some(tag) =
            re!(r#"^<(/?)([A-Za-z_$][\w$.:\-]*)(?:\s(?:[^<>"']|"[^"]*"|'[^']*')*)?/?>"#)
                .captures(rest)
        else {
            pos += 1;
            continue;
        };
        let end = pos + tag[0].len();
        if tag[1].is_empty() && vue::raw_text(&tag[2]) && !tag[0].ends_with("/>") {
            pos = vue::raw_text_close(src, &tag[2], end)?.end;
            continue;
        }
        if &tag[2] == name {
            if &tag[1] == "/" {
                depth -= 1;
                if depth == 0 {
                    return Some(pos..end);
                }
            } else if !tag[0].ends_with("/>") {
                depth += 1;
            }
        }
        pos = end;
    }
    None
}

// Only a complete, direct call can enter the script view. Keep the
// expression's original bytes and use its braces as statement boundaries.
// Nested arguments, event handlers and arbitrary expressions stay masked.
fn attribute_call(value: &str) -> Option<Range<usize>> {
    let call = re!(r"^\{[ \t]*([a-zA-Z_$][\w$]*[ \t]*\([ \t]*(?:[a-zA-Z_$][\w$]*(?:\.[a-zA-Z_$][\w$]*)*)?[ \t]*\))[ \t]*\}")
        .captures(value)?.get(1)?;
    Some(call.range())
}

fn project_call(script: &mut [u8], src: &str, range: Range<usize>) {
    script[range.start - 1] = b';';
    script[range.end] = b';';
    script[range.clone()].copy_from_slice(&src.as_bytes()[range]);
}

// A template expression may contain delimiters inside JS strings, comments or
// regular expressions. Only opening tags in Astro expressions are render sites.
// Never pass the surrounding expression to the script call scanner.
fn template_end<'a>(
    src: &'a str,
    separator: u8,
    mut astro: Option<&mut AstroSites<'a>>,
    mut calls: Option<&mut Vec<Range<usize>>>,
) -> Option<(usize, bool)> {
    let mut raw = false;
    // JSX text is not JS. Remember the delimiter depth for each open tag
    // so a child expression can temporarily re-enter JS and nest more tags.
    let mut children = Vec::new();
    // Each ${...} re-enters the JS scanner until its matching brace.
    // Track depths explicitly so nested templates never recurse.
    let mut interpolations = Vec::new();
    let mut literal = false;
    let bytes = src.as_bytes();
    let (mut i, mut depth, mut operand) = (0, 0usize, true);
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || !b.is_ascii();
    while i < bytes.len() {
        let b = bytes[i];
        if literal {
            match b {
                b'\\' => i += 1,
                b'`' => {
                    literal = false;
                    operand = false;
                }
                b'$' if bytes.get(i + 1) == Some(&b'{') => {
                    i += 1;
                    depth += 1;
                    interpolations.push(depth);
                    literal = false;
                    operand = true;
                }
                _ => (),
            }
            i += 1;
            continue;
        }
        let js = separator == b'}' || depth > 0;
        let child = children.last() == Some(&depth);
        if b == b'<' && (child || operand) {
            if let Some(sites) = astro.as_deref_mut() {
                let rest = &src[i..];
                if child && rest.starts_with("</") {
                    i += rest.find('>')? + 1;
                    children.pop();
                    operand = false;
                    continue;
                }
                if child && rest.starts_with("<!--") {
                    i = vue::comment(src, i);
                    continue;
                }
                if rest.starts_with("<>") {
                    children.push(depth);
                    i += 2;
                    continue;
                }
                if let Some(m) = re!(r"^<([A-Za-z_$][\w$.:\-]*)[\s/>]").captures(rest) {
                    let name = m.get(1)?.as_str();
                    let attrs = &rest[1 + name.len()..];
                    // Attribute scanning collects no JSX tags, so this call
                    // cannot recurse further.
                    let count = sites.calls.len();
                    let (end, raw) = template_end(attrs, b'>', None, Some(&mut sites.calls))?;
                    let base = i + 1 + name.len();
                    for call in &mut sites.calls[count..] {
                        *call = base + call.start..base + call.end;
                    }
                    if name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
                        || name.contains('.')
                    {
                        sites.tags.push((i, name));
                    }
                    i += 2 + name.len() + end;
                    if !attrs[..end].trim_end().ends_with('/') && !void_element(name) {
                        if raw || vue::raw_text(name) {
                            let close = if vue::raw_text(name) {
                                vue::raw_text_close(src, name, i)?
                            } else {
                                astro_raw_end(src, name, i)?
                            };
                            sites.raw.push(i..close.start);
                            i = close.end;
                        } else {
                            children.push(depth);
                        }
                    }
                    operand = false;
                    continue;
                }
            }
        }
        if child && b != b'{' {
            i += 1;
            continue;
        }
        if depth == 0 && b == separator {
            return Some((i, raw));
        }
        if !js && b == b'{' && bytes[..i].trim_ascii_end().ends_with(b"=") {
            if let Some(calls) = calls.as_deref_mut() {
                if let Some(call) = attribute_call(&src[i..]) {
                    calls.push(i + call.start..i + call.end);
                }
            }
        }
        // Only a standalone attribute name can be an Astro directive.
        // The scanner already skips quoted values and nested JS expressions.
        if !js
            && separator == b'>'
            && b == b'i'
            && bytes
                .get(i.wrapping_sub(1))
                .is_some_and(u8::is_ascii_whitespace)
            && !bytes[..i].trim_ascii_end().ends_with(b"=")
            && src[i..].strip_prefix("is:raw").is_some_and(|s| {
                s.starts_with(['=', '/', '>']) || s.starts_with(char::is_whitespace)
            })
        {
            raw = true;
        }
        match b {
            b'/' if js && bytes.get(i + 1) == Some(&b'/') => {
                i += bytes[i..].iter().position(|&b| b == b'\n')?;
                continue;
            }
            b'/' if js && bytes.get(i + 1) == Some(&b'*') => {
                i += 4 + bytes[i + 2..].windows(2).position(|s| s == b"*/")?;
                continue;
            }
            b'/' if js && operand && bytes.get(i.wrapping_sub(1)) != Some(&b'<') => {
                let mut class = false;
                i += 1;
                loop {
                    match *bytes.get(i)? {
                        b'\\' => i += 1,
                        b'[' => class = true,
                        b']' => class = false,
                        b'/' if !class => break,
                        b'\r' | b'\n' => return None,
                        _ => (),
                    }
                    i += 1;
                }
                operand = false;
            }
            b'`' => literal = true,
            b'\'' | b'"' => {
                i += 1;
                while *bytes.get(i)? != b {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                operand = false;
            }
            b'{' | b'(' | b'[' => {
                depth += 1;
                operand = true;
            }
            b'}' | b')' | b']' => {
                if interpolations.last() == Some(&depth) {
                    if b != b'}' {
                        return None;
                    }
                    interpolations.pop();
                    literal = true;
                }
                depth = depth.saturating_sub(1);
                operand = false;
            }
            b if js && word(b) => {
                let start = i;
                while bytes.get(i + 1).is_some_and(|&b| word(b)) {
                    i += 1;
                }
                // Prefix operators and keywords can introduce regex literals.
                // A property named obj.typeof or a longer identifier cannot.
                operand = matches!(
                    &bytes[start..=i],
                    b"typeof"
                        | b"void"
                        | b"delete"
                        | b"new"
                        | b"await"
                        | b"yield"
                        | b"return"
                        | b"throw"
                        | b"case"
                        | b"in"
                        | b"instanceof"
                ) && !bytes[..start].trim_ascii_end().ends_with(b".");
            }
            b if b.is_ascii_whitespace() => (),
            _ => operand = !word(b) && b != b'.',
        }
        i += 1;
    }
    None
}

// The front-matter scope cannot see a callback's parameters or locals.
// Check those in the expression without indexing calls or declarations.
fn astro_expression(
    src: &str,
    failure: &mut Option<&'static str>,
    mut add_tag: impl FnMut(usize, &str),
    mut add_call: impl FnMut(Range<usize>),
) -> Option<usize> {
    let mut sites = AstroSites::default();
    let (end, _) = template_end(src, b'}', Some(&mut sites), None)?;
    if src[..end].contains("=>") || src[..end].contains("function") {
        sites.calls.clear();
    }
    if sites.tags.is_empty() && sites.calls.is_empty() {
        return Some(end);
    }
    // Raw text is not TSX. Keep byte offsets stable for the binding pass.
    let mut expression = std::borrow::Cow::Borrowed(&src[..end]);
    for range in sites.raw {
        expression
            .to_mut()
            .replace_range(range.clone(), &" ".repeat(range.len()));
    }
    match crate::syntax::js_scopes::InlineBindings::tsx(&expression) {
        Ok(bindings) => {
            for call in sites.calls {
                if let Some((name, _)) = src[call.clone()].split_once('(') {
                    if !bindings.shadows(name.trim_end(), call.start) {
                        add_call(call);
                    }
                }
            }
            for (offset, name) in sites.tags {
                let root = name.split_once('.').map_or(name, |(root, _)| root);
                if !bindings.shadows(root, offset) {
                    add_tag(offset, name);
                }
            }
        }
        Err(code) => *failure = Some(code),
    }
    Some(end)
}

// Only names introduced by the active branch hide an imported tag.
// A nested block with the same alias must restore the outer binding on exit.
#[derive(Default)]
struct TemplateLocals {
    bindings: Vec<(usize, String)>,
    active: std::collections::HashMap<String, usize>,
}

impl TemplateLocals {
    // Control blocks and element children both introduce scopes. Several
    // declarations may belong to the same branch or slot.
    fn leave_to(&mut self, depth: usize) {
        while self
            .bindings
            .last()
            .is_some_and(|(level, _)| *level > depth)
        {
            let Some((_, name)) = self.bindings.pop() else {
                break;
            };
            let Some(count) = self.active.get_mut(&name) else {
                continue;
            };
            *count -= 1;
            if *count == 0 {
                self.active.remove(&name);
            }
        }
    }

    fn enter(&mut self, directive: &str, depth: usize) {
        let (kind, body) = directive
            .split_once(char::is_whitespace)
            .unwrap_or((directive, ""));
        let pattern = match kind {
            // Only the binding and optional index introduce names. A
            // trailing key expression can itself contain the word "as".
            "#each" => {
                re!(r"(?s)\s+as\s+((?:[\w$]+|\{.*\}|\[.*\])(?:\s*,\s*[\w$]+)?)\s*(?:\(.*\))?\s*$")
                    .captures(body)
                    .and_then(|m| m.get(1).map(|name| name.as_str()))
            }
            "#await" => re!(r"\s+(?:then|catch)\s+")
                .find_iter(body)
                .last()
                .map(|m| &body[m.end()..]),
            ":then" | ":catch" => Some(body),
            // Skip defaults inside a destructuring pattern. Names in the
            // initializer refer to values, not new bindings.
            "@const" => template_end(body, b'=', None, None).map(|(eq, _)| &body[..eq]),
            "#snippet" => body
                .split_once('(')
                .and_then(|(_, args)| args.trim_end().strip_suffix(')')),
            _ => None,
        };
        if let Some(pattern) = pattern {
            self.bind(pattern, depth);
        }
    }

    fn bind(&mut self, pattern: &str, depth: usize) {
        let pattern = pattern.trim();
        let names = if re!(r"^[\w$]+(?:\s*,\s*[\w$]+)*$").is_match(pattern) {
            pattern.split(',').map(|n| n.trim().to_owned()).collect()
        } else {
            crate::syntax::js_scopes::template_parameters(pattern)
        };
        for name in names {
            *self.active.entry(name.clone()).or_default() += 1;
            self.bindings.push((depth, name));
        }
    }

    /// The attributes whose whole value is one name, as in
    /// `on:click={save}` or the shorthand `{save}`, that no block or slot
    /// around the element binds. Offsets are relative to `attrs`.
    fn bare_values<'a>(&self, attrs: &'a str) -> Vec<(usize, &'a str)> {
        let mut found = Vec::new();
        let mut quote = None;
        let mut pos = 0;
        while let Some(open) = attrs[pos..].find(['{', '"', '\'']) {
            pos += open;
            let token = attrs.as_bytes()[pos];
            if token != b'{' {
                match quote {
                    None => quote = Some((token, pos)),
                    Some((delimiter, _)) if delimiter == token => quote = None,
                    _ => {}
                }
                pos += 1;
                continue;
            }
            let open = pos;
            let rest = &attrs[open + 1..];
            let Some((end, _)) = template_end(rest, b'}', None, None) else {
                break;
            };
            pos = open + end + 2;
            // Only one interpolation fills the attribute. Even whitespace
            // outside the braces makes a string instead of a callback.
            let start = if let Some((delimiter, start)) = quote {
                if start + 1 != open || attrs.as_bytes().get(pos) != Some(&delimiter) {
                    continue;
                }
                quote = None;
                pos += 1;
                start
            } else {
                open
            };
            let expression = &rest[..end];
            let name = expression.trim();
            let next = &attrs[pos..];
            if !(next.is_empty()
                || next.starts_with(['/', '>'])
                || next.starts_with(char::is_whitespace))
                || !crate::syntax::js_scopes::template_identifier(name)
                || self.active.contains_key(name)
            {
                continue;
            }
            // A let: alias declares the name. Allow spaces around the equals sign.
            let before = &attrs[..start];
            if let Some(prefix) = before.trim_end().strip_suffix('=') {
                if prefix
                    .split_whitespace()
                    .next_back()
                    .is_some_and(|attr| attr.starts_with("let:"))
                {
                    continue;
                }
            } else if start != open || !(before.is_empty() || before.ends_with(char::is_whitespace))
            {
                continue;
            }
            let lead = expression.len() - expression.trim_start().len();
            found.push((open + 1 + lead, name));
        }
        found
    }

    fn slots(&mut self, attrs: &str, depth: usize) {
        if !attrs.contains("let:") {
            return;
        }
        let mut pos = 0;
        while let Some(attr) = vue::attributes().captures_at(attrs, pos) {
            let Some(tag) = attr.get(0) else {
                break;
            };
            pos = tag.end();
            let mut value = attr.iter().skip(2).flatten().next().map(|v| v.as_str());
            // Unquoted Svelte expressions can include whitespace, strings
            // and nested patterns. Consume them as a single attribute.
            if let Some(v) = attr
                .get(4)
                .or_else(|| attr.get(1))
                .filter(|v| v.as_str().starts_with('{'))
            {
                let rest = &attrs[v.start()..];
                let Some((end, _)) = template_end(&rest[1..], b'}', None, None) else {
                    break;
                };
                pos = v.start() + end + 2;
                value = Some(&attrs[v.start()..pos]);
            }
            if let Some(name) = attr[1].strip_prefix("let:") {
                let alias = value.and_then(|v| v.strip_prefix('{')?.strip_suffix('}'));
                self.bind(alias.unwrap_or(name), depth);
            }
        }
    }
}

// An omitted HTML end tag before a script must not leave the component
// permanently nested. Keep explicit parents such as svelte:head on the stack.
fn optional_end(name: &str) -> bool {
    matches!(
        name,
        "p" | "li"
            | "dt"
            | "dd"
            | "rt"
            | "rp"
            | "option"
            | "optgroup"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "colgroup"
    )
}

fn close_parent(parents: &mut Vec<&str>, closing: &str) {
    while parents
        .last()
        .is_some_and(|&name| name != closing && optional_end(name))
    {
        parents.pop();
    }
    if parents.last() == Some(&closing) {
        parents.pop();
    }
}

// A front matter fence occupies its own line. A later horizontal rule in
// markup must never begin a script.
fn front_matter(text: &str, view: &mut View) -> usize {
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next() else { return 0 };
    if open.trim_start_matches('\u{feff}').trim_end() != "---" {
        return 0;
    }
    let mut offset = open.len();
    for line in lines {
        if line.trim_end() == "---" {
            view.script[open.len()..offset].copy_from_slice(&text.as_bytes()[open.len()..offset]);
            view.typed = true;
            return offset + line.len();
        }
        offset += line.len();
    }
    view.unterminated = true;
    text.len()
}

pub(crate) fn view(file: &File) -> View {
    let text = String::from_utf8_lossy(&file.content);
    let mut v = View {
        script: text
            .bytes()
            .map(|b| if matches!(b, 10 | 13) { b } else { b' ' })
            .collect(),
        ..Default::default()
    };
    let svelte = file.language == "Svelte";
    let mut pos = if svelte {
        0
    } else {
        front_matter(&text, &mut v)
    };
    let capture_calls = !svelte && pos != 0;
    let (mut line, mut counted) = (1, 0);
    let mut parents = Vec::new();
    let mut locals = TemplateLocals::default();
    let mut add_tag = |pos: usize, name: &str| {
        line += text.as_bytes()[counted..pos]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        counted = pos;
        v.tags.push((pos, line, name.into()));
    };
    while let Some(i) = text[pos..].find(['<', '{']) {
        pos += i;
        let rest = &text[pos..];
        if rest.starts_with("<!--") {
            pos = vue::comment(&text, pos);
            continue;
        }
        if rest.starts_with('{') {
            // A closing Svelte control block starts with a slash but is not a regex.
            let closing = svelte && re!(r"^\{/(?:if|each|await|key|snippet)\s*\}").is_match(rest);
            let end = if closing {
                rest[1..].find('}')
            } else if svelte {
                // A directive's first operand can be a regex literal.
                let prefix =
                    re!(r"^(?:#(?:if|each|await|key)|:else\s+if|@(?:html|render|debug))\s+")
                        .find(&rest[1..])
                        .map_or(0, |m| m.end());
                template_end(&rest[1 + prefix..], b'}', None, None).map(|(end, _)| prefix + end)
            } else {
                astro_expression(
                    &rest[1..],
                    &mut v.expression_failure,
                    |offset, name| add_tag(pos + 1 + offset, name),
                    |call| {
                        if !capture_calls {
                            return;
                        }
                        let base = pos + 1;
                        project_call(&mut v.script, &text, base + call.start..base + call.end);
                    },
                )
            };
            let Some(end) = end else {
                v.unterminated = true;
                break;
            };
            if svelte {
                let directive = &rest[1..1 + end];
                // A sibling branch closes the previous one before binding
                // its own names, just like a closing control tag.
                if closing || directive.starts_with(':') {
                    close_parent(&mut parents, "#");
                    locals.leave_to(parents.len());
                }
                if directive.starts_with(['#', ':']) {
                    parents.push("#");
                }
                if directive.starts_with(['#', ':', '@']) {
                    locals.enter(directive, parents.len());
                }
            }
            pos += end + 2;
            continue;
        }
        if rest.starts_with("</") {
            let Some(end) = rest.find('>') else {
                v.unterminated = true;
                break;
            };
            let closing = rest[2..end].trim();
            close_parent(&mut parents, closing);
            locals.leave_to(parents.len());
            pos += end + 1;
            continue;
        }
        let Some(name) = re!(r"^<[A-Za-z_$][\w$.:\-]*").find(rest) else {
            pos += 1;
            continue;
        };
        let attrs = &rest[name.end()..];
        let mut calls = Vec::new();
        let capture = capture_calls.then_some(&mut calls);
        let Some((stop, raw)) = template_end(attrs, b'>', None, capture) else {
            v.unterminated = true;
            break;
        };
        let base = pos + name.end();
        for call in calls {
            project_call(&mut v.script, &text, base + call.start..base + call.end);
        }
        let end = base + stop + 1;
        let name = &name.as_str()[1..];
        let attrs = &attrs[..stop];
        if vue::raw_text(name) && !attrs.trim_end().ends_with('/') {
            // Inline scripts in Astro are browser code, outside front matter.
            if svelte && name == "script" {
                while parents.last().is_some_and(|name| optional_end(name)) {
                    parents.pop();
                }
                locals.leave_to(parents.len());
            }
            if svelte && parents.is_empty() && name == "script" {
                let Some(close) = re!(r"</script\s*>").find_at(&text, end) else {
                    v.unterminated = true;
                    break;
                };
                if let Some((module, typed, unsupported)) = script_attributes(attrs) {
                    let range = end..close.start();
                    v.script[range.clone()].copy_from_slice(&text.as_bytes()[range.clone()]);
                    v.unsupported |= unsupported;
                    if module {
                        v.module = Some(range);
                        v.module_typed = typed;
                    } else {
                        v.instance = true;
                        v.typed = typed;
                    }
                }
                pos = close.end();
            } else if let Some(close) = vue::raw_text_close(&text, name, end) {
                if !svelte
                    && name == "script"
                    && attrs.trim().is_empty()
                    && matches!(text, std::borrow::Cow::Borrowed(_))
                {
                    v.client.push(end..close.start);
                }
                pos = close.end;
            } else {
                v.unterminated = !svelte;
                break;
            }
            continue;
        }
        if svelte {
            for (at, value) in locals.bare_values(attrs) {
                v.values.push((base + at, value.to_owned()));
            }
        }
        if name.as_bytes()[0].is_ascii_uppercase() || name.contains('.') {
            let root = name.split_once('.').map_or(name, |(root, _)| root);
            if !locals.active.contains_key(root) {
                add_tag(pos, name);
            }
        }
        if !attrs.trim_end().ends_with('/') && !void_element(name) {
            if svelte {
                parents.push(name);
                // let: applies to the children, not the opening component.
                locals.slots(attrs, parents.len());
            } else if raw {
                let Some(close) = astro_raw_end(&text, name, end) else {
                    v.unterminated = true;
                    break;
                };
                pos = close.end;
                continue;
            }
        }
        pos = end;
    }
    // Astro front matter is complete before the first render site. A broken
    // template tail does not invalidate that script or earlier render sites.
    if v.unsupported || (svelte && v.unterminated) {
        v.script.clear();
        v.tags.clear();
        v.values.clear();
    }
    v
}

pub(crate) fn parse(file: &File) -> (Parsed, View) {
    let v = view(file);
    // Keep the original inventory symbols, including Astro's document ID.
    let mut result = super::parse(&file.path, &file.language, &file.content);
    if file.language == "Astro" {
        let document = &result.entities[0];
        result.entities.push(simple(
            "component",
            &document.name,
            &format!("Astro component {}", document.name),
            1,
            document.end_line,
            &document.name,
        ));
    }
    if v.unsupported || v.unterminated {
        let (code, reason) = if v.unsupported {
            ("E_UNSUPPORTED_LANGUAGE", "script language is not supported")
        } else {
            (
                "E_PARSE_ERROR",
                "component markup or script block is unterminated",
            )
        };
        result.failures.push(Diagnostic {
            code: code.into(),
            file_path: file.path.clone(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness: if file.language == "Astro" {
                "component inventory retained, but the unterminated region was skipped"
            } else {
                "component inventory retained, but script declarations and relations are unavailable"
            }.into(),
            detail: format!("{} {reason}", file.language),
            ..Default::default()
        });
    }
    if !v.script.trim_ascii().is_empty() {
        let mut parse_scope = |src: &[u8], typed: bool| {
            let (lang, ext) = if typed {
                ("TypeScript", "ts")
            } else {
                ("JavaScript", "js")
            };
            let mut scripts = crate::syntax::parse(&format!("{}.{ext}", file.path), lang, src);
            for d in scripts.failures.iter_mut().chain(&mut scripts.warnings) {
                d.file_path.clone_from(&file.path);
            }
            result.entities.append(&mut scripts.entities);
            if let Some(mut sites) = scripts.import_sites {
                let combined = result.import_sites.get_or_insert_with(Default::default);
                combined.declarations.append(&mut sites.declarations);
                combined.locations.append(&mut sites.locations);
                combined.loaders.append(&mut sites.loaders);
            }
            result.failures.append(&mut scripts.failures);
            result.warnings.append(&mut scripts.warnings);
        };
        if let Some(module) = v.module.as_ref().filter(|_| v.instance) {
            parse_scope(&masked_scope(&v.script, module, true), v.module_typed);
            parse_scope(&masked_scope(&v.script, module, false), v.typed);
            result.entities[1..].sort_by_key(|e| e.source_start_byte);
        } else {
            parse_scope(&v.script, v.typed || v.module_typed);
        }
    }
    let (mut previous, mut lines) = (0, 0);
    for range in &v.client {
        let Some(src) = file.content.get(range.clone()) else {
            continue;
        };
        lines += file.content[previous..range.start]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        previous = range.start;
        crate::syntax::js_scopes::astro_client::append(
            &file.path,
            src,
            range.start,
            lines,
            &mut result,
        );
    }
    if !v.client.is_empty() {
        result.entities[2..].sort_by_key(|e| e.source_start_byte);
    }
    if let Some(code) = v.expression_failure {
        result.failures.push(Diagnostic {
            code: code.into(),
            file_path: file.path.clone(),
            severity: "warning".into(),
            effect_scope: "file".into(),
            effect_on_semantic_completeness:
                "render sites in incomplete Astro expressions were skipped".into(),
            detail: "Astro expression binding scan exceeded its parser limit".into(),
            ..Default::default()
        });
    }
    (result, v)
}

#[test]
fn astro_attribute_calls_stay_in_the_frontmatter_scope() {
    let text = r#"---
const getHtml = async () => "hello"
function normalizeImageUrl(src: string) { return src }
---
<Fragment set:html={getHtml()} />
{og.image && <meta property="og:image" content={normalizeImageUrl(og.image.src)} />}
<input value="{quoted()}" />
{items.map(getHtml => <Fragment set:html={getHtml()} />)}
<pre is:raw><span title={rawText()} /></pre>
<script>const html = '<span title={client()} />'</script>
"#;
    let file = File {
        path: "page.astro".into(),
        language: "Astro".into(),
        content: text.as_bytes().to_vec(),
        ..Default::default()
    };
    let parsed = view(&file);
    assert!(parsed.expression_failure.is_none());
    assert!(!parsed.unterminated);
    let projection = std::str::from_utf8(&parsed.script).expect("script");
    assert_eq!(projection.len(), text.len());
    let mut expected = String::from_utf8(
        text.bytes()
            .map(|b| if b == b'\n' { b } else { b' ' })
            .collect(),
    )
    .expect("text");
    let end = text.find("\n---\n").expect("front matter");
    expected.replace_range(4..end, &text[4..end]);

    for expression in ["{getHtml()}", "{normalizeImageUrl(og.image.src)}"] {
        let start = text.find(expression).expect("expression");
        let call = &expression[1..expression.len() - 1];
        expected.replace_range(start..start + expression.len(), &format!(";{call};"));
    }

    assert_eq!(projection, expected);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, language: &str, text: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            id: path.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn markup_and_styles_never_become_scripts_or_render_sites() {
        let input = file(
            "Page.svelte",
            "Svelte",
            concat!(
                "<!-- <script>function fake() {}</script> <Ghost/> -->\r\n",
                "<script context='module'>export function setup() {}</script>\r\n",
                "<style>body {content:'<Ghost/>'}</style>\r\n",
                "<script lang='ts'>\r\nfunction start(v: string) { setup() }\r\n</script>\r\n",
                "<div data-note='<Ghost/>'>{'<Ghost/>'}</div>\r\n",
                "<Card show={count > 0}/>"
            ),
        );
        let (result, v) = parse(&input);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert_eq!(v.script.len(), input.content.len());
        assert_eq!(v.tags.len(), 1);
        assert_eq!(v.tags[0].1, 8);
        assert_eq!(v.tags[0].2, "Card");
        assert_eq!(
            result
                .entities
                .iter()
                .map(|e| (e.name.as_str(), e.start_line))
                .collect::<Vec<_>>(),
            [("Page", 1), ("setup", 2), ("start", 5)]
        );
        let astro = file(
            "Page.astro",
            "Astro",
            "<script>function fake() {}</script>\n---\nfunction fake2() {}\n---",
        );
        assert!(view(&astro).script.trim_ascii().is_empty());
    }

    #[test]
    fn broken_blocks_keep_component_inventory_and_report_the_original_path() {
        for (input, code) in [
            (
                file("A.svelte", "Svelte", "<script lang='coffee'>x = 1</script>"),
                "E_UNSUPPORTED_LANGUAGE",
            ),
            (
                file("A.astro", "Astro", "---\nconst x = 1"),
                "E_PARSE_ERROR",
            ),
            (
                file("A.svelte", "Svelte", "<script>function bad() {"),
                "E_PARSE_ERROR",
            ),
            (
                file("A.astro", "Astro", "---\nfunction broken( {\n---\n"),
                "E_PARSE_ERROR",
            ),
        ] {
            let parsed = crate::parse(&input);
            assert!(parsed.entities.iter().any(|e| e.kind == "component"));
            assert!(
                parsed
                    .failures
                    .iter()
                    .any(|d| d.file_path == input.path && d.code == code),
                "{:?}",
                parsed.failures
            );
        }
    }

    #[test]
    fn only_top_level_svelte_javascript_is_component_code() {
        let page = file("Page.svelte","Svelte",concat!(
            "<svelte:head><meta charset='utf-8'><script>function analytics() {}</script></svelte:head>\n",
            "<div><script lang='coffee'>broken(</script></div>\n",
            "<script type='application/ld+json'>{\"name\":\"Page\"}</script>\n",
            "{#if enabled}<script>function injected() {}</script>{/if}\n",
            "<script type='text/javascript; charset=utf-8'>function actual() {}</script>\n"
        ));
        let (result, _) = parse(&page);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
        assert_eq!(
            result
                .entities
                .iter()
                .map(|e| (e.name.as_str(), e.start_line))
                .collect::<Vec<_>>(),
            [("Page", 1), ("actual", 5)]
        );
    }

    #[test]
    fn markup_truncation_before_script_is_a_partial_failure() {
        for malformed in [
            "<div title='open>",
            "{unclosed",
            r#"{`outer ${`inner`} }"#,
            r#"{`outer ${`inner` `}"#,
            r#"{`outer ${`inner ${foo}`}"#,
            r#"{`outer ${`inner`)`}"#,
        ] {
            let page = file(
                "Page.svelte",
                "Svelte",
                &format!("{malformed}\n<script>function lost() {{}}</script>"),
            );
            let (result, _) = parse(&page);
            assert!(!result.entities.iter().any(|s| s.name == "lost"));
            assert!(result
                .failures
                .iter()
                .any(|d| d.code == "E_PARSE_ERROR" && d.file_path == "Page.svelte"));
        }
    }

    #[test]
    fn module_and_instance_scripts_resolve_their_own_bindings() {
        let page = concat!(
            "<script module>\n",
            "import { run } from './server'\n",
            "import Card from './Server.svelte'\n",
            "export function server() { run() }\n",
            "run()\n</script>\n",
            "<script lang='ts'>\n",
            "import { run } from './client'\n",
            "import Card from './Client.svelte'\n",
            "function browser(n: number) { run() }\n",
            "run()\n</script>\n",
            "<Card/>"
        );
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![
                    file("Page.svelte", "Svelte", page),
                    file("server.ts", "TypeScript", "export function run() {}"),
                    file("client.ts", "TypeScript", "export function run() {}"),
                    file("Server.svelte", "Svelte", "<span/>"),
                    file("Client.svelte", "Svelte", "<span/>"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r)
                }
            });
            assert_eq!(calls.len(), 5, "{calls:?}");
            for (from, to, line) in [
                ("function:server", "server.ts:function:run", 4),
                ("function:browser", "client.ts:function:run", 10),
                ("component:Page", "server.ts:function:run", 5),
                ("component:Page", "client.ts:function:run", 11),
                ("component:Page", "Client.svelte:component:Client", 13),
            ] {
                let edge = calls
                    .iter()
                    .find(|r| r.from_id.ends_with(from) && r.to_id.ends_with(to))
                    .unwrap_or_else(|| panic!("{from} -> {to}: {calls:?}"));
                assert_eq!(edge.resolution, "import_resolved");
                if full {
                    assert_eq!(edge.evidence[0].start_line, line);
                }
            }
        }
    }

    #[test]
    fn nested_templates_keep_script_calls_and_render_locations() {
        let source = concat!(
            "<script>\nimport Card from './Card.svelte'\n",
            "import { run } from './api'\nfunction save() { run() }\n</script>\n",
            r#"<p>{`outer ${`{`}`}</p>"#,
            "\n",
            r#"<div title={`é ${`<Card/> ${run()}`}`}></div>"#,
            "\n",
            "<Card/>",
        );
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![
                    file("Page.svelte", "Svelte", source),
                    file("Card.svelte", "Svelte", "<p/>"),
                    file("api.ts", "TypeScript", "export function run() {}"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let page = &inv.files[0];
            assert!(page
                .symbols
                .iter()
                .any(|s| s.name == "save" && s.start_line == 4));
            assert_eq!(
                page.template_tags,
                [(source.rfind('<').unwrap(), 8, "Card".into())]
            );
            let mut calls = vec![];
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r)
                }
            });
            assert_eq!(calls.len(), 2, "{calls:?}");
            for (from, to, line) in [
                (":function:save", ":function:run", 4),
                (":component:Page", ":component:Card", 8),
            ] {
                let call = calls
                    .iter()
                    .find(|r| r.from_id.ends_with(from) && r.to_id.ends_with(to))
                    .unwrap();
                if full {
                    assert_eq!(call.evidence.len(), 1);
                    assert_eq!(call.evidence[0].start_line, line);
                    assert_eq!(call.evidence[0].file_path, "Page.svelte");
                }
            }
        }
    }

    #[test]
    fn literals_and_optional_end_tags_do_not_hide_component_scripts() {
        for markup in [
            r#"{`a ${`b ${`{`}`}`}"#,
            r#"{`a ${`b ${/[}`]/.test(x) ? "}" : '{'}`}`}"#,
            r#"{`a ${`b ${({ value: 1 /* ` } */ }).value}`}`}"#,
            r#"{`escaped \${ and \` ${`}`}`}"#,
            r#"<p>{/"/.test(value)}</p>"#,
            r#"<p>{typeof /"/}</p>"#,
            r#"<p>{void /["}]/.test(value)}</p>"#,
            r#"<p>{(() => { return /"/.test(value) })()}</p>"#,
            "<p>{obj.typeof / 2 + sometypeof / 3}</p>",
            r#"<div class:active={/["}/]/.test(value)}></div>"#,
            r#"{#if ready}<p>content</p>{/if}"#,
            r#"{#if /"/.test(value)}<p>x{/if}"#,
            "{#if a}<p>x{/if}",
            "<ul>{#each xs as x}<li>{x}{/each}</ul>",
            "{#if a}{#if b}<p>x{/if}{/if}",
            "<p>text",
            "<ul><li>one<li>two</ul>",
            "<li>item",
        ] {
            let page = file(
                "Page.svelte",
                "Svelte",
                &format!("{markup}\n<script>function alive() {{}}</script>"),
            );
            let (parsed, _) = parse(&page);
            assert!(
                parsed.failures.is_empty(),
                "{markup}: {:?}",
                parsed.failures
            );
            assert!(
                parsed
                    .entities
                    .iter()
                    .any(|e| e.name == "alive" && e.start_line == 2),
                "{markup}"
            );
        }
    }

    #[test]
    fn astro_native_raw_text_in_expressions_preserves_only_real_renders() {
        let src = concat!(
            "---\nimport Card from './Card.astro'; import Next from './Next.astro'\n---\n",
            "{true && <script is:inline>window.html = '<Card />';</script>}\n",
            "{show && <section>{ready && <style>.a{content:'<Card/>'}</style>}<Next/></section>}\n",
            "{items.map(Next => <><script>const raw = 'é { <Card/>';</script><Next/></>)}\n",
            "{show && <><script is:raw>let tag = '<script><Card/>';</script><Next/></>}\n",
            "<div is:raw><script>let text = '</div>';</script><Card/></div>\n",
            "<Next/>"
        );
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![
                    file("Page.astro", "Astro", src),
                    file("Card.astro", "Astro", "<div/>"),
                    file("Next.astro", "Astro", "<div/>"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r);
                }
            });
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert!(calls[0].to_id.ends_with(":component:Next"), "{calls:?}");
            if full {
                let lines: Vec<_> = calls[0].evidence.iter().map(|e| e.start_line).collect();
                assert_eq!(lines, [5, 7, 9]);
            }
        }
    }

    #[test]
    fn astro_raw_text_uses_native_tag_boundaries_inside_and_outside_expressions() {
        for name in [
            "script", "style", "textarea", "title", "iframe", "noscript", "xmp", "noembed",
            "noframes",
        ] {
            let close = name.to_ascii_uppercase();
            let markup = format!(
                "<{name} data-limit={{a > b}}></{name}More>{{'<Ghost/>'</{close} ><{name}/><Live/>"
            );
            for src in [markup.clone(), format!("{{ready && <>{markup}</>}}")] {
                let v = view(&file("Page.astro", "Astro", &src));
                assert!(!v.unterminated, "{src}");
                assert_eq!(
                    v.tags,
                    [(src.find("<Live").unwrap(), 1, "Live".into())],
                    "{src}"
                );
            }
        }
        let src = "{ready && <><Script><Card/></Script><Style/><UI.Title/></>}";
        let v = view(&file("Page.astro", "Astro", src));
        assert_eq!(
            v.tags
                .iter()
                .map(|(_, _, name)| name.as_str())
                .collect::<Vec<_>>(),
            ["Script", "Card", "Style", "UI.Title"]
        );
    }

    #[test]
    fn astro_raw_children_do_not_render_or_disrupt_following_expressions() {
        let src = concat!(
            "---\nimport Card from './Card.astro'; import Ghost from './Ghost.astro'\n---\n",
            "<div is:raw><Ghost /></div>\n",
            "<div class='x' is:raw><div data-end='</div>'><Card/></div>\n",
            "<!-- </div> --><div/><Card/> {</div>\n",
            "<Card />\n",
            "{show && <><pre is:raw>é { <Card/></pre><Card/></>}\n",
            "{items.map(Card => <><code is:raw>{</code><Card/></>)}\n",
            "<Card is:raw><Ghost /></Card>\n",
            "<div is:raw/><Card />\n",
            "<br is:raw><Card />"
        );
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![
                    file("Page.astro", "Astro", src),
                    file("Card.astro", "Astro", "<div/>"),
                    file("Ghost.astro", "Astro", "<div/>"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    assert!(r.to_id.ends_with(":component:Card"));
                    calls.push(r);
                }
            });
            assert_eq!(calls.len(), 1, "{calls:?}");
            if full {
                let lines: Vec<_> = calls[0].evidence.iter().map(|e| e.start_line).collect();
                assert_eq!(lines, [7, 8, 10, 11, 12]);
            }
        }
    }

    #[test]
    fn only_an_astro_directive_makes_children_raw() {
        for attrs in [
            r#"title="sample is:raw here""#,
            "title='is:raw'",
            "title= is:raw",
            "data-is:raw is:rawish",
            r#"title={test ? " is:raw " : other}"#,
            "title={value /* is:raw */}",
            "title=`sample is:raw here`",
        ] {
            let text = format!("<div {attrs}><Card/></div>");
            let result = view(&file("Page.astro", "Astro", &text));
            assert_eq!(
                result.tags,
                [(text.find("<Card").unwrap(), 1, "Card".into())],
                "{attrs}"
            );
        }
        let text = "<div is:raw><Card/></div>";
        let result = view(&file("Page.svelte", "Svelte", text));
        assert_eq!(
            result.tags,
            [(text.find("<Card").unwrap(), 1, "Card".into())]
        );
    }

    #[test]
    fn astro_template_literal_text_is_not_a_render_site() {
        let src = r#"{`outer ${`<Fake/> { ${value // } `
        }`}`}
<Card/>"#;
        let result = view(&file("Page.astro", "Astro", src));
        assert_eq!(result.tags, [(src.rfind('<').unwrap(), 3, "Card".into())]);
    }

    #[test]
    fn unterminated_astro_markup_reports_partial_coverage_and_keeps_front_matter() {
        for tail in [
            "{visible && <Card />",
            "<Card value={visible}",
            "</Card",
            "<div is:raw><Card/>",
            "<script is:inline>let card = '<Card/>';",
            "{ready && <style>.card { content: '<Card/>' }</styleMore>}",
        ] {
            let src = format!("---\nfunction save() {{}}\n---\n<Other/>\n{tail}");
            let (parsed, view) = parse(&file("Page.astro", "Astro", &src));
            assert!(parsed.entities.iter().any(|s| s.name == "save"));
            assert_eq!(parsed.failures.len(), 1, "{tail}");
            assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
            assert_eq!(parsed.failures[0].file_path, "Page.astro");
            assert_eq!(view.tags, [(src.find('<').unwrap(), 4, "Other".into())]);
        }
    }

    #[test]
    fn incomplete_astro_bindings_keep_front_matter_and_sibling_renders() {
        let src = format!(
            "---\nfunction save() {{}}\n---\n{{{}<Card/>{}}}\n<Other/>",
            "(".repeat(5100),
            ")".repeat(5100),
        );
        let (parsed, view) = parse(&file("Page.astro", "Astro", &src));
        assert!(parsed.entities.iter().any(|s| s.name == "save"));
        assert_eq!(parsed.failures.len(), 1);
        assert_eq!(parsed.failures[0].code, "E_PARSE_DEPTH_EXCEEDED");
        assert_eq!(view.tags, [(src.rfind('<').unwrap(), 5, "Other".into())]);
    }

    #[test]
    fn astro_expression_bindings_shadow_only_their_own_render_sites() {
        let shadowed = concat!(
            "---\nimport Card from './Card.astro'\n---\n",
            "{items.map(Card => <Card />)}\n",
            "{items.map(({ renderer: Card }) => <div><Card /></div>)}\n",
            "{items.map(function (Card) { return <Card /> })}\n",
            "{items.map(item => { const Card = item.view; return <Card /> })}\n",
            "{items.map((Card: Widget) => other.map(x => <Card />))}\n",
        );
        let mixed = concat!(
            "<Card />\n",
            "{items.map(Card => <Card />).concat(items.map(item => <Card />))}\n",
            "{items.map(({ Card: Other }) => <><Other /><Card /></>)}\n",
            "{items.map(item => <div>{item.views.map(Card => <Card />)}<Card /></div>)}\n",
            "<Card />",
        );
        for full in [false, true] {
            for body in ["", mixed] {
                let mut inv = Inventory {
                    full,
                    files: vec![
                        file("Page.astro", "Astro", &format!("{shadowed}{body}")),
                        file("Card.astro", "Astro", "<span/>"),
                    ],
                    ..Default::default()
                };
                crate::populate(&mut inv);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let mut calls = vec![];
                crate::edges::resolve(&inv, &mut |r| {
                    if r.kind == "CALLS" {
                        calls.push(r)
                    }
                });
                if body.is_empty() {
                    assert!(calls.is_empty(), "{calls:?}");
                    continue;
                }
                assert_eq!(calls.len(), 1, "{calls:?}");
                assert!(calls[0].to_id.ends_with(":component:Card"));
                assert_eq!(calls[0].resolution, "import_resolved");
                if full {
                    let lines: Vec<_> = calls[0].evidence.iter().map(|e| e.start_line).collect();
                    assert_eq!(lines, [9, 10, 11, 12, 13]);
                }
            }
        }
        let dotted = "{items.map(UI => <UI.Card />)}{items.map(item => <UI.Card />)}";
        let result = view(&file("Page.astro", "Astro", dotted));
        assert_eq!(
            result.tags,
            [(dotted.rfind('<').unwrap(), 1, "UI.Card".into())]
        );
    }

    #[test]
    fn astro_expression_renders_exclude_strings_comments_and_expression_calls() {
        let src = concat!(
            "---\nimport Card from './Card.astro'\nimport { visible } from './api'\n---\n",
            "{visible() && <Card />}\n",
            "{true ? (<Card />) : null}\n",
            "{\"<Card />\"}\n{/* <Card /> */}\n",
            "{/\\<Card/.test(name)}\n",
            "{visible() && <p>Don't</p>}\n",
            "<Card />\n",
            "{visible() && <><p title='text'>Don't // <Card /></p></>}\n",
            "{visible() && <section>It's {true && <Card />}</section>}\n",
            "{visible() && <p>Don't {\"<Card />\"}</p>}\n",
            "<Card />"
        );
        let mut inv = Inventory {
            full: true,
            files: vec![
                file("Page.astro", "Astro", src),
                file("Card.astro", "Astro", "<div/>"),
                file(
                    "api.ts",
                    "TypeScript",
                    "export function visible() {return true}",
                ),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut calls = vec![];
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r)
            }
        });
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].to_id.ends_with(":component:Card"));
        assert_eq!(
            calls[0]
                .evidence
                .iter()
                .map(|e| e.start_line)
                .collect::<Vec<_>>(),
            [5, 6, 11, 12, 13, 15]
        );
    }

    #[test]
    fn instance_resolves_module_declarations_with_lexical_shadowing() {
        let module = concat!(
            "<script module>\n",
            "function helper() {}\n",
            "export const factory = () => {}\n",
            "class Model {}\n",
            "function replaced() {}\n",
            "function overridden() {}\n",
            "function onlyModule() { function nested() {} helper(); instanceOnly() }\n",
            "</script>\n",
        );
        let instance = concat!(
            "<script lang='ts'>\n",
            "import { run as replaced } from './client'\n",
            "function overridden() {}\n",
            "helper()\n",
            "function use() { helper(); factory(); new Model(); replaced(); overridden(); nested() }\n",
            "function shadow(helper: () => void) { helper() }\n",
            "function instanceOnly() {}\n",
            "</script>\n",
        );
        for full in [false, true] {
            for module_first in [false, true] {
                let src = if module_first {
                    format!("{module}{instance}")
                } else {
                    format!("{instance}{module}")
                };
                let mut inv = Inventory {
                    full,
                    files: vec![
                        file("Page.svelte", "Svelte", &src),
                        file("client.ts", "TypeScript", "export function run() {}"),
                        file("unrelated.js", "JavaScript", "function helper() {}"),
                    ],
                    ..Default::default()
                };
                crate::populate(&mut inv);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let mut calls = Vec::new();
                crate::edges::resolve(&inv, &mut |r| {
                    if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                        calls.push(r)
                    }
                });
                let instance_line = if module_first { 9 } else { 1 };
                let symbols = &inv.files[0].symbols;
                let local = |name: &str, line| {
                    &symbols
                        .iter()
                        .find(|s| s.name == name && s.start_line == line)
                        .unwrap_or_else(|| panic!("{name} on {line}: {symbols:?}"))
                        .id
                };
                let module_line = if module_first { 1 } else { 9 };
                let helper = local("helper", module_line + 1);
                let factory = local("factory", module_line + 2);
                let model = local("Model", module_line + 3);
                let overridden = local("overridden", instance_line + 2);
                for (from, target, line) in [
                    ("component:Page", helper, instance_line + 3),
                    ("function:use", helper, instance_line + 4),
                    ("function:use", factory, instance_line + 4),
                    ("function:use", model, instance_line + 4),
                    ("function:use", overridden, instance_line + 4),
                    ("function:onlyModule", helper, module_line + 6),
                ] {
                    let edge = calls
                        .iter()
                        .find(|r| r.from_id.ends_with(from) && &r.to_id == target)
                        .unwrap_or_else(|| panic!("{from} -> {target}, full={full}: {calls:?}"));
                    assert_eq!(edge.resolution, "exact");
                    assert_eq!(edge.relation_scope, "file");
                    if full {
                        assert_eq!(edge.evidence[0].start_line, line);
                    }
                }
                assert!(calls.iter().any(|r| r.from_id.ends_with("function:use")
                    && r.to_id.ends_with("client.ts:function:run")
                    && r.resolution == "import_resolved"));
                assert!(
                    !calls
                        .iter()
                        .any(|r| r.to_id.ends_with(":function:instanceOnly")),
                    "module saw an instance declaration, full={full}"
                );
                assert_eq!(calls.len(), 7, "{calls:?}");
            }
        }
    }

    #[test]
    fn instance_can_use_unshadowed_aliases_from_the_module() {
        let src = concat!(
            "<script context='module'>\nimport { execute as run } from './api'\nimport Alias from './Card.svelte'\n</script>\n",
            "<script>\nrun()\nfunction handler() { run() }\n</script>\n<Alias/>"
        );
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![
                    file("Page.svelte", "Svelte", src),
                    file("Card.svelte", "Svelte", "<span/>"),
                    file("api.ts", "TypeScript", "export function execute() {}"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            let mut calls = vec![];
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r)
                }
            });
            assert_eq!(calls.len(), 3, "{calls:?}");
            assert_eq!(
                calls
                    .iter()
                    .filter(|edge| edge.to_id.ends_with(":component:Card"))
                    .count(),
                1
            );
            assert!(calls
                .iter()
                .all(|edge| edge.to_id.ends_with(":component:Card")
                    || edge.to_id.ends_with("api.ts:function:execute")
                        && edge.resolution == "import_resolved"));
        }
    }

    #[test]
    fn render_only_template_needs_no_script_calls() {
        let mut inv = Inventory {
            files: vec![
                file(
                    "Page.astro",
                    "Astro",
                    "---\nimport Item from './Item.svelte'\n---\n<Item />",
                ),
                file("Item.svelte", "Svelte", "<span/>"),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut calls = vec![];
        crate::edges::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" {
                calls.push(r)
            }
        });
        assert_eq!(calls.len(), 1);
        assert!(calls[0].to_id.ends_with(":component:Item"));
    }

    #[test]
    fn nested_svelte_bindings_hide_only_the_active_roots() {
        let src = concat!(
            "{#each values as [UI, {component: Card}]}<UI.Card/><Card/><Other/>{/each}\n",
            "{#each values as Card (Card.id + ' as ')}<Card/>{/each}\n",
            "{#await promise then Card}<Card/>{:catch UI}<UI.Card/><Card/>{/await}\n",
            "{#await promise}<Card/>{:then Card}<Card/>{/await}\n",
            "{#snippet row(Card, UI)}<UI.Card/><Card/>{/snippet}\n",
            "<UI.Card/><Card/>",
        );
        let result = view(&file("Page.svelte", "Svelte", src));
        assert!(!result.unterminated);
        let sites: Vec<_> = result
            .tags
            .iter()
            .map(|(_, line, tag)| (*line, tag.as_str()))
            .collect();
        assert_eq!(
            sites,
            [
                (1, "Other"),
                (3, "Card"),
                (4, "Card"),
                (6, "UI.Card"),
                (6, "Card")
            ]
        );
    }

    #[test]
    fn svelte_const_and_slot_bindings_end_with_their_parent() {
        for body in [
            "<Slot>{@const Card = cond ? A : B}<Card/></Slot>",
            "<Slot>{@const { render: Card = fallback } = item}<Card/></Slot>",
            "<Slot let:Card><Card/></Slot>",
            "<Slot let:item={Card}><Card/></Slot>",
            "<Slot let:item={{ render: Card }}><Card/></Slot>",
            "<Slot let:Card><div>{@const Card = other}<Card/></div><Card/></Slot>",
            "<Slot let:Card><svelte:fragment><Card/></svelte:fragment></Slot>",
        ] {
            let src = format!("{body}<Card/>");
            let result = view(&file("Page.svelte", "Svelte", &src));
            assert!(!result.unterminated);
            let sites: Vec<_> = result
                .tags
                .iter()
                .map(|(pos, _, tag)| (*pos, tag.as_str()))
                .collect();
            assert_eq!(sites, [(0, "Slot"), (body.len(), "Card")], "{body}");
        }
        let src = "<Card let:Card><Card/></Card><Slot title='let:Card'><Card/></Slot>";
        let result = view(&file("Page.svelte", "Svelte", src));
        let tags: Vec<_> = result
            .tags
            .iter()
            .map(|(_, _, name)| name.as_str())
            .collect();
        assert_eq!(tags, ["Card", "Slot", "Card"]);
    }

    #[test]
    fn svelte_template_locals_shadow_imported_render_sites() {
        let src = concat!(
            "<script>\nimport Card from './Card.svelte'\n</script>\n",
            "{#each cards as Card}<Card/>{/each}\n",
        );
        let nested = concat!(
            "<Card/>\n",
            "{#each cards as Card, i (Card.id)}\n",
            "{#if ready}<Card/>{:else}<Card/>{/if}\n",
            "{#each others as Card}<Card/>{:else}<Card/>{/each}\n",
            "<p><Card/>\n",
            "{:else}<Card/>{/each}\n",
            "{#each cards as {Card: Alias}}<Card/>{/each}\n",
            "{#each cards as {component: Card}}<Card/>{/each}\n",
            "{#each cards as item, Card}<Card/>{/each}\n",
            "<Card/>\n",
            "{#if ready}{@const Card = cond ? A : B}{#if show}<Card/>{/if}\n",
            "{:else}<Card/>{/if}\n",
            "<Card/>\n",
            "{#each cards as item}{@const Card = item.render}<Card/>{/each}\n",
            "<Card/>",
        );
        for full in [false, true] {
            for body in [
                "",
                "{#if ok}{@const Card = cond ? A : B}<Card/>{/if}",
                nested,
            ] {
                let mut inv = Inventory {
                    full,
                    files: vec![
                        file("Page.svelte", "Svelte", &format!("{src}{body}")),
                        file("Card.svelte", "Svelte", "<span/>"),
                    ],
                    ..Default::default()
                };
                crate::populate(&mut inv);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let mut calls = Vec::new();
                crate::edges::resolve(&inv, &mut |r| {
                    if r.kind == "CALLS" {
                        calls.push(r)
                    }
                });
                if body != nested {
                    assert!(calls.is_empty(), "{calls:?}");
                    continue;
                }
                assert_eq!(calls.len(), 1, "{calls:?}");
                assert!(calls[0].to_id.ends_with(":component:Card"));
                assert_eq!(calls[0].resolution, "import_resolved");
                let lines: Vec<_> = calls[0].evidence.iter().map(|e| e.start_line).collect();
                if full {
                    assert_eq!(lines, [5, 10, 11, 14, 16, 17, 19]);
                }
            }
        }
    }

    #[test]
    fn template_imports_use_jsx_binding_and_evidence_rules() {
        for (lang, ext, open, close) in [
            ("Astro", "astro", "---", "---"),
            ("Svelte", "svelte", "<script lang='ts'>", "</script>"),
        ] {
            let page = format!("Page.{ext}");
            let src = format!("{open}\nimport Alias from './Child.svelte'\nimport type Fake from './Fake.svelte'\nimport {{ run as invoke }} from './helpers'\nfunction save() {{\n invoke()\n}}\ninvoke()\n{close}\n<Alias/><Fake/><Alias/>\n<style>body {{content:'<Alias/>'}}</style>");
            let mut inv = Inventory {
                full: true,
                files: vec![
                    file(&page, lang, &src),
                    file("Child.svelte", "Svelte", "<span/>"),
                    file("Fake.svelte", "Svelte", "<span/>"),
                    file("helpers.ts", "TypeScript", "export function run() {}"),
                    file("other.ts", "TypeScript", "export function run() {}"),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut edges = vec![];
            crate::edges::resolve(&inv, &mut |r| edges.push(r));
            let calls = edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .collect::<Vec<_>>();
            assert_eq!(calls.len(), 3, "{edges:?}");
            for (owner, line) in [(":component:Page", 8), (":function:save", 6)] {
                let call = calls
                    .iter()
                    .find(|r| {
                        r.from_id.ends_with(owner) && r.to_id.ends_with("helpers.ts:function:run")
                    })
                    .unwrap();
                assert_eq!(call.resolution, "import_resolved");
                assert_eq!(call.evidence[0].start_line, line);
                assert_eq!(call.evidence[0].end_line, line);
            }
            let tag = calls
                .iter()
                .find(|r| r.to_id.ends_with(":component:Child"))
                .unwrap();
            assert!(tag.from_id.ends_with(":component:Page"));
            assert_eq!(tag.resolution, "import_resolved");
            assert_eq!(tag.evidence.len(), 2);
            assert!(tag.evidence.iter().all(|e| e.kind == "render_site"
                && e.start_line == 10
                && e.file_path == page
                && e.detail == "Alias"));
        }
    }
}
