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

// Strings span physical lines. Keep their delimiters so a lambda returning
// a string still has a body. A doubled quote toggles twice without exposing
// any text between the two quotes.
fn mask_line(line: &str, quoted: &mut bool) -> String {
    let mut masked = line.as_bytes().to_vec();
    let mut start = !*quoted;
    for (i, c) in line.char_indices() {
        if c == '"' {
            *quoted = !*quoted;
            start = false;
        } else if *quoted {
            masked[i..i + c.len_utf8()].fill(b' ');
        } else if c == '\''
            || (start && matches!(c, 'r' | 'R') && re!(r"(?i)^rem(?:\s|$)").is_match(&line[i..]))
        {
            masked[i..].fill(b' ');
            break;
        } else if !c.is_whitespace() && c != '\u{feff}' {
            start = c == ':';
        }
    }
    String::from_utf8(masked).unwrap_or_else(|_| " ".repeat(line.len()))
}

fn statements(text: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut offset = 0;
    let mut pending: Option<Statement> = None;
    let mut declaration_depth = 0usize;
    let mut quoted = false;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim_end_matches(['\r', '\n']);
        let masked = mask_line(line, &mut quoted);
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
                let continues_local = code.ends_with([',', '='])
                    && re!(r"(?i)^(?:dim|static|const)\s").is_match(&stmt.code);
                if next.is_some()
                    || declaration_depth > 0
                    || continues_local
                    || (end == masked.len() && quoted)
                {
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

// Split a parenthesized list without cutting off array ranks, nested
// generic arguments, attribute arguments or initializer expressions.
fn group(text: &str) -> Option<(&str, &str)> {
    let args = text.trim_start().strip_prefix('(')?;
    let mut depth = 1;
    let end = args.find(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => (),
        }
        depth == 0
    })?;
    Some((&args[..end], args[end + 1..].trim_start()))
}

// A multiline anonymous procedure has no expression following its parameter
// list. Its End closes the lambda, while calls still belong to the named method.
fn multiline_lambda(code: &str) -> Option<String> {
    let header = re!(r"(?i)\b(sub|function)\s*\(").captures(code)?;
    let (_, tail) = group(&code[header.get(0)?.end() - 1..])?;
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

// Commas in calls, generic types and collection initializers do not
// separate declarators. A closing parameter list ends the scan.
fn items(mut list: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if list.is_empty() {
            return None;
        }
        let mut depth = 0usize;
        let end = list
            .find(|ch| {
                match ch {
                    ',' | ')' if depth == 0 => return true,
                    '(' | '{' => depth += 1,
                    ')' | '}' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                false
            })
            .unwrap_or(list.len());
        let part = list[..end].trim();
        list = list[end..].strip_prefix(',').unwrap_or("");
        Some(part)
    })
}

fn declarators(list: &str) -> impl Iterator<Item = (&str, &str)> {
    items(list).filter_map(|part| {
        let c = re!(r"(?x) ^(?:<[^>]+>\s*)*
                (?:(?:byref|byval|optional|paramarray)\s+)*
                \[?([\p{L}_]\w*)\]?(.*)$")
        .captures(part)?;
        Some((c.get(1)?.as_str(), c.get(2)?.as_str().trim()))
    })
}

fn generic_args(text: &str) -> Option<(&str, &str)> {
    let (args, tail) = group(text)?;
    let keyword = re!(r"^\s*of\s+").find(args)?;
    Some((&args[keyword.end()..], tail))
}

// New T(bounds) { ... } allocates an array, not instances of T.
// Track opening parentheses in one pass, including adjacent (Of T)()
// and jagged ranks. A New expression inside the initializer still counts.
fn array_initializers(code: &str) -> HashSet<usize> {
    let mut arrays = HashSet::new();
    if code.contains('{') {
        let mut open = Vec::new();
        let mut closed = None;
        for (i, ch) in code.char_indices().filter(|(_, ch)| !ch.is_whitespace()) {
            match ch {
                '(' => open.push(closed.take().unwrap_or(i)),
                ')' => closed = open.pop(),
                '{' => arrays.extend(closed.take()),
                _ => closed = None,
            }
        }
    }
    arrays
}

// A generic parameter hides a same-named repository type for the entire
// declaration, including members of a generic class.
fn header(code: &str) -> (HashSet<String>, &str) {
    let Some(name) =
        re!(r"\b(?:class|structure|interface|sub|function|property)\s+\[?[\w.]+\]?").find(code)
    else {
        return (HashSet::new(), "");
    };
    let tail = code[name.end()..].trim_start();
    let Some((params, rest)) = generic_args(tail) else {
        return (HashSet::new(), tail);
    };
    let names = items(params)
        .filter_map(|param| {
            re!(r"^(?:(?:in|out)\s+)?\[?(\w+)")
                .captures(param)
                .map(|c| c[1].to_owned())
        })
        .collect();
    (names, rest)
}

// An unknown local still shadows a same-named import or repository type.
type Local = Option<std::rc::Rc<str>>;

#[derive(Default)]
struct Scope {
    imports: Vec<String>,
    aliases: HashMap<String, String>,
    locals: HashMap<String, Local>,
    blocks: Vec<Vec<(String, Option<Local>)>>,
}

impl Scope {
    fn bind(&mut self, name: &str, ty: Local) {
        let previous = self.locals.insert(name.into(), ty);
        if let Some(block) = self.blocks.last_mut() {
            block.push((name.into(), previous));
        }
    }

    fn leave_block(&mut self) {
        for (name, previous) in self.blocks.pop().unwrap_or_default().into_iter().rev() {
            match previous {
                Some(ty) => self.locals.insert(name, ty),
                None => self.locals.remove(&name),
            };
        }
    }

    fn declarations(&mut self, list: &str, parameters: bool) {
        let mut pending = Vec::new();
        let mut parts = declarators(list).peekable();
        while let Some((name, rest)) = parts.next() {
            // Dim a, b As T shares the type. Parameters do not.
            if !parameters && rest.is_empty() && parts.peek().is_some() {
                pending.push(name);
                continue;
            }
            let ty = self.local_type(rest);
            let shared = if rest.starts_with("as") {
                ty.clone()
            } else {
                None
            };
            for other in pending.drain(..) {
                self.bind(other, shared.clone());
            }
            self.bind(name, ty);
        }
        for name in pending {
            self.bind(name, None);
        }
    }

    fn local_type(&self, rest: &str) -> Local {
        if let Some(cap) = re!(r"^(?:as\s+|=\s*)(new\s+)?([\w.]+)").captures(rest) {
            let new = cap.get(1).is_some();
            if new || rest.starts_with("as") {
                let mut tail = rest[cap.get(2)?.end()..].trim_start();
                if let Some((_, after)) = generic_args(tail) {
                    tail = after;
                }
                // The declared element type is not the array receiver.
                // New T(...) is a constructor unless followed by an array initializer.
                if tail.starts_with('(')
                    && (!new || group(tail).is_some_and(|(_, after)| after.starts_with(['{', '('])))
                {
                    return None;
                }
                return Some(cap[2].into());
            }
        }
        // Only an exact local name is a copy. An arbitrary expression
        // must not acquire the type of its first identifier.
        let init = rest.strip_prefix('=')?.trim();
        let name = init
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(init);
        self.locals.get(name)?.clone()
    }

    // Return true when the scope ends with this statement (an inline
    // lambda). Other block locals are restored at the matching terminator.
    fn statement(&mut self, code: &str) -> bool {
        if re!(
            r"(?x) ^(?:end\s+(?:if|while|using|with|synclock|select|try|get|set|sub|function)
                         |loop|next|else|elseif|case|catch|finally)\b"
        )
        .is_match(code)
        {
            self.leave_block();
        }
        if re!(
            r"(?x) ^(?:if\b.*\bthen$|else|elseif|do|while|for|using|with|synclock|
                         select|case|try|catch|finally)\b"
        )
        .is_match(code)
        {
            self.blocks.push(Vec::new());
        }
        if let Some(accessor) = re!(r"(?x) ^(?:<[^>]+>\s*)*
            (?:(?:private|public|friend|protected)\s+)*(?:get|set)\b\s*\(?")
        .find(code)
        {
            self.blocks.push(Vec::new());
            self.declarations(&code[accessor.end()..], true);
        } else if let Some(c) =
            re!(r"^(?:dim|static|const|catch|for(?:\s+each)?)\s+(.+)$").captures(code)
        {
            self.declarations(&c[1], false);
        } else if let Some(c) = re!(r"^using\s+(\[?\w+\]?\s*(?:as\s+|=).*)$").captures(code) {
            self.declarations(&c[1], false);
        } else if let Some(c) = re!(r"^(\w+)\s*(=\s*new\s+.+)$").captures(code) {
            self.bind(&c[1], self.local_type(&c[2]));
        }
        if let Some(lambda) = re!(r"\b(?:sub|function)\s*\(").find(code) {
            self.blocks.push(Vec::new());
            self.declarations(&code[lambda.end()..], true);
            return multiline_lambda(code).is_none();
        }
        false
    }

    // Only As clauses contribute signature dependencies. Preserve the
    // complete type path even inside generic arguments; unresolved dotted
    // names and ambiguous imports must not fall back to a bare leaf.
    fn signature<'a>(
        &self,
        idx: &Index<'a>,
        edges: &mut Edges<'a>,
        owner: &str,
        stack: &[(&'a Symbol, HashSet<String>)],
        params: &str,
        result: &str,
    ) {
        let Some(&(from, _)) = stack.last() else {
            return;
        };
        let mut emit = |text: &str, kind| {
            let Some(prefix) =
                re!(r"^(?:\([\s,]*\)\s*)*as\s+(?:<[^>]+>\s*)*(?:new\s+)?").find(text)
            else {
                return;
            };
            let paths = re!(r"(?:^|\(\s*of\s+|,\s*)(\[?\w+\]?(?:\s*\.\s*\[?\w+\]?)*)");
            let ty = &text[prefix.end()..];
            let Some(head) = paths.captures(ty) else {
                return;
            };
            // Don't read names from constructor arguments, default values
            // or the trailing Implements clause as additional type arguments.
            let Some(prefix) = head.get(0) else {
                return;
            };
            let args = generic_args(&ty[prefix.end()..]).map_or("", |(args, _)| args);
            for name in std::iter::once(head).chain(paths.captures_iter(args)) {
                let name: String = name[1]
                    .chars()
                    .filter(|c| !c.is_whitespace() && !matches!(c, '[' | ']'))
                    .collect();
                let first = name.split('.').next().unwrap_or_default();
                if stack.iter().any(|(_, names)| names.contains(first)) {
                    continue;
                }
                if let Some(to) = self.lookup_name(idx, owner, &name, true).filter(|s| {
                    matches!(s.kind.as_str(), "class" | "interface" | "enum" | "struct")
                }) {
                    for relation in ["USES_TYPE", kind] {
                        edges.add(
                            &from.id,
                            &to.id,
                            relation,
                            from.start_line,
                            &name,
                            "VB.NET signature type",
                        );
                    }
                }
            }
        };
        for (_, rest) in declarators(params) {
            emit(rest, "PARAM_TYPE");
        }
        emit(result, "RETURNS_TYPE");
    }

    fn lookup<'a>(&self, idx: &Index<'a>, owner: &str, raw: &str) -> Option<&'a Symbol> {
        let (first, tail) = raw.split_once('.').unwrap_or((raw, ""));
        if let Some(ty) = self.locals.get(first) {
            if tail.is_empty() {
                return None;
            }
            let ty = ty.as_deref()?;
            return self.lookup_name(idx, owner, &qualify(ty, tail), false);
        }
        self.lookup_name(idx, owner, raw, false)
    }

    fn lookup_name<'a>(
        &self,
        idx: &Index<'a>,
        owner: &str,
        raw: &str,
        types_only: bool,
    ) -> Option<&'a Symbol> {
        if let Some(name) = raw.strip_prefix("global.") {
            return idx.get(name);
        }
        let (first, tail) = raw.split_once('.').unwrap_or((raw, ""));
        if let Some(binding) = self.aliases.get(first) {
            let key = if tail.is_empty() {
                binding.clone()
            } else {
                qualify(binding, tail)
            };
            return self.search(idx, owner, &key, types_only);
        }
        if let Some(local) = raw
            .strip_prefix("me.")
            .or_else(|| raw.strip_prefix("myclass."))
        {
            return idx.get(&qualify(owner, local));
        }
        self.search(idx, owner, raw, types_only)
    }

    fn search<'a>(
        &self,
        idx: &Index<'a>,
        mut owner: &str,
        name: &str,
        types_only: bool,
    ) -> Option<&'a Symbol> {
        // In a type position a same-named method (including the method
        // being declared) does not hide a type in an enclosing namespace.
        let candidate = |prefix: &str| {
            idx.names
                .get(&qualify(prefix, name))
                .filter(|s| !types_only || !s.is_some_and(|s| s.kind == "method"))
        };
        loop {
            if let Some(found) = candidate(owner) {
                return *found;
            }
            if owner.is_empty() {
                break;
            }
            owner = owner.rsplit_once('.').map_or("", |p| p.0);
        }
        let mut found = None;
        for import in &self.imports {
            if let Some(s) = candidate(import) {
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
    let mut stack: Vec<(&Symbol, HashSet<String>)> = Vec::new();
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
            .is_some_and(|(s, _)| s.source_end_byte <= stmt.start)
        {
            stack.pop();
        }
        let decl = symbols.next_if(|s| s.source_start_byte == stmt.start);
        let mut tail = "";
        if let Some(s) = decl {
            let (generics, rest) = header(&code);
            stack.push((s, generics));
            tail = rest;
            scope.locals.clear();
            scope.blocks.clear();
        }
        let Some(&(from, _)) = stack.last() else {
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
        if decl.is_some() {
            let (params, result) = group(tail).unwrap_or(("", tail));
            scope.declarations(params, true);
            if edges.full {
                scope.signature(idx, edges, owner, &stack, params, result);
            }
            continue;
        }
        let single_line_lambda = scope.statement(&code);
        if code.starts_with("end ") {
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
        let arrays = array_initializers(&code);
        for cap in re!(r"\b(new\s+)?([\p{L}_][\w.]*)(?:\s*\(|\s*$)").captures_iter(&code) {
            // A suffix such as GetValues().Clone() is not a bare call
            // to Clone in the current class.
            let Some(invocation) = cap.get(0) else {
                continue;
            };
            if code[..invocation.start()].trim_end().ends_with('.') {
                continue;
            }
            let name = &cap[2];
            let construct = cap.get(1).is_some();
            if construct && arrays.contains(&(invocation.end() - 1)) {
                continue;
            }
            if !construct
                && !cap[0].ends_with('(')
                && name != code
                && code.strip_prefix("call ") != Some(name)
            {
                continue;
            }
            let target = if construct {
                scope.lookup_name(idx, owner, name, true)
            } else {
                scope.lookup(idx, owner, name)
            };
            let Some(to) = target else { continue };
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
        if single_line_lambda {
            scope.leave_block();
        }
    }
}
