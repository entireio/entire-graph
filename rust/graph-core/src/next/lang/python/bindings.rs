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
    String::from_utf8(b).unwrap_or_else(|_| " ".repeat(source.len()))
}

impl Calls<'_> {
    pub(super) fn python_value_references(&self, emit: &mut dyn FnMut(Relation)) {
        use crate::syntax::python_scopes::FunctionValue;
        let Some(scopes) = &self.py else { return };
        let mut imports = HashMap::new();
        let path = &self.source.path;
        for value in &scopes.values {
            let (to, scope, resolution, confidence) = match &value.target {
                FunctionValue::Local(id) => (id, "file", "exact", 1.0),
                FunctionValue::Imported { module, member } => {
                    let Some(target) = imports
                        .entry((module, member))
                        .or_insert_with(|| self.modules.python_function(path, module, member))
                    else {
                        continue;
                    };
                    (&target.id, "module", "import_resolved", 0.86)
                }
            };
            let line = self.line_starts.partition_point(|&start| start <= value.at);
            let edge = Relation {
                record_type: "relation",
                provenance: "EXTRACTED".into(),
                from_id: if value.owner.is_empty() {
                    self.source.id.clone()
                } else {
                    value.owner.clone()
                },
                to_id: to.clone(),
                kind: "X-ENTIRE:REFERENCES".into(),
                confidence,
                reason: "Python function used as a value".into(),
                relation_scope: scope.into(),
                resolution: resolution.into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new(
                    "python_value_reference",
                    path,
                    line,
                    line,
                    &value.name,
                )],
                ..Default::default()
            };
            if let Some(sites) = self.sites {
                sites.token(&edge, &value.name, value.at);
            }
            emit(edge);
        }
    }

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
    // Only a real selector at this opening parenthesis can supply
    // a measured module call. A class-body scan uses synthetic text.
    pub(super) fn python_selector_site<'a>(
        &'a self,
        from: Option<&Symbol>,
        offset: usize,
        capture: &regex::Captures<'_>,
        name: &str,
    ) -> Option<(&'a str, usize)> {
        self.sites?;
        if from.is_some_and(|s| s.kind == "class") {
            return None;
        }
        let owner = from.map_or("", |s| s.id.as_str());
        let open = offset + capture.get(0)?.end() - 1;
        let (_, module) = self.py.as_ref()?.imported_receiver(owner, open)?;
        Some((module, offset + capture.get(1)?.end() - name.len()))
    }

    /// Dotted module calls use a strict match, independent of the bare-name
    /// matcher. A matching module may be a file or a package initializer.
    pub fn dotted(&self, from: Option<&Symbol>, source: &str, emit: &mut dyn FnMut(Relation)) {
        let mut names = BTreeMap::<&str, BTreeSet<String>>::new();
        let mut sites = self.sites.map(|_| HashMap::<String, scip::Tokens>::new());
        let calls = re!(r"\b([A-Za-z_][A-Za-z0-9_]*(?:\s*\.\s*[A-Za-z_][A-Za-z0-9_]*)+)\s*\(");
        for c in calls.captures_iter(source) {
            let Some(path) = c.get(1) else {
                continue;
            };
            let mut pieces = path.as_str().split('.').map(str::trim);
            let (Some(alias), Some(name)) = (pieces.next(), pieces.next_back()) else {
                continue;
            };
            if from.is_some_and(|s| self.shadows_module(s, alias, name)) {
                continue;
            }
            let Some(bound) = self.bindings.get(alias) else {
                continue;
            };
            if bound.missing_alias && bound.resolved.is_empty() {
                continue;
            }
            if self.bindings.contains_key(name)
                || from.is_some_and(|s| name == s.name || self.nested_declaration(s, name))
            {
                continue;
            }
            let tail = pieces.collect::<Vec<_>>().join("/");
            let measured = self.python_selector_site(from, 0, &c, name);
            if tail.is_empty() {
                if self
                    .py
                    .as_ref()
                    .is_some_and(|py| !py.imported_selector(from, alias, name))
                {
                    continue;
                }
                if let Some(target) = self.python_forwarded(bound, name) {
                    let edge = self.python_module_call(from, target, name);
                    if let (Some(output), Some((_, site))) = (self.sites, measured) {
                        output.token(&edge, name, site);
                    }
                    emit(edge);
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
            let rebound = from.is_some_and(|s| self.imported_receiver(s, alias, name));
            if !rebound
                && tail.is_empty()
                && bound.raw.iter().all(|s| s.trim_start_matches('.') == alias)
            {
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
                if !rebound && module == alias && tail.is_empty() {
                    continue;
                }
                let visible = measured.filter(|(spec, _)| bases.len() == 1 || *spec == module);
                let mut module = module.replace('.', "/");
                if !tail.is_empty() {
                    module.push('/');
                    module.push_str(&tail);
                }
                if let (Some(sites), Some((_, pos))) = (&mut sites, visible) {
                    sites.entry(module.clone()).or_default().push(name, pos);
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
                let edge = self.python_module_call(from, to, name);
                if let (Some(output), Some(sites)) = (self.sites, &sites) {
                    for module in &modules {
                        if path == module
                            || path.strip_suffix(module).is_some_and(|p| p.ends_with('/'))
                        {
                            if let Some(tokens) = sites.get(module) {
                                output.record(&edge, name, 0, tokens);
                            }
                        }
                    }
                }
                emit(edge);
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

// Preserve the Python string boundaries. A C-style comment opener in a
// docstring must not hide the following method body. Restore only the call
// head of an expression proved by the scope walk, never the literal text.
pub(super) fn receiver_mask(
    block: &str,
    offset: usize,
    spans: &[std::ops::Range<usize>],
) -> String {
    let masked = mask(block);
    let start = spans.partition_point(|span| span.start < offset);
    let mut bytes = masked.into_bytes();
    for span in &spans[start..] {
        if span.start >= offset + block.len() {
            break;
        }
        let range = span.start - offset..span.end - offset;
        if let Some(call) = block.get(range.clone()) {
            bytes[range].copy_from_slice(call.as_bytes());
        }
    }
    String::from_utf8(bytes).unwrap_or_default()
}

#[test]
fn python_receiver_mask_keeps_syntax_bound_calls_only() {
    let block = r#""""text/* mime type"""
    self.attach(path)
    return f"{{self.fake()}} {self.format('self.literal()')}"
"#;
    let start = block.find("self.format(").expect("call") + 27;
    let text = receiver_mask(block, 27, &[start..start + "self.format(".len()]);
    assert_eq!(text.len(), block.len());
    assert!(text.contains("self.attach(path)"));
    assert!(text.contains("self.format("));
    assert!(!text.contains("self.fake"));
    assert!(!text.contains("self.literal"));
}

#[cfg(test)]
#[path = "phase1_python.rs"]
mod phase1_python;
