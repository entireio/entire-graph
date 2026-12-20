//! Module names in F# are project-scoped. A matching qualifier in another
//! file rules out a same-file homonym even when fast resolution cannot follow
//! the call across files. Within a module, only scan initialization code here.
//! The individual declarations are scanned separately.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Project<'a> {
    scopes: HashMap<&'a str, String>,
    declared: HashSet<String>,
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}
use crate::syntax::fsharp_calls as mask;

impl<'a> Project<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut project = Self::default();
        for f in inv.files.iter().filter(|f| f.language == "F#") {
            let src = String::from_utf8_lossy(&f.content);
            let mut namespaces = src
                .lines()
                .enumerate()
                .filter_map(|(i, l)| Some((i + 1, l.trim().strip_prefix("namespace ")?.trim())))
                .peekable();
            let mut ns = "";
            let mut stack: Vec<(usize, String)> = Vec::new();
            for s in &f.symbols {
                while namespaces.peek().is_some_and(|(n, _)| *n <= s.start_line) {
                    ns = namespaces.next().unwrap().1;
                    stack.clear();
                }
                while stack.last().is_some_and(|(end, _)| *end < s.start_line) {
                    stack.pop();
                }
                let mut path = stack.last().map_or(ns, |(_, n)| n.as_str()).to_owned();
                if s.kind == "module" {
                    if !path.is_empty() {
                        path.push('.')
                    }
                    path.push_str(&s.name);
                    project.declared.insert(path.clone());
                    stack.push((s.end_line, path.clone()));
                }
                project.scopes.insert(&s.id, path);
            }
        }
        project
    }

    fn scope(&self, caller: &str, qualifier: &str) -> Option<String> {
        if let Some(root) = qualifier.strip_prefix("global.") {
            return self.declared.contains(root).then(|| root.to_owned());
        }
        let mut parent = caller;
        while !parent.is_empty() {
            let name = format!("{parent}.{qualifier}");
            if self.declared.contains(&name) {
                return Some(name);
            }
            parent = parent.rsplit_once('.').map_or("", |x| x.0);
        }
        if self.declared.contains(qualifier) {
            return Some(qualifier.to_owned());
        }
        let suffix = format!(".{qualifier}");
        let mut candidates = self.declared.iter().filter(|m| m.ends_with(&suffix));
        let found = candidates.next()?;
        candidates.next().is_none().then(|| found.clone())
    }

    pub fn scan(&self, file: &File, source: &str, emit: &mut dyn FnMut(Relation)) {
        let text = mask(source);
        let direct = source
            .contains('$')
            .then(|| crate::syntax::fsharp_direct(source));
        let direct_lines = direct.as_ref().map(|s| s.split('\n').collect::<Vec<_>>());
        let lines: Vec<_> = text.split('\n').collect();
        let file_symbol = Symbol {
            id: file.id.clone(),
            start_line: 1,
            end_line: lines.len(),
            ..Default::default()
        };
        let index = index(file.symbols.iter());
        for from in file.symbols.iter().chain([&file_symbol]) {
            let top = from.id == file.id;
            let Some(slice) = lines.get(from.start_line.saturating_sub(1)..from.end_line) else {
                continue;
            };
            let mut block = slice.to_vec();
            if top || from.kind == "module" {
                for s in file.symbols.iter().filter(|s| {
                    top || s.start_line > from.start_line && s.end_line <= from.end_line
                }) {
                    if let Some(span) =
                        block.get_mut(s.start_line - from.start_line..=s.end_line - from.start_line)
                    {
                        span.fill("")
                    }
                }
            } else if is_type(from) {
                continue;
            }
            let code = block.join("\n");
            let bare = direct_lines.as_ref().map(|lines| {
                block
                    .iter()
                    .enumerate()
                    .map(|(i, line)| {
                        if line.is_empty() {
                            ""
                        } else {
                            lines[from.start_line - 1 + i]
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            let direct_code = bare.as_deref().unwrap_or(&code);
            let mut names = resolver::scan_names(direct_code, false, false, false);
            if !top {
                call_forms::application("F#", direct_code, &index, &mut names);
            }
            let mut sites = BTreeSet::new();
            for name in names.keys() {
                if !file.symbols.iter().any(|s| {
                    s.local
                        && s.name == *name
                        && s.start_line > from.start_line
                        && s.end_line <= from.end_line
                }) {
                    sites.insert((*name, None));
                }
            }
            for cap in re!(r"\b((?:[\w']+\.)+)([A-Za-z_][\w']*|``[^`\r\n]+``)").captures_iter(&code)
            {
                let name = cap.get(2).unwrap().as_str();
                if !index.contains_key(name) {
                    continue;
                }
                let qualifier = cap.get(1).unwrap().as_str().trim_end_matches('.');
                let offset = cap.get(0).unwrap().start();
                let before = &code[..offset];
                let line = from.start_line - 1 + before.matches('\n').count();
                let current = before.rsplit('\n').next().unwrap();
                let path = shadow(&lines, line, current, qualifier);
                let caller = self.scopes.get(from.id.as_str()).map_or("", String::as_str);
                sites.insert((name, path.and_then(|q| self.scope(caller, &q))));
            }
            for c in re!(r"(?:^|[^!%&*+./<=>?@^|~:$-])\|{1,3}>\s*([\w']+\b|``[^`\r\n]+``)")
                .captures_iter(&code)
            {
                let m = c.get(1).unwrap();
                if !code[m.end()..].starts_with('.') {
                    sites.insert((m.as_str(), None));
                }
            }
            for (name, scope) in sites {
                if name == from.name {
                    continue;
                }
                let mut candidates = index.get(name).into_iter().flatten().filter(|s| {
                    s.kind == "function"
                        && s.id != from.id
                        && scope
                            .as_ref()
                            .is_none_or(|m| self.scopes.get(s.id.as_str()) == Some(m))
                });
                let Some(to) = candidates.next() else {
                    continue;
                };
                if candidates.next().is_some() {
                    continue;
                }
                let (confidence, reason) = if top {
                    (0.8, "top-level call expression resolved to symbol")
                } else {
                    (0.92, "direct call expression resolved to same-file symbol")
                };
                emit(resolved_call(from, to, confidence, reason, "file", "exact"));
            }
        }
    }
}

// A binding becomes visible in its body, except for a recursive binding,
// which also reaches its own initializer. Ignore unrelated sibling bodies.
fn shadow(lines: &[&str], line: usize, current: &str, qualifier: &str) -> Option<String> {
    let root = qualifier.split('.').next()?;
    let mut scope = indent(lines[line]);
    for i in (0..=line).rev() {
        let text = if line == i { current } else { lines[i] };
        let depth = indent(text);
        if depth > scope || text.trim().is_empty() {
            continue;
        }
        let Some(c) = re!(r"^\s*(let!?|use!?|module)\s+").find(text) else {
            continue;
        };
        let declaration = text.trim_start().starts_with("module ");
        let mut binding = text[c.end()..].to_string();
        let mut last = i;
        while !binding.contains('=') && last < line {
            last += 1;
            binding.push(' ');
            binding.push_str(if last == line { current } else { lines[last] });
        }
        let Some((head, rhs)) = binding.split_once('=') else {
            continue;
        };
        let recursive = head.trim().starts_with("rec ");
        let head =
            re!(r"^(?:(?:private|internal|public|mutable|rec|inline)\s+)*").replace(head, "");
        let rhs = rhs.trim();
        let first = head
            .trim()
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '\''))
            .next()
            .unwrap_or("");
        let same_binding = last == line || depth < scope;
        scope = scope.min(depth);
        if declaration {
            if first == root && !rhs.is_empty() {
                return Some(format!(
                    "{}{}",
                    rhs.split_whitespace().next()?,
                    &qualifier[root.len()..]
                ));
            }
            continue;
        }
        let local = recursive
            || (last < line && rhs.ends_with(" in"))
            || !same_binding
            || (last == line
                && re!(r"\bin\b").is_match(rhs)
                && !rhs.starts_with("let ")
                && !rhs.contains("for "));
        if first == root && local {
            return None;
        }
        if !first.is_empty() && (!same_binding || first == root) {
            continue;
        }
        if first.is_empty() && !local {
            continue;
        }
        let rest = &head[first.len()..];
        for name in re!(r"[A-Za-z_][\w']*").find_iter(rest) {
            if name.as_str() != root {
                continue;
            }
            let prev = rest[..name.start()].trim_end();
            let next = rest[name.end()..].trim_start();
            if prev.ends_with([':', '.', '?', '|', '[', ';', '='])
                || next.starts_with([';', ']', '|'])
                || next.starts_with(char::is_alphanumeric) && !next.starts_with("as ")
            {
                continue;
            }
            if prev.contains('|') || next.contains('|') {
                continue;
            }
            if prev.ends_with("as") && prev.contains(')') {
                continue;
            }
            if prev.ends_with(')') && !prev.contains('(') {
                continue;
            }
            if !first.is_empty() && prev.ends_with(')') && next.is_empty() {
                continue;
            }
            return None;
        }
    }
    Some(qualifier.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn masks_nested_comments_and_strings_independently() {
        let text = "let token = \"(*\"\n(* outer (* nested *) ignored *)\nlet run x = M.send x";
        let masked = mask(text);
        assert_eq!(text.len(), masked.len());
        assert_eq!(masked.lines().count(), 3);
        assert!(!masked.contains("ignored"));
        assert!(masked.ends_with("M.send x"));
    }
    #[test]
    fn quotes_inside_characters_and_comments_do_not_hide_later_calls() {
        let source = r####"// "
let quote = '"'
let token = "(*"
v |> other
let raw = """a " (* b"""
v |> other
(* outer (* nested *) " *)
v |> other"####;
        let masked = mask(source);
        assert_eq!(source.len(), masked.len());
        assert_eq!(masked.matches("v |> other").count(), 3);
        assert!(!masked.contains("(*"));
    }

    #[test]
    fn interpolation_keeps_pipelines_separate_from_plain_calls() {
        let source = r#"let s = $"{{text}} {pair(v, v) |> normalize} {(* } *) v |> other}""#;
        let masked = mask(source);
        assert!(masked.contains("|> normalize"));
        assert!(masked.contains("|> other"));
        assert!(!masked.contains("text"));
        assert!(!crate::syntax::fsharp_direct(source).contains("pair"));
    }

    #[test]
    fn only_a_visible_binding_shadows_a_module() {
        let lines = ["let f x =", "    let M = M.read x", "    M.write x"];
        assert_eq!(shadow(&lines, 1, "    let M = ", "M").as_deref(), Some("M"));
        assert_eq!(shadow(&lines, 2, "    ", "M"), None);
    }
}
