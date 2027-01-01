use super::receivers::Hit;
use super::*;
use crate::syntax::go_dispatch::{element_type, Dispatch, Receiver, ELEMENT, RECEIVED};

impl<'a> Index<'a> {
    // Parse each file once for dispatch. Import names depend on package
    // clauses in other files, so bind them only after merging all workers.
    pub(super) fn collect(
        &mut self,
        inv: &'a Inventory,
        files: &[&'a File],
        masks: &HashMap<String, Vec<(usize, usize)>>,
    ) -> Dispatch {
        let mut dispatch = Dispatch::default();
        // Use the same worker budget as the initial declaration pass. Only
        // owned facts cross the thread boundary, merged in input order.
        let chunk = files.len().div_ceil(inv.workers.max(1)).max(1);
        std::thread::scope(|scope| {
            let tasks: Vec<_> = files
                .chunks(chunk)
                .map(|group| {
                    scope.spawn(move || {
                        let mut part = Dispatch::default();
                        for f in group {
                            let spans = masks.get(&f.path).map_or(&[][..], Vec::as_slice);
                            // Bind import targets after merging. Only the local
                            // scan, with its exact registration mask, is reusable.
                            let cached = f.resolution.as_ref().map(|state| {
                                state
                                    .dispatch
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                            });
                            if let Some(local) = cached.as_deref().and_then(Option::as_ref) {
                                part.merge((**local).clone());
                                continue;
                            }
                            let projection = crate::syntax::go_dispatch::Projection::get(f)
                                .and_then(|slot| slot.take(spans));
                            if let Some(mut slot) = cached {
                                let local = projection.unwrap_or_else(|| {
                                    let mut local = Box::<Dispatch>::default();
                                    local.scan(f, spans, inv.full);
                                    local
                                });
                                part.merge((*local).clone());
                                *slot = Some(local);
                            } else if let Some(local) = projection {
                                part.merge(*local);
                            } else {
                                part.scan(f, spans, inv.full);
                            }
                        }
                        part
                    })
                })
                .collect();
            for task in tasks {
                match task.join() {
                    Ok(part) => dispatch.merge(part),
                    Err(payload) => std::panic::resume_unwind(payload),
                }
            }
        });
        let mut packages = HashMap::new();
        for (file, name) in &dispatch.packages {
            if file.ends_with("_test.go") && name.ends_with("_test") {
                continue;
            }
            if let Some(path) = self.packages.get(directory(file)) {
                let entry = packages.entry(path.as_str()).or_insert(Some(name.as_str()));
                if *entry != Some(name.as_str()) {
                    *entry = None;
                }
            }
        }
        for f in files {
            if let Some(mut imports) = dispatch.imports.remove(&f.path) {
                imports.bind_packages(&packages);
                self.imports.insert(&f.path, imports);
            }
        }
        self.aliases = std::mem::take(&mut dispatch.aliases);
        dispatch
    }

    pub(in crate::edges) fn index_dispatch(
        &mut self,
        inv: &'a Inventory,
        masks: &HashMap<String, Vec<(usize, usize)>>,
        emit: &mut dyn FnMut(Relation),
        site_sink: Option<&scip::Sink<'_>>,
    ) {
        if !inv.full && self.names.is_empty() {
            return;
        }
        let files: Vec<_> = inv
            .files
            .iter()
            .filter(|f| f.language == "Go" && !f.skip)
            .collect();
        self.dispatch = self.collect(inv, &files, masks);
        if !inv.full {
            return;
        }
        let mut types = HashMap::new();
        let mut ordered = vec![];
        for f in files {
            for s in &f.symbols {
                let Some(plan) = self.dispatch.plans.get_mut(&s.id) else {
                    continue;
                };
                for (site, _, detail, selector) in &mut plan.sites {
                    // Package globals may be declared in a different file.
                    if let Some((base, member)) = site.root.split_once('.').filter(|(base, _)| {
                        site.factory
                            && !self.imports[f.path.as_str()].contains_key(*base)
                            && self.dispatch.globals.contains_key(&(
                                directory(&f.path).into(),
                                self.dispatch.packages[&f.path].clone(),
                                (*base).into(),
                            ))
                    }) {
                        site.steps.insert(0, format!("{member}()"));
                        site.stored_at <<= 1;
                        site.root = base.into();
                        site.global = true;
                        site.factory = false;
                    }
                    // Aggregate eligible sites only after checking package globals.
                    // A local alias of a global must not erase an imported call.
                    let package_global = site.global
                        && !self.imports[f.path.as_str()].contains_key(&site.root)
                        && self.dispatch.globals.contains_key(&(
                            directory(&f.path).into(),
                            self.dispatch.packages[&f.path].clone(),
                            site.root.clone(),
                        ));
                    if selector.flat && !package_global {
                        plan.flat.insert(detail.clone());
                    }
                }
            }
            for s in f.symbols.iter().filter(|s| is_type(s) && !s.local) {
                let entries = self
                    .dispatch
                    .embedded
                    .get(&s.id)
                    .or_else(|| self.dispatch.generic_bases.get(&s.id))
                    .or_else(|| self.dispatch.interface_bases.get(&s.id));
                for entry in entries.into_iter().flatten() {
                    let name = entry.trim_start_matches('*');
                    let Some(base) = self.lookup(&f.path, name, false) else {
                        continue;
                    };
                    if base.id == s.id
                        || self.dispatch.interface_bases.contains_key(&s.id)
                            && !self.dispatch.interface_bases.contains_key(&base.id)
                    {
                        continue;
                    }
                    for kind in ["EXTENDS", "INHERITS"] {
                        let mut r = resolved_call(
                            s,
                            base,
                            0.9,
                            "Go embedded type",
                            scope(s, base),
                            "exact",
                        );
                        r.kind = kind.into();
                        if let Some(sink) = site_sink {
                            scip::declared_type(f, s, base, &r, sink, |alias| {
                                alias == name.rsplit_once('.').map(|(module, _)| module)
                            });
                        }
                        r.evidence
                            .push(Evidence::symbol("type_declaration", s, name));
                        emit(r);
                    }
                }
                types.insert(s.id.as_str(), s);
                ordered.push(s);
            }
        }
        for iface in ordered {
            let Some(members) = self.methods.get(iface.id.as_str()) else {
                continue;
            };
            if self.dispatch.interfaces.get(&iface.id) != Some(&members.len()) {
                continue;
            }
            let Some(seed) = members
                .values()
                .min_by_key(|m| (self.named(&m.name).len(), &m.name))
            else {
                continue;
            };
            let matches: Vec<_> = self
                .find_implementations(seed)
                .into_iter()
                .filter(|method| {
                    types
                        .get(method.container_id.as_str())
                        .is_some_and(|owner| {
                            members.keys().all(|key| {
                                self.method(&owner.id, key).is_some_and(|m| {
                                    self.same_package(&owner.file_path, &m.file_path)
                                })
                            })
                        })
                })
                .collect();
            for method in &matches {
                let Some(&owner) = types.get(method.container_id.as_str()) else {
                    continue;
                };
                let pointer = members.keys().any(|name| {
                    self.method(&owner.id, name)
                        .is_some_and(|m| self.dispatch.pointers.contains(&m.id))
                });
                let detail = format!(
                    "{}{} implements {}",
                    if pointer { "*" } else { "" },
                    owner.name,
                    iface.name
                );
                let mut r = resolved_call(
                    owner,
                    iface,
                    0.85,
                    "Go method set satisfies interface",
                    scope(owner, iface),
                    "type_inferred",
                );
                r.kind = "IMPLEMENTS".into();
                r.evidence
                    .push(Evidence::symbol("method_set", owner, &detail));
                emit(r);
            }
            for (&key, req) in members {
                let mut candidates = Vec::new();
                if matches.len() <= INTERFACE_FANOUT_CAP {
                    candidates.extend(
                        matches
                            .iter()
                            .filter_map(|c| self.method(&c.container_id, key)),
                    );
                    candidates.sort_by_key(|s| (&s.file_path, s.start_line, &s.id));
                }
                self.implementations
                    .borrow_mut()
                    .insert(&req.id, candidates);
            }
        }
    }

    pub(super) fn same_package(&self, a: &str, b: &str) -> bool {
        directory(a) == directory(b)
            && self.dispatch.packages.get(a) == self.dispatch.packages.get(b)
    }

    pub(super) fn lookup(&self, file: &str, qualified: &str, factory: bool) -> Option<&'a Symbol> {
        let qualified = qualified
            .split_once('[')
            .map_or(qualified, |(name, _)| name.trim());
        let (name, import) = if let Some((alias, name)) = qualified.split_once('.') {
            if !name.chars().next()?.is_uppercase() {
                return None;
            }
            (name, Some(self.imports.get(file)?.get(alias)?))
        } else {
            (qualified, None)
        };
        unique(self.named(name).iter().copied().filter(|s| {
            !s.local
                && (if factory {
                    s.kind == "function"
                } else {
                    self.dispatch.package_types.contains(&s.id)
                })
                && if import.is_none() && self.same_package(file, &s.file_path) {
                    true
                } else {
                    name.chars().next().is_some_and(char::is_uppercase)
                        && !self
                            .dispatch
                            .packages
                            .get(s.file_path.as_str())
                            .is_some_and(|p| p.ends_with("_test"))
                        && self
                            .packages
                            .get(directory(&s.file_path))
                            .is_some_and(|path| match import {
                                Some(expected) => expected == path,
                                None => self
                                    .imports
                                    .get(file)
                                    .is_some_and(|imports| imports.dots.contains(path)),
                            })
                }
        }))
    }

    fn receiver_target(
        &self,
        from: &Symbol,
        site: &Receiver,
        method: &str,
    ) -> Option<(&'a Symbol, bool)> {
        if site.root.is_empty() {
            return None;
        }
        let mut file = from.file_path.as_str();
        let root = if site.global {
            if self.imports.get(file)?.contains_key(&site.root) {
                return None;
            }
            let decl = self
                .dispatch
                .globals
                .get(&(
                    directory(file).into(),
                    self.dispatch.packages.get(file)?.clone(),
                    site.root.clone(),
                ))?
                .as_ref()?;
            file = &decl.0;
            &decl.1
        } else {
            site
        };
        let (mut typ, mut addr) = (root.root.as_str(), site.addressable || site.global);
        if root.factory {
            // Otherwise only a visible named type can establish a conversion.
            if let Some(f) = self.lookup(file, typ, true) {
                file = &f.file_path;
                typ = self.dispatch.results.get(&f.id)?;
            } else if let Some(candidate) = &root.builtin_type {
                if self.imports.get(file)?.contains_key(typ)
                    || self.dispatch.globals.contains_key(&(
                        directory(file).into(),
                        self.dispatch.packages.get(file)?.clone(),
                        typ.into(),
                    ))
                {
                    return None;
                }
                if self.lookup(file, typ, false).is_none() {
                    typ = candidate;
                }
            }
        }
        let mut instantiated;
        for (i, name) in site
            .steps
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(method))
            .enumerate()
        {
            addr |= i < u16::BITS as usize && site.stored_at & (1 << i) != 0;
            if name == ELEMENT || name == RECEIVED {
                if let Some(item) = element_type(typ, name, addr) {
                    (typ, addr) = item;
                } else {
                    let pointer = typ.starts_with('*');
                    let owner = self.lookup(file, typ.strip_prefix('*').unwrap_or(typ), false)?;
                    file = &owner.file_path;
                    let collection = self.dispatch.fields.get(&owner.id)?.get(name)?;
                    (typ, addr) = element_type(collection, name, addr || pointer)?;
                }
                continue;
            }
            let mut ptr = typ.starts_with('*');
            let mut owner = self.lookup(file, typ.strip_prefix('*').unwrap_or(typ), false)?;
            if ptr && self.dispatch.interfaces.contains_key(&owner.id) {
                return None;
            }
            let key = name.trim_end_matches("()");
            if self.method(&owner.id, key).is_none()
                && !self
                    .dispatch
                    .fields
                    .get(&owner.id)
                    .is_some_and(|m| m.contains_key(key))
            {
                if let Some(embedded) = self.dispatch.embedded.get(&owner.id) {
                    let mut found = None;
                    for entry in embedded {
                        let child =
                            self.lookup(&owner.file_path, entry.trim_start_matches('*'), false)?;
                        if self.method(&child.id, key).is_some()
                            || self
                                .dispatch
                                .fields
                                .get(&child.id)
                                .is_some_and(|m| m.contains_key(key))
                        {
                            if found.is_some() {
                                return None;
                            }
                            found = Some((child, entry.starts_with('*')));
                        }
                    }
                    let (child, indirect) = found?;
                    owner = child;
                    ptr |= indirect;
                }
            }
            if !name.chars().next()?.is_uppercase()
                && !self.same_package(&owner.file_path, &from.file_path)
            {
                return None;
            }
            if i == site.steps.len() || name.ends_with("()") {
                let m = self.method(&owner.id, key).or_else(|| {
                    if !owner.signature.contains('[') {
                        return None;
                    }
                    let prefix = format!("{}[", owner.name);
                    unique(self.named(key).iter().copied().filter(|m| {
                        m.kind == "method"
                            && m.container_id.is_empty()
                            && m.qualified_name.starts_with(&prefix)
                            && self.same_package(&m.file_path, &owner.file_path)
                    }))
                })?;
                if !self.same_package(&m.file_path, &owner.file_path)
                    || !ptr && !addr && self.dispatch.pointers.contains(&m.id)
                {
                    return None;
                }
                if i == site.steps.len() {
                    return Some((m, root.factory));
                }
                let result = self.dispatch.results.get(&m.id)?;
                if let Some((prefix, slot)) = result.split_once('$') {
                    // Only the root has known arguments. Do not apply them to
                    // another receiver reached through a field or method.
                    if i != 0 {
                        return None;
                    }
                    let arg = root.arguments.get(slot.parse::<usize>().ok()?)?;
                    if arg.is_empty() {
                        return None;
                    }
                    instantiated = format!("{prefix}{arg}");
                    typ = &instantiated;
                } else {
                    file = &m.file_path;
                    typ = result;
                }
                addr = false;
            } else {
                file = &owner.file_path;
                typ = self.dispatch.fields.get(&owner.id)?.get(name)?;
                addr |= ptr;
            }
        }
        None
    }
    pub(super) fn dispatch_hits(
        &self,
        from: &Symbol,
        mut positions: Option<&mut Vec<Option<std::num::NonZeroU32>>>,
    ) -> Vec<Hit<'a>> {
        let Some(plan) = self.dispatch.plans.get(&from.id) else {
            return vec![];
        };
        plan.sites
            .iter()
            .filter_map(|(site, method, detail, selector)| {
                let (to, factory) = self.receiver_target(from, site, method)?;
                let (confidence, reason) =
                    if !factory && site.steps.is_empty() && site.stored_at == 1 {
                        (0.85, "method call resolved via inferred receiver type")
                    } else {
                        (0.77, "method call resolved via Go receiver type")
                    };
                if from.id == to.id {
                    return None;
                }
                if let Some(positions) = &mut positions {
                    positions.push(selector.offset);
                }
                Some(Hit {
                    to,
                    confidence,
                    reason,
                    resolution: "type_inferred",
                    detail: detail.clone(),
                })
            })
            .collect()
    }
}

#[test]
fn go_indexed_and_ranged_slice_methods_require_known_elements() {
    let src = br#"package pkg
type Entry struct{}
func (Entry) Count() {}
type Group []Entry
type Store struct { group Group }
func through(s *Store) { s.group[0].Count() }
func direct(items []Entry) { items[0].Count() }
func each(items Group) { for _, v := range items { v.Count() } }
func index(items Group) { for v := range items { v.Count() } }
func shadow(items []Entry, peers []int) { { items := peers; items[0].Count() } }
func unknown(items []int) { items[0].Count() }
"#;
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "pkg/list.go".into(),
            id: "file:pkg/list.go".into(),
            language: "Go".into(),
            content: src.to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.name.to_string()))
        .collect();
    let mut hits = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |e| {
            if e.kind == "CALLS" && names.get(&e.to_id).is_some_and(|n| n == "Count") {
                hits.push(names[&e.from_id].clone());
            }
        },
        None,
    );
    hits.sort();
    assert_eq!(hits, ["direct", "each", "through"]);
}

#[test]
fn go_generic_factories_preserve_receiver_and_callable_bindings() {
    let src = br#"package pkg
type Set[T comparable] map[T]struct{}
func (Set[T]) Add() {}
func New[T comparable](xs ...T) Set[T] { return make(Set[T]) }
func explicit() { New[int](1).Add() }
func empty() { New[int]().Add() }
func create() { x := make(Set[int], 8); x.Add() }
type Wrapper struct{}
func (Wrapper) New() { New("s").Add() }
func shadow(New []func(int) Wrapper) { New[0](1) }
type T struct{}
func (T) Trap() {}
func identity[T any](v T) T { return v }
type Other struct{}
func (Other) Trap() {}
func opaque() { identity(Other{}).Trap() }
"#;
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "pkg/set.go".into(),
            id: "file:pkg/set.go".into(),
            language: "Go".into(),
            content: src.to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), (s.name.to_string(), s.kind.to_string())))
        .collect();
    let mut calls = vec![];
    crate::next::link::resolve_with_sites(
        &mut inv,
        |e| {
            if e.kind == "CALLS" {
                if let Some((target, kind)) = names.get(&e.to_id) {
                    if matches!(target.as_str(), "New" | "Add" | "Trap") {
                        calls.push(format!("{} -> {kind} {target}", names[&e.from_id].0));
                    }
                }
            }
        },
        None,
    );
    calls.sort();
    assert_eq!(
        calls,
        [
            "New -> function New",
            "New -> method Add",
            "create -> method Add",
            "empty -> function New",
            "empty -> method Add",
            "explicit -> function New",
            "explicit -> method Add",
        ]
    );
}

#[cfg(test)]
#[path = "phase1_go.rs"]
mod phase1_go;
