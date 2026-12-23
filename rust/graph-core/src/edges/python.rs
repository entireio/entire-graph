use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Preserve offsets while removing Python comments and string bodies, including
/// docstrings and multiline quoted examples that can resemble real calls.
pub fn mask(source: &str) -> String {
    let mut b = source.as_bytes().to_vec();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let quote = b[i];
        i += 1;
        match quote {
            b'#' => {
                while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
                    i += 1
                }
            }
            b'\'' | b'"' if b.get(i..i + 2) == Some(&[quote, quote]) => {
                i += 2;
                while i + 2 < b.len() && b[i..i + 3] != [quote; 3] {
                    i += 1
                }
                if i + 2 < b.len() {
                    i += 3
                } else {
                    i = b.len()
                }
            }
            b'\'' | b'"' => {
                let mut closed = false;
                while i < b.len() {
                    let c = b[i];
                    i += 1;
                    if c == quote {
                        closed = true;
                        break;
                    }
                    if c == b'\\' {
                        i += 1
                    }
                    if matches!(c, b'\r' | b'\n') {
                        break;
                    }
                }
                if !closed {
                    continue;
                }
            }
            _ => continue,
        }
        for c in &mut b[start..i] {
            if !matches!(*c, b'\r' | b'\n') {
                *c = b' '
            }
        }
    }
    String::from_utf8(b).unwrap()
}

impl Calls<'_> {
    // "import pkg; pkg.api()" and "from pkg import api; api()" must
    // follow the same initializer chain. Do not guess across shadowed imports.
    pub(super) fn python_forwarded<'a>(
        &'a self,
        bound: &imports::Binding<'_>,
        name: &str,
    ) -> Option<&'a Symbol> {
        // "from pkg import Client" can expose an ordinary class. Only
        // imports bound to a module can forward a selector through it.
        let [module] = bound.python_modules.as_slice() else {
            return None;
        };
        let (path, original) = self
            .modules
            .python_origin(&self.source.path, module, name)?;
        let mut targets = self
            .global
            .get(original)?
            .iter()
            .copied()
            .filter(|s| s.file_path == path && s.kind != "method" && !s.local);
        let target = targets.next()?;
        targets.next().is_none().then_some(target)
    }

    pub(super) fn python_module_call(
        &self,
        from: Option<&Symbol>,
        target: &Symbol,
        name: &str,
    ) -> Relation {
        let mut relation = Relation {
            record_type: "relation",
            provenance: "EXTRACTED".into(),
            from_id: from.map_or_else(|| self.source.id.clone(), |s| s.id.clone()),
            to_id: target.id.clone(),
            kind: if is_type(target) {
                "CONSTRUCTS"
            } else {
                "CALLS"
            }
            .into(),
            confidence: 0.86,
            reason: "direct call expression resolved through import path".into(),
            relation_scope: "module".into(),
            resolution: "import_resolved".into(),
            target_kind: "symbol".into(),
            ..Default::default()
        };
        if self.modules.full() || from.is_none() {
            self.call_site(&mut relation, from, name);
        }
        relation
    }

    /// Dotted module calls use a strict match, independent of the bare-name
    /// matcher. A matching module may be a file or a package initializer.
    pub fn dotted(&self, from: Option<&Symbol>, source: &str, emit: &mut dyn FnMut(Relation)) {
        let mut names = BTreeMap::<&str, BTreeSet<String>>::new();
        let calls = re!(r"\b([A-Za-z_][A-Za-z0-9_]*(?:\s*\.\s*[A-Za-z_][A-Za-z0-9_]*)+)\s*\(");
        for c in calls.captures_iter(source) {
            let mut pieces = c.get(1).unwrap().as_str().split('.').map(str::trim);
            let alias = pieces.next().unwrap();
            let Some(bound) = self.bindings.get(alias) else {
                continue;
            };
            if bound.missing_alias && bound.resolved.is_empty() {
                continue;
            }
            let name = pieces.next_back().unwrap();
            if self.bindings.contains_key(name)
                || from.is_some_and(|s| {
                    name == s.name || self.children.contains(&(s.id.as_str(), name))
                })
            {
                continue;
            }
            let tail = pieces.collect::<Vec<_>>().join("/");
            if tail.is_empty() {
                if self
                    .py
                    .as_ref()
                    .is_some_and(|py| !py.imported_selector(from, alias, name))
                {
                    continue;
                }
                if let Some(target) = self.python_forwarded(bound, name) {
                    emit(self.python_module_call(from, target, name));
                    continue;
                }
            }
            // os.path delegates to these local stdlib modules. Do not
            // turn those fallback hints into external imports.
            if bound.raw.iter().any(|module| {
                module == "os.path"
                    || (module == "os" && alias == "os" && tail.split('/').next() == Some("path"))
                    || (module == "os" && alias == "path" && tail.is_empty())
            }) {
                names
                    .entry(name)
                    .or_default()
                    .extend(["os/path", "genericpath", "posixpath", "ntpath"].map(str::to_owned));
            }
            // An unrenamed relative import binds the module itself.
            // Single-selector method calls go through the receiver pass.
            if tail.is_empty() && bound.raw.iter().all(|s| s.trim_start_matches('.') == alias) {
                continue;
            }
            // A verified submodule is already the raw target of a single
            // selector. Longer chains use the imported module root.
            let bases = if tail.is_empty() {
                &bound.raw
            } else {
                &bound.python_modules
            };
            for module in bases {
                if module == alias && tail.is_empty() {
                    continue;
                }
                let mut module = module.replace('.', "/");
                if !tail.is_empty() {
                    module.push('/');
                    module.push_str(&tail);
                }
                names.entry(name).or_default().insert(module);
            }
        }
        for (name, modules) in names {
            for to in self.global.get(name).into_iter().flatten() {
                if to.language != "Python"
                    || to.kind == "method"
                    || from.is_some_and(|s| to.id == s.id)
                    || to.local
                    || self.modules.python_stub_shadowed(to)
                {
                    continue;
                }
                let path = stem(&to.file_path);
                let path = path.strip_suffix("/__init__").unwrap_or(path);
                if !modules
                    .iter()
                    .any(|m| path == m || path.strip_suffix(m).is_some_and(|p| p.ends_with('/')))
                {
                    continue;
                }
                emit(self.python_module_call(from, to, name));
            }
        }
    }
}

/// Only the owner of the actual call site can use a scoped Python import.
/// The general same-file scan still sees the complete parent block.
pub fn owner_block(block: &str, owner: &Symbol, symbols: &[Symbol]) -> Option<String> {
    let mut nested = symbols
        .iter()
        .filter(|s| {
            matches!(s.kind.as_str(), "function" | "method" | "class")
                && owner.relation_start() < s.start_line
                && s.end_line <= owner.end_line
        })
        .peekable();
    nested.peek()?;
    let mut lines: Vec<_> = block.split('\n').collect();
    for child in nested {
        let start = child.relation_start() - owner.relation_start();
        let end = child.end_line - owner.relation_start();
        if let Some(span) = lines.get_mut(start..=end) {
            span.fill("");
        }
    }
    Some(lines.join("\n"))
}
