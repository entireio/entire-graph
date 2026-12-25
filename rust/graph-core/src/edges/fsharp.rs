//! Module names in F# are project-scoped. A matching qualifier in another
//! file rules out a same-file homonym even when fast resolution cannot follow
//! the call across files. Within a module, only scan initialization code here.
//! The individual declarations are scanned separately.
mod application;
use super::*;
use crate::syntax::fsharp_calls as mask;
use crate::syntax::references::{Facts, Import, Ref, RefKind};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Project<'a> {
    full: bool,
    global: ByName<'a>,
    scopes: HashMap<&'a str, String>,
    declared: HashSet<String>,
    module_members: HashMap<&'a str, Vec<(&'a str, &'a Symbol)>>,
    /// The files declaring each namespace and module, by full name.
    files: HashMap<String, Vec<&'a File>>,
    /// Each file's resolved opens with their scope, keyed by its facts.
    opens: std::cell::RefCell<HashMap<usize, Vec<(std::ops::Range<usize>, String)>>>,
}

/// The most `open` declarations read from one file.
const OPEN_LIMIT: usize = 256;

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Scope {
    Exact(String),
    Suffix(String),
}
impl Scope {
    fn admits(&self, path: &str) -> bool {
        match self {
            Self::Exact(name) => path == name,
            Self::Suffix(suffix) => path.ends_with(suffix),
        }
    }
}

fn callable(s: &Symbol) -> bool {
    matches!(s.kind.as_str(), "function" | "method")
}

fn short_name(s: &Symbol) -> &str {
    s.name.rsplit('.').next().unwrap_or_default()
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

// F# symbols don't include their namespace in the emitted name. Share
// the same namespace and module chain for F# calls and C# type references.
pub(super) fn visit_scopes<'a>(
    f: &'a File,
    symbols: impl Iterator<Item = &'a Symbol>,
    mut visit: impl FnMut(&'a Symbol, &str, String, Option<&'a Symbol>),
) {
    // The innermost `namespace` declaration holding each symbol, read
    // from the same syntax tree as every other F# scope.
    let facts = crate::syntax::references::of(f);
    let namespace_of = |offset: usize| {
        facts
            .into_iter()
            .flat_map(|facts| facts.scopes.iter())
            .filter(|scope| scope.namespace && scope.span.contains(&offset))
            .max_by_key(|scope| scope.span.start)
            .map_or("", |scope| scope.name.as_str())
    };
    // Match the explicit containment chain. A same-line declaration
    // can share the module's range without being its child.
    let by_id: HashMap<_, _> = f.symbols.iter().map(|s| (s.id.as_str(), s)).collect();
    // The innermost namespace or module strictly enclosing a declaration,
    // by its full name (`module App.Main` is `App.Main`, not `Main`).
    let enclosing_of = |s: &Symbol| {
        facts
            .into_iter()
            .flat_map(|facts| facts.scopes.iter())
            .filter(|scope| {
                scope.span.contains(&s.source_start_byte) && scope.span.start != s.source_start_byte
            })
            .max_by_key(|scope| scope.span.start)
            .map(|scope| scope.name.clone())
    };
    for s in symbols {
        let ns = namespace_of(s.source_start_byte);
        let mut modules = Vec::new();
        let mut direct_module = None;
        let mut parent_id = s.container_id.as_str();
        for depth in 0..f.symbols.len() {
            let Some(parent) = by_id.get(parent_id) else {
                break;
            };
            if parent.kind == "module" {
                if depth == 0 {
                    direct_module = Some(*parent);
                }
                if facts.is_some() {
                    break;
                }
                modules.push(parent.name.as_str());
            }
            parent_id = &parent.container_id;
        }
        // Without a syntax tree the container chain names the path.
        let path = if facts.is_some() {
            enclosing_of(s).unwrap_or_default()
        } else {
            if !ns.is_empty() {
                modules.push(ns);
            }
            modules.reverse();
            modules.join(".")
        };
        visit(s, ns, path, direct_module);
    }
}

impl<'a> Project<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut project = Self {
            full: inv.full,
            ..Default::default()
        };
        if inv.full && inv.files.iter().any(|f| f.language == "F#") {
            project.global = index(
                inv.files
                    .iter()
                    .filter(|f| matches!(f.language.as_str(), "F#" | "C#"))
                    .flat_map(|f| f.symbols.iter()),
            );
        }
        for f in inv.files.iter().filter(|f| f.language == "F#") {
            visit_scopes(f, f.symbols.iter(), |s, _, path, direct_module| {
                if callable(s) && inv.full {
                    if let Some(parent) = direct_module {
                        project
                            .module_members
                            .entry(short_name(parent))
                            .or_default()
                            .push((&parent.name, s));
                    }
                }
                if s.kind == "module" {
                    project.declared.insert(if path.is_empty() {
                        s.name.clone()
                    } else {
                        format!("{path}.{}", s.name)
                    });
                }
                project.scopes.insert(&s.id, path);
            });
            for scope in crate::syntax::references::of(f)
                .into_iter()
                .flat_map(|facts| facts.scopes.iter())
            {
                // A namespace can qualify a type as a module can.
                project.declared.insert(scope.name.clone());
                let files = project.files.entry(scope.name.clone()).or_default();
                if !files.iter().any(|g| std::ptr::eq(*g, f)) {
                    files.push(f);
                }
            }
        }
        project
    }

    /// The namespace or module an `open` names: relative to the enclosing
    /// namespaces and modules, the innermost first, and then as written.
    fn open_name(&self, facts: &Facts, import: &Import) -> Option<String> {
        crate::syntax::references::enclosing(facts, import.scope.start)
            .into_iter()
            .map(|scope| format!("{scope}.{}", import.spec))
            .chain([import.spec.clone()])
            .find(|name| self.files.contains_key(name))
    }

    /// The modules opened where `offset` is, the last opened first. Each
    /// file's opens are resolved once, and at most `OPEN_LIMIT` of them are
    /// read, so the cost per reference stays bounded.
    fn opened_at(&self, facts: &Facts, offset: usize) -> Vec<String> {
        let key = facts as *const Facts as usize;
        let mut cache = self.opens.borrow_mut();
        let resolved = cache.entry(key).or_insert_with(|| {
            facts
                .imports
                .iter()
                .take(OPEN_LIMIT)
                .filter_map(|i| Some((i.scope.clone(), self.open_name(facts, i)?)))
                .collect()
        });
        let mut opened: Vec<_> = resolved
            .iter()
            .filter(|(scope, _)| scope.contains(&offset))
            .map(|(_, name)| name.clone())
            .collect();
        opened.reverse();
        opened
    }

    /// Resolves a qualifier from the caller's namespace and module chain
    /// outwards, then through the opened modules, then as written. Only a
    /// qualifier none of these decide falls back to a module suffix.
    fn scope_in(&self, caller: &str, opened: &[String], qualifier: &str) -> Option<Scope> {
        if let Some(root) = qualifier.strip_prefix("global.") {
            return self
                .declared
                .contains(root)
                .then(|| Scope::Exact(root.to_owned()));
        }
        let mut parent = caller;
        while !parent.is_empty() {
            let name = format!("{parent}.{qualifier}");
            if self.declared.contains(&name) {
                return Some(Scope::Exact(name));
            }
            parent = parent.rsplit_once('.').map_or("", |x| x.0);
        }
        for module in opened {
            let name = format!("{module}.{qualifier}");
            if self.declared.contains(&name) {
                return Some(Scope::Exact(name));
            }
        }
        if self.declared.contains(qualifier) {
            return Some(Scope::Exact(qualifier.to_owned()));
        }
        let suffix = format!(".{qualifier}");
        // An ambiguous suffix still rules out every unrelated module.
        self.declared
            .iter()
            .any(|m| m.ends_with(&suffix))
            .then_some(Scope::Suffix(suffix))
    }

    /// IMPORTS for each `open`, and the union cases, base types and
    /// interfaces the syntax tree names, through the same scopes, opens and
    /// qualifier resolution as calls.
    pub fn references(&self, inv: &'a Inventory, emit: &mut dyn FnMut(Relation)) {
        let files: Vec<&File> = inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "F#")
            .collect();
        let mut by_name: HashMap<&str, Vec<&Symbol>> = HashMap::new();
        let mut by_id: HashMap<&str, &Symbol> = HashMap::new();
        for f in &files {
            for s in &f.symbols {
                by_id.insert(&s.id, s);
                if matches!(s.kind.as_str(), "field" | "type") {
                    by_name.entry(short_name(s)).or_default().push(s);
                }
            }
        }
        for f in files {
            let Some(facts) = crate::syntax::references::of(f) else {
                continue;
            };
            let mut seen = HashSet::new();
            for import in &facts.imports {
                let targets = self
                    .open_name(facts, import)
                    .and_then(|name| self.files.get(&name))
                    .cloned()
                    .unwrap_or_default();
                super::references::emit_import(
                    f,
                    &import.spec,
                    import.line,
                    &targets,
                    &mut seen,
                    emit,
                );
            }
            let mut emitted = HashSet::new();
            for r in &facts.refs {
                if let Some(resolved) = self.reference(f, facts, r, &by_name, &by_id) {
                    super::references::emit_reference(
                        f,
                        self.full,
                        resolved,
                        r,
                        &mut emitted,
                        emit,
                    );
                }
            }
        }
    }

    fn reference(
        &self,
        file: &'a File,
        facts: &Facts,
        r: &Ref,
        by_name: &HashMap<&str, Vec<&'a Symbol>>,
        by_id: &HashMap<&str, &'a Symbol>,
    ) -> Option<(&'a str, &'a Symbol, RefKind, &'static str)> {
        let enclosing = crate::syntax::references::enclosing(facts, r.offset);
        let opened = self.opened_at(facts, r.offset);
        // Namespaces and modules whose declarations need no qualifier.
        let visible: HashSet<&str> = enclosing
            .iter()
            .chain(&opened)
            .map(String::as_str)
            .collect();
        let caller = enclosing.first().map_or("", String::as_str);
        // The module a qualifier names, decided by the resolver calls use.
        let names = |q: &str| match self.scope_in(caller, &opened, q) {
            Some(Scope::Exact(name)) => Some(name),
            _ => None,
        };
        let constructing = r.kind == RefKind::Construct;
        let mut candidates = Vec::new();
        for &s in by_name.get(r.name.as_str()).into_iter().flatten() {
            if constructing != (s.kind == "field") {
                continue;
            }
            let module = self.scopes.get(s.id.as_str()).map_or("", String::as_str);
            // A declaration outside any namespace or module is visible in its file.
            let in_scope = if module.is_empty() {
                s.file_path == file.path.as_str()
            } else {
                visible.contains(module)
            };
            let union = if constructing {
                match by_id.get(s.container_id.as_str()) {
                    Some(c) => short_name(c),
                    None => continue,
                }
            } else {
                ""
            };
            let q = r.qualifier.as_str();
            let admitted = if q.is_empty() || constructing && q == union {
                // `Circle`, or `Shape.Circle` with the union type in scope.
                in_scope
            } else if let Some(module_part) = q
                .strip_suffix(union)
                .and_then(|m| m.strip_suffix('.'))
                .filter(|_| constructing)
            {
                // `Shapes.Shape.Circle`.
                names(module_part).as_deref() == Some(module)
            } else {
                // `Shapes.Circle` or `Shapes.Base`.
                names(q).as_deref() == Some(module)
            };
            if admitted {
                let scoped = q.is_empty() || constructing && q == union;
                candidates.push((s, module, scoped));
            }
        }
        // A name in scope through several opens is the last one opened's. A
        // name both an open and an enclosing module declare, or two
        // enclosing modules, decides nothing.
        let rank = |module: &str| opened.iter().position(|o| o == module);
        let scoped: Vec<_> = candidates.iter().filter(|c| c.2).collect();
        let target = if scoped.len() > 1 && scoped.iter().all(|c| rank(c.1).is_some()) {
            let first = scoped.iter().filter_map(|c| rank(c.1)).min()?;
            super::references::unique(
                scoped
                    .iter()
                    .filter(|c| rank(c.1) == Some(first))
                    .map(|c| c.0),
            )?
        } else {
            super::references::unique(candidates.iter().map(|c| c.0))?
        };
        let from = if constructing {
            super::references::caller(file, r.offset)?
        } else {
            super::references::owner(file, r.offset, |s| s.kind == "type")?
                .id
                .as_str()
        };
        (from != target.id).then_some((from, target, r.kind, "import_resolved"))
    }

    fn resolve(
        &self,
        index: &ByName,
        from: &Symbol,
        name: &str,
        scope: Option<&Scope>,
        allow_methods: bool,
    ) -> Option<Relation> {
        let eligible = index.get(name)?.iter().copied().filter(|s| {
            s.id != from.id
                && (s.kind == "function" || allow_methods && s.kind == "method" || is_type(s))
                && (!s.local
                    || s.file_path == from.file_path
                        && s.start_line >= from.start_line
                        && s.end_line <= from.end_line)
                && scope.is_none_or(|m| self.scopes.get(s.id.as_str()).is_some_and(|p| m.admits(p)))
        });
        let mut local = eligible.clone().filter(|s| s.file_path == from.file_path);
        let mut count = 0;
        let nearest = local
            .by_ref()
            .inspect(|_| count += 1)
            .min_by_key(|s| s.start_line.abs_diff(from.start_line));
        let (target, mut r) = if let Some(to) = nearest {
            if count == 1 {
                (
                    to,
                    resolved_call(
                        from,
                        to,
                        0.92,
                        "direct call expression resolved to same-file symbol",
                        "file",
                        "exact",
                    ),
                )
            } else if self.full {
                let reason = format!("ambiguous same-file call: nearest candidate among {count} same-name declarations");
                (
                    to,
                    resolved_call(from, to, 0.62, &reason, "file", "name_only"),
                )
            } else {
                return None;
            }
        } else {
            let mut candidates = eligible;
            let to = candidates.next()?;
            if !self.full || candidates.next().is_some() {
                return None;
            }
            (
                to,
                resolved_call(
                    from,
                    to,
                    0.68,
                    "direct call expression matched globally unique symbol name",
                    "workspace",
                    "name_only",
                ),
            )
        };
        if is_type(target) {
            r.kind = "CONSTRUCTS".into();
        }
        Some(r)
    }

    pub fn scan(
        &self,
        file: &File,
        source: &str,
        index_file: usize,
        pending: &mut flows::Pending<'_>,
        emit: &mut dyn FnMut(Relation),
        positions: Option<&scip::Sites<'_>>,
    ) {
        let text = mask(source);
        let direct = source
            .contains('$')
            .then(|| crate::syntax::fsharp_direct(source));
        let direct_lines = direct.as_ref().map(|s| s.split('\n').collect::<Vec<_>>());
        let lines: Vec<_> = text.split('\n').collect();
        let file_symbol = Symbol {
            id: file.id.clone(),
            file_path: file.path.as_str().into(),
            language: file.language.as_str().into(),
            start_line: 1,
            end_line: lines.len(),
            ..Default::default()
        };
        let local;
        let index = if self.full {
            &self.global
        } else {
            local = index(file.symbols.iter());
            &local
        };
        // Juxtaposition is only recognized for local declarations and
        // immediate members brought into scope by an open declaration.
        let mut callable_names: HashSet<_> = file
            .symbols
            .iter()
            .filter(|s| callable(s))
            .map(short_name)
            .collect();
        let facts = crate::syntax::references::of(file);
        let opened_in_file: Vec<String> = facts
            .into_iter()
            .flat_map(|facts| {
                facts
                    .imports
                    .iter()
                    .map(|i| self.open_name(facts, i).unwrap_or_else(|| i.spec.clone()))
            })
            .collect();
        if self.full {
            for opened in &opened_in_file {
                let opened = opened.as_str();
                let short = opened.rsplit('.').next().unwrap_or_default();
                if let Some(members) = self.module_members.get(short) {
                    let suffix =
                        |a: &str, b: &str| a.strip_suffix(b).is_some_and(|p| p.ends_with('.'));
                    for &(module, symbol) in members {
                        if module == opened || suffix(module, opened) || suffix(opened, module) {
                            callable_names.insert(short_name(symbol));
                        }
                    }
                }
            }
        }
        let raw: Vec<_> = source.split('\n').collect();
        for from in file.symbols.iter().chain([&file_symbol]) {
            let top = from.id == file.id;
            // The opens in scope where the declaration starts, the last first.
            let opened_here = facts
                .map(|facts| {
                    let at = if top {
                        file.content.len().saturating_sub(1)
                    } else {
                        from.source_start_byte
                    };
                    self.opened_at(facts, at)
                })
                .unwrap_or_default();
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
            // Module and file scans replace nested lines with empty strings.
            // Their line numbers and byte columns survive, absolute bytes do not.
            let block_lines = positions.map(|_| {
                std::iter::once(0)
                    .chain(direct_code.match_indices('\n').map(|(i, _)| i + 1))
                    .collect::<Vec<_>>()
            });
            let mut tokens = positions.map(|_| scip::Tokens::default());
            let mut names = resolver::scan_names_with_sites(
                direct_code,
                false,
                false,
                false,
                None,
                tokens.as_mut(),
            );
            let bound = if top {
                None
            } else {
                application::scan(direct_code, &callable_names, &mut names, tokens.as_mut())
            };
            let mut sites = BTreeSet::new();
            let mut qualified =
                positions.map(|_| std::collections::BTreeMap::<_, Vec<usize>>::new());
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
                let scope = path.and_then(|q| self.scope_in(caller, &opened_here, &q));
                if let (Some(measured), Some(scope)) = (&mut qualified, &scope) {
                    let token = cap.get(2).unwrap();
                    if code[token.end()..].trim_start().starts_with('(') {
                        measured
                            .entry((name, scope.clone()))
                            .or_default()
                            .push(token.start());
                    }
                }
                sites.insert((name, scope));
            }
            for c in re!(r"(?:^|[^!%&*+./<=>?@^|~:$-])\|{1,3}>\s*([\w']+\b|``[^`\r\n]+``)")
                .captures_iter(&code)
            {
                let m = c.get(1).unwrap();
                if !code[m.end()..].starts_with('.') {
                    if let Some(tokens) = &mut tokens {
                        tokens.push(m.as_str(), m.start());
                    }
                    sites.insert((m.as_str(), None));
                }
            }
            // An application can also match a pipeline or parenthesized
            // expression. Count it once, including beyond the export cap.
            if let Some(tokens) = &mut tokens {
                tokens.sort_dedup();
            }
            for (name, scope) in sites {
                if name == from.name {
                    continue;
                }
                let Some(mut r) = self.resolve(index, from, name, scope.as_ref(), false) else {
                    continue;
                };
                if top {
                    r.confidence = r.confidence.min(0.8);
                    r.reason = "top-level call expression resolved to symbol".into();
                }
                r.evidence.push(if top {
                    Evidence::new("top_level_call_site", &file.path, 0, 0, name)
                } else {
                    Evidence::symbol("call_site", from, name)
                });
                if let (Some(output), Some(starts), Some(tokens)) =
                    (positions, &block_lines, &tokens)
                {
                    let positions = match scope {
                        Some(scope) => qualified
                            .as_ref()
                            .and_then(|m| m.get(&(name, scope)))
                            .map_or(&[][..], Vec::as_slice),
                        None if bound.as_ref().is_some_and(|names| names.contains(name)) => &[],
                        None => tokens.offsets(name),
                    };
                    let offsets = positions.iter().filter_map(|&pos| {
                        let row = starts.partition_point(|&start| start <= pos) - 1;
                        let base = output.line_start(from.start_line - 1 + row)?;
                        Some(base + (pos - starts[row]))
                    });
                    output.record_offsets(&r, name, 0, offsets);
                }
                emit(r);
            }
            if self.full && !top && from.kind != "module" {
                // Forwarding resolves the terminal call name independently
                // of module qualifiers, as in the provider's data-flow pass.
                let body = raw[from.start_line - 1..from.end_line].join("\n");
                let targets = |n: &str, _: &[usize], _: &str| {
                    self.resolve(index, from, n, None, true)
                        .into_iter()
                        .collect()
                };
                flows::scan(from, &body, |_| false, targets, &mut |r| {
                    pending.add(index_file, from, r, emit)
                });
                full_calls::async_calls(
                    from,
                    &body,
                    |n, _| {
                        self.resolve(index, from, n, None, false)
                            .into_iter()
                            .collect()
                    },
                    emit,
                );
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
            if first == root && re!(r"^[A-Za-z_][A-Za-z0-9_'.]*$").is_match(rhs) {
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
    fn opened_modules_enable_application_but_qualified_calls_use_the_named_module() {
        let file = |path: &str, text: &str| File {
            path: path.into(),
            language: "F#".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        };
        let mut inv=Inventory{
            key:"local/unit".into(), full:true,
            files:vec![
                file("Json.fs", "module Json\nlet serialize (x: int) = x + 1\nlet add n = n + 2\n"),
                file("Use.fs", "module Use\nopen Json\nlet serialize (x: int) = x * 2\nlet run (x: int) =\n    let Json = Json.serialize(x) in Json\nlet apply n = add n\n"),
                file("Silent.fs", "module Silent\nlet quiet n = add n\n"),
            ],..Default::default()
        };
        crate::populate(&mut inv);
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "CALLS" | "DATA_FLOWS") {
                edges.push((r.kind, r.from_id, r.to_id));
            }
        });
        let destinations = |kind: &str, name: &str| {
            edges
                .iter()
                .filter(|(k, f, _)| k == kind && f.ends_with(name))
                .map(|(_, _, t)| t.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            destinations("CALLS", ":run"),
            ["local/unit:F#:Json.fs:function:serialize"]
        );
        assert_eq!(
            destinations("DATA_FLOWS", ":run"),
            ["local/unit:F#:Use.fs:function:serialize"]
        );
        assert_eq!(
            destinations("CALLS", ":apply"),
            ["local/unit:F#:Json.fs:function:add"]
        );
        assert!(destinations("CALLS", ":quiet").is_empty());
    }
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
