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
                pos += rest.chars().next().map_or(1, char::len_utf8)
            }
        }
        result.push(
            String::from_utf8(code)
                .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
        );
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
}

fn calls(code: &str, caller: usize, line: usize, out: &mut Scan, locals: &[Local<'_>]) {
    for m in re!(r"\b((?:[\w]+\.)?[\w]+)\s*\(").captures_iter(code) {
        if !matches!(
            &m[1],
            "if" | "for" | "while" | "switch" | "load" | "preload" | "return"
        ) {
            let local = m[1]
                .split_once('.')
                .and_then(|(receiver, _)| locals.iter().rev().find(|l| l.name == receiver));
            // An ordinary local shadows an outer script binding too.
            if local.is_some_and(|l| l.import.is_none()) {
                continue;
            }
            out.call(caller, &m[1], line);
            if let Some(reference) = out.references.last_mut() {
                reference.binding = local.and_then(|l| l.import);
            }
        }
    }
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
                    if let Some(name) = re!(r"^\w+").find(&line[i..]) {
                        locals.push(Local {
                            indent,
                            name: name.as_str(),
                            import: None,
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
        .rsplit_once('/')
        .map_or(path, |p| p.1)
        .rsplit_once('.')
        .map_or(path, |p| p.0);
    let (line, name) = code
        .iter()
        .enumerate()
        .find_map(|(i, s)| {
            re!(r"^class_name\s+(\w+)")
                .captures(s)
                .and_then(|c| c.get(1))
                .map(|m| (i + 1, m.as_str()))
        })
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
        while classes.len() > 1 && classes.last().is_some_and(|c| c.0 >= indent) {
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
        let mut class = classes.last().map_or(root, |c| c.1);
        if let Some(c) = re!(r"^class\s+(\w+)").captures(s) {
            if classes.len() >= 64 {
                out.error = Some(format!("class nesting limit exceeded at line {line}"));
                break;
            }
            let qualified = format!("{}.{}", out.defs[class].name, &c[1]);
            class = out.define("class", &qualified, s, line);
            classes.push((indent, class));
        }
        if let Some(name) =
            re!(r#"^\s*(?:(?:class_name|class)\s+\w+\s+)?extends\s+["']?([\w.]+| +)["']?"#)
                .captures(masked)
                .and_then(|c| c.get(1))
                .map(|m| &raw[m.range()])
        {
            if name.ends_with(".gd") {
                out.imports.push((name.into(), line))
            }
            out.extends(class, name, line);
        }
        let declaration = re!(r"^\s*(?:const|var)\s+(\w+)").captures(masked);
        let mut binding = None;
        for c in re!(r#"\b(?:preload|load)\s*\(\s*["']( *)["']"#).captures_iter(masked) {
            let Some(path) = c.get(1).map(|m| &raw[m.range()]) else {
                continue;
            };
            if !path.ends_with(".gd") {
                continue;
            }
            if let Some(alias) =
                re!(r"\b(?:const|var)\s+(\w+)[^=]*=\s*$").captures(&masked[..c.get_match().start()])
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
            if let Some(decl) = declaration.and_then(|d| d.get(1)) {
                locals.push(Local {
                    indent,
                    name: decl.as_str(),
                    import: binding,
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
            let (base, name) = path
                .rsplit_once('/')
                .expect("the path is formatted with a '/' before its last segment");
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
