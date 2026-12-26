use super::*;
use crate::syntax::go_dispatch::literals::{Name, Site};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

// A conversion and a literal can construct the same type from the same
// owner. Keep the stronger resolution and all bounded site evidence.
#[derive(Default)]
pub(in crate::edges) struct Composites {
    edges: BTreeMap<(String, String), Relation>,
}

impl Composites {
    pub(in crate::edges) fn merge(&mut self, edge: &mut Relation) {
        if self.edges.is_empty() || edge.kind != "CONSTRUCTS" {
            return;
        }
        if let Some(literal) = self
            .edges
            .remove(&(edge.from_id.clone(), edge.to_id.clone()))
        {
            // A dot-imported conversion only has name evidence. The parsed
            // literal verifies the import and its unique package declaration.
            if edge.resolution == "name_only" {
                edge.confidence = literal.confidence;
                edge.resolution = literal.resolution;
                edge.reason = literal.reason;
                edge.relation_scope = literal.relation_scope;
            }
            for evidence in literal.evidence {
                append_evidence(edge, evidence);
            }
            edge.evidence_dropped += literal.evidence_dropped;
        }
    }

    pub(in crate::edges) fn flush(self, emit: &mut dyn FnMut(Relation)) {
        for edge in self.edges.into_values() {
            emit(edge);
        }
    }
}

impl<'a> Index<'a> {
    fn visible_type(&self, from: &str, to: &str, name: &Name) -> bool {
        if name.qualifier.is_none() && self.same_package(from, to) {
            return from.ends_with("_test.go") || !to.ends_with("_test.go");
        }
        if !name.name.chars().next().is_some_and(char::is_uppercase) {
            return false;
        }
        let (Some(path), Some(package)) = (
            self.packages.get(directory(to)),
            self.dispatch.packages.get(to),
        ) else {
            return false;
        };
        // A package's test exports are available to its external test in
        // the same directory, never to production or a different package.
        if to.ends_with("_test.go")
            && !(from.ends_with("_test.go")
                && directory(from) == directory(to)
                && self
                    .dispatch
                    .packages
                    .get(from)
                    .and_then(|p| p.strip_suffix("_test"))
                    == Some(package.as_str()))
        {
            return false;
        }
        match &name.qualifier {
            Some(alias) => self
                .dispatch
                .literal_imports
                .get(from)
                .is_some_and(|imports| imports.matches(alias, path, package)),
            None => self
                .dispatch
                .dot_imports
                .get(from)
                .is_some_and(|paths| paths.contains(path)),
        }
    }

    fn composite_type(&self, f: &File, site: &Site) -> Option<&'a Symbol> {
        let mut file = f.path.as_str();
        let mut name = &site.target;
        let mut seen = HashSet::new();
        loop {
            let named = self
                .named(&name.name)
                .iter()
                .copied()
                .filter(|s| s.kind == "type");
            if let Some(offset) = name.local {
                return unique(
                    named.filter(|s| s.file_path == file && s.source_start_byte == offset),
                );
            }
            let mut types = named.filter(|s| {
                self.dispatch.package_types.contains(&s.id)
                    && self.visible_type(file, &s.file_path, name)
            });
            let mut aliases = self
                .dispatch
                .literal_aliases
                .get(&name.name)
                .into_iter()
                .flatten()
                .filter(|a| self.visible_type(file, &a.file, name));
            // Require a single visible binding at every hop. Aliases are
            // resolved in declaration scope and may be cyclic in broken code.
            match (types.next(), aliases.next()) {
                (Some(ty), None) if types.next().is_none() => return Some(ty),
                (None, Some(alias))
                    if aliases.next().is_none() && seen.insert((&alias.file, &name.name)) =>
                {
                    file = &alias.file;
                    name = alias.target.as_ref()?;
                }
                _ => return None,
            }
        }
    }

    pub(in crate::edges) fn composites(
        &self,
        f: &File,
        sites: Option<&scip::Sites<'_>>,
        full: bool,
    ) -> Composites {
        let mut result = Composites::default();
        for from in std::iter::once(&f.id).chain(f.symbols.iter().map(|s| &s.id)) {
            let Some(literals) = self.dispatch.literals.get(from) else {
                continue;
            };
            for site in literals {
                let Some(to) = self.composite_type(f, site) else {
                    continue;
                };
                let Some(token) = f
                    .content
                    .get(site.token.clone())
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                else {
                    continue;
                };
                let edge = result
                    .edges
                    .entry((from.clone(), to.id.clone()))
                    .or_insert_with(|| {
                        let (confidence, scope, resolution) = if to.file_path == f.path {
                            (0.92, "file", "exact")
                        } else if self.same_package(&f.path, &to.file_path) {
                            (0.8, "module", "package")
                        } else {
                            (0.84, "module", "import_resolved")
                        };
                        Relation {
                            record_type: "relation",
                            from_id: from.clone(),
                            to_id: to.id.clone(),
                            kind: "CONSTRUCTS".into(),
                            confidence,
                            reason: "Go composite literal names the constructed type".into(),
                            relation_scope: scope.into(),
                            resolution: resolution.into(),
                            target_kind: "symbol".into(),
                            provenance: "EXTRACTED".into(),
                            ..Default::default()
                        }
                    });
                if full {
                    append_evidence(
                        edge,
                        Evidence::new("composite_literal", &f.path, site.line, site.line, token),
                    );
                }
                if let Some(sites) = sites {
                    sites.token(edge, token, site.token.start);
                }
            }
        }
        result
    }
}
