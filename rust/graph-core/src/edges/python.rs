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
    pub(super) fn shadows_module(&self, from: &Symbol, name: &str, method: &str) -> bool {
        from.language == "Python"
            && from
                .parameter_names
                .as_ref()
                .is_some_and(|params| params.iter().any(|p| p == name))
            && !self.imported_receiver(from, name, method)
    }
    fn imported_receiver(&self, from: &Symbol, name: &str, method: &str) -> bool {
        self.py
            .as_ref()
            .and_then(|py| py.rebound_modules.get(&from.id)?.get(name))
            .is_some_and(|methods| methods.contains(method))
    }
}

impl Calls<'_> {
    /// Dotted module calls use a strict match, independent of the bare-name
    /// matcher. A matching module may be a file or a package initializer.
    pub fn dotted(&self, from: &Symbol, source: &str, emit: &mut dyn FnMut(Relation)) {
        let mut names = BTreeMap::<&str, BTreeSet<String>>::new();
        let calls = re!(r"\b([A-Za-z_][A-Za-z0-9_]*(?:\s*\.\s*[A-Za-z_][A-Za-z0-9_]*)+)\s*\(");
        for c in calls.captures_iter(source) {
            let mut pieces = c.get(1).unwrap().as_str().split('.').map(str::trim);
            let alias = pieces.next().unwrap();
            let name = pieces.next_back().unwrap();
            if self.shadows_module(from, alias, name) {
                continue;
            }
            let Some(bound) = self.bindings.get(alias) else {
                continue;
            };
            if name == from.name
                || self.bindings.contains_key(name)
                || self.children.contains(&(from.id.as_str(), name))
            {
                continue;
            }
            let tail = pieces.collect::<Vec<_>>().join("/");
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
            let rebound = self.imported_receiver(from, alias, name);
            if !rebound
                && tail.is_empty()
                && bound.raw.iter().all(|s| s.trim_start_matches('.') == alias)
            {
                continue;
            }
            // A single selector after "from pkg import member" targets
            // pkg, even if pkg/member.py also exists. Longer chains use
            // the verified submodule as their base.
            let bases = if tail.is_empty() {
                &bound.raw
            } else {
                &bound.python_modules
            };
            for module in bases {
                if !rebound && module == alias && tail.is_empty() {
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
                if to.language != "Python" || to.kind == "method" || to.id == from.id || to.local {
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
                emit(Relation {
                    from_id: from.id.clone(),
                    to_id: to.id.clone(),
                    kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                    confidence: 0.86,
                    reason: "direct call expression resolved through import path".into(),
                    relation_scope: "module".into(),
                    resolution: "import_resolved".into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                });
            }
        }
    }
}

/// Nested bodies belong to their definitions. Defaults and decorators
/// remain in the enclosing block, including for single-line definitions.
pub fn owner_block(
    block: &str,
    offset: usize,
    owner: &Symbol,
    symbols: &[Symbol],
    scopes: &crate::syntax::python_scopes::Scopes,
) -> Option<String> {
    let mut masked = None;
    let mut hide = |range: std::ops::Range<usize>| {
        let bytes = masked.get_or_insert_with(|| block.as_bytes().to_vec());
        for b in &mut bytes[range] {
            if !matches!(*b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
    };
    if let Some(definition) = scopes.nested_bodies.get(&owner.id) {
        hide(
            0..definition
                .body
                .start
                .saturating_sub(offset)
                .min(block.len()),
        );
    }
    // A local class executes in the outer call. Only the functions and
    // methods declared inside it have deferred bodies.
    let mut covered = owner.relation_start();
    for child in symbols
        .iter()
        .take_while(|s| s.relation_start() <= owner.end_line)
    {
        if child.start_line <= covered
            || child.end_line > owner.end_line
            || !matches!(child.kind.as_str(), "function" | "method")
        {
            continue;
        }
        covered = child.end_line;
        if let Some(definition) = scopes.nested_bodies.get(&child.id) {
            // A method declared in a local class can share its name with
            // a global function. Its parameter list is not a call site.
            hide(
                definition
                    .name
                    .start
                    .saturating_sub(offset)
                    .min(block.len())
                    ..definition.name.end.saturating_sub(offset).min(block.len()),
            );
            let body = &definition.body;
            hide(
                body.start.saturating_sub(offset).min(block.len())
                    ..body.end.saturating_sub(offset).min(block.len()),
            );
        } else {
            // Preserve the conservative fallback for malformed input.
            let start = child.relation_start() - owner.relation_start();
            let end = child.end_line - owner.relation_start() + 1;
            let line = |n| block.split_inclusive('\n').take(n).map(str::len).sum();
            hide(line(start)..line(end));
        }
    }
    masked.and_then(|bytes| String::from_utf8(bytes).ok())
}
