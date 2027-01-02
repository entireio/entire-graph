//! Full-profile Java method references resolved against the file and repository.
use super::*;
use crate::syntax::reference_sites::{self, Target, Use};

/// The innermost symbol of a kind around each offset, for offsets asked in
/// ascending order.
struct Owners<'a> {
    rest: std::iter::Peekable<std::vec::IntoIter<&'a Symbol>>,
    active: Vec<&'a Symbol>,
}

impl<'a> Owners<'a> {
    fn new(file: &'a File, kind: impl Fn(&Symbol) -> bool) -> Self {
        let mut all: Vec<_> = file.symbols.iter().filter(|s| kind(s)).collect();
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

/// What the repository declares, read once for every file's lookups.
pub(super) struct Declared<'a> {
    /// The functions and methods by container and name.
    members: HashMap<(&'a str, &'a str), Vec<&'a Symbol>>,
    owners: HashMap<&'a str, &'a Symbol>,
    types: HashMap<&'a str, Vec<&'a Symbol>>,
    /// The names more than one of those paths ends in.
    shared: HashSet<&'a str>,
    shadows_object: bool,
    /// The bases of each type, with None for one the repository does not
    /// declare or that could not be settled.
    bases: HashMap<&'a str, Vec<Option<&'a Symbol>>>,

    facts: std::cell::RefCell<HashMap<String, Option<std::rc::Rc<reference_sites::Members>>>>,
}
impl<'a> Declared<'a> {
    pub(super) fn new(
        global: &ByName<'a>,
        type_imports: &'a type_imports::Index<'a>,
        hierarchy: Option<&full_calls::Index<'a>>,
    ) -> Self {
        let mut found = Self {
            members: HashMap::new(),
            owners: HashMap::new(),
            types: HashMap::new(),
            shared: HashSet::new(),
            shadows_object: false,
            bases: hierarchy.map(|h| h.declared_bases()).unwrap_or_default(),

            facts: Default::default(),
        };
        for s in global
            .values()
            .flatten()
            .copied()
            .filter(|s| s.language == "Java")
        {
            if callable(s) && !s.container_id.is_empty() {
                let key = (s.container_id.as_str(), s.name.as_str());
                found.members.entry(key).or_default().push(s);
            } else if is_type(s) {
                found.owners.insert(&s.id, s);
                if let Some(path) = type_imports.type_path(&s.id) {
                    found.types.entry(path).or_default().push(s);
                }
            }
        }
        let mut names = HashSet::new();
        for path in found.types.keys() {
            let name = path.rsplit('.').next().unwrap_or(path);
            found.shadows_object |= name == "Object" && *path != "java.lang.Object";
            if !names.insert(name) {
                found.shared.insert(name);
            }
        }
        found
    }

    fn types_at(&self, path: &str) -> impl Iterator<Item = &'a Symbol> + '_ {
        self.types.get(path).into_iter().flatten().copied()
    }

    fn facts(
        &self,
        calls: &Calls,
        symbol: &Symbol,
    ) -> Option<std::rc::Rc<reference_sites::Members>> {
        let mut all = self.facts.borrow_mut();
        all.entry(symbol.file_path.to_string())
            .or_insert_with(|| {
                let file = if symbol.file_path == calls.source.path {
                    calls.source
                } else {
                    calls.modules.file(&symbol.file_path)?
                };
                let source = std::str::from_utf8(&file.content).ok()?;
                reference_sites::members(file, source, calls.scope_timeout)
                    .map(std::rc::Rc::new)
                    .map_err(|d| {
                        calls
                            .scope_failures
                            .borrow_mut()
                            .entry(file.path.clone())
                            .or_insert(d);
                    })
                    .ok()
            })
            .clone()
    }

    // Resolve explicit imports in the declaring file, including when
    // neither imported type has a declaration in the repository.
    fn imports(&self, calls: &Calls, ty: &Symbol) -> HashMap<String, String> {
        let mut names: HashMap<_, _> = calls
            .type_imports
            .specs(&ty.file_path)
            .filter_map(|path| {
                let (_, name) = path.rsplit_once('.')?;
                (name != "*").then(|| (name.to_owned(), path.to_owned()))
            })
            .collect();
        if !self.shadows_object {
            names
                .entry("Object".to_owned())
                .or_insert_with(|| "java.lang.Object".to_owned());
        }
        names
    }

    // Method variables shadow class variables. Compare their bounds and
    // parameter uses by position, so renaming a variable changes nothing.
    fn signature(
        &self,
        facts: &reference_sites::Members,
        method: &Symbol,
        bindings: &HashMap<String, String>,
    ) -> Option<Signature> {
        let at = method.source_start_byte;
        let mut local;
        let bindings = if let Some(names) = facts.type_parameters.get(&at) {
            local = bindings.clone();
            for (i, name) in names.iter().enumerate() {
                local.insert(name.clone(), format!("#{i}"));
            }
            &local
        } else {
            bindings
        };
        let generics = match facts.method_generics.get(&at) {
            Some(params) => substitute(params, bindings)?,
            None => String::new(),
        };
        let parameters: Vec<_> = facts
            .parameters
            .get(&at)?
            .iter()
            .map(|ty| substitute(ty, bindings))
            .collect::<Option<_>>()?;
        // Only the root of each type path depends on the declaring scope.
        // Outer.Arg can name two different types, while p.Outer.Arg is
        // unaffected by another package's Outer or an unrelated Arg.
        let ambiguous = parameters
            .iter()
            .chain([&generics])
            .any(|ty| type_paths(ty).any(|path| self.shared.contains(type_root(path))));
        Some(Signature {
            generics: generics.split_whitespace().collect(),
            parameters,
            ambiguous,
        })
    }

    // Map the type variables along this inheritance path before comparing
    // parameter types. Raw or incomplete generic information is ambiguous.
    fn inherited(&self, calls: &Calls, ty: &Symbol, name: &str) -> Option<Vec<Signature>> {
        let wildcards = |file: &Symbol| {
            calls
                .type_imports
                .specs(&file.file_path)
                .filter(|path| path.ends_with(".*"))
                .collect::<HashSet<_>>()
        };
        let opened = wildcards(ty);
        let package = calls.type_imports.namespace(&ty.file_path, 0);
        let mut pending = vec![(ty, self.imports(calls, ty), true)];
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        while let Some((child, bindings, same_package)) = pending.pop() {
            if !seen.insert(child.id.as_str()) {
                continue;
            }
            if seen.len() > 64 {
                return None;
            }
            for base in self
                .bases
                .get(child.id.as_str())
                .into_iter()
                .flatten()
                .flatten()
            {
                // A package-private method stops being inherited at the first
                // package boundary, even if a later subclass returns to it.
                let same_package =
                    same_package && package == calls.type_imports.namespace(&base.file_path, 0);
                let parent = self.facts(calls, base)?;
                let mut actual = self.imports(calls, base);
                if let Some(params) = parent.type_parameters.get(&base.source_start_byte) {
                    let declared = self.facts(calls, child)?;
                    let args = declared
                        .arguments
                        .get(&(child.source_start_byte, base.name.to_string()))?;
                    if params.len() != args.len() {
                        return None;
                    }
                    for (param, arg) in params.iter().zip(args) {
                        actual.insert(param.clone(), substitute(arg, &bindings)?);
                    }
                }
                for method in self
                    .members
                    .get(&(base.id.as_str(), name))
                    .into_iter()
                    .flatten()
                {
                    let access = parent.access.get(&method.source_start_byte)?;
                    if !access.inherited(base.kind == "interface", same_package) {
                        continue;
                    }
                    let shape = parent.parameters.get(&method.source_start_byte)?;
                    // A simple name can denote different external types
                    // under different on-demand imports.
                    if wildcards(base) != opened
                        && shape.iter().any(|arg| {
                            type_paths(arg).any(|s| {
                                !actual.contains_key(type_root(s))
                                    && !matches!(
                                        s,
                                        "java.lang.Object"
                                            | "boolean"
                                            | "byte"
                                            | "char"
                                            | "short"
                                            | "int"
                                            | "long"
                                            | "float"
                                            | "double"
                                    )
                            })
                        })
                    {
                        return None;
                    }
                    result.push(self.signature(&parent, method, &actual)?);
                }
                pending.push((base, actual, same_package));
            }
        }
        Some(result)
    }

    // None means an overload, false means an unknown external base.
    fn sole(&self, calls: &Calls, to: &Symbol) -> Option<bool> {
        let owner = to.container_id.as_str();
        let mut known = true;
        let mut seen = HashSet::new();
        let mut pending = vec![owner];
        let mut inherited = false;
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if seen.len() > 64 {
                return None;
            }
            inherited |= id != owner && self.members.contains_key(&(id, to.name.as_str()));
            for base in self.bases.get(id).into_iter().flatten() {
                match base {
                    Some(base) => pending.push(&base.id),
                    None => known = false,
                }
            }
        }
        // Object is normally outside the inventory. Its final methods
        // cannot be overridden. A same-name declaration is an overload.
        let implicit = match to.name.as_str() {
            "getClass" | "notify" | "notifyAll" | "wait" => return None,
            "equals" | "hashCode" | "toString" | "clone" | "finalize" => true,
            _ => false,
        };
        if !inherited && !implicit {
            return Some(known);
        }
        let own = self.facts(calls, to)?;
        let shape = self.signature(&own, to, &self.imports(calls, to))?;
        if implicit {
            let replaces = if to.name == "equals" {
                matches!(shape.parameters.as_slice(), [arg] if arg == "java.lang.Object")
            } else {
                shape.parameters.is_empty()
            };
            if !replaces {
                return None;
            }
        }
        if !inherited {
            return Some(known);
        }
        let inherited = self.inherited(calls, self.owners.get(owner)?, &to.name)?;
        // An override annotation can refer to another ancestor (including
        // Object). Every inherited candidate must match after substitution.
        if !inherited.is_empty()
            && (shape.ambiguous || inherited.iter().any(|other| *other != shape))
        {
            return None;
        }
        Some(known)
    }
}

#[derive(PartialEq)]
struct Signature {
    generics: String,
    parameters: Vec<String>,
    ambiguous: bool,
}

fn type_paths(ty: &str) -> impl Iterator<Item = &str> {
    ty.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
        .filter(|path| !path.is_empty())
}

fn type_root(path: &str) -> &str {
    path.split_once('.').map_or(path, |(root, _)| root)
}

// Types come from parsed parameter nodes. Substitute whole identifiers
// only, preserving array dimensions and nested type arguments.
fn substitute(ty: &str, bindings: &HashMap<String, String>) -> Option<String> {
    // Repeated type variables can double the expanded size at each base.
    const MAX_BYTES: usize = 16384;
    let mut out = String::new();
    let mut start = 0;
    for (i, ch) in ty.char_indices().chain(std::iter::once((ty.len(), ' '))) {
        if ch.is_alphanumeric() || matches!(ch, '_' | '$') {
            continue;
        }
        let word = &ty[start..i];
        let replacement = if ty[..start].ends_with('.') {
            word
        } else {
            bindings.get(word).map_or(word, String::as_str)
        };
        if replacement.len() > MAX_BYTES.saturating_sub(out.len()) {
            return None;
        }
        out.push_str(replacement);
        if i < ty.len() {
            out.push(ch);
        }
        start = i + ch.len_utf8();
    }
    Some(out)
}

/// What a lookup needs to know of the whole file, read once.
struct Whole<'a> {
    repo: &'a Declared<'a>,
    statics: Vec<java_header::StaticImport>,
    /// The container of each symbol of the file.
    outer: HashMap<&'a str, &'a str>,
}

impl<'a> Whole<'a> {
    /// Visit lexical owners from the innermost type outwards.
    fn around(&self, container: &'a str) -> impl Iterator<Item = &'a str> + '_ {
        let mut seen = HashSet::new();
        std::iter::successors(Some(container), |id| self.outer.get(id).copied())
            .take_while(move |id| !id.is_empty() && seen.insert(*id))
    }

    /// The one method of that name the types declare themselves.
    fn method(&self, types: &[&Symbol], name: &str) -> Option<&'a Symbol> {
        only(
            types
                .iter()
                .filter_map(|t| self.repo.members.get(&(t.id.as_str(), name)))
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
    pub(super) fn method_values(
        &self,
        source: &str,
        declared: &dyn Fn() -> &'c Declared<'c>,
        emit: &mut dyn FnMut(Relation),
    ) {
        if !source.contains("::") {
            return;
        }
        let uses = match reference_sites::read(self.source, source, self.scope_timeout) {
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

        if uses.is_empty() {
            return;
        }
        let whole = Whole {
            repo: declared(),
            statics: java_header::java_class_header(source).static_imports,
            outer: self
                .source
                .symbols
                .iter()
                .map(|s| (s.id.as_str(), s.container_id.as_str()))
                .collect(),
        };
        // The functions of the file by name, in source order.
        let functions = std::cell::OnceCell::new();
        let mut owners = Owners::new(self.source, callable);
        let mut containers = Owners::new(self.source, is_type);
        // One lookup per spelling and place it is read from, however often
        // it is used.
        let mut cache: HashMap<(&str, &str, &str), Option<Found<'c>>> = HashMap::new();
        for site in &uses {
            let owner = owners.at(site.at);
            let ty = containers.at(site.at);
            let from = owner.map_or(self.source.id.as_str(), |s| s.id.as_str());
            let container = match owner.map_or("", |s| s.container_id.as_str()) {
                "" => ty.map_or("", |s| s.id.as_str()),
                own => own,
            };
            let name = site.name.as_str();

            let found = match &site.target {
                Target::Declared(at) => self
                    .declared_value(functions.get_or_init(|| self.functions()), name, *at)
                    .and_then(|f| self.settled(&whole, f)),
                Target::Path(path) => *cache.entry((container, path, name)).or_insert_with(|| {
                    self.java_path(&whole, container, path, name)
                        .and_then(|f| self.settled(&whole, f))
                }),
            };
            if let Some((to, found)) = found {
                self.member_value(site, from, to, found, emit);
            }
        }
    }
    fn settled(&self, whole: &Whole<'c>, found: Found<'c>) -> Option<Found<'c>> {
        let (to, (scope, resolution, confidence)) = found;
        let known = whole.repo.sole(self, to)?;
        let confidence = match confidence {
            sure if known => sure,
            sure if sure < IMPORT.2 => 0.7,
            _ => 0.75,
        };
        Some((to, (scope, resolution, confidence)))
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
        let kind = "java_value_reference";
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
    fn declared_value(
        &self,
        functions: &HashMap<&str, Vec<&'c Symbol>>,
        name: &str,
        at: usize,
    ) -> Option<Found<'c>> {
        let named = functions.get(name)?;
        let before = named.partition_point(|s| s.source_start_byte <= at);
        let to = named[..before]
            .iter()
            .rev()
            .find(|s| at < s.source_end_byte)?;
        Some((to, FILE))
    }

    fn functions(&self) -> HashMap<&'c str, Vec<&'c Symbol>> {
        let mut found: HashMap<_, Vec<_>> = HashMap::new();
        for s in self.source.symbols.iter().filter(|s| callable(s)) {
            found.entry(s.name.as_str()).or_default().push(s);
        }
        for named in found.values_mut() {
            named.sort_by_key(|s| s.source_start_byte);
        }
        found
    }

    /// The symbols of this file with that name.
    fn in_file(&self, name: &str) -> impl Iterator<Item = &'c Symbol> + '_ {
        self.file
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| s.file_path == self.source.path.as_str())
    }

    /// Java: whether a base of a type around the use declares a type or a
    /// field `name`, which is in scope before an import and the package.
    fn inherits_name(&self, whole: &Whole<'c>, container: &'c str, name: &str) -> bool {
        let mut pending: Vec<_> = whole.around(container).collect();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.len() > 64 {
                return true;
            }
            let bases = whole.repo.bases.get(id).into_iter().flatten();
            for base in bases {
                let Some(base) = base else { return true };
                if !seen.insert(base.id.as_str()) {
                    continue;
                }
                let path = self.type_imports.type_path(&base.id).unwrap_or_default();
                if whole
                    .repo
                    .types_at(&format!("{path}.{name}"))
                    .next()
                    .is_some()
                {
                    return true;
                }
                if whole
                    .repo
                    .facts(self, base)
                    .as_ref()
                    .and_then(|m| m.fields.get(&base.source_start_byte))
                    .is_none_or(|fields| fields.contains(name))
                {
                    return true;
                }
                pending.push(&base.id);
            }
        }
        false
    }

    /// `Type::method`, where the type is declared in this file, imported by
    /// name, or declared in the same package.
    fn java_path(
        &self,
        whole: &Whole<'c>,
        container: &'c str,
        path: &str,
        name: &str,
    ) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        let head = path.split('.').next()?;
        // A member type hides more distant member types and top-level
        // declarations. Require uniqueness only in the nearest scope.
        let scope = whole
            .around(container)
            .find(|id| {
                self.in_file(head)
                    .any(|s| is_type(s) && s.container_id == *id)
            })
            .unwrap_or_default();
        let mut in_file = self
            .in_file(head)
            .filter(|s| is_type(s) && s.container_id == scope)
            .peekable();
        if self.inherits_name(whole, container, head) {
            return None;
        }
        // A static import can introduce a field before a package type.
        for import in &whole.statics {
            if import.member.as_deref().is_some_and(|m| m != head) {
                continue;
            }
            let owner = only(whole.repo.types_at(&import.class))?;
            if self.field_or_inherited(whole, owner, head) {
                return None;
            }
        }
        let package = self.type_imports.namespace(own, 0);
        let inside = |p: &str| {
            if p.is_empty() {
                head.to_owned()
            } else {
                format!("{p}.{head}")
            }
        };
        let mut imports = self
            .type_imports
            .specs(own)
            .filter(|s| s.rsplit_once('.').is_some_and(|(_, leaf)| leaf == head));
        let mut parts = path.split('.');
        parts.next();
        let mut ty = if in_file.peek().is_some() {
            only(in_file)?
        } else if let Some(class) = imports.next() {
            if imports.any(|other| other != class) {
                return None;
            }
            only(whole.repo.types_at(class))?
        } else {
            let local = inside(package);
            let mut peers = whole
                .repo
                .types_at(&local)
                .filter(|s| s.container_id.is_empty())
                .peekable();
            if peers.peek().is_some() {
                only(peers)?
            } else {
                let mut seen = HashSet::new();
                let mut opened = self
                    .type_imports
                    .specs(own)
                    .filter_map(|s| s.strip_suffix(".*"))
                    .filter(|p| seen.insert(*p))
                    .flat_map(|p| whole.repo.types_at(&inside(p)))
                    .peekable();
                if opened.peek().is_some() {
                    only(opened)?
                } else {
                    // Consume package segments until the first visible type.
                    let mut prefix = head.to_owned();
                    loop {
                        prefix.push('.');
                        prefix.push_str(parts.next()?);
                        let mut types = whole.repo.types_at(&prefix).peekable();
                        if types.peek().is_some() {
                            break only(types)?;
                        }
                    }
                }
            }
        };
        for part in parts {
            if self.field_or_inherited(whole, ty, part) {
                return None;
            }
            let full = format!("{}.{part}", self.type_imports.type_path(&ty.id)?);
            ty = only(
                whole
                    .repo
                    .types_at(&full)
                    .filter(|nested| nested.container_id == ty.id),
            )?;
        }
        let to = whole.method(&[ty], name)?;
        let same = package == self.type_imports.namespace(&to.file_path, 0)
            && directory(&to.file_path) == directory(own);
        Some((
            to,
            place(to.file_path == own, if same { PACKAGE } else { IMPORT }),
        ))
    }

    fn field_or_inherited(&self, whole: &Whole<'c>, ty: &'c Symbol, name: &str) -> bool {
        whole
            .repo
            .facts(self, ty)
            .as_ref()
            .and_then(|m| m.fields.get(&ty.source_start_byte))
            .is_none_or(|fields| fields.contains(name))
            || self.inherits_name(whole, &ty.id, name)
    }
}
