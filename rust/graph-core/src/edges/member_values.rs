//! References to Java, C# and Rust functions used as values. A use becomes
//! an edge only when its name means exactly one function of the repository;
//! an overloaded, inherited, external or undecided name gives none.
use super::*;
use crate::syntax::member_values::{self, Target, Use};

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
    /// The Java and C# types by full path. The parts of a partial type and
    /// two types of one path share an entry.
    types: HashMap<&'a str, Vec<&'a Symbol>>,
    /// The path of each of those types.
    paths: HashMap<&'a str, &'a str>,
    /// The names more than one of those paths ends in.
    shared: HashSet<&'a str>,
    /// The bases of each type, with None for one the repository does not
    /// declare or that could not be settled.
    bases: HashMap<&'a str, Vec<Option<&'a Symbol>>>,
    /// The namespaces C# files declare, with their parents, and the names
    /// their global aliases give.
    namespaces: HashSet<&'a str>,
    aliases: HashSet<String>,
    /// The capitalised names a Java type may declare a field of, read when a
    /// type that inherits from it is asked about.
    fields: std::cell::RefCell<HashMap<String, HashSet<String>>>,
}

/// The names before a `=`, `,` or `;` in the text of a Java type: those of
/// its fields, and some more, which only cost an edge.
fn field_names(text: &str) -> HashSet<String> {
    let code = re!(r#"(?s)"(?:\\.|[^"\\\n])*"|/\*.*?\*/|//[^\n]*"#).replace_all(text, " ");
    re!(r"\b([A-Z]\w*)\s*(?:\[\s*\]\s*)*[=,;]")
        .captures_iter(&code)
        .map(|c| c[1].to_owned())
        .collect()
}

impl<'a> Declared<'a> {
    pub(super) fn new(
        files: &'a [File],
        global: &ByName<'a>,
        type_imports: &'a type_imports::Index<'a>,
        hierarchy: Option<&full_calls::Index<'a>>,
    ) -> Self {
        let mut found = Self {
            members: HashMap::new(),
            types: HashMap::new(),
            paths: HashMap::new(),
            shared: HashSet::new(),
            bases: hierarchy.map(|h| h.declared_bases()).unwrap_or_default(),
            namespaces: HashSet::new(),
            aliases: HashSet::new(),
            fields: Default::default(),
        };
        for file in files.iter().filter(|f| f.language == "C#") {
            for mut space in type_imports.namespaces(&file.path) {
                while !space.is_empty() && found.namespaces.insert(space) {
                    space = space.rsplit_once('.').map_or("", |(parent, _)| parent);
                }
            }
            let text = String::from_utf8_lossy(&file.content);
            if !text.contains("global") {
                continue;
            }
            let aliases = re!(r"(?m)^\s*global\s+using\s+(?:unsafe\s+)?@?(\w+)\s*=");
            found
                .aliases
                .extend(aliases.captures_iter(&text).map(|c| c[1].to_owned()));
        }
        for s in global.values().flatten().copied() {
            if callable(s) && !s.container_id.is_empty() {
                let key = (s.container_id.as_str(), s.name.as_str());
                found.members.entry(key).or_default().push(s);
            } else if is_type(s) && matches!(s.language.as_str(), "Java" | "C#") {
                if let Some(path) = type_imports.type_path(&s.id) {
                    found.types.entry(path).or_default().push(s);
                    found.paths.insert(&s.id, path);
                }
            }
        }
        let mut names = HashSet::new();
        for path in found.types.keys() {
            let name = path.rsplit('.').next().unwrap_or(path);
            if !names.insert(name) {
                found.shared.insert(name);
            }
        }
        found
    }

    fn types_at(&self, path: &str) -> impl Iterator<Item = &'a Symbol> + '_ {
        self.types.get(path).into_iter().flatten().copied()
    }

    /// Every part of the type `id`.
    fn parts(&self, id: &str) -> impl Iterator<Item = &'a Symbol> + '_ {
        let all = || {
            let path = self.paths.get(id);
            path.into_iter().flat_map(|path| self.types_at(path))
        };
        // `Result` and `Result<T>` share a path and are two types.
        let own = all().find(|s| s.id == id).map(type_parameters);
        all().filter(move |s| Some(type_parameters(s)) == own)
    }

    /// Whether the method `to` of the type `owner` is the only one of its
    /// name a value can mean there: Some(true) when every base is known,
    /// Some(false) when one is not and may add an overload, None when the
    /// repository holds an overload in another part or in a base.
    fn sole(&self, owner: &str, to: &Symbol, overrides: impl Fn() -> bool) -> Option<bool> {
        let shape = parameters(to);
        // `Arg` can be one type in a class and another in its base.
        let unclear = shape.iter().flatten().any(|ty| {
            ty.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|name| self.shared.contains(name))
        });
        let mut known = true;
        let mut seen = HashSet::new();
        let mut inherited: Vec<Option<Vec<String>>> = Vec::new();
        // The declaration the method was found in holds no other one: a record
        // of its name there belongs to an anonymous class.
        let within = |ty: &Symbol, method: &Symbol| {
            ty.file_path == method.file_path
                && ty.source_start_byte <= method.source_start_byte
                && method.source_end_byte <= ty.source_end_byte
        };
        let home = self.parts(owner).find(|part| within(part, to));
        let mut pending: Vec<_> = self.parts(owner).map(|ty| (ty, true)).collect();
        while let Some((ty, own)) = pending.pop() {
            if !seen.insert(ty.id.as_str()) {
                continue;
            }
            if seen.len() > 64 {
                return None;
            }
            let named = self.members.get(&(ty.id.as_str(), to.name.as_str()));
            for method in named.into_iter().flatten().filter(|m| m.id != to.id) {
                if home.is_some_and(|home| within(home, method)) {
                    continue;
                }
                let other = parameters(method);
                if other.is_some() && other == shape && (own || !unclear) {
                    // The other half of a partial method, or the method
                    // this one replaces.
                    continue;
                }
                if own {
                    return None;
                }
                inherited.push(other);
            }
            for base in self.bases.get(ty.id.as_str()).into_iter().flatten() {
                match base {
                    // A class does not take over its interfaces' members.
                    Some(base)
                        if ty.language == "C#"
                            && base.kind == "interface"
                            && ty.kind != "interface" => {}
                    Some(base) => pending.extend(
                        self.parts(&base.id)
                            .chain(std::iter::once(*base))
                            .map(|part| (part, false)),
                    ),
                    None => known = false,
                }
            }
        }
        // An override can spell its parameters with the arguments of a
        // generic base, so one inherited method of as many parameters is
        // the one it replaces.
        match inherited.as_slice() {
            [] => Some(known),
            [Some(one)]
                if shape.as_ref().is_some_and(|own| own.len() == one.len()) && overrides() =>
            {
                Some(known)
            }
            _ => None,
        }
    }
}

/// How many type parameters the signature of a type declares.
fn type_parameters(s: &Symbol) -> usize {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut names = s.signature.match_indices(s.name.as_str());
    let declared = names.find_map(|(at, name)| {
        let (before, after) = (&s.signature[..at], &s.signature[at + name.len()..]);
        (!before.ends_with(ident) && !after.starts_with(ident)).then_some(after)
    });
    let Some(list) = declared.and_then(|rest| rest.trim_start().strip_prefix('<')) else {
        return 0;
    };
    let mut depth = 0usize;
    let mut count = 1;
    for c in list.chars() {
        match c {
            '>' if depth == 0 => break,
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

/// The parameter types a signature spells, None when they cannot be read.
fn parameters(s: &Symbol) -> Option<Vec<String>> {
    let (_, rest) = s
        .signature
        .split_once(&format!("{}(", s.name))
        .or_else(|| {
            // `static T Id<T>(T x)`: the list follows the type parameters.
            let (_, rest) = s.signature.split_once(&format!("{}<", s.name))?;
            rest.split_once('(')
        })?;
    let mut list = vec![String::new()];
    let mut depth = 0usize;
    for c in rest.chars() {
        match c {
            ')' if depth == 0 => {
                if list.len() == 1 && list[0].trim().is_empty() {
                    list.clear();
                }
                return Some(list.iter().map(|p| parameter_type(p)).collect());
            }
            ',' if depth == 0 => {
                list.push(String::new());
                continue;
            }
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if let Some(last) = list.last_mut() {
            last.push(c);
        }
    }
    None
}

/// `final List<T> xs` or `int x = 1` without the name and the modifiers
/// that no overload differs in.
fn parameter_type(parameter: &str) -> String {
    let declared = parameter.split('=').next().unwrap_or_default().trim();
    let named = declared
        .rsplit_once(|c: char| c.is_whitespace())
        .map_or(declared, |(ty, _)| ty);
    named
        .split_whitespace()
        .filter(|word| !matches!(*word, "final" | "params" | "this") && !word.starts_with('@'))
        .collect()
}

/// What a lookup needs to know of the whole file, read once.
struct Whole<'a> {
    repo: &'a Declared<'a>,
    /// The container of each symbol of the file.
    outer: HashMap<&'a str, &'a str>,
    /// The names a Rust or C# file declares in some scope, None when its
    /// scopes could not be read, and whether it has an inline module.
    declared: Option<HashSet<String>>,
    modules: bool,
}

impl<'a> Whole<'a> {
    /// The type `container` and the ones around it.
    fn around(&self, mut container: &'a str) -> HashSet<&'a str> {
        let mut found = HashSet::new();
        while !container.is_empty() && found.insert(container) {
            container = self.outer.get(container).copied().unwrap_or_default();
        }
        found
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
    pub(super) fn member_values(
        &self,
        source: &str,
        declared: &dyn Fn() -> &'c Declared<'c>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let language = self.source.language.as_str();
        let here = |name: &str| {
            let own = self.file.get(name);
            own.is_some_and(|all| all.iter().any(|s| callable(s)))
        };
        // The names of every `use`, also of one that does not start its line,
        // which the bindings leave out.
        let words = std::cell::OnceCell::new();
        let imported = || {
            words.get_or_init(|| {
                let items = re!(r"\buse\s+([^;]+);").captures_iter(source);
                items
                    .filter_map(|c| c.get(1))
                    .flat_map(|item| {
                        let ident = |c: char| c.is_alphanumeric() || c == '_';
                        item.as_str().split(move |c| !ident(c))
                    })
                    .collect::<HashSet<&str>>()
            })
        };
        // What the lookups below ask first of a name and of what it is read
        // from.
        let known = |from: Option<&str>, name: &str| match from {
            None => {
                here(name)
                    || language == "Rust"
                        && (self.bindings.contains_key(name) || imported().contains(name))
            }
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
        let own = self.source.path.as_str();
        let root = language == "Rust"
            && self.modules.rust_module(own, "crate").map_or_else(
                // Without a mapped crate the usual names tell its root.
                || matches!(own.rsplit('/').next(), Some("lib.rs" | "main.rs")),
                |file| self.modules.path(file) == own,
            );
        let uses = match member_values::read(self.source, source, self.scope_timeout, root) {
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
        let lexical = (matches!(language, "Rust" | "C#")
            && uses.iter().any(|u| matches!(u.target, Target::Path(..))))
        .then(|| self.lexical(&self.source.path))
        .flatten();
        let whole = Whole {
            repo: declared(),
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
                    .declared_value(
                        functions.get_or_init(|| self.functions()),
                        &site.function,
                        *at,
                    )
                    .and_then(|found| self.settled(&whole, found)),
                Target::Module(path, import) => {
                    let local = import.as_ref().map_or("", |i| i.local.as_str());
                    *cache
                        .entry((local, path.as_str(), site.function.as_str()))
                        .or_insert_with(|| {
                            self.rust_item(path, &site.function)
                                .or_else(|| self.rust_import(import.as_ref()?))
                        })
                }
                Target::Path(path, start) => {
                    // A local with the name of a type hides it here alone.
                    if language == "C#" && self.csharp_hidden(&whole, path, *start) {
                        continue;
                    }
                    // A block of a Rust function can declare the name, and
                    // a use outside every function is known only by its
                    // place, so neither is shared with other uses.
                    if language == "Rust" {
                        let head = path.split("::").next().unwrap_or(path);
                        let hides = whole.declared.as_ref().is_none_or(|d| d.contains(head));
                        if owner.is_none() && whole.modules
                            || hides && self.rust_scope_declares(&self.source.path, head, *start)
                        {
                            let found = self.rust_path(&whole, owner, path, *start, name);
                            if let Some((to, found)) = found {
                                self.member_value(site, from, to, found, emit);
                            }
                            continue;
                        }
                    }
                    // Only a Rust function can declare types of its own.
                    let place = if language == "Rust" { from } else { container };
                    *cache
                        .entry((place, path.as_str(), name))
                        .or_insert_with(|| match language {
                            "Java" => self
                                .java_path(&whole, container, path, name)
                                .and_then(|found| self.settled(&whole, found)),
                            "C#" => self
                                .csharp_path(&whole, container, path, *start, name)
                                .and_then(|found| self.settled(&whole, found)),
                            _ => self.rust_path(&whole, owner, path, *start, name),
                        })
                }
            };
            if let Some((to, found)) = found {
                self.member_value(site, from, to, found, emit);
            }
        }
    }

    /// Java and C#: the found method, unless its type also has an overload
    /// of it. A base outside the repository may add one, so the edge is then
    /// less certain.
    fn settled(&self, whole: &Whole<'c>, found: Found<'c>) -> Option<Found<'c>> {
        let (to, (scope, resolution, confidence)) = found;
        if self.source.language == "Rust" {
            return Some(found);
        }
        let known = whole
            .repo
            .sole(&to.container_id, to, || self.overrides(to))?;
        let confidence = match confidence {
            sure if known => sure,
            sure if sure < IMPORT.2 => 0.7,
            _ => 0.75,
        };
        Some((to, (scope, resolution, confidence)))
    }

    /// Whether the method is written as the override of an inherited one.
    fn overrides(&self, to: &Symbol) -> bool {
        if to.language == "C#" {
            return to.signature.split_whitespace().any(|w| w == "override");
        }
        let file = if to.file_path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(&to.file_path)
        };
        let text = file.and_then(|f| f.content.get(to.source_start_byte..to.source_end_byte));
        // The annotations stand before the parameter list.
        text.is_some_and(|text| {
            let head = String::from_utf8_lossy(&text[..text.len().min(1024)]);
            let name = format!("{}(", to.name);
            head.split_once(&name)
                .is_some_and(|(head, _)| head.contains("@Override"))
        })
    }

    /// C#: whether a local, a parameter or a field around `at` is named like
    /// the type `path` starts with.
    fn csharp_hidden(&self, whole: &Whole<'c>, path: &str, at: usize) -> bool {
        whole.declared.as_ref().is_none_or(|d| d.contains(path))
            && self
                .lexical(&self.source.path)
                .is_none_or(|scopes| scopes.declares(path, at))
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

    fn types<'n>(&'n self, name: &str) -> impl Iterator<Item = &'c Symbol> + Clone + 'n {
        self.global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| is_type(s) && s.language == self.source.language)
    }

    /// Java: whether a base of a type around the use declares a type or a
    /// field `name`, which is in scope before an import and the package.
    fn inherits_name(&self, whole: &Whole<'c>, container: &'c str, name: &str) -> bool {
        let mut pending: Vec<_> = whole.around(container).into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.len() > 64 {
                return true;
            }
            let bases = whole.repo.bases.get(id).into_iter().flatten().flatten();
            for base in bases {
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
                let mut fields = whole.repo.fields.borrow_mut();
                let fields = fields.entry(base.id.clone()).or_insert_with(|| {
                    let file = if base.file_path == self.source.path {
                        Some(self.source)
                    } else {
                        self.modules.file(&base.file_path)
                    };
                    file.and_then(|f| f.content.get(base.source_start_byte..base.source_end_byte))
                        .map(|text| field_names(&String::from_utf8_lossy(text)))
                        .unwrap_or_default()
                });
                if fields.contains(name) {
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
        let (head, rest) = path
            .split_once('.')
            .map_or((path, None), |(h, r)| (h, Some(r)));
        let in_file: Vec<_> = self.in_file(head).filter(|s| is_type(s)).collect();
        if self.inherits_name(whole, container, head) {
            return None;
        }
        let java = |path: &str| {
            let found: Vec<_> = whole.repo.types_at(path).collect();
            found.into_iter().filter(|s| s.language == "Java")
        };
        let package = self.type_imports.namespace(own, 0);
        let inside = |package: &str| match package {
            "" => head.to_owned(),
            package => format!("{package}.{head}"),
        };
        let mut imports = self
            .type_imports
            .specs(own)
            .filter(|spec| spec.rsplit_once('.').is_some_and(|(_, last)| last == head));
        let first = if !in_file.is_empty() {
            // A nested type is in scope only inside its own container.
            let ty = only(in_file.into_iter())?;
            (ty.container_id.is_empty()
                || whole.around(container).contains(ty.container_id.as_str()))
            .then_some(ty)?
        } else if let Some(class) = imports.next() {
            // Two imports of one name do not compile.
            if imports.any(|other| other != class) {
                return None;
            }
            only(java(class))?
        } else {
            let mut found = java(&inside(package)).filter(|s| s.container_id.is_empty());
            match (found.next(), found.next()) {
                (Some(ty), None) => ty,
                (Some(_), Some(_)) => return None,
                // `import package.*;` opens another package of the repository.
                _ if rest.is_none() => {
                    let mut opened: Vec<_> = self
                        .type_imports
                        .specs(own)
                        .filter_map(|spec| spec.strip_suffix(".*"))
                        .collect();
                    opened.sort_unstable();
                    opened.dedup();
                    only(
                        opened
                            .into_iter()
                            .flat_map(|package| java(&inside(package)))
                            .filter(|s| s.container_id.is_empty()),
                    )?
                }
                // A path from the package down.
                _ => {
                    let ty = only(java(path))?;
                    let to = whole.method(&[ty], name)?;
                    return Some((to, place(to.file_path == own, IMPORT)));
                }
            }
        };
        let ty = match rest {
            None => first,
            Some(rest) => {
                let full = format!("{}.{rest}", self.type_imports.type_path(&first.id)?);
                only(java(&full).filter(|s| s.file_path == first.file_path))?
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
        container: &'c str,
        path: &str,
        at: usize,
        name: &str,
    ) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        // No member or nested type may take the name of the type around it.
        let own_type = || self.in_file(path).any(|s| is_type(s) && s.id == container);
        // A property or field of the types around the use, or of their
        // bases, can have a type's name.
        let here = Symbol {
            file_path: own.into(),
            source_start_byte: at,
            source_end_byte: at + 1,
            ..Default::default()
        };
        if path.contains(['.', ':'])
            || !own_type()
                && (self.csharp_scope_declares(&here, path)
                    || self
                        .type_imports
                        .csharp_alias(self.source, at, path)
                        .is_some())
        {
            return None;
        }
        // A namespace is found before a type further out.
        let mut level = Some(self.type_imports.namespace(own, at));
        while let Some(space) = level {
            let full = match space {
                "" => path.to_owned(),
                space => format!("{space}.{path}"),
            };
            if whole.repo.types_at(&full).next().is_some() {
                break;
            }
            if whole.repo.namespaces.contains(full.as_str()) {
                return None;
            }
            level = (!space.is_empty())
                .then(|| space.rsplit_once('.').map_or("", |(parent, _)| parent));
        }
        if whole.repo.aliases.contains(path) {
            return None;
        }
        // The namespaces around the use, each with its parents, then the
        // opened ones and the global one.
        let mut spaces: Vec<&str> = self.type_imports.csharp_opened(own, at).collect();
        let mut space = self.type_imports.namespace(own, at);
        while !space.is_empty() {
            spaces.push(space);
            space = space.rsplit_once('.').map_or("", |(parent, _)| parent);
        }
        spaces.push("");
        spaces.sort_unstable();
        spaces.dedup();
        let encloses = whole.around(container);
        let mut visible: Vec<_> = spaces
            .iter()
            .flat_map(|space| {
                let full = match *space {
                    "" => path.to_owned(),
                    space => format!("{space}.{path}"),
                };
                whole.repo.types_at(&full).collect::<Vec<_>>()
            })
            .filter(|s| s.container_id.is_empty())
            .collect();
        visible.extend(
            self.in_file(path)
                .filter(|s| is_type(s) && encloses.contains(s.container_id.as_str())),
        );
        visible.retain(|s| s.language == "C#");
        // `file class` is seen in its own file alone, and there first.
        let modifier = |s: &Symbol, word: &str| s.signature.split_whitespace().any(|w| w == word);
        visible.retain(|s| s.file_path == own || !modifier(s, "file"));
        if visible.iter().any(|s| modifier(s, "file")) {
            visible.retain(|s| modifier(s, "file"));
        }
        // A plain name never means a generic type beside it.
        if visible.len() > 1 {
            visible.retain(|s| type_parameters(s) == 0);
        }
        // Two types of one path are parts of one, or belong to two projects.
        if visible.len() > 1 && !visible.iter().all(|s| modifier(s, "partial")) {
            return None;
        }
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

    /// The Rust function of that name in the file of the module `path`.
    fn rust_item(&self, path: &str, name: &str) -> Option<Found<'c>> {
        let own = self.source.path.as_str();
        let file = self.modules.path(self.modules.rust_module(own, path)?);
        let to = only(self.global.get(name)?.iter().copied().filter(|s| {
            s.kind == "function"
                && s.language == "Rust"
                && !s.local
                && s.container_id.is_empty()
                && s.file_path == file
                && self.rust_module_depth(file, s.source_start_byte) == 0
        }))?;
        Some((to, place(file == own, IMPORT)))
    }

    /// The function a `use` names whose module's file does not declare it
    /// itself, as with a re-export.
    fn rust_import(&self, import: &member_values::Import) -> Option<Found<'c>> {
        let name = import.local.as_str();
        let bound = self.bindings.get(name).filter(|b| b.raw.len() == 1)?;
        // The bindings are read by line for the whole file: another module's
        // import can have the same name.
        if bound.raw.first() != Some(&import.path) {
            return None;
        }
        let member = bound.member.as_deref().unwrap_or(name);
        // `use kind::Kind::name;` brings a variant, never a function.
        let mut path = bound.raw.iter().flat_map(|raw| raw.split("::"));
        if path.any(|part| part != member && part.starts_with(char::is_uppercase)) {
            return None;
        }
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

    /// Whether the type `ty` of this file is what its name means at `at`:
    /// both are in one inline module, or an import brings it from its own.
    fn rust_sees(&self, ty: &Symbol, at: usize) -> bool {
        let own = self.source.path.as_str();
        let home = self.rust_inline_module(own, ty.source_start_byte);
        if home == self.rust_inline_module(own, at) {
            return true;
        }
        let Some((home, _)) = home else {
            return false;
        };
        // The bindings are read by line for the whole file, so two imports
        // of one name leave it undecided.
        self.bindings.get(&ty.name).is_some_and(|bound| {
            let member = bound.member.as_deref().unwrap_or(&ty.name);
            matches!(bound.raw.as_slice(), [raw] if member == ty.name && {
                let mut path = raw.rsplit("::").map(str::trim).peekable();
                path.next_if(|last| *last == member);
                path.next() == Some(home.as_str())
            })
        })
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
                .repo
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
            let in_file: Vec<_> = self.in_file(path).filter(|s| is_type(s)).collect();
            if !in_file.is_empty() {
                let ty = only(in_file.into_iter())?;
                if whole.modules && !self.rust_sees(ty, at) {
                    return None;
                }
                let to = whole.method(&[ty], name)?;
                return Some((to, place(to.file_path == own, IMPORT)));
            }
        }
        // The call resolver leaves out a function that calls itself, which
        // no path to another module can name.
        let mut found: Vec<String> = Vec::new();
        // A static or constant of the file has no function around it.
        let file = Symbol {
            id: self.source.id.clone(),
            file_path: own.into(),
            ..Default::default()
        };
        self.rust_paths(
            owner.unwrap_or(&file),
            &format!("{path}::{name}("),
            at,
            &mut |r| {
                if !found.contains(&r.to_id) {
                    found.push(r.to_id);
                }
            },
        );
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
