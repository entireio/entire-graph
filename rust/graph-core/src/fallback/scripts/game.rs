use super::*;

// Preserve byte positions for literal script paths while hiding strings,
// comments and multiline text from declaration and call scanners.
fn lines(src: &str, godot: bool, out: &mut Scan) -> Vec<String> {
    let mut result = Vec::new();
    let mut block = "";
    let mut depth = 0i32;
    for (i, line) in src.lines().enumerate() {
        let mut code = line.as_bytes().to_owned();
        let mut pos = 0;
        while pos < code.len() {
            let rest = &line[pos..];
            if !block.is_empty() {
                let end = rest.find(block).map(|n| n + block.len());
                let stop = pos + end.unwrap_or(rest.len());
                code[pos..stop].fill(b' ');
                pos = stop;
                if end.is_some() {
                    block = ""
                }
            } else if godot && rest.starts_with('#') || !godot && rest.starts_with("//") {
                code.truncate(pos);
                break;
            } else if let Some((open, close)) = [
                ("/*", "*/"),
                ("{\"", "\"}"),
                ("\"\"\"", "\"\"\""),
                ("'''", "'''"),
            ]
            .into_iter()
            .find(|(start, _)| godot == (start.len() == 3) && rest.starts_with(start))
            {
                code[pos..pos + open.len()].fill(b' ');
                block = close;
                pos += open.len();
            } else if matches!(code[pos], b'"' | b'\'') {
                let start = pos;
                pos += 1;
                while pos < code.len() && code[pos] != code[start] {
                    pos += if code[pos] == b'\\' { 2 } else { 1 };
                }
                if pos >= code.len() {
                    out.error = Some(format!("unterminated string at line {}", i + 1));
                    break;
                }
                code[start + 1..pos].fill(b' ');
                pos += 1;
            } else {
                match code[pos] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                pos += rest.chars().next().unwrap().len_utf8()
            }
        }
        result.push(String::from_utf8(code).unwrap());
    }
    if !block.is_empty() {
        out.error = Some("unterminated string or block comment".into())
    } else if depth != 0 {
        out.error = Some("unbalanced parentheses".into())
    }
    result
}

struct Local<'a> {
    indent: usize,
    name: &'a str,
    import: Option<usize>,
    // The class named by a type annotation or a `Class.new()` initializer.
    class: Option<&'a str>,
    // An annotation or `:=` fixes the class; a plain `=` holds until the
    // next assignment to the variable.
    fixed: bool,
}

fn find<'l, 'a>(locals: &'l [Local<'a>], name: &str) -> Option<&'l Local<'a>> {
    locals.iter().rev().find(|l| l.name == name)
}

fn calls(code: &str, caller: usize, line: usize, out: &mut Scan, locals: &[Local<'_>]) {
    for m in re!(r"\b((?:[\w]+\.)?[\w]+)\s*\(").captures_iter(code) {
        if !matches!(
            &m[1],
            "if" | "for" | "while" | "switch" | "load" | "preload" | "return"
        ) {
            let local = m[1]
                .split_once('.')
                .and_then(|(receiver, _)| find(locals, receiver));
            let mut class = None;
            let mut binding = local.and_then(|l| l.import);
            if let Some(l) = local.filter(|l| l.import.is_none()) {
                // An ordinary local shadows an outer script binding too. A
                // receiver of known class calls that class's method, and a
                // class held in a local script binding names that script.
                let Some(name) = l.class else {
                    continue;
                };
                match find(locals, name) {
                    Some(c) if c.import.is_none() => continue,
                    held => binding = held.and_then(|c| c.import),
                }
                class = Some(name.to_owned());
            }
            out.call(caller, &m[1], line);
            let r = out.references.last_mut().unwrap();
            r.binding = binding;
            r.class = class;
        }
    }
}

// The outer arguments of the call whose opening parenthesis ends at `open`
// in the masked line, with the position of its closing parenthesis, or None
// when the call does not close on the line.
fn arguments(code: &str, open: usize) -> Option<(Vec<(usize, &str)>, usize)> {
    let mut depth = 0;
    let mut start = open;
    let mut args = Vec::new();
    for (i, ch) in code[open..].char_indices() {
        let i = open + i;
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            ')' => {
                let arg = &code[start..i];
                if !arg.trim().is_empty() || !args.is_empty() {
                    args.push((start, arg));
                }
                return Some((args, i));
            }
            ',' if depth == 0 => {
                args.push((start, &code[start..i]));
                start = i + 1;
            }
            _ => {}
        }
    }
    None
}

// The text of a plain string or StringName literal argument, read from the
// raw line at the masked argument's position.
fn literal<'a>(raw: &'a str, (start, arg): (usize, &str)) -> Option<&'a str> {
    let trimmed = arg.trim();
    let offset = start + arg.len() - arg.trim_start().len();
    let quoted = trimmed.strip_prefix('&').unwrap_or(trimmed);
    let quote = quoted.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let body = quoted.strip_prefix(quote)?.strip_suffix(quote)?;
    let begin = offset + trimmed.len() - quoted.len() + 1;
    let text = raw.get(begin..begin + body.len())?;
    re!(r"^\w+$").is_match(text).then_some(text)
}

// The method a handler argument names on the caller's own object: `name`,
// `self.name` or `Callable(self, "name")`. A lambda, a bound or computed
// callable, another object's method or a local holding a callable gives
// none.
fn handler<'a>(
    raw: &'a str,
    masked: &'a str,
    arg: (usize, &'a str),
    locals: &[Local<'_>],
) -> Option<&'a str> {
    let text = arg.1.trim();
    if let Some(c) = re!(r"^(?:self\s*\.\s*)?(\w+)$").captures(text) {
        let name = c.get(1)?.as_str();
        return (!matches!(name, "self" | "super" | "null") && find(locals, name).is_none())
            .then_some(name);
    }
    let c = re!(r"^Callable\s*\(").find(text)?;
    let offset = arg.0 + arg.1.len() - arg.1.trim_start().len();
    let (inner, close) = arguments(masked, offset + c.end())?;
    if close + 1 != offset + text.len() {
        return None;
    }
    match inner.as_slice() {
        [target, name] if target.1.trim() == "self" => literal(raw, *name),
        _ => None,
    }
}

// Signal connections in a function body: `hit.connect(handler)`,
// `self.hit.connect(handler)` and `receiver.hit.connect(handler)` on a
// signal, and `connect("hit", handler)` or `receiver.connect("hit",
// handler)` on an object. A signal or handler that is not written as a
// name or a literal gives none, and so does an untyped local receiver.
fn connections(
    raw: &str,
    masked: &str,
    caller: usize,
    line: usize,
    out: &mut Scan,
    locals: &[Local<'_>],
) {
    for c in re!(r"(?:^|[^\w.$%@])((?:\w+\s*\.\s*){0,2})connect\s*\(").captures_iter(masked) {
        let Some((args, close)) = c.get(0).and_then(|m| arguments(masked, m.end())) else {
            continue;
        };
        let start = c.get(1).map_or(close, |m| m.start());
        let chain: Vec<_> = c[1]
            .split('.')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();
        let (receiver, signal, handler_arg) = match args.first().and_then(|&a| literal(raw, a)) {
            Some(signal) => {
                // Object.connect(signal, callable), or the older form with
                // a target object and a method name.
                let receiver = match chain.as_slice() {
                    [] | ["self"] => None,
                    [receiver] => Some(*receiver),
                    _ => continue,
                };
                // A literal third argument names a method of the target
                // object, which must be the caller itself.
                let target = match args.as_slice() {
                    [_, object, name, ..] if literal(raw, *name).is_some() => {
                        literal(raw, *name).filter(|_| object.1.trim() == "self")
                    }
                    [_, callable, ..] => handler(raw, masked, *callable, locals),
                    _ => None,
                };
                (receiver, signal, target)
            }
            None => {
                let (receiver, signal) = match chain.as_slice() {
                    [signal] | ["self", signal] => (None, *signal),
                    [receiver, signal] => (Some(*receiver), *signal),
                    _ => continue,
                };
                // A local of the signal's name holds some other value.
                if receiver.is_none() && find(locals, signal).is_some() {
                    continue;
                }
                let target = args.first().and_then(|&a| handler(raw, masked, a, locals));
                (receiver, signal, target)
            }
        };
        let Some(handler) = handler_arg else {
            continue;
        };
        if matches!(signal, "self" | "super")
            || receiver.is_some_and(|r| matches!(r, "self" | "super"))
        {
            continue;
        }
        // A receiver of known class declares the signal; any other local
        // receiver is unknown. A receiver that is no local may be an
        // autoload singleton.
        let class = match receiver.and_then(|r| find(locals, r)) {
            Some(l) => match l.class {
                Some(class) if l.import.is_none() && find(locals, class).is_none() => Some(class),
                _ => continue,
            },
            None => None,
        };
        out.connections.push(Connection {
            caller,
            line,
            receiver: receiver.filter(|_| class.is_none()).map(str::to_owned),
            class: class.map(str::to_owned),
            signal: signal.to_owned(),
            handler: handler.to_owned(),
            text: raw
                .get(start..close + 1)
                .unwrap_or_default()
                .trim()
                .to_owned(),
        });
    }
}

// The singletons a project file's `[autoload]` section declares, by name.
// A name declared twice is dropped rather than guessed.
pub(super) fn autoloads(text: &str) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut twice = HashSet::new();
    let mut section = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line == "[autoload]";
            continue;
        }
        let Some((name, value)) = line.split_once('=').filter(|_| section) else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        let Some(path) = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|v| !v.contains(['"', '\\']))
        else {
            continue;
        };
        if !re!(r"^\w+$").is_match(name) {
            continue;
        }
        if names.insert(name.to_owned(), path.to_owned()).is_some() {
            twice.insert(name.to_owned());
        }
    }
    names.retain(|name, _| !twice.contains(name));
    names
}

// The class a local holds: `var x: Class` or `var x = Class.new(...)` when
// the constructor call is the whole initializer.
fn local_class(code: &str) -> Option<(&str, bool)> {
    if let Some(c) = re!(r"^\s*var\s+\w+\s*:\s*(\w+(?:\.\w+)*)\s*(?:=|$)").captures(code) {
        return Some((c.get(1)?.as_str(), true));
    }
    let c = re!(r"^\s*var\s+\w+\s*(:?)=\s*(\w+(?:\.\w+)*)\.new\s*\(").captures(code)?;
    let mut depth = 1;
    let rest = &code[c.get(0)?.end()..];
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            let class = c.get(2)?.as_str();
            return rest[i + 1..]
                .trim()
                .is_empty()
                .then_some((class, !c[1].is_empty()));
        }
    }
    None
}

// The input is masked, so only outer commas separate parameters.
// Preserve the state across lines, including nested default expressions.
#[derive(Default)]
struct Parameters {
    depth: usize,
    expect_name: bool,
}
impl Parameters {
    fn scan<'a>(
        &mut self,
        line: &'a str,
        indent: usize,
        locals: &mut Vec<Local<'a>>,
    ) -> Option<&'a str> {
        for (i, ch) in line.char_indices() {
            match ch {
                '(' | '[' | '{' => {
                    self.depth += 1;
                    self.expect_name = self.depth == 1;
                }
                ')' | ']' | '}' => {
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        self.expect_name = false;
                        return line[i + 1..].split_once(':').map(|(_, body)| body);
                    }
                }
                ',' if self.depth == 1 => self.expect_name = true,
                _ if self.expect_name && !ch.is_whitespace() => {
                    self.expect_name = false;
                    let param = re!(r"^(\w+)(?:\s*:\s*(\w+(?:\.\w+)*)\s*(?:[,=)]|$))?");
                    if let Some((class, name)) = param
                        .captures(&line[i..])
                        .and_then(|c| Some((c.get(2), c.get(1)?)))
                    {
                        locals.push(Local {
                            indent,
                            name: name.as_str(),
                            import: None,
                            class: class.map(|m| m.as_str()),
                            fixed: true,
                        });
                    }
                }
                _ => {}
            }
        }
        None
    }
}

pub(super) fn gdscript(path: &str, src: &str, out: &mut Scan) {
    let code = lines(src, true, out);
    if src.trim().is_empty() {
        return;
    }
    let stem = path
        .rsplit('/')
        .next()
        .unwrap()
        .rsplit_once('.')
        .map_or(path, |p| p.0);
    let (line, name) = code
        .iter()
        .enumerate()
        .find_map(|(i, s)| {
            re!(r"^class_name\s+(\w+)")
                .captures(s)
                .map(|c| (i + 1, c.get(1).unwrap().as_str()))
        })
        .inspect(|_| out.class_name = true)
        .unwrap_or((1, stem));
    let root = out.define("class", name, &format!("class {name}"), line);
    out.defs[root].end = code.len();
    let mut classes = vec![(0, root)];
    let mut locals = Vec::<Local>::new();
    let mut params = Parameters::default();
    let mut function: Option<(usize, usize)> = None;
    for (i, (raw, masked)) in src.lines().zip(code.iter()).enumerate() {
        let line = i + 1;
        let s = masked.trim();
        if s.is_empty() {
            continue;
        }
        let indent = masked.len() - masked.trim_start().len();
        if let Some((col, idx)) = function.filter(|_| params.depth > 0) {
            // The closing delimiter may align with the declaration, even
            // inside an inner class. Resume indentation tracking on the body.
            let def = &mut out.defs[idx];
            def.end = line;
            def.signature.push(' ');
            def.signature.push_str(&normalize(s));
            for &(_, class) in classes.iter().skip(1) {
                out.defs[class].end = line;
            }
            if let Some(body) = params.scan(s, col, &mut locals) {
                calls(body, idx, line, out, &locals);
            }
            continue;
        }
        while classes.len() > 1 && classes.last().unwrap().0 >= indent {
            classes.pop();
        }
        for &(_, idx) in classes.iter().skip(1) {
            out.defs[idx].end = line
        }
        if function.is_some_and(|(col, _)| col >= indent) {
            function = None;
            locals.clear();
        }
        while locals.last().is_some_and(|l| l.indent > indent) {
            locals.pop();
        }
        let mut class = classes.last().unwrap().1;
        if let Some(c) = re!(r"^class\s+(\w+)").captures(s) {
            if classes.len() >= 64 {
                out.error = Some(format!("class nesting limit exceeded at line {line}"));
                break;
            }
            let qualified = format!("{}.{}", out.defs[class].name, &c[1]);
            class = out.define("class", &qualified, s, line);
            classes.push((indent, class));
        }
        if let Some(c) =
            re!(r#"^\s*(?:(?:class_name|class)\s+\w+\s+)?extends\s+["']?([\w.]+| +)["']?"#)
                .captures(masked)
        {
            let name = &raw[c.get(1).unwrap().range()];
            if name.ends_with(".gd") {
                out.imports.push((name.into(), line))
            }
            out.extends(class, name, line);
        }
        let declaration = re!(r"^\s*(?:const|var)\s+(\w+)").captures(masked);
        if function.is_none() {
            // A member hides a global name, such as an autoload, in its class.
            if let Some(c) =
                re!(r"^(?:@\w+(?:\([^)]*\))?\s+)*(?:static\s+)?(?:var|const|enum)\s+(\w+)")
                    .captures(s)
            {
                out.members
                    .insert(format!("{}.{}", out.defs[class].name, &c[1]));
            }
        }
        let mut binding = None;
        for c in re!(r#"\b(?:preload|load)\s*\(\s*["']( *)["']"#).captures_iter(masked) {
            let path = &raw[c.get(1).unwrap().range()];
            if !path.ends_with(".gd") {
                continue;
            }
            if let Some(alias) = re!(r"\b(?:const|var)\s+(\w+)[^=]*=\s*$")
                .captures(&masked[..c.get(0).unwrap().start()])
            {
                if function.is_some() {
                    binding = Some(out.imports.len());
                } else {
                    out.aliases.insert(
                        format!("{}.{}", out.defs[class].name, &alias[1]),
                        path.into(),
                    );
                }
            }
            out.imports.push((path.into(), line));
        }
        if function.is_some() {
            // Any assignment can give an inferred variable another class,
            // also after a colon or semicolon. A declaration's own name is
            // not an assignment.
            let rest = declaration
                .as_ref()
                .and_then(|d| d.get(0))
                .map_or(s, |d| &masked[d.end()..]);
            for c in re!(r"(?:^|[^\w.])(\w+)\s*=(?:[^=]|$)").captures_iter(rest) {
                if let Some(l) = locals.iter_mut().rev().find(|l| l.name == &c[1]) {
                    if !l.fixed {
                        l.class = None;
                    }
                }
            }
            if let Some(decl) = declaration {
                let class = local_class(masked).filter(|_| binding.is_none());
                locals.push(Local {
                    indent,
                    name: decl.get(1).unwrap().as_str(),
                    import: binding,
                    class: class.map(|c| c.0),
                    fixed: class.is_some_and(|c| c.1),
                });
            }
        }
        if let Some(c) = re!(r"^(?:static\s+)?(func|signal)\s+(\w+)").captures(s) {
            let qualified = format!("{}.{}", out.defs[class].name, &c[2]);
            if &c[1] == "signal" {
                out.define("signal", &qualified, s, line);
            } else {
                let idx = out.define("function", &qualified, s, line);
                function = Some((indent, idx));
                if let Some(body) = params.scan(s, indent, &mut locals) {
                    calls(body, idx, line, out, &locals)
                }
            }
        } else if let Some((_, idx)) = function {
            out.defs[idx].end = line;
            // Lambda parameters shadow outer variables on the lambda's line
            // and in its more deeply indented body.
            for m in re!(r"\bfunc\b(?:\s*\w+)?\s*\(").find_iter(s) {
                Parameters::default().scan(&s[m.start()..], indent + 1, &mut locals);
            }
            connections(raw, masked, idx, line, out, &locals);
            calls(s, idx, line, out, &locals);
        } else if s.starts_with("func ") || s == "func" || s == "class_name" {
            out.error = Some(format!("invalid declaration at line {line}"));
        }
    }
}

pub(super) fn dreammaker(src: &str, out: &mut Scan) {
    let code = lines(src, false, out);
    let mut owners: Vec<(usize, String, Option<usize>)> = Vec::new();
    let mut function: Option<(usize, usize)> = None;
    let mut parents = HashMap::new();
    let mut variables = None;
    for (i, (raw, masked)) in src.lines().zip(code.iter()).enumerate() {
        let line = i + 1;
        let s = masked.trim();
        if s.is_empty() {
            continue;
        }
        if let Some(c) = re!(r#"^\s*#\s*include\s*(?:"( *)"|<([^>]+)>)"#).captures(masked) {
            if let Some(path) = c.get(1) {
                out.imports.push((raw[path.range()].into(), line));
            } else if let Some(path) = c.get(2) {
                out.library_imports.push((raw[path.range()].into(), line));
            }
            continue;
        }
        if s.starts_with('#') {
            continue;
        }
        let indent = masked.len() - masked.trim_start().len();
        while owners.last().is_some_and(|p| p.0 >= indent) {
            owners.pop();
        }
        for &(_, _, id) in &owners {
            if let Some(id) = id {
                out.defs[id].end = line
            }
        }
        if variables.is_some_and(|col| indent > col) {
            continue;
        }
        variables = None;
        if let Some((col, caller)) = function {
            if col < indent {
                out.defs[caller].end = line;
                calls(s, caller, line, out, &[]);
                continue;
            }
            function = None;
        }
        if let Some(c) = re!(r"^parent_type\s*=\s*(/[\w/]+)").captures(s) {
            if let Some((_, _, Some(id))) = owners.last() {
                parents.insert(*id, (c[1].to_owned(), line));
            }
            continue;
        }
        let Some(c) = re!(r"^(/?[\w/]+)\s*(?:$|\(|\{)").captures(s) else {
            continue;
        };
        // In a var block even a bare path such as list/items declares a
        // field, not a new subtype. Resume types at the next dedent.
        if c[1]
            .trim_matches('/')
            .split('/')
            .take_while(|part| !matches!(*part, "proc" | "verb"))
            .any(|part| matches!(part, "var" | "const" | "static" | "tmp" | "global" | "set"))
        {
            variables = Some(indent);
            continue;
        }
        let prefix = if c[1].starts_with('/') {
            ""
        } else {
            owners.last().map_or("", |p| p.1.as_str())
        };
        if prefix.len() + c[1].len() > 2048 {
            out.error = Some(format!("type path too long at line {line}"));
            break;
        }
        let path = format!("{prefix}/{}", c[1].trim_matches('/'));
        if let Some((_, tail)) = s.split_once('(') {
            let (base, name) = path.rsplit_once('/').unwrap();
            let (owner, kind) = if let Some(t) = base.strip_suffix("/verb") {
                (t, "verb")
            } else {
                (base.strip_suffix("/proc").unwrap_or(base), "proc")
            };
            let qualified = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}.{name}")
            };
            let caller = out.define(kind, &qualified, s, line);
            function = Some((indent, caller));
            if let Some((_, body)) = tail.split_once(')') {
                calls(body, caller, line, out, &[])
            }
        } else {
            let id = if path.ends_with("/proc") || path.ends_with("/verb") {
                None
            } else {
                let idx = out.define("type", &path, s, line);
                if let Some((base, _)) = path.rsplit_once('/').filter(|p| !p.0.is_empty()) {
                    parents.insert(idx, (base.to_owned(), line));
                }
                Some(idx)
            };
            owners.push((indent, path, id));
        }
    }
    let mut parents: Vec<_> = parents.into_iter().collect();
    parents.sort_by_key(|p| p.0);
    for (idx, (base, line)) in parents {
        out.extends(idx, &base, line)
    }
}
