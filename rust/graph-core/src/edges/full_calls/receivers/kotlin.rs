//! Kotlin bindings that shadow a type name. Inside its scope a parameter,
//! local, loop variable or lambda parameter named like an object or class
//! is that variable, never the type it spells. Only names that are also the
//! receiver of a call and name a type are recorded, so every other receiver
//! keeps its flat inference.
use super::*;
use variables::{Shadow, Shadows, Types};

// A type resolved at a factory's declaration (a declaration id) came from a
// call; any other was written in the binding's own scope.
fn provenance(ty: &str) -> Source {
    if ty.contains(':') {
        Source::Factory
    } else {
        Source::Local
    }
}

fn items(list: &str) -> impl Iterator<Item = &str> {
    signature::top_level_items(list)
        .into_iter()
        .map(|(_, item)| item)
}

// Whether a line ends in an `if (...)` header with no branch after it: the
// parenthesis an `if` opens closes exactly at the end of the line.
fn bare_if(line: &str) -> bool {
    let text = line.as_bytes();
    re!(r"(?:^|[^\w])if\s*\(").find_iter(line).any(|m| {
        let mut depth = 0usize;
        for (i, &c) in text.iter().enumerate().skip(m.end() - 1) {
            match c {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1 == text.len();
                    }
                }
                _ => {}
            }
        }
        false
    })
}

// Where the statement declaring a local ends: the first `;` or line break
// outside brackets, unless the expression carries on across it, or the end
// of the enclosing block.
fn statement_end(block: &str, start: usize) -> usize {
    let text = block.as_bytes();
    let (mut depth, mut line) = (0usize, start);
    for i in start..text.len() {
        match text[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' if depth == 0 => return i,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => return i,
            b'\n' if depth == 0 => {
                let before = block[line..i].trim_end();
                let after = block[i + 1..].trim_start();
                let carried = before.ends_with(['=', '+', '-', '*', '/', '%', '&', '|', '.', ':'])
                    && !before.ends_with("->")
                    || after.starts_with(['.', '?'])
                    || after.starts_with("&&")
                    || after.starts_with("||")
                    // A bare `if (...)` or `else` takes its branch from the
                    // next line, which may also open with `else`.
                    || re!(r"(?:^|[^\w])else$").is_match(before)
                    || bare_if(before)
                    || re!(r"^else\b").is_match(after);
                if !carried {
                    return i;
                }
                line = i + 1;
            }
            _ => {}
        }
    }
    text.len()
}

// Names bound by one entry of a parameter or destructuring list, with the
// declared type when the entry names one.
fn bound(item: &str) -> Vec<(&str, &str)> {
    let item = item.trim();
    if let Some(inner) = item.strip_prefix('(').and_then(|s| s.split(')').next()) {
        return items(inner).flat_map(bound).collect();
    }
    let Some(c) = re!(r"^([A-Za-z_]\w*)\s*(?::\s*([A-Za-z_][\w.]*)?.*)?$").captures(item) else {
        return Vec::new();
    };
    let name = c.get(1).unwrap().as_str();
    vec![(name, c.get(2).map_or("", |m| m.as_str()))]
}

// Matching delimiters in one pass: the index after the close of each `(`
// and `{`, and the brace block enclosing each requested position.
struct Delimiters {
    close: HashMap<usize, usize>,
    // The `(` of each `)`, keyed by the index after it.
    paren: HashMap<usize, usize>,
    enclosing: HashMap<usize, usize>,
    // Requested positions whose innermost bracket is a parenthesis.
    parenthesized: HashSet<usize>,
    len: usize,
}
impl Delimiters {
    fn new(text: &[u8], wanted: &[usize]) -> Self {
        let (mut braces, mut parens) = (Vec::new(), Vec::new());
        let (mut close, mut paren, mut enclosing) =
            (HashMap::new(), HashMap::new(), HashMap::new());
        let mut parenthesized = HashSet::new();
        let mut wanted = wanted.iter().copied().peekable();
        for (i, &c) in text.iter().enumerate() {
            while wanted.peek() == Some(&i) {
                if let Some(&open) = braces.last() {
                    enclosing.insert(i, open);
                }
                if parens.last() > braces.last() {
                    parenthesized.insert(i);
                }
                wanted.next();
            }
            match c {
                b'{' => braces.push(i),
                b'(' => parens.push(i),
                b'}' => {
                    if let Some(open) = braces.pop() {
                        close.insert(open, i + 1);
                    }
                }
                b')' => {
                    if let Some(open) = parens.pop() {
                        close.insert(open, i + 1);
                        paren.insert(i + 1, open);
                    }
                }
                _ => {}
            }
        }
        Self {
            close,
            paren,
            enclosing,
            parenthesized,
            len: text.len(),
        }
    }
    // An unbalanced masked body runs to its end.
    fn close(&self, open: usize) -> usize {
        self.close.get(&open).copied().unwrap_or(self.len)
    }
    fn block_end(&self, pos: usize) -> usize {
        self.enclosing
            .get(&pos)
            .map_or(self.len, |&open| self.close(open))
    }
}

pub(in crate::edges::full_calls) fn shadows(
    from: &Symbol,
    block: &str,
    methods: &Types,
    properties: &Types,
    names_type: impl Fn(&str) -> bool,
    // The file byte where `block` starts, the initializer the syntax tree
    // records for the local whose `val` sits at a file byte, and the type a
    // call produces (see `Calls::kotlin_call_type`).
    offset: usize,
    tree: &dyn Fn(usize) -> Option<crate::syntax::kotlin_members::Init>,
    call: &dyn Fn(Option<&str>, &str) -> String,
) -> Shadows {
    // A receiver, or a value invoked, as in `Fallback().icon()` or a bare
    // `Fallback()`.
    let receivers: HashSet<&str> = re!(r"\b([A-Za-z_]\w*)\s*(?:\(|\?\.|!!\.|\.)")
        .captures_iter(block)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    let receivers: HashSet<&str> = receivers.into_iter().filter(|n| names_type(n)).collect();
    let mut out = Shadows::new();
    if receivers.is_empty() {
        return out;
    }
    let text = block.as_bytes();
    let locals: Vec<_> =
        re!(r"\b(?:val|var)\s+(?:([A-Za-z_]\w*)|\(([^()]*)\))(?:\s*:\s*([A-Za-z_][\w.]*))?")
            .captures_iter(block)
            .filter(|c| !block[..c.get(0).unwrap().start()].trim_end().ends_with('.'))
            .collect();
    let starts: Vec<_> = locals.iter().map(|c| c.get(0).unwrap().start()).collect();
    let delimiters = Delimiters::new(text, &starts);
    // A declaration inside parentheses is a constructor property of a local
    // class, whatever its modifiers, or a `when` subject bound below.
    let locals: Vec<_> = locals
        .into_iter()
        .filter(|c| {
            !delimiters
                .parenthesized
                .contains(&c.get(0).unwrap().start())
        })
        .collect();
    let mut add = |name: &str, ty: &str, range: std::ops::Range<usize>, source| {
        if receivers.contains(name) {
            out.entry(name.to_owned()).or_default().push(Shadow {
                range,
                ty: ty.to_owned(),
                source,
            });
        }
    };
    // A class property, own or inherited, covers the whole body; anything
    // the body binds itself is recorded later and takes precedence.
    for (name, (ty, _)) in properties {
        add(name, ty, 0..text.len(), Source::Property);
    }
    let params = signature::kotlin_parameters(signature::parameter_list(&from.signature));
    for &(_, name, ty) in &params {
        add(name, ty, 0..text.len(), Source::Parameter);
    }
    // The type of a local under the fail-safe rule, read from this binding's
    // own initializer in the syntax tree (a value it names is looked up by
    // name only when the body declares that name once): its
    // annotation; the class a constructor call builds; the type of the value
    // a bare name refers to, resolved through the same scope (a parameter,
    // property or local of that name first, the object otherwise); or, for
    // exactly one call, its function's declared return type when that is
    // unique. Anything else is unknown: shadowed, with no edge.
    let local_type = |at: usize, annotation: Option<&str>, init: &str| -> String {
        use crate::syntax::kotlin_members::Init;
        if let Some(ty) = annotation {
            return ty.to_owned();
        }
        // A bare name: a parameter, property or local value of that name
        // first, the object of that name otherwise.
        let value = |name: &str| -> Option<String> {
            // The innermost binding first: the latest local visible here (its
            // annotation or constructed type, else unknown), then a parameter.
            if let Some(c) = locals.iter().rev().find(|c| {
                c.get(1).is_some_and(|n| n.as_str() == name) && {
                    let whole = c.get(0).unwrap();
                    statement_end(block, whole.end()) <= at
                        && at < delimiters.block_end(whole.start())
                }
            }) {
                let ty = c.get(3).map(|m| m.as_str().to_owned()).or_else(|| {
                    match tree(offset + c.get(0).unwrap().start()) {
                        Some(Init::Constructor(n)) => Some(n),
                        _ => None,
                    }
                });
                return Some(ty.unwrap_or_default());
            }
            params
                .iter()
                .find(|p| p.1 == name)
                .map(|p| p.2.to_owned())
                .or_else(|| properties.get(name).map(|(t, _)| t.clone()))
                .or_else(|| {
                    // The function-wide map knows a local only by name, so
                    // it answers only for a name the body declares once.
                    let declared = re!(r"\b(?:val|var)\s+([A-Za-z_]\w*)")
                        .captures_iter(block)
                        .filter(|c| &c[1] == name)
                        .count();
                    (declared <= 1)
                        .then(|| {
                            methods
                                .get(name)
                                .filter(|(_, s)| matches!(s, Source::Local | Source::Parameter))
                                .map(|(t, _)| t.clone())
                        })
                        .flatten()
                })
        };
        match tree(offset + at) {
            Some(Init::Constructor(name)) => name,
            Some(Init::Reference { name, qualified }) => {
                (!qualified).then(|| value(&name)).flatten().unwrap_or(name)
            }
            Some(Init::Call { receiver, name }) => match receiver {
                // `make()` invoking a parameter, or a local in scope at this
                // binding (from the end of its statement to the end of its
                // block), named `make`.
                None if params.iter().any(|p| p.1 == name)
                    || locals.iter().any(|c| {
                        c.get(1).is_some_and(|n| n.as_str() == name) && {
                            let whole = c.get(0).unwrap();
                            statement_end(block, whole.end()) <= at
                                && at < delimiters.block_end(whole.start())
                        }
                    }) =>
                {
                    String::new()
                }
                None => call(None, &name),
                Some(r) => match value(&r)
                    .or_else(|| r.starts_with(char::is_uppercase).then(|| r.clone()))
                {
                    Some(owner) if !owner.is_empty() => call(Some(&owner), &name),
                    _ => String::new(),
                },
            },
            Some(Init::None | Init::Unknown) => String::new(),
            // No tree for this binding: the constructor and bare-name shapes
            // of its text stand in, and a call stays unknown.
            None => {
                if let Some(t) = re!(r"^\s*=\s*([A-Z]\w*(?:\.[A-Z]\w*)*)\s*\(").captures(init) {
                    return t[1].to_owned();
                }
                match re!(r"^\s*=\s*((?:[a-z_]\w*\.)*)([A-Z]\w*(?:\.[A-Z]\w*)*)\s*$").captures(init)
                {
                    Some(c) if c[1].is_empty() && !c[2].contains('.') => {
                        value(&c[2]).unwrap_or_else(|| c[2].to_owned())
                    }
                    Some(c) => c[2].to_owned(),
                    None => String::new(),
                }
            }
        }
    };
    // A local is visible from the statement after its declaration to the
    // end of its block. Its initializer still reads the outer name.
    for c in &locals {
        let whole = c.get(0).unwrap();
        let start = statement_end(block, whole.end());
        let end = delimiters.block_end(whole.start());
        if let Some(name) = c.get(1).map(|m| m.as_str()) {
            let ty = local_type(
                whole.start(),
                c.get(3).map(|m| m.as_str()),
                &block[whole.end()..start],
            );
            add(name, &ty, start..end, provenance(&ty));
        } else if let Some(list) = c.get(2) {
            for item in items(list.as_str()) {
                for (name, ty) in bound(item) {
                    add(name, ty, start..end, Source::Local);
                }
            }
        }
    }
    // A loop variable, a caught exception and a `when (val x = ...)`
    // subject are visible in the body that follows their header only.
    for c in re!(r"\b(for|catch|when)\s*\(").captures_iter(block) {
        let open = c.get(0).unwrap().end() - 1;
        // An unclosed header binds nothing.
        let Some(&header_end) = delimiters.close.get(&open) else {
            continue;
        };
        let header = &block[open + 1..header_end - 1];
        let rest = &block[header_end..];
        let body = header_end + rest.len() - rest.trim_start().len();
        let braced = text.get(body) == Some(&b'{');
        let end = if braced {
            delimiters.close(body)
        } else {
            rest.find(['\n', ';'])
                .map_or(text.len(), |i| header_end + i)
        };
        match &c[1] {
            "for" => {
                let Some(h) =
                    re!(r"^\s*(\([^()]*\)|[A-Za-z_]\w*(?:\s*:\s*[A-Za-z_][\w.]*)?)\s+in\b")
                        .captures(header)
                else {
                    continue;
                };
                for (name, ty) in bound(&h[1]) {
                    add(name, ty, header_end..end, Source::Local);
                }
            }
            "catch" if braced => {
                if let Some(h) =
                    re!(r"^\s*([A-Za-z_]\w*\s*:\s*[A-Za-z_][\w.]*)\s*$").captures(header)
                {
                    for (name, ty) in bound(&h[1]) {
                        add(name, ty, header_end..end, Source::Local);
                    }
                }
            }
            "when" if braced => {
                let Some(h) =
                    re!(r"^\s*val\s+([A-Za-z_]\w*)(?:\s*:\s*([A-Za-z_][\w.]*))?").captures(header)
                else {
                    continue;
                };
                let name = h.get(1).unwrap().as_str();
                let init = &header[h.get(0).unwrap().end()..];
                let at = open + 1 + header.find("val").unwrap_or(0);
                let ty = local_type(at, h.get(2).map(|m| m.as_str()), init);
                add(name, &ty, header_end..end, provenance(&ty));
            }
            _ => {}
        }
    }
    // A lambda parameter list sits on the line of its brace, before `->`.
    // The branches of a when expression read `{ Name ->` too, but there
    // Name is a value.
    for (open, _) in block.match_indices('{') {
        let line = &block[open + 1..];
        let line = &line[..line.find(['\n', ';', '{', '}', '=']).unwrap_or(line.len())];
        let Some(arrow) = line.find("->") else {
            continue;
        };
        let list = &line[..arrow];
        if list.trim().is_empty() {
            continue;
        }
        let before = block[..open].trim_end();
        let head = match before.strip_suffix(')') {
            // The subject of `when (x) {`.
            Some(_) => delimiters
                .paren
                .get(&before.len())
                .map_or(before, |&o| block[..o].trim_end()),
            None => before,
        };
        if re!(r"(?:^|[^\w])when$").is_match(head) {
            continue;
        }
        let names: Vec<_> = items(list).map(bound).collect();
        if names.iter().any(Vec::is_empty) {
            continue;
        }
        let end = delimiters.close(open);
        for (name, ty) in names.into_iter().flatten() {
            // The callback a trailing lambda is passed to can type it.
            let inferred = methods
                .get(name)
                .filter(|(_, s)| ty.is_empty() && matches!(s, Source::Local))
                .map_or(ty, |(t, _)| t.as_str());
            add(name, inferred, open..end, Source::Local);
        }
    }
    for entries in out.values_mut() {
        entries.sort_by_key(|s| s.range.start);
    }
    out
}

// Type parameters a Kotlin declaration binds that are also the names of
// types, with the bound each declares (empty when it declares none). Inside
// their scope such a name is the type parameter, never the type it spells.
// Only the list right after `fun`, or after the name a class or interface
// declares, binds: an extension receiver's or a supertype's type arguments
// do not.
pub(super) fn type_parameters(
    signature: &str,
    class: bool,
    names_type: impl Fn(&str) -> bool,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let start = if class {
        re!(r"\b(?:class|interface)\s+[A-Za-z_]\w*\s*<").find(signature)
    } else {
        re!(r"\bfun\s*<").find(signature)
    };
    let Some(start) = start else {
        return out;
    };
    let open = start.end() - 1;
    let mut depth = 0;
    let Some(close) = signature[open..].find(|c| {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        depth == 0
    }) else {
        return out;
    };
    for item in items(&signature[open + 1..open + close]) {
        let Some(c) =
            re!(r"^\s*(?:(?:reified|in|out)\s+)*([A-Za-z_]\w*)\s*(?::\s*([A-Za-z_][\w.]*))?")
                .captures(item)
        else {
            continue;
        };
        let name = &c[1];
        if names_type(name) {
            let bound = c.get(2).map(|m| m.as_str()).or_else(|| {
                re!(r"\bwhere\b(.*)$").captures(signature).and_then(|w| {
                    w.get(1)?.as_str().split(',').find_map(|clause| {
                        let (n, b) = clause.split_once(':')?;
                        (n.trim() == name).then(|| b.trim().split(['<', ' ', '{', '=']).next())?
                    })
                })
            });
            out.entry(name.to_owned())
                .or_insert_with(|| bound.unwrap_or_default().to_owned());
        }
    }
    out
}
