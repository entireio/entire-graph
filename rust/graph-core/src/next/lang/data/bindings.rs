use super::*;
use crate::syntax::sql_names::{self as names, Path, Use};
pub(in crate::edges) use names::{derived, Index as Names};

const UNKNOWN_SCHEMA: &str =
    "SQL call names a schema, and the only definition of this name states none";

/// A migration can inline a canonical routine. Keep its exact local call
/// and link each non-migration definition with the same schema and kind.
pub(super) fn canonical<'a>(local: &Symbol, all: &ByName<'a>) -> Vec<&'a Symbol> {
    if !derived(&local.file_path) {
        return vec![];
    }
    let mut seen = HashSet::new();
    all.get(local.name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            s.language == "SQL"
                && !s.local
                && s.kind == local.kind
                && s.qualified_name == local.qualified_name
                && !derived(&s.file_path)
                && seen.insert(&s.id)
        })
        .collect()
}

/// The part of a routine's text before the next routine.
fn own<'t>(from: Option<&Symbol>, block: &'t str) -> &'t str {
    let routine = from.is_some_and(|s| s.kind == "function");
    let end = routine.then(|| names::own_end(block.as_bytes()));
    end.and_then(|end| block.get(..end)).unwrap_or(block)
}

impl Calls<'_> {
    /// SQL names routines by schema and package, and one name can be defined
    /// in several of them. Bind each call by its whole name, in both
    /// profiles, instead of by its last part.
    pub(super) fn sql_calls(
        &self,
        full: bool,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        if self.torn(from) {
            return;
        }
        let rules = self.sql.rules(&self.source.path);
        let header = from.and_then(|s| self.sql.def(s)?.name_at);
        let mut calls = BTreeMap::<Vec<(String, u8)>, (Path, Vec<usize>)>::new();
        let block = own(from, block);
        for path in names::sites(block, &rules) {
            // The declaration is not a call, even to an overload.
            if header == Some(offset + path.start)
                || path.parts.len() == 1 && names::builtin(path.last())
            {
                continue;
            }
            // The unqualified name comes first, to order edges as before.
            let key = path.parts.iter().rev();
            let key = key.map(|s| (s.text.clone(), s.quote)).collect();
            let at = path.at();
            calls.entry(key).or_insert((path, vec![])).1.push(at);
        }
        let mut edges = Vec::<(Relation, Vec<(usize, String)>)>::new();
        let mut seen = HashMap::<String, usize>::new();
        for (path, offsets) in calls.into_values() {
            for mut r in self.sql_targets(from, &path, offset + path.start, full) {
                if full {
                    self.call_site(&mut r, from, path.last());
                } else if from.is_none() {
                    r.confidence = r.confidence.min(0.8);
                    r.reason = "top-level call expression resolved to symbol".into();
                }
                let name = path.spans.last().and_then(|s| block.get(s.clone()));
                let name = name.unwrap_or_default();
                let sites = offsets.iter().map(|&at| (at, name.to_owned()));
                if let Some(&i) = seen.get(&r.to_id) {
                    let (edge, found) = &mut edges[i];
                    found.extend(sites);
                    if r.confidence > edge.confidence {
                        *edge = r;
                    }
                } else {
                    seen.insert(r.to_id.clone(), edges.len());
                    edges.push((r, sites.collect()));
                }
            }
        }
        for (r, sites) in edges {
            if let Some(output) = self.sites {
                for (at, name) in sites {
                    output.record_offsets(&r, &name, offset, [at]);
                }
            }
            emit(r);
        }
    }

    /// The targets of the calls whose last name parts start at `offsets`.
    pub(in crate::edges) fn sql_flow_targets(
        &self,
        from: &Symbol,
        offsets: &[usize],
        block: &str,
        offset: usize,
        sites: &std::cell::OnceCell<HashMap<usize, Path>>,
    ) -> Vec<Relation> {
        if self.torn(Some(from)) {
            return vec![];
        }
        let sites = sites.get_or_init(|| {
            names::sites(own(Some(from), block), &self.sql.rules(&self.source.path))
                .into_iter()
                .map(|path| (path.at(), path))
                .collect()
        });
        let header = self.sql.def(from).and_then(|d| d.name_at);
        let mut seen = HashSet::new();
        offsets
            .iter()
            // The last part of a path in one pair of quotes starts later.
            .filter_map(|at| {
                let path = || sites.values().find(|p| (p.start..p.end).contains(at));
                sites.get(at).or_else(path)
            })
            .filter(|path| header != Some(offset + path.start))
            .flat_map(|path| self.sql_targets(Some(from), path, offset + path.start, true))
            .filter(|r| seen.insert(r.to_id.clone()))
            .collect()
    }

    fn torn(&self, from: Option<&Symbol>) -> bool {
        from.and_then(|s| self.sql.def(s)).is_some_and(|d| d.torn)
    }

    fn sql_targets(
        &self,
        from: Option<&Symbol>,
        path: &Path,
        at: usize,
        full: bool,
    ) -> Vec<Relation> {
        let rules = self.sql.rules(&self.source.path);
        let place = Use {
            file: &self.source.path,
            at,
            owner: from,
        };
        let found = self.sql.find(&path.parts, place, &rules, &|d| {
            (d.symbol.kind == "function" || is_type(d.symbol))
                && (!d.symbol.local || from.is_some_and(|p| self.sql.visible(p, d.symbol)))
        });
        let mut defs: Vec<_> = found.defs.iter().map(|d| d.symbol).collect();
        if let Some(from) = from {
            // Recursion, or maybe an overload. Only the whole identity tells:
            // a view can have the name of the routine that it calls.
            if defs.iter().any(|s| s.id == from.id) {
                return vec![];
            }
            // Prefer a package body to its specification.
            if !from.container_id.is_empty()
                && defs.iter().any(|s| s.container_id == from.container_id)
            {
                defs.retain(|s| s.container_id == from.container_id);
            }
        }
        if defs.len() > 1 {
            let ids: Vec<_> = defs.iter().map(|s| s.id.as_str()).collect();
            let chosen = self.sql.passes.iter().find_map(|pass| pass.target(&ids));
            if let Some(id) = chosen {
                defs.retain(|s| s.id == id);
            }
        }
        let build =
            |to: &Symbol, (confidence, reason, scope, resolution): (f64, &str, &str, &str)| {
                Relation {
                    from_id: from.map_or(&self.source.id, |s| &s.id).clone(),
                    to_id: to.id.clone(),
                    kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                    confidence,
                    reason: reason.into(),
                    relation_scope: scope.into(),
                    resolution: resolution.into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                }
            };
        let local = || defs.iter().filter(|s| s.file_path == self.source.path);
        let line = from.map_or(0, |s| s.start_line);
        if let Some(&best) = local().min_by_key(|s| s.start_line.abs_diff(line)) {
            let count = local().count();
            if count > 1 {
                if !full || found.guess {
                    return vec![];
                }
                let reason = format!(
                    "ambiguous same-file call: nearest candidate among {count} same-name declarations"
                );
                return vec![build(best, (0.62, &reason, "file", "name_only"))];
            }
            let mut targets = vec![build(
                best,
                if found.guess {
                    (0.6, UNKNOWN_SCHEMA, "file", "name_only")
                } else if found.sure {
                    (0.92, call_forms::local_reason("SQL", best), "file", "exact")
                } else {
                    (
                        0.68,
                        "SQL call matched the only routine of its name in the schemas it may search",
                        "file",
                        "name_only",
                    )
                },
            )];
            if full && derived(&best.file_path) {
                for to in self.sql.twins(best, &rules, true) {
                    if !to.symbol.local && !derived(&to.symbol.file_path) {
                        targets.push(build(
                            to.symbol,
                            (
                                0.54,
                                "SQL migration-script call also linked to canonical same-qualified routine",
                                "workspace",
                                "name_only",
                            ),
                        ));
                    }
                }
            }
            return targets;
        }
        // Prefer one canonical definition to its copies in migrations, and
        // one definition to its separate declaration.
        for other in [
            (|s: &Symbol| derived(&s.file_path)) as fn(&Symbol) -> bool,
            |s| s.bodyless,
        ] {
            if defs.iter().any(|s| !other(s)) {
                defs.retain(|s| !other(s));
            }
        }
        let qualified = path.parts.len() > 1 && found.sure;
        // The fast profile has no edges between files by name alone.
        let near = path.parts.len() > 1 && !found.guess;
        match defs.as_slice() {
            [to] if full && found.guess => {
                vec![build(to, (0.6, UNKNOWN_SCHEMA, "workspace", "name_only"))]
            }
            [to] if qualified => vec![build(
                to,
                (
                    0.86,
                    "SQL call matched the only routine with its qualified name",
                    "workspace",
                    "exact",
                ),
            )],
            [to] if full || near => vec![build(
                to,
                (
                    0.68,
                    "direct call expression matched globally unique symbol name",
                    "workspace",
                    "name_only",
                ),
            )],
            _ => vec![],
        }
    }
}

#[cfg(test)]
#[path = "sql/other_languages_tests.rs"]
mod other_languages;
#[cfg(test)]
#[path = "sql/reach_tests.rs"]
mod reach;
#[cfg(test)]
#[path = "sql/bindings_tests.rs"]
mod tests;
