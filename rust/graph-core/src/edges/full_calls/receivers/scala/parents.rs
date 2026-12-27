//! Resolve Scala parent names once, while building the shared hierarchy.
use super::*;

// Keep term and type namespaces separate even for companions with
// identical paths. The enclosing template is identified by file and offset.
type MemberKey<'a> = (&'a str, usize, &'a str, bool);

#[derive(Default)]
pub(in crate::edges::full_calls) struct Parents<'a> {
    templates: HashMap<(&'a str, usize), &'a Symbol>,
    members: HashMap<MemberKey<'a>, Option<&'a Symbol>>,
    objects: HashMap<&'a str, Option<&'a Symbol>>,
    resolved: HashMap<(&'a str, &'a str), Option<&'a Symbol>>,
    declarations: HashMap<&'a str, (&'a Declaration, &'a Imports)>,
    // A qualified name alone does not distinguish a declaration in the
    // current compilation unit from a namesake in another JVM file.
    names: HashMap<String, Vec<(&'a Symbol, bool)>>,
}

pub(super) fn qualified(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}.{name}")
    }
}

pub(super) fn scopes(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |s| {
        (!s.is_empty()).then(|| s.rsplit_once('.').map_or("", |(outer, _)| outer))
    })
}

// A root-qualified name never searches the current package or template.
fn imported<T>(scope: &str, path: &str, get: impl Fn(&str, &str) -> Option<T>) -> Option<T> {
    if let Some(absolute) = path.strip_prefix("_root_.") {
        return get("", absolute);
    }
    scopes(scope).find_map(|s| get(s, path))
}

// None means this scope has no matching import. A binding that cannot be
// resolved uniquely stops lookup instead of borrowing an outer namesake.
pub(super) fn import_target<'a>(
    imports: &Imports,
    scope: &str,
    at: usize,
    name: &str,
    block_local_only: bool,
    get: impl Fn(&str, &str) -> Option<Option<&'a Symbol>>,
) -> Option<Option<&'a Symbol>> {
    let root = name.split('.').next()?;
    let suffix = &name[root.len()..];
    let visible = |key: &str| {
        imports
            .get(&qualified(scope, key))
            .into_iter()
            .flatten()
            .filter(|i| !block_local_only || i.block_local)
            .filter(|i| i.visible.contains(&at) && !i.excluded.iter().any(|x| x == root))
    };
    let explicit = visible(root);
    if let Some(end) = explicit.clone().map(|i| i.visible.end).min() {
        let mut nearest = explicit.filter(|i| i.visible.end == end);
        let first = &nearest.next()?.target;
        if nearest.any(|other| other.target != *first) {
            return Some(None);
        }
        return Some(imported(scope, &format!("{first}{suffix}"), get).flatten());
    }
    let mut wildcard = None;
    for prefix in visible("*") {
        if let Some(found) = imported(scope, &qualified(&prefix.target, name), &get) {
            let Some(candidate) = found else {
                return Some(None);
            };
            if wildcard.is_some_and(|s: &Symbol| s.id != candidate.id) {
                return Some(None);
            }
            wildcard = Some(candidate);
        }
    }
    wildcard.map(Some)
}

impl<'a> Parents<'a> {
    pub(in crate::edges::full_calls) fn new(
        inv: &'a Inventory,
        imports: &type_imports::Index<'_>,
    ) -> Self {
        let mut result = Self::default();
        if !inv.files.iter().any(|file| file.language == "Scala") {
            return result;
        }
        let mut pending = Vec::new();
        let mut nested = Vec::new();
        for file in inv.files.iter().filter(|file| jvm(&file.language)) {
            for symbol in file.symbols.iter().filter(|s| is_type(s)) {
                let (name, packaged) = if file.language == "Scala" {
                    let Some(facts) = file.facts.as_ref().and_then(|f| f.scala.as_ref()) else {
                        continue;
                    };
                    let Some(decl) = facts.types.get(&symbol.source_start_byte) else {
                        continue;
                    };
                    result
                        .declarations
                        .insert(&symbol.id, (decl, &facts.imports));
                    result.templates.insert((&file.path, decl.start), symbol);
                    let bases = decl
                        .parents
                        .iter()
                        .flatten()
                        .map(|p| (symbol, p.name.as_str()));
                    if let Some(outer) = decl.enclosing {
                        nested.extend(bases);
                        result
                            .members
                            .entry((&file.path, outer, &symbol.name, decl.singleton))
                            .and_modify(|s| *s = None)
                            .or_insert(Some(symbol));
                    } else {
                        pending.extend(bases);
                        if decl.singleton {
                            result
                                .objects
                                .entry(&decl.path)
                                .and_modify(|s| *s = None)
                                .or_insert(Some(symbol));
                        }
                    }
                    if decl.singleton {
                        continue;
                    }
                    (decl.path.as_str(), decl.in_package)
                } else {
                    let Some(path) = imports.type_path(&symbol.id) else {
                        continue;
                    };
                    (
                        path,
                        !imports
                            .namespace(&file.path, symbol.source_start_byte)
                            .is_empty(),
                    )
                };
                result
                    .names
                    .entry(name.to_owned())
                    .or_default()
                    .push((symbol, packaged));
            }
        }
        // Bind ordinary bases first so a nested lookup usually walks a
        // complete hierarchy, even with files in reverse dependency order.
        for (from, name) in pending.into_iter().chain(nested) {
            result.bind(from, name);
        }
        result
    }

    pub(in crate::edges::full_calls) fn bases(&self, from: &Symbol) -> Vec<(String, Option<bool>)> {
        let Some((decl, _)) = self.declarations.get(from.id.as_str()) else {
            return Vec::new();
        };
        decl.parents
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                Some((
                    p.as_ref()?.name.clone(),
                    Some(i == 0 || from.kind == "trait"),
                ))
            })
            .collect()
    }

    // Distinguish an absent key (continue outward) from ambiguity (stop).
    fn get(&self, key: &str, file: &str, packaged: bool) -> Option<Option<&'a Symbol>> {
        // Even a nested type in the empty package is inaccessible from
        // a named package, whether or not the name has a qualifier.
        let mut visible = self
            .names
            .get(key)?
            .iter()
            .filter(|(_, named)| !packaged || *named)
            .map(|(s, _)| *s);
        let mut here = visible.clone().filter(|s| s.file_path == file);
        if let Some(first) = here.next() {
            return Some(here.next().is_none().then_some(first));
        }
        let first = visible.next()?;
        Some(visible.next().is_none().then_some(first))
    }

    pub(in crate::edges::full_calls) fn resolve(
        &self,
        from: &Symbol,
        name: &str,
    ) -> Option<&'a Symbol> {
        self.resolved
            .get(&(from.id.as_str(), name))
            .copied()
            .flatten()
    }

    // A nested parent can depend on a base declared later or in another
    // file. Resolve that spelling in its own declaration's context first.
    // An in-progress entry blocks cycles without recursing on the Rust stack.
    fn bind(&mut self, from: &'a Symbol, name: &'a str) {
        if self.resolved.contains_key(&(from.id.as_str(), name)) {
            return;
        }
        let mut todo = vec![(from, name)];
        while let Some((source, spelling)) = todo.pop() {
            let key = (source.id.as_str(), spelling);
            self.resolved.insert(key, None);
            let search = Search {
                index: self,
                caller: &self.declarations[source.id.as_str()].0.path,
                needed: Default::default(),
            };
            let target = search.lookup(source, spelling);
            if let Some(next) = search.needed.get() {
                todo.push((source, spelling));
                todo.push(next);
            } else {
                self.resolved.insert(key, target);
            }
        }
    }
}

struct Search<'p, 'a> {
    index: &'p Parents<'a>,
    caller: &'a str,
    needed: std::cell::Cell<Option<(&'a Symbol, &'a str)>>,
}

impl<'a> Search<'_, 'a> {
    fn visible(&self, candidate: &Symbol) -> bool {
        let Some((decl, _)) = self.index.declarations.get(candidate.id.as_str()) else {
            return true;
        };
        let Some(qualifier) = decl.private_to.as_deref() else {
            return true;
        };
        let Some((scope, _)) = decl.path.rsplit_once('.') else {
            return true;
        };
        self.caller
            .strip_prefix(scope)
            .is_some_and(|s| s.starts_with('.'))
            || visible_from(qualifier, scope, self.caller)
    }

    // A member declared in a template hides inherited members. Across
    // branches require one declaration, even when a diamond repeats it.
    fn member(&self, owner: &'a Symbol, name: &str, object: bool) -> Option<Option<&'a Symbol>> {
        let local = |ty: &Symbol| {
            let key = (ty.file_path.as_str(), ty.source_start_byte, name, object);
            self.index
                .members
                .get(&key)
                .copied()
                .filter(|s| s.is_none_or(|s| self.visible(s)))
        };
        if let Some(found) = local(owner) {
            return Some(found);
        }
        let (decl, _) = self.index.declarations.get(owner.id.as_str())?;
        if decl.parents.is_empty() {
            return None;
        }
        enum Step<'a> {
            Visit(&'a Symbol, bool),
            Finish(&'a str, bool),
        }
        let mut todo = vec![Step::Visit(owner, false)];
        let mut active = HashSet::new();
        let mut done = HashSet::new();
        let mut found = None;
        while let Some(step) = todo.pop() {
            let (ty, mut hidden) = match step {
                Step::Visit(ty, hidden) => (ty, hidden),
                Step::Finish(id, hidden) => {
                    active.remove(id);
                    done.insert((id, hidden));
                    continue;
                }
            };
            let id = ty.id.as_str();
            if done.contains(&(id, hidden)) {
                continue;
            }
            if !active.insert(id) {
                return Some(None);
            }
            todo.push(Step::Finish(id, hidden));
            // Follow hidden ancestors only to reject cyclic inheritance.
            if let Some(candidate) = local(ty).filter(|_| !hidden) {
                let Some(candidate) = candidate else {
                    return Some(None);
                };
                if found.is_some_and(|s: &Symbol| s.id != candidate.id) {
                    return Some(None);
                }
                found = Some(candidate);
                hidden = true;
            }
            let Some((decl, _)) = self.index.declarations.get(id) else {
                continue;
            };
            for parent in &decl.parents {
                let target = if let Some(parent) = parent {
                    let Some(&target) = self.index.resolved.get(&(id, parent.name.as_str())) else {
                        self.needed.set(Some((ty, &parent.name)));
                        return Some(None);
                    };
                    target
                } else {
                    None
                };
                if let Some(base) = target {
                    todo.push(Step::Visit(base, hidden));
                } else if !hidden {
                    return Some(None);
                }
            }
        }
        found.map(Some)
    }

    // Once a stable qualifier is bound, a missing child must not fall
    // through to a different object with the same simple name.
    fn member_path(&self, mut owner: &'a Symbol, mut path: &str) -> Option<Option<&'a Symbol>> {
        let mut qualified = false;
        while let Some((part, suffix)) = path.split_once('.') {
            match self.member(owner, part, true) {
                Some(Some(child)) => owner = child,
                None if !qualified => return None,
                _ => return Some(None),
            }
            path = suffix;
            qualified = true;
        }
        self.member(owner, path, false)
            .or_else(|| qualified.then_some(None))
    }

    fn lookup(&self, from: &'a Symbol, name: &str) -> Option<&'a Symbol> {
        let &(decl, imports) = self.index.declarations.get(from.id.as_str())?;
        let mut outer = decl.enclosing;
        let mut templates = Vec::new();
        while let Some(start) = outer {
            let &owner = self
                .index
                .templates
                .get(&(from.file_path.as_str(), start))?;
            let enclosing = self.index.declarations[owner.id.as_str()].0;
            templates.push((enclosing.path.as_str(), owner));
            outer = enclosing.enclosing;
        }
        if let Some((qualifier, suffix)) = name
            .split_once(".this.")
            .or_else(|| name.strip_prefix("this.").map(|s| ("", s)))
        {
            let (_, owner) = templates
                .iter()
                .find(|(_, ty)| qualifier.is_empty() || ty.name == qualifier)?;
            return self.member_path(owner, suffix).flatten();
        }
        // Walk imports in the scope where they were written. A stable
        // object prefix selects its members, never its companion class's.
        let get = |scope: &str, path: &str| {
            if let Some((_, owner)) = templates.iter().find(|(key, _)| *key == scope) {
                return self.member_path(owner, path);
            }
            let key = qualified(scope, path);
            for (i, _) in key.match_indices('.').filter(|(i, _)| *i > scope.len()) {
                if let Some(&object) = self.index.objects.get(&key[..i]) {
                    let Some(object) = object.filter(|s| self.visible(s)) else {
                        return Some(None);
                    };
                    if decl.in_package && !self.index.declarations[object.id.as_str()].0.in_package
                    {
                        return None;
                    }
                    return Some(self.member_path(object, &key[i + 1..]).flatten());
                }
            }
            self.index
                .get(&key, &from.file_path, decl.in_package)
                .map(|s| s.filter(|s| self.visible(s)))
        };
        if let Some(absolute) = name.strip_prefix("_root_.") {
            return get("", absolute).flatten();
        }
        for (depth, scope) in scopes(&decl.path).skip(1).enumerate() {
            let local = get(scope, name);
            // A member or a declaration in this compilation unit hides
            // the import. A same-package sibling has lower precedence.
            if local.is_some()
                && (depth < templates.len()
                    || local
                        .flatten()
                        .is_some_and(|s| s.file_path == from.file_path))
            {
                return local.flatten();
            }
            if let Some(target) = import_target(imports, scope, decl.start, name, false, get) {
                return target;
            }
            if let Some(found) = local {
                return found;
            }
        }
        None
    }
}
