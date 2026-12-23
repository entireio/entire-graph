use super::*;

// Keep collisions ambiguous. An unrelated same-named program, module or
// copybook must never win simply because its file sorts first.
type Unique<T> = HashMap<String, Option<T>>;
fn add<T>(map: &mut Unique<T>, name: &str, target: T) {
    map.entry(name.to_ascii_lowercase())
        .and_modify(|v| *v = None)
        .or_insert(Some(target));
}
type Members<'a> = HashMap<&'a str, Unique<&'a Symbol>>;

#[derive(Clone, Copy)]
struct Module<'a> {
    symbol: &'a Symbol,
    refs: &'a References,
    owner: usize,
}

impl Module<'_> {
    fn exports(self, name: &str) -> bool {
        let Some(access) = self.refs.access.get(&self.owner) else {
            return true;
        };
        access
            .public_names
            .get(name)
            .copied()
            .unwrap_or(!access.private)
    }
}

pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut copies = Unique::new();
    let mut programs = Unique::new();
    let mut modules = Unique::new();
    let mut members = Members::new();
    let sources = inv
        .files
        .iter()
        .filter_map(|f| Some((f, f.legacy.as_deref()?)));
    for (f, refs) in sources.clone() {
        for (i, s) in f.symbols.iter().take(refs.parents.len()).enumerate() {
            match (f.language.as_str(), s.kind.as_str()) {
                ("COBOL", "copybook") => add(&mut copies, &s.qualified_name, f),
                ("COBOL", "program") => add(&mut programs, &s.name, s),
                ("COBOL", "section" | "paragraph") => {
                    let root = ancestors(refs, i).last().unwrap();
                    let scope = members.entry(&f.symbols[root].id).or_default();
                    add(scope, &s.name, s);
                    // A paragraph name can be ambiguous at program level
                    // while unique within its section (PERFORM p OF s).
                    if let Some(parent) = refs.parents[i].map(|j| &f.symbols[j]) {
                        if parent.kind == "section" {
                            add(scope, &format!("{}.{}", parent.name, s.name), s);
                        }
                    }
                }
                ("Fortran", "module" | "submodule") => {
                    let module = Module {
                        symbol: s,
                        refs,
                        owner: i,
                    };
                    if let Some(host) = refs.hosts.get(&i) {
                        // A descendant names its parent as ancestor:parent.
                        // Never expose a submodule as a standalone USE target.
                        let ancestor = host.split_once(':').map_or(host.as_str(), |(a, _)| a);
                        add(&mut modules, &format!("{ancestor}:{}", s.name), module);
                    } else {
                        add(&mut modules, &s.name, module);
                    }
                }
                ("Fortran", "subroutine" | "function" | "interface") => {
                    // A generic interface may have the same name as one
                    // of its specifics. Bind calls to the generic. Continue
                    // treating duplicate specifics as ambiguous.
                    // An unnamed interface declares external procedures
                    // in the containing scope. An abstract interface only
                    // describes a signature and cannot be called.
                    let parent = refs.parents[i].map(|j| &f.symbols[j]);
                    let container = match parent {
                        Some(p)
                            if p.kind == "interface"
                                && p.signature.trim().eq_ignore_ascii_case("interface") =>
                        {
                            &p.container_id
                        }
                        _ => &s.container_id,
                    };
                    let scope = members.entry(container).or_default();
                    let name = s.name.to_ascii_lowercase();
                    if s.kind == "interface" {
                        scope.insert(name, Some(s));
                    } else if !scope
                        .get(&name)
                        .is_some_and(|slot| slot.is_some_and(|v| v.kind == "interface"))
                    {
                        add(scope, &name, s);
                    }
                }
                _ => {}
            }
        }
    }
    for (f, refs) in sources {
        for (line, name) in &refs.copies {
            let key = name.to_ascii_lowercase();
            let file = copies
                .get(key.strip_suffix(".cpy").unwrap_or(&key))
                .copied()
                .flatten();
            emit(import(
                f,
                *line,
                name,
                file.map(|t| (t.id.as_str(), "file")),
            ));
        }
        for u in &refs.uses {
            let module = modules.get(&u.module).copied().flatten();
            emit(import(
                f,
                u.line,
                &u.module,
                module.map(|m| (m.symbol.id.as_str(), "symbol")),
            ));
        }
        for call in &refs.calls {
            let from = &f.symbols[call.owner];
            let target = match call.kind {
                "program" => programs.get(&call.name).copied().flatten(),
                "perform" => {
                    let root = ancestors(refs, call.owner).last().unwrap();
                    members
                        .get(f.symbols[root].id.as_str())
                        .and_then(|m| m.get(&call.name))
                        .copied()
                        .flatten()
                }
                _ => procedure(f, refs, call, &modules, &members),
            };
            let Some(to) = target else { continue };
            let (scope, resolution) = if from.file_path == to.file_path {
                ("file", "exact")
            } else if to.container_id.is_empty() {
                ("module", "package")
            } else {
                ("module", "import_resolved")
            };
            let reason = match call.kind {
                "program" => "COBOL literal CALL matched PROGRAM-ID",
                "perform" => "COBOL PERFORM matched a procedure in this program",
                _ => "Fortran procedure resolved by scope, USE binding or external name",
            };
            let mut edge = crate::edges::resolved_call(from, to, 0.95, reason, scope, resolution);
            edge.evidence.push(Evidence::new(
                "call_site",
                &f.path,
                call.line,
                call.line,
                &call.name,
            ));
            emit(edge);
        }
    }
}

fn ancestors(refs: &References, owner: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(Some(owner), |&i| refs.parents[i])
}

fn procedure<'a>(
    f: &File,
    refs: &References,
    call: &Call,
    modules: &Unique<Module<'a>>,
    members: &Members<'a>,
) -> Option<&'a Symbol> {
    let callable = |target: &&Symbol| target.kind == call.kind || target.kind == "interface";
    let external = |name: &str| members.get("")?.get(name).copied().flatten();
    // An occupied slot without a target blocks fallback just like an
    // ambiguous member. Apply this to both lexical and imported names.
    let binding = |refs: &References, owner, id: &str, name: &str| match refs
        .bindings
        .get(&owner)
        .and_then(|scope| scope.get(name))
    {
        Some(Binding::Array | Binding::Intrinsic | Binding::Dummy) => Some(None),
        Some(Binding::External) => Some(external(name)),
        None => members.get(id)?.get(name).copied(),
    };
    let mut lexical = ancestors(refs, call.owner).map(|i| (refs, i, f.symbols[i].id.as_str()));
    let mut scope = lexical.next()?;
    let mut hosts = HashSet::new();
    loop {
        let (refs, i, id) = scope;
        if let Some(local) = binding(refs, i, id, &call.name) {
            return local.filter(callable);
        }
        // Follow USE-associated public names through any number of modules.
        // Track (module, name) pairs so cycles and diamond imports terminate
        // without hiding distinct names for the same module.
        let mut pending = vec![(refs, i, call.name.as_str())];
        let mut visited = HashSet::new();
        let mut found: Option<&Symbol> = None;
        let mut explicit = false;
        while let Some((scope, owner, local)) = pending.pop() {
            for u in scope.uses.iter().filter(|u| u.owner == owner) {
                let name = match u.names.get(local) {
                    Some(remote) => {
                        explicit = true;
                        remote.as_str()
                    }
                    None if u.only || u.names.values().any(|n| n == local) => continue,
                    None => local,
                };
                let Some(module) = modules.get(&u.module) else {
                    continue;
                };
                let module = (*module)?;
                let id = module.symbol.id.as_str();
                if !module.exports(name) || !visited.insert((id, name)) {
                    continue;
                }
                if let Some(target) = binding(module.refs, module.owner, id, name) {
                    let target = target.filter(callable)?;
                    if found.is_some_and(|s| s.id != target.id) {
                        return None;
                    }
                    found = Some(target);
                } else {
                    pending.push((module.refs, module.owner, name));
                }
            }
        }
        if found.is_some() || explicit {
            return found;
        }
        if let Some(parent) = lexical.next() {
            scope = parent;
        } else if let Some(name) = refs.hosts.get(&i) {
            // Host association includes private names and the host's USE
            // bindings. Do not guess past ambiguous, missing or cyclic hosts.
            if !hosts.insert(name) {
                return None;
            }
            let host = (*modules.get(name)?)?;
            scope = (host.refs, host.owner, host.symbol.id.as_str());
        } else {
            break;
        }
    }
    external(&call.name).filter(callable)
}

fn import(f: &File, line: usize, name: &str, target: Option<(&str, &str)>) -> Relation {
    let (to_id, kind, resolution, scope) = match target {
        Some((id, kind)) => (id.to_owned(), kind, "import_resolved", "module"),
        None => (
            format!("external:import:{name}"),
            "external",
            "name_only",
            "external",
        ),
    };
    Relation {
        record_type: "relation",
        from_id: f.id.clone(),
        to_id,
        kind: "IMPORTS".into(),
        confidence: if target.is_some() { 1.0 } else { 0.8 },
        reason: if f.language == "COBOL" {
            "COBOL COPY statement"
        } else {
            "Fortran USE statement"
        }
        .into(),
        relation_scope: scope.into(),
        resolution: resolution.into(),
        target_kind: kind.into(),
        provenance: "EXTRACTED".into(),
        evidence: vec![Evidence::new("import", &f.path, line, line, name)],
        ..Default::default()
    }
}
