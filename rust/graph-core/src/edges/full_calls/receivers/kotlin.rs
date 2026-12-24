//! Kotlin bindings that shadow a type name. Inside its scope a parameter,
//! local, loop variable or lambda parameter named like an object or class
//! is that variable, never the type it spells. Only names that are also the
//! receiver of a call and name a type are recorded, so every other receiver
//! keeps its flat inference.
use super::*;
use variables::{Shadow, Shadows, Types};

// Split at commas outside nested delimiters. The arrow of a function type
// closes nothing.
fn items(list: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    let mut prev = ' ';
    for (i, c) in list.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            '>' if prev == '-' => {}
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        prev = c;
    }
    out.push(&list[start..]);
    out
}

// Names bound by one entry of a parameter or destructuring list, with the
// declared type when the entry names one.
fn bound(item: &str) -> Vec<(&str, &str)> {
    let item = item.trim();
    if let Some(inner) = item.strip_prefix('(').and_then(|s| s.split(')').next()) {
        return items(inner).into_iter().flat_map(bound).collect();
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
    len: usize,
}
impl Delimiters {
    fn new(text: &[u8], wanted: &[usize]) -> Self {
        let (mut braces, mut parens) = (Vec::new(), Vec::new());
        let (mut close, mut paren, mut enclosing) =
            (HashMap::new(), HashMap::new(), HashMap::new());
        let mut wanted = wanted.iter().copied().peekable();
        for (i, &c) in text.iter().enumerate() {
            while wanted.peek() == Some(&i) {
                if let Some(&open) = braces.last() {
                    enclosing.insert(i, open);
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

pub(super) fn shadows(
    from: &Symbol,
    block: &str,
    methods: &Types,
    names_type: impl Fn(&str) -> bool,
) -> Shadows {
    let receivers: HashSet<&str> = re!(r"\b([A-Za-z_]\w*)\s*(?:\?\.|!!\.|\.)\s*[A-Za-z_]\w*")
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
            .filter(|c| {
                !block[..c.get(0).unwrap().start()]
                    .trim_end()
                    .ends_with(['.', '(', ','])
            })
            .collect();
    let starts: Vec<_> = locals.iter().map(|c| c.get(0).unwrap().start()).collect();
    let delimiters = Delimiters::new(text, &starts);
    let mut add = |name: &str, ty: &str, range: std::ops::Range<usize>, source| {
        if receivers.contains(name) {
            out.entry(name.to_owned()).or_default().push(Shadow {
                range,
                ty: ty.to_owned(),
                source,
            });
        }
    };
    let modifiers = re!(
        r"^\s*(?:@[\w.]+(?:\([^)]*\))?\s*)*(?:(?:vararg|noinline|crossinline|override|private|protected|internal|public|val|var)\s+)*"
    );
    for item in items(signature::parameter_list(&from.signature)) {
        let item = modifiers.replace(item, "");
        if item.contains(':') {
            for (name, ty) in bound(&item) {
                add(name, ty, 0..text.len(), Source::Parameter);
            }
        }
    }
    // A local is visible from the statement after its declaration to the
    // end of its block. Its initializer still reads the outer name.
    for c in &locals {
        let whole = c.get(0).unwrap();
        let start = block[whole.end()..]
            .find(['\n', ';'])
            .map_or(text.len(), |i| whole.end() + i);
        let end = delimiters.block_end(whole.start());
        if let Some(name) = c.get(1).map(|m| m.as_str()) {
            let ty = c
                .get(3)
                .map(|m| m.as_str().to_owned())
                .or_else(|| {
                    re!(r"^\s*=\s*([A-Z][\w.]*)\s*\(")
                        .captures(&block[whole.end()..start])
                        .map(|t| t[1].to_owned())
                })
                .or_else(|| {
                    methods
                        .get(name)
                        .filter(|(_, s)| matches!(s, Source::Local | Source::Factory))
                        .map(|(t, _)| t.clone())
                })
                .unwrap_or_default();
            add(name, &ty, start..end, Source::Local);
        } else if let Some(list) = c.get(2) {
            for item in items(list.as_str()) {
                for (name, ty) in bound(item) {
                    add(name, ty, start..end, Source::Local);
                }
            }
        }
    }
    // A loop variable is visible in the loop body only.
    for m in re!(r"\bfor\s*\(").find_iter(block) {
        let open = m.end() - 1;
        let header_end = delimiters.close(open);
        let header = &block[open + 1..header_end.saturating_sub(1).max(open + 1)];
        let Some(c) = re!(r"^\s*(\([^()]*\)|[A-Za-z_]\w*(?:\s*:\s*[A-Za-z_][\w.]*)?)\s+in\b")
            .captures(header)
        else {
            continue;
        };
        let rest = &block[header_end..];
        let body = header_end + rest.len() - rest.trim_start().len();
        let end = if text.get(body) == Some(&b'{') {
            delimiters.close(body)
        } else {
            rest.find(['\n', ';'])
                .map_or(text.len(), |i| header_end + i)
        };
        for (name, ty) in bound(&c[1]) {
            add(name, ty, header_end..end, Source::Local);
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
        let names: Vec<_> = items(list).into_iter().map(bound).collect();
        if names.iter().any(Vec::is_empty) {
            continue;
        }
        let end = delimiters.close(open);
        for (name, ty) in names.into_iter().flatten() {
            add(name, ty, open..end, Source::Local);
        }
    }
    for entries in out.values_mut() {
        entries.sort_by_key(|s| s.range.start);
    }
    out
}
