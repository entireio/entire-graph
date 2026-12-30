//! References to Java, C# and Rust functions used as values. A use becomes
//! an edge only when its name means exactly one function of the repository;
//! an overloaded, inherited, external or undecided name gives none.
use super::*;
use crate::syntax::member_values::{self, Target, Use};

/// The innermost function or method around each offset, for offsets asked
/// in ascending order.
struct Owners<'a> {
    rest: std::iter::Peekable<std::vec::IntoIter<&'a Symbol>>,
    active: Vec<&'a Symbol>,
}

impl<'a> Owners<'a> {
    fn new(file: &'a File) -> Self {
        let mut all: Vec<_> = file
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .collect();
        all.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        Self {
            rest: all.into_iter().peekable(),
            active: Vec::new(),
        }
    }

    fn at(&mut self, at: usize) -> Option<&'a Symbol> {
        while let Some(next) = self.rest.next_if(|s| s.source_start_byte <= at) {
            self.active.push(next);
        }
        while self.active.last().is_some_and(|s| s.source_end_byte <= at) {
            self.active.pop();
        }
        self.active.last().copied()
    }
}

/// The functions and methods of the repository by container and name.
pub(super) type ByContainer<'a> = HashMap<(&'a str, &'a str), Vec<&'a Symbol>>;

pub(super) fn by_container<'a>(global: &ByName<'a>) -> ByContainer<'a> {
    let mut found = ByContainer::new();
    for s in global.values().flatten().copied() {
        if callable(s) && !s.container_id.is_empty() {
            let key = (s.container_id.as_str(), s.name.as_str());
            found.entry(key).or_default().push(s);
        }
    }
    found
}

/// What a lookup needs to know of the whole file, read once.
struct Whole<'a> {
    members: &'a ByContainer<'a>,
    /// The container of each symbol of the file.
    outer: HashMap<&'a str, &'a str>,
    /// The names a Rust file declares in some scope, None when its scopes
    /// could not be read, and whether it has an inline module.
    declared: Option<HashSet<String>>,
    modules: bool,
}

impl<'a> Whole<'a> {
    /// The containers around `owner`, innermost first.
    fn around(&self, owner: Option<&'a Symbol>) -> HashSet<&'a str> {
        let mut found = HashSet::new();
        let mut container = owner.map_or("", |s| s.container_id.as_str());
        while !container.is_empty() && found.insert(container) {
            container = self.outer.get(container).copied().unwrap_or_default();
        }
        found
    }
}

impl<'a> Whole<'a> {
    /// The one method of that name the types declare themselves.
    fn method(&self, types: &[&Symbol], name: &str) -> Option<&'a Symbol> {
        only(
            types
                .iter()
                .filter_map(|t| self.members.get(&(t.id.as_str(), name)))
                .flatten()
                .copied(),
        )
    }
}

/// How an edge's target was found: its scope, resolution and confidence.
type Found<'a> = (&'a Symbol, (&'static str, &'static str, f64));

const FILE: (&str, &str, f64) = ("file", "exact", 1.0);
const PACKAGE: (&str, &str, f64) = ("module", "package", 0.8);
const IMPORT: (&str, &str, f64) = ("module", "import_resolved", 0.86);

fn callable(s: &Symbol) -> bool {
    matches!(s.kind.as_str(), "function" | "method")
}

fn only<T>(mut found: impl Iterator<Item = T>) -> Option<T> {
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn place(own: bool, other: (&'static str, &'static str, f64)) -> (&'static str, &'static str, f64) {
    if own {
        FILE
    } else {
        other
    }
}

impl<'c> Calls<'c> {
    pub(super) fn member_values(
        &self,
        source: &str,
        members: &dyn Fn() -> &'c ByContainer<'c>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let language = self.source.language.as_str();
        let here = |name: &str| {
            let own = self.file.get(name);
            own.is_some_and(|all| all.iter().any(|s| callable(s)))
        };
        // What the lookups below ask first of a name and of what it is read
        // from.
        let known = |from: Option<&str>, name: &str| match from {
            None => here(name) || language == "Rust" && self.bindings.contains_key(name),
            Some("this") => here(name),
            Some(from) => {
                let module =
                    language == "Rust" && (from == "Self" || !from.starts_with(char::is_uppercase));
                (module || self.types(from).next().is_some() || self.bindings.contains_key(from))
                    && self.global.get(name).is_some_and(|all| {
                        all.iter().any(|s| callable(s) && s.language == language)
                    })
            }
        };
        if !member_values::supported(language) || !member_values::possible(language, source, known)
        {
            return;
        }
        let uses = match member_values::read(self.source, source, self.scope_timeout) {
            Ok(uses) => uses,
            Err(mut d) => {
                d.effect_on_semantic_completeness =
                    "relation-phase scope parse failed; functions this file uses as values may be missing".into();
                self.scope_failures
                    .borrow_mut()
                    .entry(self.source.path.clone())
                    .or_insert(d);
                return;
            }
        };
        let lexical = (language == "Rust"
            && uses.iter().any(|u| matches!(u.target, Target::Path(..))))
        .then(|| self.lexical(&self.source.path))
        .flatten();
        let whole = Whole {
            members: members(),
            outer: self
                .source
                .symbols
                .iter()
                .map(|s| (s.id.as_str(), s.container_id.as_str()))
                .collect(),
            declared: lexical
                .as_ref()
                .map(|scopes| scopes.names().map(str::to_owned).collect()),
            modules: lexical.as_ref().is_none_or(|scopes| scopes.has_modules()),
        };
        let mut owners = Owners::new(self.source);
        // One lookup per spelling and owner, however often it is used.
        let mut cache: HashMap<(&str, &str, &str), Option<Found<'c>>> = HashMap::new();
        for site in &uses {
            let owner = owners.at(site.at);
            let from = owner.map_or(self.source.id.as_str(), |s| s.id.as_str());
            let found = match &site.target {
                Target::Declared(at) => self.declared_value(&site.name, *at),
                Target::Imported => *cache
                    .entry((from, "", site.name.as_str()))
                    .or_insert_with(|| self.rust_import(&site.name)),
                Target::Path(path, start) => *cache
                    .entry((from, path.as_str(), site.name.as_str()))
                    .or_insert_with(|| match language {
                        "Java" => self.java_path(&whole, owner, path, &site.name),
                        "C#" => self.csharp_path(&whole, owner, path, *start, &site.name),
                        _ => self.rust_path(&whole, owner, path, *start, &site.name),
                    }),
            };
            if let Some((to, found)) = found {
                self.member_value(site, from, to, found, emit);
            }
        }
    }

    fn member_value(
        &self,
        site: &Use,
        from: &str,
        to: &Symbol,
        (scope, resolution, confidence): (&str, &str, f64),
        emit: &mut dyn FnMut(Relation),
    ) {
        let path = &self.source.path;
        let line = self.line_starts.partition_point(|&start| start <= site.at);
        let kind = match self.source.language.as_str() {
            "Java" => "java_value_reference",
            "C#" => "csharp_value_reference",
            _ => "rust_value_reference",
        };
        let edge = Relation {
            record_type: "relation",
            provenance: "EXTRACTED".into(),
            from_id: from.to_owned(),
            to_id: to.id.clone(),
            kind: "X-ENTIRE:REFERENCES".into(),
            confidence,
            reason: format!("{} function used as a value", self.source.language),
            relation_scope: scope.into(),
            resolution: resolution.into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::new(kind, path, line, line, &site.name)],
            ..Default::default()
        };
        if let Some(sites) = self.sites {
            sites.token(&edge, &site.name, site.at);
        }
        emit(edge);
    }

    /// The function or method of this file whose name is written at `at`.
    fn declared_value(&self, name: &str, at: usize) -> Option<Found<'c>> {
        let to = self
            .file_functions(name)
            .filter(|s| s.source_start_byte <= at && at < s.source_end_byte)
            .max_by_key(|s| s.source_start_byte)?;
        Some((to, FILE))
    }

    fn file_functions(&self, name: &str) -> impl Iterator<Item = &'c Symbol> + '_ {
        self.global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| callable(s) && s.file_path == self.source.path.as_str())
    }

    fn types<'n>(&'n self, name: &str) -> impl Iterator<Item = &'c Symbol> + Clone + 'n {
        self.global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| is_type(s) && s.language == self.source.language)
    }

    fn full_name(&self, s: &Symbol) -> String {
        let package = self
            .type_imports
            .namespace(&s.file_path, s.source_start_byte);
        if package.is_empty() {
            s.qualified_name.clone()
        } else {
            format!("{package}.{}", s.qualified_name)
        }
    }

    /// `Type::method`, where the type is declared in this file, imported by
    /// name, or declared in the same package.
    fn java_path(
        &self,
        whole: &Whole<'c>,
        owner: Option<&Symbol>,
        path: &str,
        name: &str,
    ) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        let (head, rest) = path
            .split_once('.')
            .map_or((path, None), |(h, r)| (h, Some(r)));
        let encloses = whole.around(owner);
        let in_file: Vec<_> = self.types(head).filter(|s| s.file_path == own).collect();
        let mut imports = self
            .type_imports
            .specs(own)
            .filter(|spec| spec.rsplit_once('.').is_some_and(|(_, last)| last == head));
        let first = if !in_file.is_empty() {
            // A nested type is in scope only inside its own container.
            let ty = only(in_file.into_iter())?;
            (ty.container_id.is_empty() || encloses.contains(ty.container_id.as_str()))
                .then_some(ty)?
        } else if let Some(class) = imports.next() {
            // Two imports of one name do not compile.
            if imports.any(|other| other != class) {
                return None;
            }
            only(self.types(head).filter(|s| self.full_name(s) == *class))?
        } else {
            let package = self.type_imports.namespace(own, 0);
            let mut found = self
                .types(head)
                .filter(|s| s.container_id.is_empty())
                .filter(|s| self.type_imports.namespace(&s.file_path, 0) == package);
            match (found.next(), found.next()) {
                (Some(ty), None) => ty,
                (Some(_), Some(_)) => return None,
                // `import package.*;` opens another package of the repository.
                _ if rest.is_none() => only(self.types(head).filter(|s| {
                    let package = self.type_imports.namespace(&s.file_path, 0);
                    s.container_id.is_empty()
                        && self
                            .type_imports
                            .specs(own)
                            .any(|spec| spec.strip_suffix(".*") == Some(package))
                }))?,
                // A path from the package down.
                _ => {
                    let last = path.rsplit('.').next()?;
                    let ty = only(self.types(last).filter(|s| self.full_name(s) == path))?;
                    let to = whole.method(&[ty], name)?;
                    return Some((to, place(to.file_path == own, IMPORT)));
                }
            }
        };
        let ty = match rest {
            None => first,
            Some(rest) => {
                let last = rest.rsplit('.').next()?;
                let full = format!("{}.{rest}", first.qualified_name);
                only(
                    self.types(last)
                        .filter(|s| s.file_path == first.file_path && s.qualified_name == full),
                )?
            }
        };
        let to = whole.method(&[ty], name)?;
        let other = if directory(&to.file_path) == directory(own) {
            PACKAGE
        } else {
            IMPORT
        };
        Some((to, place(to.file_path == own, other)))
    }

    /// `Type.Method`, a static method of one type visible at the use.
    fn csharp_path(
        &self,
        whole: &Whole<'c>,
        owner: Option<&Symbol>,
        path: &str,
        at: usize,
        name: &str,
    ) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        // A property or field of the caller's class can have a type's name.
        let from = owner?;
        // No member or nested type may take the name of the type around it.
        let own_type = || {
            self.types(path)
                .any(|s| s.file_path == own && s.id == from.container_id.as_str())
        };
        if path.contains(['.', ':'])
            || !own_type()
                && (self.csharp_scope_declares(from, path)
                    || self
                        .type_imports
                        .csharp_alias(self.source, at, path)
                        .is_some())
        {
            return None;
        }
        let here = self.type_imports.namespace(own, at);
        let opened: HashSet<&str> = self.type_imports.csharp_opened(own, at).collect();
        let encloses = whole.around(Some(from));
        let visible: Vec<_> = self
            .types(path)
            .filter(|s| {
                if !s.container_id.is_empty() {
                    return encloses.contains(s.container_id.as_str());
                }
                let space = self
                    .type_imports
                    .namespace(&s.file_path, s.source_start_byte);
                space.is_empty()
                    || opened.contains(space)
                    || here
                        .strip_prefix(space)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
            .collect();
        // The parts of a partial type share one path.
        let first = self.type_imports.type_path(&visible.first()?.id)?;
        if visible
            .iter()
            .any(|s| self.type_imports.type_path(&s.id) != Some(first))
        {
            return None;
        }
        let to = whole.method(&visible, name)?;
        to.signature
            .split_whitespace()
            .any(|word| word == "static")
            .then(|| (to, place(to.file_path == own, IMPORT)))
    }

    /// A Rust function a `use` at the top of the file names.
    fn rust_import(&self, name: &str) -> Option<Found<'c>> {
        let bound = self.bindings.get(name).filter(|b| b.raw.len() == 1)?;
        let member = bound.member.as_deref().unwrap_or(name);
        let own = self.source.path.as_str();
        let to = only(self.global.get(member)?.iter().copied().filter(|s| {
            s.kind == "function"
                && s.language == "Rust"
                && !s.local
                && bound.matches(own, &s.file_path)
        }))?;
        (to.container_id.is_empty()
            && to.file_path != own
            && self.rust_module_depth(&to.file_path, to.source_start_byte) == 0)
            .then_some((to, IMPORT))
    }

    /// `Self::method`, a method of a type this file declares, or a path the
    /// resolution of path calls follows to one function.
    fn rust_path(
        &self,
        whole: &Whole<'c>,
        owner: Option<&Symbol>,
        path: &str,
        at: usize,
        name: &str,
    ) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        if path == "Self" {
            let container = owner?.container_id.as_str();
            let to = whole
                .members
                .get(&(container, name))
                .and_then(|all| only(all.iter().copied().filter(|s| s.kind == "method")))?;
            return Some((to, place(to.file_path == own, IMPORT)));
        }
        if !path.contains("::") && path.starts_with(char::is_uppercase) {
            let hides = whole.declared.as_ref().is_none_or(|d| d.contains(path));
            if hides && self.rust_scope_declares(own, path, at) {
                return None;
            }
            let in_file: Vec<_> = self.types(path).filter(|s| s.file_path == own).collect();
            if !in_file.is_empty() {
                let ty = only(in_file.into_iter())?;
                if whole.modules
                    && self.rust_module_depth(own, ty.source_start_byte)
                        != self.rust_module_depth(own, at)
                {
                    return None;
                }
                let to = whole.method(&[ty], name)?;
                return Some((to, place(to.file_path == own, IMPORT)));
            }
        }
        // The call resolver leaves out a function that calls itself, which
        // no path to another module can name.
        let mut found: Vec<String> = Vec::new();
        self.rust_paths(owner?, &format!("{path}::{name}("), at, &mut |r| {
            if !found.contains(&r.to_id) {
                found.push(r.to_id);
            }
        });
        let [id] = found.as_slice() else {
            return None;
        };
        let to = only(
            self.global
                .get(name)?
                .iter()
                .copied()
                .filter(|s| callable(s) && s.id == *id),
        )?;
        Some((to, place(to.file_path == own, IMPORT)))
    }
}
