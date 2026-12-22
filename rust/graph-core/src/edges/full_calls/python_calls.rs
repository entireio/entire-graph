//! Python direct calls are sensitive to lexical import bindings. Dotted
//! imports are a separate pass where the qualified module is authoritative.
use super::*;
use std::collections::BTreeMap;

impl Calls<'_> {
    pub(super) fn python_calls(
        &self,
        index: &Index<'_>,
        from: Option<&Symbol>,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let block = python::mask(block);
        let names = resolver::scan_names(&block, false, false, true);
        for name in names.keys().copied() {
            if from
                .is_some_and(|s| s.name == name || self.children.contains(&(s.id.as_str(), name)))
            {
                continue;
            }
            if let Some(scopes) = self.py.as_ref().filter(|scopes| {
                self.bindings.contains_key(name)
                    && (scopes.malformed || !scopes.targets(from, name).is_empty())
            }) {
                if scopes.malformed {
                    let binding = &self.bindings[name];
                    if !binding.python_aliases.is_empty() {
                        let top;
                        let source = if let Some(source) = from {
                            source
                        } else {
                            top = Symbol {
                                id: self.source.id.clone(),
                                file_path: self.source.path.as_str().into(),
                                ..Default::default()
                            };
                            &top
                        };
                        for (module, member) in &binding.python_aliases {
                            external(source, module, member, member, emit);
                        }
                    } else {
                        let targets = self.targets(from, name, false);
                        if let Some(source) = from.filter(|_| targets.is_empty()) {
                            for module in &binding.raw {
                                external(source, module, name, name, emit);
                            }
                        }
                        for mut r in targets {
                            self.call_site(&mut r, from, name);
                            emit(r);
                        }
                    }
                    continue;
                }
                for (member, module) in scopes.targets(from, name) {
                    let targets = self.python_target(from, name, member, module, false);
                    if let Some(from) = from.filter(|_| targets.is_empty()) {
                        external(from, module, member, member, emit);
                    }
                    for mut r in targets {
                        self.call_site(&mut r, from, name);
                        emit(r)
                    }
                }
            } else {
                let targets = self.targets(from, name, false);
                for mut r in targets {
                    self.call_site(&mut r, from, name);
                    emit(r)
                }
            }
        }
        if let Some(from) = from.filter(|_| {
            !self.bindings.is_empty() && extension(&self.source.path).eq_ignore_ascii_case("py")
        }) {
            self.python_selectors(index, from, &block, emit);
        }
    }

    fn python_selectors(
        &self,
        index: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut groups = BTreeMap::<&str, Vec<(String, bool)>>::new();
        for c in re!(r"\b([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)+)\s*\(").captures_iter(block) {
            let mut pieces = c.get(1).unwrap().as_str().split('.').map(str::trim);
            let alias = pieces.next().unwrap();
            let Some(bound) = self.bindings.get(alias) else {
                continue;
            };
            let name = pieces.next_back().unwrap();
            if name == from.name
                || self.bindings.contains_key(name)
                || self.children.contains(&(from.id.as_str(), name))
            {
                continue;
            }
            let tail = pieces.collect::<Vec<_>>().join(".");
            let group = groups.entry(name).or_default();
            for module in &bound.raw {
                let target = if tail.is_empty() {
                    if module == alias {
                        continue;
                    }
                    if module == "os" && alias == "path" {
                        "os.path".to_owned()
                    } else {
                        module.clone()
                    }
                } else if !bound.python_modules.is_empty() {
                    for base in &bound.python_modules {
                        let target = format!("{base}.{tail}");
                        if !group.iter().any(|(m, _)| m == &target) {
                            group.push((target, true));
                        }
                    }
                    continue;
                } else {
                    continue;
                };
                if target == "os.path" || module == "os.path" {
                    for local in ["genericpath", "posixpath", "ntpath"] {
                        group.push((local.into(), false));
                    }
                }
                if !group.iter().any(|(m, _)| m == &target) {
                    group.push((target, true));
                }
            }
        }
        for (name, mut modules) in groups {
            // Production sorts the modules sharing each terminal name.
            modules.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            if modules.is_empty() {
                continue;
            }
            let mut local = false;
            for to in self
                .global
                .get(name)
                .into_iter()
                .flatten()
                .chain(index.other_named.get(name).into_iter().flatten())
            {
                if to.language != "Python"
                    || from.id == to.id
                    || to.local
                        && !(from.file_path == to.file_path
                            && (from.start_line..=from.end_line).contains(&to.start_line))
                {
                    continue;
                }
                let path = stem(&to.file_path);
                let mut matched = false;
                for (module, _) in &modules {
                    let spec = module.replace('.', "/");
                    let matches = |path: &str, spec: &str| {
                        path == spec || path.strip_suffix(spec).is_some_and(|p| p.ends_with('/'))
                    };
                    let mut ancestor = spec.as_str();
                    while !ancestor.is_empty() {
                        if matches(path, ancestor) {
                            local = true;
                            break;
                        }
                        ancestor = directory(ancestor);
                    }
                    if matches(path.strip_suffix("/__init__").unwrap_or(path), &spec) {
                        matched = true;
                    }
                }
                if matched && to.kind != "method" {
                    local = true;
                    let mut r = resolved_call(
                        from,
                        to,
                        0.86,
                        "direct call expression resolved through import path",
                        "module",
                        "import_resolved",
                    );
                    if is_type(to) {
                        r.kind = "CONSTRUCTS".into()
                    }
                    evidence(&mut r, from, "call_site", name);
                    emit(r)
                }
            }
            if !local {
                for (module, ext) in modules {
                    if ext {
                        external(from, &module, name, name, emit)
                    }
                }
            }
        }
    }
}
