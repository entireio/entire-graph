//! OCaml distinguishes the head of an application from a callable argument.
//! A local let binding shadows candidates introduced by an open declaration.
//! A qualifier that names a module of the same file decides the target.
use super::*;
use std::collections::BTreeMap;

pub(super) struct Scope<'a> {
    source: &'a str,
    opens: Vec<&'a str>,
    methods: BTreeMap<usize, usize>,
    /// The file's module symbols by their span.
    modules: HashMap<(usize, usize), &'a Symbol>,
    /// What the syntax tree says about the file's modules, read at the
    /// first qualified call. None when the tree has an error.
    tree: std::cell::OnceCell<Option<Modules>>,
}

use crate::syntax::ocaml_modules::{Module, Modules};

/// Where the module path of a qualified call leads.
enum Qualifier<'t> {
    /// No module of that name is declared in scope at the call, so the
    /// qualifier names another file's module.
    Elsewhere,
    /// A `struct ... end` module of the file whose own members are named.
    Module(&'t Module),
    /// A module of the file the engine does not see into: an alias, a
    /// functor or its application, or a name that an `open`, a local module
    /// or a functor parameter may have rebound.
    Unknown,
}

/// What `M.name` names in a `struct ... end` module of the file.
enum Member<'s> {
    Symbol(&'s Symbol),
    /// Only an `include` of another file's module can provide it.
    Elsewhere(String),
    Unknown,
}

pub(super) fn scope<'a>(source: &'a str, symbols: &'a [Symbol]) -> Scope<'a> {
    let mut modules = HashMap::new();
    for s in symbols.iter().filter(|s| s.kind == "module") {
        modules
            .entry((s.source_start_byte, s.source_end_byte))
            .or_insert(s);
    }
    Scope {
        modules,
        tree: std::cell::OnceCell::new(),
        source,
        opens: re!(r"(?m)^\s*open!?\s+([A-Z][\w']*)")
            .captures_iter(source)
            .map(|c| c.get(1).unwrap().as_str())
            .collect(),
        methods: symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| (s.source_start_byte, s.source_end_byte))
            .collect(),
    }
}

impl Scope<'_> {
    // A method is scanned separately, even when it shares its owner's line.
    fn own_body<'a>(&self, from: &Symbol, block: &'a str) -> std::borrow::Cow<'a, str> {
        let start = from.source_start_byte;
        let mut body = std::borrow::Cow::Borrowed(block);
        for (&a, &b) in self.methods.range(start..start + block.len()) {
            if a > start && b > a && b <= start + block.len() {
                body.to_mut()
                    .replace_range(a - start..b - start, &" ".repeat(b - a));
            }
        }
        body
    }

    fn visible_at(&self, binding: &Symbol, at: usize) -> bool {
        if binding.source_end_byte <= at {
            return binding.kind == "function";
        }
        // Only a recursive declaration is visible inside its initializer.
        // A module let is indexed as a method, but still binds its own name.
        binding.source_start_byte <= at
            && matches!(binding.kind.as_str(), "function" | "method")
            && self
                .source
                .get(binding.source_start_byte..binding.source_end_byte)
                .is_some_and(|s| re!(r"(?s)^\s*let\b(?:\s|\(\*.*?\*\))*rec\b").is_match(s))
    }
}

impl Scope<'_> {
    fn tree(&self) -> Option<&Modules> {
        self.tree
            .get_or_init(|| crate::syntax::ocaml_modules::read(self.source.as_bytes()))
            .as_ref()
    }

    /// Follows `A.B` from code at `at`: `A` is the nearest module declared
    /// before it at the top level or in a declared module enclosing it, and
    /// `B` a module declared directly in `A`. A module that holds the code
    /// is not yet bound. A file whose tree has an error knows no module.
    fn qualifier(&self, at: std::ops::Range<usize>, path: &str) -> Qualifier<'_> {
        let Some(tree) = self.tree() else {
            return Qualifier::Elsewhere;
        };
        let mut segments = path.split('.');
        let first = segments.next().unwrap_or_default();
        let enclosing = |owner: Option<usize>| {
            owner.is_none_or(|start| {
                tree.declared
                    .iter()
                    .any(|m| m.range.start == start && m.range.contains(&at.start))
            })
        };
        let Some(mut module) = tree
            .declared
            .iter()
            .filter(|m| m.name == first && m.range.end <= at.start && enclosing(m.owner))
            .max_by_key(|m| m.range.start)
        else {
            return Qualifier::Elsewhere;
        };
        // An open, include or local module after the declaration, in
        // effect in the code (before the point, for an include), may bind
        // another module of that name.
        let end = if at.is_empty() { at.start } else { at.end };
        if tree
            .rebinds
            .iter()
            .any(|r| r.start >= module.range.end && r.start < end && r.end > at.start)
        {
            return Qualifier::Unknown;
        }
        loop {
            if !module.structure {
                return Qualifier::Unknown;
            }
            let Some(segment) = segments.next() else {
                return Qualifier::Module(module);
            };
            let Some(child) = tree
                .declared
                .iter()
                .filter(|m| m.owner == Some(module.range.start) && m.name == segment)
                .max_by_key(|m| m.range.start)
            else {
                return Qualifier::Unknown;
            };
            module = child;
        }
    }

    /// The member of a `struct ... end` module that `M.name` names: its
    /// last value binding of that name, unless a later `include` may replace
    /// it. Without one, a single `include` of a plain path is followed.
    fn member<'s>(&self, module: &Module, candidates: &[&'s Symbol], depth: usize) -> Member<'s> {
        let Some(symbol) = self.modules.get(&(module.range.start, module.range.end)) else {
            return Member::Unknown;
        };
        let own = candidates
            .iter()
            .copied()
            .filter(|s| {
                s.container_id == symbol.id && matches!(s.kind.as_str(), "function" | "method")
            })
            .max_by_key(|s| s.source_start_byte);
        match (own, &module.includes[..]) {
            (Some(own), includes) if includes.iter().all(|&(at, _)| at < own.source_start_byte) => {
                Member::Symbol(own)
            }
            (None, [(at, Some(path))]) if depth < 8 => match self.qualifier(*at..*at, path) {
                Qualifier::Elsewhere => Member::Elsewhere(path.clone()),
                Qualifier::Module(inner) => self.member(inner, candidates, depth + 1),
                Qualifier::Unknown => Member::Unknown,
            },
            _ => Member::Unknown,
        }
    }
}

fn keyword(word: &str) -> bool {
    matches!(
        word,
        "and"
            | "as"
            | "assert"
            | "begin"
            | "class"
            | "constraint"
            | "do"
            | "done"
            | "downto"
            | "else"
            | "end"
            | "exception"
            | "external"
            | "false"
            | "for"
            | "fun"
            | "function"
            | "functor"
            | "if"
            | "in"
            | "include"
            | "inherit"
            | "initializer"
            | "lazy"
            | "let"
            | "match"
            | "method"
            | "module"
            | "mutable"
            | "new"
            | "nonrec"
            | "object"
            | "of"
            | "open"
            | "or"
            | "private"
            | "rec"
            | "sig"
            | "struct"
            | "then"
            | "to"
            | "true"
            | "try"
            | "type"
            | "val"
            | "virtual"
            | "when"
            | "while"
            | "with"
    )
}

fn reference_target(symbol: &Symbol) -> bool {
    let sig = symbol.signature.trim();
    if sig.is_empty() || sig.contains(" = fun ") || sig.contains(" -> ") {
        return true;
    }
    for prefix in ["let rec ", "let ", "and "] {
        let Some(after) = sig
            .strip_prefix(prefix)
            .and_then(|s| s.trim().strip_prefix(&symbol.name))
            .map(str::trim)
        else {
            continue;
        };
        if after.is_empty() || after.starts_with('=') {
            return false;
        }
        return !after.starts_with(':') || after.contains("->") || after.contains("= fun");
    }
    false
}

/// The code an OCaml file runs at its top level, such as the body of
/// `let () = main ()`, item by item from the syntax tree whatever lines it
/// spans. A file whose tree has an error gives none.
pub(super) fn top_level_items(file: &File, source: &str) -> Vec<std::ops::Range<usize>> {
    if file.path.ends_with(".mli") {
        return Vec::new();
    }
    crate::syntax::ocaml_top_level(source.as_bytes()).unwrap_or_default()
}

/// Applications in one top-level item are calls from the file. The item
/// sees only the bindings declared before it, so a later `let helper` does
/// not shadow an opened module's `helper`.
pub(super) fn scan_item(
    file: &File,
    source: &str,
    item: std::ops::Range<usize>,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    let Some(code) = source.get(item.clone()) else {
        return;
    };
    let from = Symbol {
        id: file.id.clone(),
        kind: "function".into(),
        file_path: file.path.as_str().into(),
        end_line: 1 + source[..item.start].matches('\n').count(),
        // The item sees the bindings that end before it starts.
        source_start_byte: item.start,
        source_end_byte: item.end,
        ..Default::default()
    };
    scan(&from, code, global, scope, full, &mut |mut r| {
        r.confidence = r.confidence.min(0.8);
        r.reason = "top-level call expression resolved to symbol".into();
        for e in &mut r.evidence {
            if e.kind == "call_site" {
                *e = Evidence::new("top_level_call_site", &file.path, 0, 0, &e.detail);
            }
        }
        emit(r)
    });
}

pub(super) fn scan(
    from: &Symbol,
    block: &str,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    if !matches!(from.kind.as_str(), "function" | "method") || from.file_path.ends_with(".mli") {
        return;
    }
    let body = scope.own_body(from, block);
    let code =
        re!(r#"(?s)\(\*.*?\*\)|"(?:\\.|[^"\\])*""#).replace_all(&body, |c: &regex::Captures| {
            if c[0].starts_with('"') {
                "\"\""
            } else {
                " "
            }
        });
    let mut sites = BTreeMap::new();
    let mut previous = 0;
    let mut binder = false;
    for cap in re!(r"\b((?:[A-Z][\w']*\.)*)([a-z_][\w']*)").captures_iter(&code) {
        let m = cap.get(0).unwrap();
        let gap = &code[previous..m.start()];
        previous = m.end();
        if gap.contains('=') || gap.contains("->") {
            binder = false
        }
        let path = cap.get(1).unwrap().as_str().trim_end_matches('.');
        let name = cap.get(2).unwrap().as_str();
        if matches!(
            name,
            "let" | "and" | "fun" | "function" | "method" | "external" | "val"
        ) {
            binder = true
        }
        if binder || keyword(name) || !global.contains_key(name) {
            continue;
        }
        let before = &code[..m.start()];
        if before.ends_with(['.', '~', '?', '\x60', '#', '\'', '%']) {
            continue;
        }
        let left = before.trim_end();
        let right = code[m.end()..].trim_start();
        let prev = left
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap();
        let next = right
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap();
        let arg = right.starts_with("@@")
            || right.starts_with(|c: char| "([{~?\"\x60'".contains(c))
            || !next.is_empty() && !keyword(next);
        let expr = left.ends_with(|c: char| c.is_alphanumeric() || "_')]}".contains(c));
        let applied = left.ends_with("|>")
            || (arg && (!path.is_empty() || (!expr || keyword(prev)) && !left.ends_with(':')));
        let reference = path.is_empty()
            && expr
            && (arg || right.is_empty() || right.starts_with([';', ')', ']', '}', ',', '|']));
        if applied || reference {
            sites
                .entry((path, name))
                .and_modify(|r: &mut bool| *r &= !applied)
                .or_insert(!applied);
        }
    }
    for ((path, name), reference) in sites {
        // Non-recursive right-hand sides see the previous binding. Pick
        // the nearest declaration before applying the callable-value test:
        // a nearer value must not expose an older function.
        let mut candidates = global[name].as_slice();
        let member;
        let mut qualified = std::borrow::Cow::Borrowed(path);
        // A qualifier that names a module of this file decides the target,
        // even when another file has the qualifier's name.
        let local = if path.is_empty() {
            false
        } else {
            let at = from.source_start_byte..from.source_end_byte;
            match scope.qualifier(at, path) {
                Qualifier::Elsewhere => false,
                Qualifier::Unknown => continue,
                Qualifier::Module(module) => match scope.member(module, candidates, 0) {
                    Member::Symbol(symbol) => {
                        member = symbol;
                        candidates = std::slice::from_ref(&member);
                        true
                    }
                    // `include P` with P another file's module.
                    Member::Elsewhere(path) => {
                        qualified = path.into();
                        false
                    }
                    Member::Unknown => continue,
                },
            }
        };
        let visible = candidates
            .iter()
            .filter(|s| {
                path.is_empty()
                    && s.file_path == from.file_path
                    && scope.visible_at(s, from.source_start_byte)
            })
            .max_by_key(|s| s.source_start_byte);
        let eligible = visible
            .map_or(candidates, std::slice::from_ref)
            .iter()
            .filter(|s| {
                s.language == "OCaml"
                    && (!full || !reference || reference_target(s))
                    && s.id != from.id
                    && matches!(s.kind.as_str(), "function" | "method")
            });
        let mut targets = vec![];
        for to in eligible {
            let root = stem(&to.file_path).rsplit('/').next().unwrap();
            let matches = |module: &str| module.eq_ignore_ascii_case(root);
            let target = if local {
                (
                    0.92,
                    "qualified application resolved to a module of the same file",
                    "file",
                    "exact",
                )
            } else if !qualified.is_empty() {
                if !matches(qualified.split('.').next().unwrap()) {
                    continue;
                }
                (
                    0.90,
                    "qualified application resolved to the module named by the qualifier",
                    "module",
                    "exact",
                )
            } else if visible.is_some() {
                (
                    0.92,
                    "bare application resolved to same-file let binding",
                    "file",
                    "exact",
                )
            } else if scope.opens.iter().any(|m| matches(m)) {
                (
                    0.84,
                    "bare application resolved through open module",
                    "module",
                    "import_resolved",
                )
            } else {
                continue;
            };
            targets.push((*to, target));
        }
        let implementation = targets.iter().any(|(s, _)| s.file_path.ends_with(".ml"));
        for (to, (confidence, reason, scope, resolution)) in targets {
            if implementation && to.file_path.ends_with(".mli") {
                continue;
            }
            let reason = if reference {
                "callable value reference resolved to OCaml symbol"
            } else {
                reason
            };
            let mut r = resolved_call(from, to, confidence, reason, scope, resolution);
            let detail = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            };
            r.evidence
                .push(Evidence::symbol("call_site", from, &detail));
            emit(r);
        }
    }
}

#[cfg(test)]
#[path = "ocaml_tests.rs"]
mod tests;
