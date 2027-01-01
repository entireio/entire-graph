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
    if !crate::next::selected("Astro")
        || src[..end].contains("=>")
        || src[..end].contains("function")
    {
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
    let capture_calls = !svelte && pos != 0 && crate::next::selected("Astro");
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
                    && crate::next::selected("Astro")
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
    if crate::next::selected("Astro") {
        for expression in ["{getHtml()}", "{normalizeImageUrl(og.image.src)}"] {
            let start = text.find(expression).expect("expression");
            let call = &expression[1..expression.len() - 1];
            expected.replace_range(start..start + expression.len(), &format!(";{call};"));
        }
    }
    assert_eq!(projection, expected);
}
