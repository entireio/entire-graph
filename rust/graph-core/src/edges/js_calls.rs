use super::*;
use crate::syntax::js_scopes::Scan;

pub(super) type Scans<'a> = HashMap<&'a str, Scan>;

// Parameters and other bindings can shadow an imported local name even
// when there is no same-named callable symbol in this file.
pub(super) fn collisions<'a>(file: &'a File, bindings: &'a imports::Bindings) -> HashSet<&'a str> {
    if !js(&file.language) {
        return HashSet::new();
    }
    file.symbols
        .iter()
        .filter(|s| {
            s.kind == "function" && !s.local && resolver::ignored_call(s.name.as_bytes(), false)
        })
        .map(|s| s.name.as_str())
        .chain(bindings.keys().map(String::as_str))
        .collect()
}

pub(super) fn reachable(from: &Symbol, to: &Symbol) -> bool {
    // Dart binds a call to a local function from its call site, in the
    // module pass: only there are the declaring block and position known.
    if from.file_path != to.file_path || to.language == "Dart" {
        return false;
    }
    if js(&from.language)
        && to.kind == "function"
        && !from.container_id.is_empty()
        && from.container_id == to.container_id
    {
        return to.js_block.is_empty() || to.js_block.contains(&(from.source_start_byte as u32));
    }
    (from.start_line..=from.end_line).contains(&to.start_line)
}

impl Calls<'_> {
    pub(super) fn destructured(&self, name: &str, start: usize) -> Option<&imports::Binding<'_>> {
        self.bindings.get(name)?.destructured.as_ref()?.get(&start)
    }

    pub(super) fn local_callable(&self, name: &str, start: usize) -> Option<&Symbol> {
        self.file
            .get(name)?
            .iter()
            .copied()
            .find(|s| (s.kind == "function" || is_type(s)) && s.source_start_byte == start)
    }

    pub(super) fn restore_local_calls<'a>(
        &'a self,
        from: &Symbol,
        names: &mut std::collections::BTreeMap<&'a str, bool>,
    ) {
        let Some(uses) = self
            .js
            .get(self.source.path.as_str())
            .and_then(|s| s.bare.get(&from.id))
        else {
            return;
        };
        for (name, sites) in uses {
            if resolver::ignored_call(name.as_bytes(), false)
                && sites
                    .locals
                    .iter()
                    .any(|pos| self.local_callable(name, *pos).is_some())
            {
                names.insert(name, false);
            }
        }
    }

    pub(super) fn scoped_use(
        &self,
        from: Option<&Symbol>,
        name: &str,
    ) -> Option<&crate::syntax::js_scopes::ScopedUse> {
        let id = from.map_or(&self.source.id, |s| &s.id);
        self.js
            .get(self.source.path.as_str())?
            .bare
            .get(id)?
            .get(name)
    }

    pub(super) fn nested_declaration(&self, owner: &Symbol, name: &str) -> bool {
        // Python class blocks contain only evaluated AST expressions.
        // Method headers cannot leak into that scan, so a decorator can
        // safely share a name with a method.
        !(owner.language == "Python" && owner.kind == "class")
            && self.children.contains(&(owner.id.as_str(), name))
    }

    pub(super) fn skip_name(&self, from: Option<&Symbol>, name: &str, block: &str) -> bool {
        let owner = from.map_or(&self.source.id, |s| &s.id);
        if self
            .stores
            .handled
            .get(owner)
            .is_some_and(|calls| calls.contains(name))
            // The same owner can call both a store and a block-local
            // function shadowing its import. Keep those local call sites.
            && !self
                .scoped_use(from, name)
                .is_some_and(|u| !u.locals.is_empty())
        {
            return true;
        }
        let Some(s) = from else { return false };
        // A nested declaration looks like a call in a text scan, even on
        // a shared line. Prefer real call sites for imported names.
        if js(&s.language) && self.bindings.contains_key(name) {
            if self.scoped_use(from, name).is_some() {
                if s.name != name {
                    return false;
                }
                // Same-named methods still need the imported-call check below.
            } else if self.file.get(name).is_some_and(|items| {
                items.iter().any(|target| {
                    target.kind == "function"
                        && s.source_start_byte < target.source_start_byte
                        && target.source_end_byte <= s.source_end_byte
                })
            }) {
                return true;
            }
        }
        if self.nested_declaration(s, name) {
            return true;
        }
        // A test or task block is never a call target, so a call spelled
        // like its name is a call of something else.
        if s.name != name
            || matches!(s.kind.as_str(), "test" | "task")
            || self
                .py
                .as_ref()
                .is_some_and(|py| py.method_calls_name(s, name, &self.source.symbols))
        {
            return false;
        }
        // Object method names are property keys. The header alone is not
        // a call, but the body can call a same-named module function.
        // An arrow with a single unparenthesized argument has no ')'.
        !(js(&s.language)
            && s.kind == "method"
            && (self.bindings.contains_key(name)
                || self.file.get(name).is_some_and(|items| {
                    items.iter().any(|item| {
                        item.kind == "function" && !item.local && item.container_id.is_empty()
                    })
                }))
            && !flows::params(s).contains(name)
            && block
                .find(')')
                .into_iter()
                .chain(block.find("=>"))
                .min()
                .is_some_and(|offset| {
                    resolver::scan_names(&block[offset + 1..], false, false, false)
                        .contains_key(name)
                }))
    }

    pub(super) fn namespace_call(
        &self,
        from: Option<&Symbol>,
        full: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some((path, name)) = full.rsplit_once('.') else {
            return;
        };
        let Some(scan) = self.js.get(self.source.path.as_str()) else {
            return;
        };
        let id = from.map_or(&self.source.id, |s| &s.id);
        let accessible = |to: &&Symbol| {
            &to.id != id
                && (!to.local
                    || from.is_some_and(|s| {
                        s.file_path == to.file_path
                            && (s.start_line..=s.end_line).contains(&to.start_line)
                    }))
        };
        let mut resolve = |to: &Symbol, confidence: f64, reason: &str, cross_file: bool| {
            emit(Relation {
                from_id: id.clone(),
                to_id: to.id.clone(),
                kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                confidence: if from.is_none() {
                    confidence.min(0.8)
                } else {
                    confidence
                },
                reason: if from.is_none() {
                    "top-level call expression resolved to symbol"
                } else {
                    reason
                }
                .into(),
                relation_scope: if cross_file { "workspace" } else { "file" }.into(),
                resolution: if cross_file { "name_only" } else { "exact" }.into(),
                target_kind: "symbol".into(),
                ..Default::default()
            });
        };
        let same = self
            .file
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(accessible);
        let mut direct = same.clone().filter(|s| {
            (s.kind != "method" || s.qualified_name == full)
                && scan.namespace.get(&s.id).is_some_and(|n| n == path)
        });
        if let Some(to) = direct.next() {
            if direct.next().is_none() {
                resolve(
                    to,
                    0.92,
                    "namespace-qualified call resolved to same-file declaration",
                    false,
                );
            }
            return;
        }
        let (prefix, receiver) = path.rsplit_once('.').unwrap_or(("", path));
        let mut merged = same.filter(|to| {
            matches!(to.kind.as_str(), "function" | "method")
                && self.source.symbols.iter().any(|s| {
                    s.id == to.container_id
                        && s.name == receiver
                        && matches!(s.kind.as_str(), "class" | "enum" | "object")
                        && scan.namespace.get(&s.id).map_or("", String::as_str) == prefix
                })
        });
        if let Some(to) = merged.next() {
            if merged.next().is_none() {
                resolve(
                    to,
                    0.9,
                    "namespace-qualified call resolved to merged same-file declaration member",
                    false,
                );
            }
            return;
        }
        if from.is_some_and(|s| s.name == name || self.nested_declaration(s, name)) {
            return;
        }
        let mut foreign = self
            .global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(accessible)
            .filter(|s| {
                s.kind != "method"
                    && s.file_path != self.source.path
                    && self
                        .js
                        .get(s.file_path.as_str())
                        .and_then(|scan| scan.namespace.get(&s.id))
                        .is_some_and(|n| n == path)
            });
        if let (Some(to), None) = (foreign.next(), foreign.next()) {
            resolve(
                to,
                0.8,
                "namespace-qualified call resolved to namespace member reopened in another file",
                true,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_walk_skips_unrelated_bare_calls() {
        let file = File {
            path: "scope.ts".into(),
            id: "file".into(),
            language: "TypeScript".into(),
            content: b"namespace N { function first() {} function second() {} first(); second(); }"
                .to_vec(),
            symbols: ["first", "second"]
                .into_iter()
                .map(|name| Symbol {
                    name: name.into(),
                    kind: "function".into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut bindings = imports::Bindings::new();
        let scan = |bindings: &imports::Bindings| {
            Scan::new(
                &file,
                crate::syntax::js_scopes::ScopeRequest {
                    collisions: &collisions(&file, bindings),
                    aliases: false,
                    receivers: false,
                    instances: false,
                },
                None,
                &mut Vec::new(),
                None,
                None,
                None,
            )
            .unwrap()
        };
        assert!(Scan::needs_namespace(&file));
        assert!(scan(&bindings).bare.is_empty());
        bindings.insert("second".into(), imports::Binding::default());
        let result = scan(&bindings);
        assert!(result.bare["file"].contains_key("second"));
        assert!(!result.bare["file"].contains_key("first"));
    }
}
