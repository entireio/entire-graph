use super::*;

// Numeric offsets refer to the original source, including CRLF and comments.
// Only scan statement text after masking strings and line comments.
struct Statement {
    code: String,
    start: usize,
    end: usize,
    line: usize,
    last: usize,
}

fn statements(text: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut offset = 0;
    let mut pending: Option<Statement> = None;
    let mut declaration_depth = 0usize;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim_end_matches(['\r', '\n']);
        let masked = re!(r#""(?:""|[^"])*"|'[^\n]*"#).replace_all(line, |m: &regex::Captures| {
            // Keep an empty literal token so a one-line lambda returning
            // a string still has a body. Preserve byte offsets.
            if m[0].starts_with('"') {
                format!("\"\"{}", " ".repeat(m[0].len() - 2))
            } else {
                " ".repeat(m[0].len())
            }
        });
        let mut start = 0;
        // A named argument uses :=, not a statement separator.
        let ends = masked
            .match_indices(':')
            .filter_map(|(i, _)| (masked.as_bytes().get(i + 1) != Some(&b'=')).then_some(i))
            .chain(std::iter::once(masked.len()));
        for end in ends {
            let code = masked[start..end]
                .trim()
                .trim_start_matches('\u{feff}')
                .trim();
            if code.eq_ignore_ascii_case("rem")
                || code
                    .get(..4)
                    .is_some_and(|s| s.eq_ignore_ascii_case("rem "))
            {
                break;
            }
            if !code.is_empty() {
                let mut stmt = pending.take().unwrap_or_else(|| Statement {
                    code: String::new(),
                    start: offset + start,
                    end: 0,
                    line: i + 1,
                    last: 0,
                });
                stmt.last = i + 1;
                stmt.end = offset + end;
                let next = code.strip_suffix(" _");
                if !stmt.code.is_empty() {
                    stmt.code.push(' ');
                }
                stmt.code.push_str(next.unwrap_or(code));
                // Parameter lists implicitly continue across newlines.
                // Count only named declarations, so a multiline lambda
                // passed as an argument still starts a separate body.
                let header = re!(r"(?ix)
                    \b(?:sub|function|property|class|structure|interface)
                    \s+\[?[\w.]+\]?\s*\(");
                if declaration_depth > 0 || (code.contains('(') && header.is_match(&stmt.code)) {
                    for byte in code.bytes() {
                        match byte {
                            b'(' => declaration_depth += 1,
                            b')' => declaration_depth = declaration_depth.saturating_sub(1),
                            _ => (),
                        }
                    }
                }
                if next.is_some() || declaration_depth > 0 {
                    pending = Some(stmt);
                } else {
                    out.push(stmt);
                }
            }
            start = end + 1;
        }
        offset += raw.len();
    }
    if let Some(s) = pending {
        out.push(s);
    }
    out
}

// A multiline anonymous procedure has no expression following its parameter
// list. Its End closes the lambda, while calls still belong to the named method.
fn multiline_lambda(code: &str) -> Option<String> {
    let header = re!(r"(?i)\b(sub|function)\s*\(").captures(code)?;
    let args = &code[header.get(0)?.end()..];
    let mut depth = 1;
    let end = args.find(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => (),
        }
        depth == 0
    })?;
    let tail = args[end + 1..].trim();
    (tail.is_empty() || re!(r"(?i)^as\s+").is_match(tail)).then(|| header[1].to_ascii_lowercase())
}

pub(super) fn declarations(text: &str, entities: &mut Vec<Entity>) -> Result<(), String> {
    let statements = statements(text);
    let mut stack = Vec::<(String, Option<usize>)>::new();
    for (i, line) in statements.iter().enumerate() {
        let code = &line.code;
        if let Some(cap) = re!(
            r"(?i)^end\s+(namespace|module|class|structure|enum|interface|function|sub|property)\b"
        )
        .captures(code)
        {
            let Some((keyword, index)) = stack.pop() else {
                return Err(format!("unexpected End on line {}", line.line));
            };
            if !keyword.eq_ignore_ascii_case(&cap[1]) {
                return Err(format!("expected End {keyword} on line {}", line.line));
            }
            let Some(index) = index else {
                continue;
            };
            let e = &mut entities[index];
            e.end_line = line.last;
            e.source_end_byte = line.end;
            let block = &text[e.source_start_byte..line.end];
            e.body_hash = hash(&normalize(block));
            e.fingerprint = crate::syntax::fingerprint(e, block);
            continue;
        }
        let Some(cap) = re!(r"(?ix)
            ^(?:<[^>]+>\s*)*
            (?:(?:public|private|protected|friend|shared|partial|mustinherit|notinheritable|
                   overloads|overrides|overridable|notoverridable|mustoverride|readonly|
                   writeonly|shadows|default|async|iterator|withevents|narrowing|widening)\s+)*
            (namespace|module|class|structure|enum|interface|function|sub|property)
            \s+\[?([\p{L}_][\w.]*)\]?")
        .captures(code) else {
            if let Some(keyword) = multiline_lambda(code) {
                if stack.len() >= 64 {
                    return Err("VB.NET declaration nesting limit exceeded".into());
                }
                stack.push((keyword, None));
            }
            continue;
        };
        let keyword = cap[1].to_ascii_lowercase();
        let kind = match keyword.as_str() {
            "structure" => "struct",
            "function" | "sub" => "method",
            other => other,
        };
        let owner = stack
            .iter()
            .rev()
            .find_map(|(_, index)| index.map(|i| &entities[i]));
        let name = qualify(owner.map_or("", |s| &s.name), &cap[2]);
        // Accessor attributes can precede Get/Set on their own lines
        // or share the declaration line with an access modifier.
        let auto = kind == "property"
            && !statements[i + 1..]
                .iter()
                .find(|s| !re!(r"^(?:<[^>]+>\s*)+$").is_match(&s.code))
                .is_some_and(|s| {
                    re!(r"(?ix) ^(?:<[^>]+>\s*)*
                        (?:(?:private|public|friend|protected)\s+)*(?:get|set)\b")
                    .is_match(&s.code)
                });
        let bodyless = matches!(kind, "method" | "property")
            && (auto
                || owner.is_some_and(|s| s.kind == "interface")
                || re!(r"(?i)\bmustoverride\b").is_match(code));
        let raw = &text[line.start..line.end];
        let mut entity = Entity {
            name,
            kind: kind.into(),
            signature: normalize(raw),
            body_hash: hash(&normalize(raw)),
            bodyless,
            start_line: line.line,
            end_line: line.last,
            name_line: line.line,
            source_start_byte: line.start,
            source_end_byte: line.end,
            ..Default::default()
        };
        entity.fingerprint = crate::syntax::fingerprint(&entity, raw);
        if !bodyless {
            if stack.len() >= 64 {
                return Err("VB.NET declaration nesting limit exceeded".into());
            }
            stack.push((keyword, Some(entities.len())));
        }
        entities.push(entity);
    }
    match stack.last() {
        Some((name, _)) => Err(format!("missing End {name}")),
        None => Ok(()),
    }
}

// Project namespaces affect resolution, never public names or compound IDs.
// An explicit Namespace Global.X opts out of the implicit project prefix.
pub(super) fn compiled_name(root: &str, name: &str) -> String {
    let name = name.to_lowercase();
    match name.strip_prefix("global.") {
        Some(explicit) => explicit.to_owned(),
        None => qualify(root, &name),
    }
}

#[derive(Default)]
struct Scope {
    imports: Vec<String>,
    aliases: HashMap<String, String>,
    locals: HashMap<String, String>,
}

impl Scope {
    fn lookup<'a>(&self, idx: &Index<'a>, owner: &str, raw: &str) -> Option<&'a Symbol> {
        if let Some(name) = raw.strip_prefix("global.") {
            return idx.get(name);
        }
        let (first, tail) = raw.split_once('.').unwrap_or((raw, ""));
        if let Some(binding) = self.locals.get(first).or_else(|| self.aliases.get(first)) {
            let key = if tail.is_empty() {
                binding.clone()
            } else {
                qualify(binding, tail)
            };
            return self.search(idx, owner, &key);
        }
        if let Some(local) = raw
            .strip_prefix("me.")
            .or_else(|| raw.strip_prefix("myclass."))
        {
            return idx.get(&qualify(owner, local));
        }
        self.search(idx, owner, raw)
    }

    fn search<'a>(&self, idx: &Index<'a>, mut owner: &str, name: &str) -> Option<&'a Symbol> {
        loop {
            if let Some(found) = idx.names.get(&qualify(owner, name)) {
                return *found;
            }
            if owner.is_empty() {
                break;
            }
            owner = owner.rsplit_once('.').map_or("", |p| p.0);
        }
        let mut found = None;
        for import in &self.imports {
            if let Some(s) = idx.names.get(&qualify(import, name)) {
                if found.is_some() {
                    return None;
                }
                // An ambiguous imported name is a match, not a miss.
                found = Some((*s)?);
            }
        }
        found
    }
}

pub(super) fn resolve<'a>(idx: &Index<'a>, edges: &mut Edges<'a>, text: &str) {
    let file = edges.file;
    let mut scope = Scope::default();
    let root = idx
        .vb_roots
        .get(file.path.as_str())
        .map_or("", String::as_str);
    let mut symbols = file
        .symbols
        .iter()
        .filter(|s| s.kind != "document")
        .peekable();
    let mut stack: Vec<&Symbol> = Vec::new();
    for stmt in statements(text) {
        let code = stmt.code.to_lowercase();
        if let Some(imports) = code.strip_prefix("imports ") {
            for import in imports.split(',') {
                let (alias, name) = import
                    .split_once('=')
                    .map_or((None, import), |(a, b)| (Some(a.trim()), b));
                let name = name.trim();
                let rooted = compiled_name(root, name);
                let name = if idx.imports.contains_key(&rooted) {
                    rooted.as_str()
                } else {
                    name.trim_start_matches("global.")
                };
                if let Some(alias) = alias {
                    scope.aliases.insert(alias.into(), name.into());
                } else {
                    scope.imports.push(name.into());
                }
                if let Some(files) = idx.imports.get(name) {
                    for &id in files {
                        if id != file.id {
                            edges.add(
                                &file.id,
                                id,
                                "IMPORTS",
                                stmt.line,
                                name,
                                "VB.NET namespace or type import",
                            );
                        }
                    }
                }
            }
            continue;
        }
        while stack
            .last()
            .is_some_and(|s| s.source_end_byte <= stmt.start)
        {
            stack.pop();
        }
        let decl = symbols.next_if(|s| s.source_start_byte == stmt.start);
        if let Some(s) = decl {
            stack.push(s);
            scope.locals.clear();
        }
        let Some(&from) = stack.last() else {
            continue;
        };
        let compiled = compiled_name(root, &from.qualified_name);
        let owner = compiled.rsplit_once('.').map_or("", |p| p.0);
        if matches!(from.kind.as_str(), "class" | "interface" | "struct") {
            if let Some(cap) = re!(r"^(inherits|implements)\s+(.+)$").captures(&code) {
                let kind = if &cap[1] == "inherits" {
                    "EXTENDS"
                } else {
                    "IMPLEMENTS"
                };
                for item in cap[2].split(',') {
                    let name = item.trim().split(['(', ' ']).next().unwrap_or("");
                    if let Some(to) = scope
                        .lookup(idx, owner, name)
                        .filter(|s| matches!(s.kind.as_str(), "class" | "interface"))
                    {
                        edges.add(
                            &from.id,
                            &to.id,
                            kind,
                            stmt.line,
                            name,
                            "VB.NET base type declaration",
                        );
                    }
                }
            }
            continue;
        }
        if !matches!(from.kind.as_str(), "method" | "property") {
            continue;
        }
        for typed in re!(r"\b(\w+)\s+(?:as\s+(?:new\s+)?|=\s*new\s+)([\w.]+)").captures_iter(&code)
        {
            scope.locals.insert(typed[1].into(), typed[2].into());
        }
        if decl.is_some() || code.starts_with("end ") {
            continue;
        }
        // Sub invocations also admit a space-separated argument list.
        // Only the statement head can be such a call. Exclude assignment
        // statements and let the normal pass handle parenthesized calls.
        let head = code.strip_prefix("call ").unwrap_or(&code);
        if let Some((name, args)) = head.split_once(char::is_whitespace) {
            let args = args.trim_start();
            if !args.starts_with(['(', '=']) && !re!(r"^(?:[+\-*/\\^&]|<<|>>)=").is_match(args) {
                if let Some(to) = scope
                    .lookup(idx, owner, name)
                    .filter(|s| s.kind == "method")
                {
                    edges.add(
                        &from.id,
                        &to.id,
                        "CALLS",
                        stmt.line,
                        name,
                        "VB.NET statement invocation",
                    );
                }
            }
        }
        for cap in re!(r"\b(new\s+)?([\p{L}_][\w.]*)(?:\s*\(|\s*$)").captures_iter(&code) {
            let name = &cap[2];
            let construct = cap.get(1).is_some();
            if !construct
                && !cap[0].ends_with('(')
                && name != code
                && code.strip_prefix("call ") != Some(name)
            {
                continue;
            }
            let Some(to) = scope.lookup(idx, owner, name) else {
                continue;
            };
            let kind = match (construct, to.kind.as_str()) {
                (true, "class" | "struct") => "CONSTRUCTS",
                (false, "method") => "CALLS",
                _ => continue,
            };
            edges.add(
                &from.id,
                &to.id,
                kind,
                stmt.line,
                name,
                "VB.NET invocation resolved in declaration scope",
            );
        }
    }
}
