//! Resolve Scala parent names once, while building the shared hierarchy.
use super::*;

// Keep term and type namespaces separate even for companions with
// identical paths. The enclosing template is identified by file and offset.
type MemberKey<'a> = (&'a str, usize, &'a str, bool);

#[derive(Default)]
pub(in crate::edges) struct Parents<'a> {
    indexed: bool,
    templates: HashMap<(&'a str, usize), &'a Symbol>,
    members: HashMap<MemberKey<'a>, Option<Binding<'a>>>,
    locals: HashMap<MemberKey<'a>, Vec<&'a Symbol>>,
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

// A known qualifier can have only private declarations of the requested
// name. It contributes no wildcard candidate, but must not be retried as
// an unrelated qualifier in an outer scope.
pub(super) enum ImportMatch<T> {
    Inaccessible,
    Binding(Option<T>),
}

// None means this scope has no matching import. A binding that cannot be
// resolved uniquely stops lookup instead of borrowing an outer namesake.
pub(super) fn import_target<'a, T: Copy>(
    imports: &Imports,
    scope: &str,
    at: usize,
    name: &str,
    block_local_only: bool,
    get: impl Fn(&str, &str) -> Option<ImportMatch<T>>,
    key: impl Fn(T) -> &'a str,
) -> Option<ImportMatch<T>> {
    use ImportMatch::{Binding, Inaccessible};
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
            return Some(Binding(None));
        }
        // An explicit import reserves its name even if the target is private.
        return Some(match imported(scope, &format!("{first}{suffix}"), get) {
            Some(Binding(target)) => Binding(target),
            Some(Inaccessible) | None => Binding(None),
        });
    }
    let mut wildcard = None;
    for prefix in visible("*") {
        match imported(scope, &qualified(&prefix.target, name), &get) {
            None => continue,
            Some(Inaccessible) => {
                wildcard.get_or_insert(Inaccessible);
            }
            Some(Binding(None)) => return Some(Binding(None)),
            Some(Binding(Some(candidate))) => {
                if let Some(Binding(Some(prior))) = wildcard {
                    if key(prior) != key(candidate) {
                        return Some(Binding(None));
                    }
                }
                wildcard = Some(Binding(Some(candidate)));
            }
        }
    }
    wildcard
}

#[derive(Clone, Copy)]
enum Binding<'a> {
    Symbol(&'a Symbol),
    // A type member or an enclosing formal binds a name without
    // identifying a concrete class. Keep its declaring template.
    Member(&'a str, &'a str),
    Builtin(&'static str),
}

impl<'a> Binding<'a> {
    fn key(self) -> &'a str {
        match self {
            Self::Symbol(s) => &s.id,
            Self::Member(owner, _) => owner,
            Self::Builtin(name) => name,
        }
    }

    fn builtin(name: &str) -> Option<Self> {
        if matches!(name, "java.lang.String" | "scala.Predef.String") {
            return Some(Self::Builtin("String"));
        }
        let simple = name.strip_prefix("scala.").unwrap_or(name);
        [
            "String", "Boolean", "Char", "Byte", "Short", "Int", "Long", "Float", "Double", "Any",
            "Unit", "Array",
        ]
        .into_iter()
        .find(|ty| *ty == simple)
        .map(Self::Builtin)
    }
}

impl<'a> Parents<'a> {
    pub(in crate::edges) fn new(inv: &'a Inventory, imports: &type_imports::Index<'_>) -> Self {
        let mut result = Self {
            indexed: true,
            ..Self::default()
        };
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
                    for name in decl.type_members.keys() {
                        // A type member hides outer names without declaring
                        // a class or trait of its own.
                        result.members.insert(
                            (&file.path, decl.start, name, false),
                            Some(Binding::Member(&symbol.id, name)),
                        );
                    }
                    let bases = decl
                        .parents
                        .iter()
                        .flatten()
                        .map(|p| (symbol, p.name.as_str()));
                    if let Some(outer) = decl.enclosing {
                        nested.extend(bases);
                        if decl.local_scope.is_some() {
                            result
                                .locals
                                .entry((&file.path, outer, &symbol.name, decl.singleton))
                                .or_default()
                                .push(symbol);
                            continue;
                        }
                        result
                            .members
                            .entry((&file.path, outer, &symbol.name, decl.singleton))
                            .and_modify(|s| *s = None)
                            .or_insert(Some(Binding::Symbol(symbol)));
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
                    // Descendants of a local object are reached through that
                    // object, never by looking up a file-wide qualified name.
                    if decl.singleton || facts.in_block(decl) {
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

    pub(super) fn local_object(
        &self,
        scope: &Symbol,
        path: &str,
        at: usize,
        caller: &'a str,
    ) -> Option<Option<&'a str>> {
        let search = Search {
            index: self,
            caller,
            needed: Default::default(),
        };
        search
            .local(scope, path, at, true)
            .map(|binding| match binding {
                Some(Binding::Symbol(s)) => Some(s.id.as_str()),
                _ => None,
            })
    }

    pub(in crate::edges::full_calls) fn is_object(&self, ty: &Symbol) -> bool {
        self.declarations
            .get(ty.id.as_str())
            .is_some_and(|(decl, _)| decl.singleton)
    }

    // Reuse the declaration's lexical scope, including import visibility
    // and access, before any method on a namesake can affect selection.
    pub(in crate::edges) fn choose<'s>(
        &self,
        file: &File,
        from: &Symbol,
        name: &str,
        mut candidates: impl Iterator<Item = &'s Symbol> + Clone,
    ) -> type_imports::Choice<'s> {
        use type_imports::Choice::*;
        // A singleton like Utils in Utils.helper() is a term. Leave
        // qualified object calls to the existing Scala dispatch pass.
        if candidates.clone().all(|s| self.is_object(s)) {
            return Unconstrained;
        }
        let ty = match self.type_at(file, from, name, None) {
            Bound(ty) => ty,
            Blocked => return Blocked,
            Unconstrained => return Unconstrained,
        };
        let Some(target) = candidates.clone().find(|s| s.id == ty.id) else {
            return Blocked;
        };
        // A single matching candidate cannot lose to a namesake. Keep
        // the ordinary evidence for an already unambiguous reference.
        if !name.contains('.') && candidates.nth(1).is_none() {
            Unconstrained
        } else {
            Bound(target)
        }
    }

    // A local's type is fixed where it is written. Neither the start
    // of the enclosing method nor a later call sees the same imports.
    pub(in crate::edges) fn type_at(
        &self,
        file: &File,
        from: &Symbol,
        name: &str,
        at: Option<usize>,
    ) -> type_imports::Choice<'a> {
        self.binding_at(file, from, name, at, false)
    }

    // In Product.make(), Product names a term. Its companion class is
    // eligible in a type annotation, never as the object at this site.
    pub(in crate::edges::full_calls) fn object_at(
        &self,
        file: &File,
        from: &Symbol,
        name: &str,
        at: usize,
    ) -> type_imports::Choice<'a> {
        self.binding_at(file, from, name, Some(at), true)
    }

    fn binding_at(
        &self,
        file: &File,
        from: &Symbol,
        name: &str,
        at: Option<usize>,
        object: bool,
    ) -> type_imports::Choice<'a> {
        use type_imports::Choice::*;
        // Fast extraction retains package facts but does not build this
        // index. Leave the direct scanner's constructor lookup available.
        if !self.indexed {
            return Unconstrained;
        }
        let (caller, top_level) = if let Some((decl, _)) =
            self.declarations.get(from.container_id.as_str())
        {
            (decl.path.as_str(), None)
        } else if from.container_id.is_empty() {
            let Some(facts) = file.facts.as_ref().and_then(|f| f.scala.as_ref()) else {
                return Unconstrained;
            };
            let package = if from.kind == "function" {
                let Some(package) = facts.function_packages.get(&from.source_start_byte) else {
                    return Unconstrained;
                };
                package.as_str()
            } else if from.id.is_empty() {
                let (Exclusions::ScalaCalls(sites), Some(at)) = (&file.call_exclusions, at) else {
                    return Unconstrained;
                };
                sites.script_package(at)
            } else {
                return Unconstrained;
            };
            (package, Some(&facts.imports))
        } else {
            return Unconstrained;
        };
        let search = Search {
            index: self,
            caller,
            needed: Default::default(),
        };
        let Some(Some(Binding::Symbol(ty))) = search.lookup_at(from, name, at, top_level, object)
        else {
            return Blocked;
        };
        Bound(ty)
    }

    pub(super) fn parameter_type(
        &self,
        source: &Symbol,
        name: &'a str,
        call_at: Option<usize>,
    ) -> TypePart<'a> {
        let owner = if source.kind == "method" {
            source.container_id.as_str()
        } else {
            source.id.as_str()
        };
        let Some((&id, (decl, _))) = self.declarations.get_key_value(owner) else {
            return TypePart::Unknown(name);
        };
        if decl.formals.iter().any(|formal| formal == name) {
            return TypePart::Member(id, name);
        }
        let search = Search {
            index: self,
            caller: &decl.path,
            needed: Default::default(),
        };
        // Only absence permits fallback to a default import. A conflicting
        // import or a type member without a unique definition stops lookup.
        let binding = search
            .lookup(source, name, call_at)
            .or_else(|| Binding::builtin(name).map(Some));
        match binding {
            Some(Some(Binding::Builtin(simple))) => TypePart::Builtin(simple),
            Some(Some(Binding::Symbol(s))) if s.language == "Scala" => TypePart::Declared(&s.id),
            Some(Some(Binding::Member(owner, member))) => TypePart::Member(owner, member),
            Some(None) => TypePart::Ambiguous,
            _ => TypePart::Unknown(name),
        }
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
            let target = match search.lookup(source, spelling, None) {
                Some(Some(Binding::Symbol(s))) => Some(s),
                _ => None,
            };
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
    caller: &'p str,
    needed: std::cell::Cell<Option<(&'a Symbol, &'a str)>>,
}

impl<'a> Search<'_, 'a> {
    fn visible(&self, candidate: &Symbol) -> bool {
        let Some((decl, _)) = self.index.declarations.get(candidate.id.as_str()) else {
            return true;
        };
        let Some(access) = &decl.private_to else {
            return true;
        };
        let Some((scope, _)) = decl.path.rsplit_once('.') else {
            return true;
        };
        self.caller
            .strip_prefix(scope)
            .is_some_and(|s| s.starts_with('.'))
            || matches!(access, PrivateScope::Qualified(q) if visible_from(q, scope, self.caller))
    }

    // A member declared in a template hides inherited members. Across
    // branches require one declaration, even when a diamond repeats it.
    fn member(&self, owner: &'a Symbol, name: &str, object: bool) -> Option<Option<Binding<'a>>> {
        let local = |ty: &Symbol| {
            let key = (ty.file_path.as_str(), ty.source_start_byte, name, object);
            self.index
                .members
                .get(&key)
                .copied()
                .filter(|s| !matches!(s, Some(Binding::Symbol(s)) if !self.visible(s)))
        };
        let (decl, _) = self.index.declarations.get(owner.id.as_str())?;
        if !object {
            if let Some(formal) = decl.formals.iter().find(|formal| *formal == name) {
                return Some(Some(Binding::Member(&owner.id, formal)));
            }
        }
        if let Some(found) = local(owner) {
            return Some(found);
        }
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
        let mut incomplete = false;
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
                if found.is_some_and(|s: Binding| s.key() != candidate.key()) {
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
                    incomplete = true;
                }
            }
        }
        // A missing base prevents selecting a concrete parent or object.
        // A type member still names an opaque type. Its binding cannot
        // prove a conversion, but a unique method can accept it.
        found.map(|member| (!incomplete || matches!(member, Binding::Member(..))).then_some(member))
    }

    // Once a stable qualifier is bound, a missing child must not fall
    // through to a different object with the same simple name.
    fn member_path(
        &self,
        mut owner: &'a Symbol,
        mut path: &str,
        object: bool,
    ) -> Option<Option<Binding<'a>>> {
        let mut qualified = false;
        while let Some((part, suffix)) = path.split_once('.') {
            match self.member(owner, part, true) {
                Some(Some(Binding::Symbol(child))) => owner = child,
                None if !qualified => return None,
                _ => return Some(None),
            }
            path = suffix;
            qualified = true;
        }
        self.member(owner, path, object)
            .or_else(|| qualified.then_some(None))
    }

    // Only the first segment can be local. A qualifier must be a
    // stable object, whereas a simple parent name selects a type.
    fn local(
        &self,
        owner: &Symbol,
        path: &str,
        at: usize,
        object: bool,
    ) -> Option<Option<Binding<'a>>> {
        let (name, suffix) = path
            .split_once('.')
            .map_or((path, None), |(n, rest)| (n, Some(rest)));
        let key = (
            owner.file_path.as_str(),
            owner.source_start_byte,
            name,
            object || suffix.is_some(),
        );
        let visible = self.index.locals.get(&key)?.iter().filter_map(|&s| {
            let range = self.index.declarations[s.id.as_str()]
                .0
                .local_scope
                .as_ref()?;
            range.contains(&at).then_some((range.len(), s))
        });
        let nearest = visible.clone().map(|(len, _)| len).min()?;
        let mut matches = visible.filter(|(len, _)| *len == nearest);
        let (_, first) = matches.next()?;
        if matches.next().is_some() {
            return Some(None);
        }
        match suffix {
            Some(rest) => Some(self.member_path(first, rest, object).flatten()),
            None => Some(Some(Binding::Symbol(first))),
        }
    }

    fn lookup(
        &self,
        from: &Symbol,
        name: &str,
        call_at: Option<usize>,
    ) -> Option<Option<Binding<'a>>> {
        self.lookup_at(from, name, call_at, None, false)
    }

    fn lookup_at(
        &self,
        from: &Symbol,
        name: &str,
        call_at: Option<usize>,
        top_level: Option<&Imports>,
        term: bool,
    ) -> Option<Option<Binding<'a>>> {
        // A parent clause begins outside its template. A parameter
        // type can also see members and imports inside the template.
        let method = from.kind == "method";
        let inside = method || call_at.is_some() || top_level.is_some();
        let at = call_at.unwrap_or(from.source_start_byte);
        let (path, packaged, imports, mut outer) = if let Some(imports) = top_level {
            (self.caller, !self.caller.is_empty(), imports, None)
        } else {
            let id = if method {
                from.container_id.as_str()
            } else {
                from.id.as_str()
            };
            let &(decl, imports) = self.index.declarations.get(id)?;
            let outer = if inside {
                Some(decl.start)
            } else {
                decl.enclosing
            };
            (decl.path.as_str(), decl.in_package, imports, outer)
        };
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
            return Some(self.member_path(owner, suffix, term).flatten());
        }
        // Walk imports in the scope where they were written. A stable
        // object prefix selects its members, never its companion class's.
        let declared = |scope: &str, path: &str| {
            if let Some((_, owner)) = templates.iter().find(|(key, _)| *key == scope) {
                return self
                    .local(owner, path, at, term)
                    .or_else(|| self.member_path(owner, path, term));
            }
            let key = qualified(scope, path);
            for (i, _) in key.match_indices('.').filter(|(i, _)| *i > scope.len()) {
                if let Some(&object) = self.index.objects.get(&key[..i]) {
                    let Some(object) = object.filter(|s| self.visible(s)) else {
                        return Some(None);
                    };
                    if packaged && !self.index.declarations[object.id.as_str()].0.in_package {
                        return None;
                    }
                    return Some(self.member_path(object, &key[i + 1..], term).flatten());
                }
            }
            if term {
                let object = self
                    .index
                    .objects
                    .get(key.as_str())?
                    .filter(|s| self.visible(s));
                if packaged
                    && object.is_some_and(|s| !self.index.declarations[s.id.as_str()].0.in_package)
                {
                    return None;
                }
                return Some(object.map(Binding::Symbol));
            }
            self.index
                .get(&key, &from.file_path, packaged)
                .map(|s| s.filter(|s| self.visible(s)).map(Binding::Symbol))
        };
        let get = |scope: &str, path: &str| {
            declared(scope, path).or_else(|| {
                if !term && scope.is_empty() && path.contains('.') {
                    Binding::builtin(path).map(Some)
                } else {
                    None
                }
            })
        };
        if let Some(absolute) = name.strip_prefix("_root_.") {
            return get("", absolute);
        }
        for (depth, scope) in scopes(path).skip(usize::from(!inside)).enumerate() {
            let local = get(scope, name);
            // A member or a declaration in this compilation unit hides
            // the import. A same-package sibling has lower precedence.
            if local.is_some()
                && (depth < templates.len()
                    || matches!(local, Some(Some(Binding::Symbol(s))) if s.file_path == from.file_path))
            {
                return local;
            }
            if let Some(ImportMatch::Binding(target)) = import_target(
                imports,
                scope,
                at,
                name,
                false,
                |scope, path| get(scope, path).map(ImportMatch::Binding),
                Binding::key,
            ) {
                return Some(target);
            }
            if local.is_some() {
                return local;
            }
        }
        None
    }
}
