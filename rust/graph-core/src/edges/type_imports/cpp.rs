//! Select C++ declarations by their lexical owner and visible using
//! declarations. A constrained name never falls through to proximity.
use super::{structure, Choice, File, HashMap, HashSet, Symbol};
use crate::syntax::namespaces;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(in crate::edges) struct Files<'a> {
    by_path: HashMap<&'a str, Unit<'a>>,
    namespaces: HashSet<&'a str>,
    files: &'a [File],
    paths: Arc<structure::Index>,
}

struct Unit<'a> {
    file: &'a File,
    imports: OnceLock<Vec<(usize, namespaces::Using)>>,
}

impl<'a> Files<'a> {
    pub(super) fn insert(&mut self, file: &'a File) {
        self.namespaces.extend(
            file.symbols
                .iter()
                .filter(|s| s.kind == "namespace")
                .map(|s| s.qualified_name.as_str()),
        );
        self.by_path.insert(
            &file.path,
            Unit {
                file,
                imports: OnceLock::new(),
            },
        );
    }

    pub(in crate::edges) fn get(&self, path: &str) -> Option<&'a File> {
        self.by_path.get(path).map(|unit| unit.file)
    }

    pub(in crate::edges) fn set_paths(&mut self, files: &'a [File], paths: Arc<structure::Index>) {
        self.files = files;
        self.paths = paths;
    }

    fn header(&self, file: &File, include: &namespaces::Include) -> Option<&'a File> {
        let index = self.paths.import(&file.path, &include.path)?;
        self.files.get(index).filter(|f| f.language == "C++")
    }

    // Resolve the namespace itself before looking for a member. A nearer
    // namespace without that member must not open an outer namesake.
    fn opened(&self, using: &namespaces::Using) -> Option<&'a str> {
        if let Some(absolute) = using.path.strip_prefix('.') {
            return self.namespaces.get(absolute).copied();
        }
        let mut scope = using.owner.as_str();
        while !scope.is_empty() {
            let path = format!("{scope}.{}", using.path);
            if let Some(&target) = self.namespaces.get(path.as_str()) {
                return Some(target);
            }
            scope = parent(scope);
        }
        self.namespaces.get(using.path.as_str()).copied()
    }

    // Follow parsed includes once per translation unit. The first include
    // that reaches a header determines visibility in the consumer. Never
    // compare a byte offset in a header with a byte offset in its caller.
    pub(in crate::edges) fn imports(&self, file: &File) -> &[(usize, namespaces::Using)] {
        let Some(unit) = self.by_path.get(file.path.as_str()) else {
            return &[];
        };
        unit.imports.get_or_init(|| {
            let mut imports = Vec::new();
            let Some(sites) = namespaces::sites(file) else {
                return imports;
            };
            if sites.includes.is_empty() {
                return imports;
            }
            let mut seen = HashSet::from([file.path.as_str()]);
            let mut pending = Vec::new();
            for include in &sites.includes {
                pending.extend(self.header(file, include));
                while let Some(header) = pending.pop() {
                    if !seen.insert(header.path.as_str()) {
                        continue;
                    }
                    let Some(inner) = namespaces::sites(header) else {
                        continue;
                    };
                    imports.extend(
                        inner
                            .using
                            .iter()
                            .filter(|u| u.block_start.is_none())
                            .map(|u| (include.at, u.clone())),
                    );
                    pending.extend(inner.includes.iter().filter_map(|i| self.header(header, i)));
                }
            }
            imports
        })
    }
}

fn parent(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(owner, _)| owner)
}

fn encloses(outer: &str, inner: &str) -> bool {
    outer.is_empty()
        || outer == inner
        || inner
            .strip_prefix(outer)
            .is_some_and(|tail| tail.starts_with('.'))
}

// At a single lookup level, repeated paths to the same declaration are
// harmless. Distinct declarations leave the reference ambiguous.
fn combine<'a>(a: Choice<'a>, b: Choice<'a>) -> Choice<'a> {
    match (a, b) {
        (Choice::Bound(x), Choice::Bound(y)) if x.id == y.id => Choice::Bound(x),
        _ => Choice::Blocked,
    }
}

fn relative<'a>(
    mut scope: &str,
    path: &str,
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
    stop_before: Option<&str>,
) -> Option<Choice<'a>> {
    let absolute = path.starts_with('.');
    loop {
        if Some(scope) == stop_before {
            return None;
        }
        let qualified;
        let lookup = if absolute || scope.is_empty() {
            path.trim_start_matches('.')
        } else {
            qualified = format!("{scope}.{path}");
            &qualified
        };
        let mut found = candidates.clone().filter(|s| {
            s.qualified_name == lookup
                || s.cpp.as_ref().is_some_and(|m| {
                    (super::is_type(s) || s.kind == "function")
                        && m.owners.iter().any(|owner| {
                            super::super::full_c::path_matches(owner, &lookup.replace('.', "::"))
                        })
                })
        });
        if let Some(first) = found.next() {
            let Some(second) = found.next() else {
                return Some(Choice::Bound(first));
            };
            // A forward declaration and a definition can be in separate
            // files. Accept exactly one definition of the same class or
            // the implementation of the declared member.
            let all = [first, second].into_iter().chain(found);
            let mut defs = all.clone().filter(|s| !s.bodyless);
            let (Some(def), None) = (defs.next(), defs.next()) else {
                return Some(Choice::Blocked);
            };
            let same = all.filter(|s| s.bodyless).all(|decl| {
                matches!(decl.kind.as_str(), "class" | "struct")
                    && matches!(def.kind.as_str(), "class" | "struct")
                    && decl.qualified_name == def.qualified_name
                    || super::super::full_c::definition(decl, &[def]).is_some()
            });
            return Some(if same {
                Choice::Bound(def)
            } else {
                Choice::Blocked
            });
        }
        if absolute || scope.is_empty() {
            return None;
        }
        scope = parent(scope);
    }
}

// A class-local alias in an unnamespaced file has a short compound ID.
// Its lexical container supplies the rest of a path like Clock::duration.
pub(in crate::edges) fn alias_owner<'a>(
    file: &'a File,
    path: &str,
) -> Option<(&'a Symbol, &'a Symbol)> {
    let (prefix, leaf) = path.trim_start_matches('.').rsplit_once('.')?;
    let lines = &namespaces::sites(file)?.class_alias_lines;
    if lines.is_empty() {
        return None;
    }
    let mut owners = file
        .symbols
        .iter()
        .filter(|s| super::is_type(s) && s.qualified_name == prefix);
    let owner = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    let mut members = file.symbols.iter().filter(|s| {
        s.kind == "type"
            && s.name == leaf
            && s.container_id == owner.id
            && lines.binary_search(&s.start_line).is_ok()
    });
    let member = members.next()?;
    members.next().is_none().then_some((owner, member))
}

pub(in crate::edges) fn choose<'a>(
    files: &Files<'_>,
    file: &File,
    from: Option<&Symbol>,
    at: usize,
    spelling: &str,
    candidates: impl Iterator<Item = &'a Symbol> + Clone,
) -> Choice<'a> {
    use Choice::*;
    let Some(sites) = namespaces::sites(file) else {
        return Blocked;
    };
    let normalized;
    let name = if spelling.contains("::") {
        normalized = spelling.replace("::", ".");
        normalized.as_str()
    } else {
        spelling
    };
    // Outside a namespace block the public ID keeps the short name.
    // A qualified declarator still establishes the scope of its body.
    let definition;
    let scope = if let Some(s) = from.filter(|s| !s.qualified_name.is_empty()) {
        if let Some(meta) = s
            .cpp
            .as_ref()
            .filter(|m| !m.definition_name.is_empty() && !s.qualified_name.contains('.'))
        {
            definition = meta
                .definition_name
                .split("::")
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(".");
            parent(&definition)
        } else {
            parent(&s.qualified_name)
        }
    } else {
        // Initializers are credited to the file. The innermost namespace
        // covering the use, including a compact definition, owns lookup.
        file.symbols
            .iter()
            .filter(|s| {
                s.kind == "namespace" && (s.source_start_byte..s.source_end_byte).contains(&at)
            })
            .max_by_key(|s| s.qualified_name.len())
            .map_or("", |s| s.qualified_name.as_str())
    };
    let local = sites.using.iter().filter(|u| {
        u.span.contains(&at)
            || u.block_start.is_none() && at >= u.span.start && encloses(&u.owner, scope)
    });
    let imported = files
        .imports(file)
        .iter()
        .filter_map(|(start, u)| (*start <= at && encloses(&u.owner, scope)).then_some(u));
    let root = name.split_once('.').map_or(name, |(first, _)| first);
    let mut nearest = None;
    let mut best = (None, 0, false);
    for u in local.chain(imported).filter(|_| !root.is_empty()) {
        let (block, owner, choice) = if u.open {
            // A using-directive contributes names at the nearest namespace
            // enclosing both the directive and the nominated namespace.
            let Some(target) = files.opened(u) else {
                continue;
            };
            let mut owner = u.owner.as_str();
            while !encloses(owner, target) {
                owner = parent(owner);
            }
            let path = format!("{target}.{name}");
            let Some(choice) = relative("", &path, candidates.clone(), None) else {
                continue;
            };
            (None, owner, choice)
        } else {
            if u.path.rsplit('.').next() != Some(root) {
                continue;
            }
            let path = format!("{}{}", u.path, &name[root.len()..]);
            let choice = relative(&u.owner, &path, candidates.clone(), None).unwrap_or(Blocked);
            (u.block_start, u.owner.as_str(), choice)
        };
        // A block-local declaration wins over a namespace. Within a
        // namespace an explicit using names a particular declaration.
        let level = (block, owner.len(), !u.open);
        if level < best {
            continue;
        }
        let choice = match nearest {
            Some((_, previous)) if level == best => combine(previous, choice),
            _ => choice,
        };
        best = level;
        nearest = Some((owner, choice));
    }
    if let Some((owner, choice)) = nearest {
        let (block, _, explicit) = best;
        if block.is_some() {
            return choice;
        }
        if let Some(closer) = relative(scope, name, candidates.clone(), Some(owner)) {
            return closer;
        }
        if explicit {
            return choice;
        }
        // Include direct declarations at the same level, but never
        // continue up to a more distant namesake.
        let stop = (!owner.is_empty()).then(|| parent(owner));
        return match relative(owner, name, candidates, stop) {
            Some(direct) => combine(direct, choice),
            None => choice,
        };
    }
    if !name.contains('.') && !candidates.clone().any(|s| s.qualified_name.contains('.')) {
        return Unconstrained;
    }
    if let Some(local) = relative(scope, name, candidates.clone(), None) {
        return local;
    }
    if name.contains('.') {
        if let Some((_, alias)) = alias_owner(file, name) {
            if let Some(s) = candidates.clone().find(|s| s.id == alias.id) {
                return Bound(s);
            }
        }
    }
    Blocked
}
