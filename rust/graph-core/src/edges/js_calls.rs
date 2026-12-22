use super::*;
use crate::syntax::js_scopes::Scan;

pub(super) type Scans<'a> = HashMap<&'a str, Scan>;

pub(super) fn reachable(from: &Symbol, to: &Symbol) -> bool {
    if from.file_path != to.file_path {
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
    pub(super) fn skip_name(&self, from: Option<&Symbol>, name: &str, block: &str) -> bool {
        let Some(s) = from else { return false };
        if self.children.contains(&(s.id.as_str(), name)) {
            return true;
        }
        if s.name != name
            || self
                .py
                .as_ref()
                .is_some_and(|py| py.method_calls_name(s, name, &self.source.symbols))
        {
            return false;
        }
        // Object method names are property keys. The header alone is not
        // a call, but the body can call a same-named imported function.
        !(js(&s.language)
            && s.kind == "method"
            && self.bindings.contains_key(name)
            && !flows::params(s).contains(name)
            && block.split_once(')').is_some_and(|(_, body)| {
                resolver::scan_names(body, false, false, false).contains_key(name)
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
        if from.is_some_and(|s| s.name == name || self.children.contains(&(s.id.as_str(), name))) {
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
