//! Select C++ declarations by their lexical owner and visible using
//! declarations. A constrained name never falls through to proximity.
use super::{Choice, File, Symbol};
use crate::syntax::namespaces;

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
                    super::is_type(s)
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
                decl.kind == "class"
                    && def.kind == "class"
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
    let scope = if let Some(s) = from.filter(|s| !s.qualified_name.is_empty()) {
        parent(&s.qualified_name)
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
    let visible = sites.using.iter().filter(|u| {
        u.span.contains(&at)
            || u.block_start.is_none()
                && at >= u.span.start
                && (scope == u.owner
                    || scope
                        .strip_prefix(&u.owner)
                        .is_some_and(|rest| rest.starts_with('.')))
    });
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
