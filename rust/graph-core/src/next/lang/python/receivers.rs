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
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        // Keep the CONSTRUCTS edge on the subclass. The code that actually
        // runs may be an inherited initializer on its base.
        let emit = &mut |r: Relation| {
            if r.kind == "CONSTRUCTS" {
                if let (Some(from), Some((init, true))) = (from, index.lookup(&r.to_id, "__init__"))
                {
                    if init.id != from.id {
                        let scope = if from.file_path == init.file_path {
                            "file"
                        } else {
                            "module"
                        };
                        let mut call = resolved_call(
                            from,
                            init,
                            0.82,
                            "class construction resolved to inherited Python initializer",
                            scope,
                            "type_inferred",
                        );
                        call.evidence = r.evidence.clone();
                        emit(call);
                    }
                }
            }
            emit(r)
        };
        let block = python::mask(block);
        let names = resolver::scan_names(&block, false, "Python", true);
        for name in names.keys().copied() {
            if from.is_some_and(|s| {
                (s.name == name
                    && !self
                        .py
                        .as_ref()
                        .is_some_and(|py| py.method_calls_name(s, name, &self.source.symbols)))
                    || self.nested_declaration(s, name)
            }) {
                if let Some(r) = self.recursion(from, name, &block, offset) {
                    emit(r);
                }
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
                for (binding, (member, module)) in scopes.targets(from, name).iter().enumerate() {
                    let targets = self.python_target(from, name, member, module, false);
                    if let Some(from) = from.filter(|_| targets.is_empty()) {
                        let Some((upstream, original)) =
                            self.modules
                                .python_external(&self.source.path, module, member)
                        else {
                            continue;
                        };
                        external(from, upstream, original, member, &mut |edge| {
                            if let Some(output) = self.sites {
                                output.record_offsets(
                                    &edge,
                                    name,
                                    0,
                                    scopes.direct_sites(Some(from), name, Some(binding)),
                                );
                            }
                            emit(edge)
                        });
                    }
                    for mut r in targets {
                        self.call_site(&mut r, from, name);
                        if let Some(sites) = self.sites {
                            sites.record_offsets(
                                &r,
                                name,
                                0,
                                scopes.direct_sites(from, name, Some(binding)),
                            );
                        }
                        emit(r)
                    }
                }
            } else {
                let targets = self.targets(from, name, false);
                for mut r in targets {
                    self.call_site(&mut r, from, name);
                    if let (Some(sites), Some(scopes)) = (self.sites, &self.py) {
                        sites.record_offsets(&r, name, 0, scopes.direct_sites(from, name, None));
                    }
                    emit(r)
                }
            }
        }
        if let Some(from) = from {
            self.python_attributes(from, emit);
        }
        if let Some(from) = from.filter(|_| {
            !self.bindings.is_empty()
                && matches!(
                    extension(&self.source.path).to_ascii_lowercase().as_str(),
                    "py" | "pyi"
                )
        }) {
            self.python_selectors(index, from, &block, offset, emit);
        }
    }

    fn python_attributes(&self, from: &Symbol, emit: &mut dyn FnMut(Relation)) {
        let Some(scopes) = self.py.as_ref() else {
            return;
        };
        let Some(calls) = scopes.attribute_calls.get(&from.id) else {
            return;
        };
        for (index, call) in calls.iter().enumerate() {
            let (typ, field, name) = (&call.typ, &call.field, &call.method);
            let module = call.module.replace('.', "/");
            let mut owners = self
                .global
                .get(typ.as_str())
                .into_iter()
                .flatten()
                .filter(|s| {
                    s.language == "Python"
                        && s.kind == "class"
                        && !s.local
                        && s.container_id.is_empty()
                })
                .filter(|s| {
                    if module.is_empty() {
                        return s.file_path == from.file_path;
                    }
                    if call.module.starts_with('.') {
                        return imports::Binding::python(&call.module, typ)
                            .matches(&from.file_path, &s.file_path);
                    }
                    let path = stem(&s.file_path);
                    let path = path.strip_suffix("/__init__").unwrap_or(path);
                    path == module || path.strip_suffix(&module).is_some_and(|p| p.ends_with('/'))
                });
            let (Some(owner), None) = (owners.next(), owners.next()) else {
                continue;
            };
            let mut methods = self
                .global
                .get(name.as_str())
                .into_iter()
                .flatten()
                .filter(|s| s.container_id == owner.id && s.kind == "method");
            let (Some(to), None) = (methods.next(), methods.next()) else {
                continue;
            };
            if from.id == to.id {
                continue;
            }
            let mut r = resolved_call(
                from,
                to,
                0.86,
                if call.same_method {
                    "receiver typed by Python same-method assignment"
                } else {
                    "receiver typed by Python __init__ assignment"
                },
                if from.file_path == to.file_path {
                    "file"
                } else {
                    "module"
                },
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", &format!("self.{field}.{name}"));
            if let Some(output) = self.sites {
                if let Some(site) = scopes.attribute_site(&from.id, index) {
                    output.token(&r, name, site);
                }
            }
            emit(r)
        }
    }

    fn python_selectors(
        &self,
        index: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut groups = BTreeMap::<&str, Vec<(String, bool)>>::new();
        let mut sites = self.sites.map(|_| HashMap::<String, scip::Tokens>::new());
        for c in re!(r"\b([A-Za-z_]\w*(?:\s*\.\s*[A-Za-z_]\w*)+)\s*\(").captures_iter(block) {
            let Some(path) = c.get(1) else {
                continue;
            };
            let mut pieces = path.as_str().split('.').map(str::trim);
            let (Some(alias), Some(name)) = (pieces.next(), pieces.next_back()) else {
                continue;
            };
            if self.shadows_module(from, alias, name) {
                continue;
            }
            let Some(bound) = self.bindings.get(alias) else {
                continue;
            };
            if bound.missing_alias && bound.resolved.is_empty() {
                continue;
            }
            if name == from.name
                || self.bindings.contains_key(name)
                || self.nested_declaration(from, name)
            {
                continue;
            }
            let tail = pieces.collect::<Vec<_>>().join(".");
            let measured = self.python_selector_site(Some(from), offset, &c, name);
            if tail.is_empty() {
                if self
                    .py
                    .as_ref()
                    .is_some_and(|py| !py.imported_selector(Some(from), alias, name))
                {
                    continue;
                }
                if let Some(target) = self.python_forwarded(bound, name) {
                    let edge = self.python_module_call(Some(from), target, name);
                    if let (Some(output), Some((_, pos))) = (self.sites, measured) {
                        output.token(&edge, name, pos);
                    }
                    emit(edge);
                    continue;
                }
            }
            let group = groups.entry(name).or_default();
            let scoped;
            let bases: &[String] = if !tail.is_empty() {
                &bound.python_modules
            } else if self.python_object_name(index, alias) {
                let Some(call) = c.get(0) else { continue };
                let open = offset + call.end() - 1;
                let Some(("", module)) = self
                    .py
                    .as_ref()
                    .and_then(|py| py.imported_receiver(&from.id, open))
                else {
                    continue;
                };
                scoped = [module.to_owned()];
                &scoped
            } else {
                &bound.raw
            };
            for module in bases {
                let target = if !tail.is_empty() {
                    format!("{module}.{tail}")
                } else if module == alias && !self.python_object_name(index, alias) {
                    continue;
                } else if module == "os" && alias == "path" {
                    "os.path".to_owned()
                } else {
                    module.clone()
                };
                if let (Some(sites), Some((spec, pos))) = (&mut sites, measured) {
                    if bases.len() == 1 || spec == module {
                        sites.entry(target.clone()).or_default().push(name, pos);
                    }
                }
                if group.iter().any(|(m, external)| *external && m == &target) {
                    continue;
                }
                if target == "os.path" || module == "os.path" {
                    // These local implementations are never external targets.
                    for local in ["genericpath", "posixpath", "ntpath"] {
                        group.push((local.into(), false));
                    }
                }
                group.push((target, true));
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
                        if let (Some(output), Some(sites)) = (self.sites, &sites) {
                            if let Some(tokens) = sites.get(module).filter(|_| to.kind != "method")
                            {
                                let edge = self.python_module_call(Some(from), to, name);
                                output.record(&edge, name, 0, tokens);
                            }
                        }
                    }
                }
                if matched && to.kind != "method" {
                    local = true;
                    emit(self.python_module_call(Some(from), to, name));
                }
            }
            if !local {
                for (module, ext) in modules {
                    if ext {
                        let Some((upstream, original)) =
                            self.modules
                                .python_external(&self.source.path, &module, name)
                        else {
                            continue;
                        };
                        external(from, upstream, original, name, &mut |edge| {
                            if let (Some(output), Some(sites)) = (self.sites, &sites) {
                                if let Some(tokens) = sites.get(&module) {
                                    output.record(&edge, name, 0, tokens);
                                }
                            }
                            emit(edge);
                        })
                    }
                }
            }
        }
    }
}
