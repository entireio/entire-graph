use super::*;

// Keep collisions ambiguous. An unrelated same-named program, module or
// copybook must never win simply because its file sorts first.
type Unique<'a, T> = HashMap<String, Option<&'a T>>;
fn add<'a, T>(map: &mut Unique<'a, T>, name: &str, target: &'a T) {
    map.entry(name.to_ascii_lowercase())
        .and_modify(|v| *v = None)
        .or_insert(Some(target));
}
type Members<'a> = HashMap<&'a str, Unique<'a, Symbol>>;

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
                    add(members.entry(&f.symbols[root].id).or_default(), &s.name, s);
                }
                ("Fortran", "module") => add(&mut modules, &s.name, s),
                ("Fortran", "subroutine" | "function" | "interface") => {
                    add(members.entry(&s.container_id).or_default(), &s.name, s);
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
                module.map(|s| (s.id.as_str(), "symbol")),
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
    modules: &Unique<'a, Symbol>,
    members: &Members<'a>,
) -> Option<&'a Symbol> {
    let callable = |target: &&Symbol| target.kind == call.kind || target.kind == "interface";
    for i in ancestors(refs, call.owner) {
        if refs.arrays.contains(&(i, call.name.clone())) {
            return None;
        }
        if let Some(local) = members
            .get(f.symbols[i].id.as_str())
            .and_then(|m| m.get(&call.name))
        {
            return local.filter(callable);
        }
        let mut found: Option<&Symbol> = None;
        for u in refs.uses.iter().filter(|u| u.owner == i) {
            let name = match u.names.get(&call.name) {
                Some(remote) => remote,
                None if u.only || u.names.values().any(|n| n == &call.name) => continue,
                None => &call.name,
            };
            let member = modules
                .get(&u.module)
                .copied()
                .flatten()
                .and_then(|m| members.get(m.id.as_str()))
                .and_then(|m| m.get(name));
            if let Some(target) = member {
                let target = target.filter(callable)?;
                if found.is_some_and(|s| s.id != target.id) {
                    return None;
                }
                found = Some(target);
            } else if u.names.contains_key(&call.name) {
                return None;
            }
        }
        if found.is_some() {
            return found;
        }
    }
    members.get("")?.get(&call.name)?.filter(callable)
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
