//! Select C++ declarations by their lexical owner and visible using
//! declarations. A constrained name never falls through to proximity.
use super::{directory, modules, Choice, File, HashMap, HashSet, Symbol};
use crate::syntax::namespaces;
use std::sync::OnceLock;

#[derive(Default)]
pub(in crate::edges) struct Files<'a> {
    by_path: HashMap<&'a str, Unit<'a>>,
}

struct Unit<'a> {
    file: &'a File,
    imports: OnceLock<Vec<(usize, namespaces::Using)>>,
}

impl<'a> Files<'a> {
    pub(super) fn insert(&mut self, file: &'a File) {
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

    fn header(&self, file: &File, include: &namespaces::Include) -> Option<&'a File> {
        let spec = &include.path;
        if include.quoted {
            let near = modules::clean(directory(&file.path), spec);
            if let Some(local) = self.get(&near) {
                return Some(local);
            }
            if spec.starts_with("./") || spec.starts_with("../") {
                return None;
            }
        }
        self.get(&modules::clean("", spec))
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
    let encloses = |u: &namespaces::Using| {
        u.owner.is_empty()
            || scope == u.owner
            || scope
                .strip_prefix(&u.owner)
                .is_some_and(|rest| rest.starts_with('.'))
    };
    let local = sites.using.iter().filter(|u| {
        u.span.contains(&at) || u.block_start.is_none() && at >= u.span.start && encloses(u)
    });
    let imported = files
        .imports(file)
        .iter()
        .filter_map(|(start, u)| (*start <= at && encloses(u)).then_some(u));
    let visible = local.chain(imported);
    // A nested declaration hides outer imports. Bind a relative path in
    // the declaring namespace, even when the use is in a nested scope.
    let root = name.split_once('.').map_or(name, |(first, _)| first);
    let explicit = visible
        .clone()
        .filter(|u| !u.open && u.path.rsplit('.').next() == Some(root));
    // The closest block wins. For namespace-level directives prefer
    // the longest enclosing path, including all its reopened blocks.
    let level = |u: &namespaces::Using| (u.block_start, u.owner.len());
    if let Some(start) = explicit.clone().map(level).max() {
        let mut selected: Option<&Symbol> = None;
        for u in explicit.filter(|u| level(u) == start) {
            // Before reaching an enclosing import, look for a declaration
            // in a nearer namespace or class.
            if u.block_start.is_none() && scope != u.owner {
                if let Some(local) = relative(scope, name, candidates.clone(), Some(&u.owner)) {
                    return local;
                }
            }
            let path = format!("{}{}", u.path, &name[root.len()..]);
            let Some(Bound(s)) = relative(&u.owner, &path, candidates.clone(), None) else {
                return Blocked;
            };
            if selected
                .replace(s)
                .is_some_and(|previous| previous.id != s.id)
            {
                return Blocked;
            }
        }
        return selected.map_or(Blocked, Bound);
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
        if name.starts_with('.') {
            return Blocked;
        }
    }
    let mut selected: Option<&Symbol> = None;
    for u in visible.filter(|u| u.open) {
        let path = format!("{}.{name}", u.path);
        match relative(&u.owner, &path, candidates.clone(), None) {
            Some(Bound(s)) if selected.is_none_or(|other| other.id == s.id) => selected = Some(s),
            Some(_) => return Blocked,
            None => {}
        }
    }
    selected.map_or(Blocked, Bound)
}
