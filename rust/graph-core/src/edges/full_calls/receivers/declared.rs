//! Extra receiver evidence for language constructs without standalone symbols.
//! Facts belong to their declaring class or method, never to the member name alone.
use super::*;

mod java;

// Rust conventionally uses lowercase modules and uppercase enum names.
// Only the immediate qualifier matters in models::Shape::Circle { ... }.
fn rust_variant_prefix(prefix: &str) -> bool {
    prefix
        .trim_end()
        .strip_suffix("::")
        .and_then(|path| {
            path.trim_end()
                .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .next()
        })
        .is_some_and(crate::unicode::capitalised)
}

// Every Rust file parsed for its chain facts, in order, so a test can
// count how often each one was.
#[cfg(test)]
pub(super) static RUST_FACT_PARSES: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

/// What the syntax tree tells of the type of a Rust value. The chained
/// form (`Foo::new().bar()`) and the let form (`let x = Foo::new();
/// x.bar()`) read it the same way and act on it alike.
#[derive(Clone, Copy, Debug)]
enum Answer<'a> {
    /// The repository type it is: the method call binds to it.
    Known(&'a Symbol),
    /// Certainly no type of this repository: a path into a crate no
    /// package of this repository is, a type parameter, a `Result` or
    /// `Option` not unwrapped, or a unit, primitive or other built-in
    /// return. No edge.
    Outside,
    /// Nothing the tree can decide: the call is resolved as it was before
    /// the tree read it.
    Unknown,
}

/// Whether `Box`, `Rc`, `Arc` and `Pin` answer a method of this name
/// themselves.
pub(super) fn pointer_method(name: &str) -> bool {
    POINTER_METHODS.contains(&name)
}

/// Methods that `Box`, `Rc`, `Arc` and `Pin` answer themselves, inherently
/// or through a standard trait, before a call dereferences them:
/// `Foo::shared().clone()` clones the `Arc`, not the `Foo`.
const POINTER_METHODS: &[&str] = &[
    "as_mut",
    "as_ptr",
    "as_ref",
    "borrow",
    "borrow_mut",
    "clone",
    "cmp",
    "deref",
    "deref_mut",
    "eq",
    "fmt",
    "ge",
    "get_mut",
    "get_ref",
    "gt",
    "hash",
    "into",
    "into_ref",
    "le",
    "lt",
    "ne",
    "partial_cmp",
    "set",
    "to_owned",
    "to_string",
    "try_into",
    "type_id",
];

// A matched method name and its offset in the scanned block.
fn token(m: regex::Match<'_>) -> (&str, usize) {
    (m.as_str(), m.start())
}

pub(super) struct PhpProperties<'a> {
    pub(super) owner: &'a Symbol,
    pub(super) types: HashMap<String, String>,
}

#[derive(Default)]
pub(in crate::edges::full_calls) struct Declarations<'a> {
    pub(super) replaced_methods: HashSet<(&'a str, usize)>,
    commonjs_objects: HashMap<&'a str, HashMap<&'a str, &'a Symbol>>,
    js_instances: HashMap<String, Vec<(&'a str, String)>>,
    js_constructors: HashMap<&'a str, imports::Bindings<'a>>,
    python_globals: HashMap<String, Vec<(&'a str, String, String)>>,
    pub(super) properties: HashMap<&'a str, PhpProperties<'a>>,
    constants: HashMap<&'a str, HashSet<String>>,
    // Preserve the direct spellings and bindings for hierarchy evidence.
    // None marks a malformed or unavailable list. Owners without traits have no entry.
    traits: HashMap<&'a str, Option<Vec<(String, type_imports::Choice<'a>)>>>,
    php_requirements: HashSet<&'a str>,
    late_static: HashSet<&'a str>,
    params: HashMap<&'a str, variables::Types>,
    java: java::Declarations<'a>,
}

impl<'a> Index<'a> {
    // Both hierarchy and call resolution consume the same parsed use
    // declarations, including multiline lists and inline declarations.
    pub(in crate::edges::full_calls) fn php_mixins(
        &self,
        owner: &str,
    ) -> impl Iterator<Item = (&str, Option<&'a Symbol>)> {
        self.declared
            .traits
            .get(owner)
            .and_then(Option::as_ref)
            .into_iter()
            .flatten()
            .map(|(name, choice)| {
                let target = match choice {
                    type_imports::Choice::Bound(t) => Some(*t),
                    _ => None,
                };
                (name.as_str(), target)
            })
    }

    // Follow each bound composition once. A diamond is safe, but a cycle,
    // conflicting use or oversized graph must not produce a partial winner.
    pub(super) fn php_traits(&self, owner: &str) -> Option<Vec<&'a Symbol>> {
        let Some(direct) = self.declared.traits.get(owner) else {
            return Some(vec![]);
        };
        let mut pending = vec![(owner, direct.as_ref()?.iter())];
        let mut seen = HashSet::new();
        let mut traits = Vec::new();
        while let Some((_, children)) = pending.last_mut() {
            let Some((_, binding)) = children.next() else {
                pending.pop();
                continue;
            };
            let t = match binding {
                type_imports::Choice::Bound(t) => *t,
                type_imports::Choice::Unconstrained => continue,
                type_imports::Choice::Blocked => return None,
            };
            if pending.iter().any(|(id, _)| *id == t.id) {
                return None;
            }
            if seen.insert(t.id.as_str()) {
                if seen.len() > 32 {
                    return None;
                }
                traits.push(t);
                if let Some(nested) = self.declared.traits.get(t.id.as_str()) {
                    pending.push((&t.id, nested.as_ref()?.iter()));
                }
            }
        }
        Some(traits)
    }

    // PHP precedence applies at each level: the class overrides its traits,
    // which override inherited methods. Never fall through a trait conflict.
    pub(super) fn php_lookup(&self, owner: &str, name: &str) -> Option<(&'a Symbol, bool)> {
        let mut owner = owner;
        let direct = |id: &str| self.methods.get(id)?.get(name).copied();
        for depth in 0..32 {
            if let Some(method) = direct(owner) {
                return Some((method, depth > 0));
            }
            let mut methods = self
                .php_traits(owner)?
                .into_iter()
                .filter_map(|t| direct(&t.id))
                .filter(|method| !self.declared.php_requirements.contains(method.id.as_str()));
            if let Some(first) = methods.next() {
                return methods.next().is_none().then_some((first, depth > 0));
            }
            owner = self.parent.get(owner)?;
        }
        None
    }

    pub(in crate::edges) fn prepare_js_constructors(
        &mut self,
        file: &'a File,
        modules: &modules::Modules<'a>,
        summary: crate::syntax::js_scopes::ExportSummary,
    ) {
        self.declared.replaced_methods.extend(
            summary
                .replaced_methods
                .into_iter()
                .map(|pos| (file.path.as_str(), pos)),
        );
        if let Some(starts) = summary.commonjs_object {
            let mut methods = HashMap::new();
            if !starts.is_empty() {
                for symbol in &file.symbols {
                    if symbol.kind == "method" && starts.contains(&symbol.source_start_byte) {
                        methods.insert(symbol.name.trim_matches(['\'', '"']), symbol);
                    }
                }
            }
            self.declared.commonjs_objects.insert(&file.path, methods);
        }
        if summary.instances.is_empty() {
            return;
        }
        let mut bindings =
            imports::template_bindings(file, &String::from_utf8_lossy(&file.content), modules);
        for (name, ty) in summary.instances {
            if let Some((local, binding)) = bindings.remove_entry(&ty) {
                self.declared
                    .js_constructors
                    .entry(&file.path)
                    .or_default()
                    .insert(local, binding);
            }
            self.declared
                .js_instances
                .entry(name)
                .or_default()
                .push((&file.path, ty));
        }
    }

    pub(in crate::edges) fn prepare_python(
        &mut self,
        file: &'a File,
        initializer: Option<crate::syntax::python_scopes::Scopes>,
    ) -> Option<crate::syntax::python_scopes::Scopes> {
        let mut scopes = if let Some(scopes) = initializer {
            scopes
        } else {
            let source = String::from_utf8_lossy(&file.content);
            // Only pre-scan possible singleton exporters. The scope walker
            // checks actual syntax and rejects rebindings before emitting.
            if !re!(r"(?m)^[a-zA-Z_]\w*[ \t]*=[ \t]*[A-Z]\w*[ \t]*\(").is_match(&source) {
                return None;
            }
            crate::syntax::python_scopes::Scopes::new(&source, &file.symbols)
        };
        for (name, ty, module) in std::mem::take(&mut scopes.singletons) {
            self.declared
                .python_globals
                .entry(name)
                .or_default()
                .push((&file.path, ty, module));
        }
        Some(scopes)
    }
}

fn php_trait_uses<'a>(
    imports: &type_imports::Index<'a>,
    file: &File,
    owner: &Symbol,
    uses: &[&str],
) -> Option<Vec<(String, type_imports::Choice<'a>)>> {
    let mut direct = Vec::new();
    for usage in uses {
        let masked = php_mask(usage);
        let names = re!(r"(?i)^\s*use\s+([\w\\,\s]+)[;{]").captures(&masked)?;
        for name in names[1].split(',') {
            let spelling = type_imports::php_path(name)?;
            let binding = imports.php_trait(file, owner.source_start_byte, &spelling);
            direct.push((spelling, binding));
        }
    }
    Some(direct)
}

impl<'a> Declarations<'a> {
    pub(in crate::edges::full_calls) fn collect(
        &mut self,
        file: &'a File,
        type_imports: &type_imports::Index<'a>,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<Diagnostic>,
    ) {
        if !matches!(file.language.as_str(), "PHP" | "Java") {
            return;
        }
        if file.language == "Java" {
            self.java.index_java(file);
            if !file.symbols.iter().any(|s| s.kind == "enum") {
                return;
            }
        }
        let source = crate::edges::edge_source(file);
        let php = if file.language == "PHP"
            && (source.contains("/**") || re!(r"(?i)\b(?:use\b|new\s+class\b)").is_match(&source))
        {
            match crate::syntax::php_scopes::Scopes::new(file, &source, budget) {
                Ok(scopes) => Some(scopes),
                Err(diagnostic) => {
                    // The declaration pass still knows direct methods. Missing
                    // composition facts cannot justify falling back to a parent
                    // method or property that a trait may have overridden.
                    for owner in &file.symbols {
                        if matches!(owner.kind.as_str(), "class" | "trait" | "enum") {
                            self.traits.insert(&owner.id, None);
                        }
                    }
                    failures.push(diagnostic);
                    return;
                }
            }
        } else {
            None
        };
        let offsets = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect::<Vec<_>>();
        for s in &file.symbols {
            let Some(&start) = offsets.get(s.start_line.wrapping_sub(1)) else {
                continue;
            };
            let end = offsets.get(s.end_line).copied().unwrap_or(source.len());
            let Some(text) = source.get(start..end) else {
                continue;
            };
            if file.language == "Java" {
                if s.kind != "enum" {
                    continue;
                }
                let masked = resolver::masked(text);
                let Some((_, body)) = masked.split_once('{') else {
                    continue;
                };
                let mut body = body.split(';').next().unwrap();
                while let Some(name) = re!(r"^\s*([A-Za-z_$][\w$]*)").captures(body) {
                    self.constants
                        .entry(&s.id)
                        .or_default()
                        .insert(name[1].into());
                    let Some(comma) = routes::delimiter(body, ',') else {
                        break;
                    };
                    body = &body[comma + 1..];
                }
                continue;
            }
            let text = source
                .get(s.source_start_byte..s.source_end_byte)
                .filter(|t| !t.is_empty())
                .unwrap_or(text);
            if matches!(s.kind.as_str(), "class" | "trait" | "enum") {
                let properties = if let Some(scopes) = &php {
                    let Some(class) = scopes.classes.get(&s.source_start_byte) else {
                        continue;
                    };
                    if !class.traits.is_empty() {
                        // Bind each direct use at its own declaration, before
                        // traversing any class or nested trait from a caller.
                        self.traits
                            .insert(&s.id, php_trait_uses(type_imports, file, s, &class.traits));
                    }
                    dynamic::php_properties(&class.properties.join("\n"))
                } else {
                    dynamic::php_properties(text)
                };
                self.properties.insert(
                    &s.id,
                    PhpProperties {
                        owner: s,
                        types: properties,
                    },
                );
                continue;
            }
            if !matches!(s.kind.as_str(), "method" | "function") {
                continue;
            }
            // A PHP trait method ending in a semicolon requires an
            // implementation. PHP signatures omit the terminator.
            if s.kind == "method" && text.trim_end().ends_with(';') {
                self.php_requirements.insert(&s.id);
            }
            let code = dynamic::php_mask(text);
            if re!(r"\breturn\s+new\s+static\s*[(;]").is_match(&code) {
                self.late_static.insert(&s.id);
            }
            for doc in php
                .as_ref()
                .and_then(|p| p.docs.get(&s.source_start_byte))
                .into_iter()
                .flatten()
            {
                for c in re!(r"@(?:param|var)\s+\??(\\?(?:\w+\\)*[A-Z]\w*)(?:\|null)?\s+\$(\w+)")
                    .captures_iter(doc)
                {
                    self.params
                        .entry(&s.id)
                        .or_default()
                        .insert(c[2].into(), (c[1].into(), Source::Parameter));
                }
            }
        }
    }
}

// Python package siblings are distinct modules even when their classes
// and exports have the same names. Relative imports resolve at the importer.
fn python_module<'a>(from: &'a str, module: &str) -> impl Fn(&str) -> bool + 'a {
    let relative = module
        .starts_with('.')
        .then(|| imports::Binding::python(module, ""));
    let suffix = module.replace('.', "/");
    move |path| {
        if let Some(binding) = &relative {
            return binding.matches(from, path);
        }
        let base = stem(path);
        let base = base.strip_suffix("/__init__").unwrap_or(base);
        base == suffix
            || base
                .strip_suffix(&suffix)
                .is_some_and(|prefix| prefix.ends_with('/'))
    }
}

impl<'a> Calls<'a> {
    // All exporting modules are scanned before call resolution, including
    // those later in the inventory than the importer.
    pub(super) fn js_namespace(&self, idx: &Index<'_>, binding: &imports::Binding<'_>) -> bool {
        binding.js_namespace
            || binding.js_whole_require
                && binding
                    .resolved
                    .iter()
                    .any(|path| idx.declared.commonjs_objects.contains_key(path))
    }

    pub(super) fn commonjs_object<'s>(
        &self,
        idx: &'s Index<'a>,
        receiver: &str,
    ) -> Option<&'s HashMap<&'a str, &'a Symbol>> {
        Self::bound_commonjs_object(idx, self.bindings.get(receiver)?)
    }

    pub(super) fn bound_commonjs_object<'s, 'i>(
        idx: &'s Index<'i>,
        binding: &imports::Binding<'_>,
    ) -> Option<&'s HashMap<&'i str, &'i Symbol>> {
        if !binding.js_whole_require || binding.resolved.len() != 1 {
            return None;
        }
        idx.declared
            .commonjs_objects
            .get(*binding.resolved.iter().next()?)
    }

    // The declaration must be unique within the imported module. An alias
    // refers to the exported spelling, not to a same-named local.
    pub(super) fn js_singleton<'s>(
        &self,
        idx: &'s Index<'_>,
        receiver: &str,
    ) -> Option<(&'s str, &'s str)> {
        let binding = self.bindings.get(receiver)?;
        if binding.js_namespace || binding.js_whole_require {
            return None;
        }
        let name = binding
            .js_export_key
            .as_deref()
            .or(binding.member.as_deref())
            .unwrap_or(receiver);
        let mut declarations = idx
            .declared
            .js_instances
            .get(name)?
            .iter()
            .filter(|(path, _)| binding.matches_call(&self.source.path, path));
        match (declarations.next(), declarations.next()) {
            (Some((path, ty)), None) => Some((ty, path)),
            _ => None,
        }
    }

    pub(in crate::edges::full_calls) fn python_singleton<'s>(
        &self,
        idx: &'s Index<'_>,
        member: &str,
        module: &str,
    ) -> Option<(&'s str, &'s str, &'s str)> {
        let candidates = idx.declared.python_globals.get(member)?;
        let matches = python_module(&self.source.path, module);
        let mut globals = candidates.iter().filter(|(path, _, _)| matches(path));
        match (globals.next(), globals.next()) {
            (Some((path, ty, module)), None) => Some((ty, path, module)),
            _ => None,
        }
    }

    pub(in crate::edges::full_calls) fn python_object_name(
        &self,
        idx: &Index<'_>,
        receiver: &str,
    ) -> bool {
        let Some(binding) = self.bindings.get(receiver) else {
            return false;
        };
        *binding.python_has_object.get_or_init(|| {
            binding
                .raw
                .iter()
                .any(|spec| self.python_singleton(idx, receiver, spec).is_some())
                || binding
                    .python_aliases
                    .iter()
                    .any(|(spec, member)| self.python_singleton(idx, member, spec).is_some())
        })
    }

    pub(super) fn python_imported_class(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        member: &str,
        module: &str,
        method: &str,
    ) -> Option<&'a Symbol> {
        if member.is_empty() || self.python_singleton(idx, member, module).is_some() {
            return None;
        }
        let origin = self.modules.python_origin(&from.file_path, module, member);
        let member = origin.map_or(member, |(_, original)| original);
        let matches = python_module(&from.file_path, module);
        let mut classes = self.named(member).filter(|s| {
            s.kind == "class"
                && !s.local
                && s.container_id.is_empty()
                && origin.map_or_else(|| matches(&s.file_path), |(path, _)| path == s.file_path)
        });
        let (Some(class), None) = (classes.next(), classes.next()) else {
            return None;
        };
        idx.lookup(&class.id, method).map(|(to, _)| to)
    }

    /// The chained calls and return types of a Rust file, parsed on first
    /// use and cached for the whole run, which every source file shares:
    /// each Rust file is parsed for them at most once. `None` when the file
    /// cannot be parsed in time: its chained calls, and calls that need a
    /// return type declared in it, are then `Unknown` and the parse failure
    /// is recorded.
    fn rust_facts(&self, path: &str) -> Option<std::rc::Rc<crate::syntax::rust_receivers::Facts>> {
        if let Some(found) = self.rust_facts.borrow().get(path) {
            return found.clone();
        }
        let file = if path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(path)
        };
        let facts = file.filter(|f| f.language == "Rust").and_then(|f| {
            #[cfg(test)]
            RUST_FACT_PARSES
                .lock()
                .unwrap()
                .push(path.to_owned());
            let source = String::from_utf8_lossy(&f.content);
            let module = self.modules.rust_place(path).map(|(_, module)| module);
            let workspace = |head: &str| self.modules.rust_declares_crate(path, head);
            match crate::syntax::rust_receivers::facts(
                f,
                &source,
                self.scope_timeout,
                module,
                &workspace,
            ) {
                Ok(facts) => Some(std::rc::Rc::new(facts)),
                Err(mut d) => {
                    d.effect_on_semantic_completeness = "relation-phase scope parse failed; Rust method calls on a struct literal or an associated call's result that depend on this file are resolved by the receiver's name".into();
                    self.scope_failures
                        .borrow_mut()
                        .entry(path.to_owned())
                        .or_insert(d);
                    None
                }
            }
        });
        self.rust_facts
            .borrow_mut()
            .insert(path.to_owned(), facts.clone());
        facts
    }

    /// What the declaration of `owner`'s associated function `function`
    /// tells of the type it returns, or, when `tried`, of the type `?`
    /// unwraps from it, for a call on the result of a method a smart
    /// pointer answers itself when `own`.
    fn rust_returned(
        &self,
        idx: &Index<'_>,
        owner: &'a Symbol,
        function: &str,
        tried: bool,
        own: bool,
    ) -> Answer<'a> {
        use crate::syntax::rust_receivers::Returns;
        let Some((declared, _)) = idx.lookup(&owner.id, function) else {
            return Answer::Unknown;
        };
        let range = declared.source_start_byte..declared.source_end_byte;
        let Some((returns, pointed)) = self
            .rust_facts(&declared.file_path)
            .and_then(|facts| Some((facts.returns(range.clone())?.clone(), facts.pointed(range))))
        else {
            return Answer::Unknown;
        };
        // The smart pointer may answer the method itself.
        if pointed && own {
            return Answer::Unknown;
        }
        let returns = match (returns, tried) {
            (Returns::Tried(held), true) => *held,
            // A `Result` or an `Option` itself.
            (Returns::Tried(_), false) | (Returns::Outside, _) => return Answer::Outside,
            // `?` on a type that is neither.
            (_, true) => return Answer::Unknown,
            (returns, false) => returns,
        };
        match returns {
            Returns::SelfType => Answer::Known(owner),
            // Resolved where the function is declared: its file may import
            // the type under a name the caller's file does not.
            Returns::Named(ty) => self.rust_answer(&declared.file_path, &ty),
            Returns::Outside => Answer::Outside,
            Returns::Tried(_) | Returns::Unknown => Answer::Unknown,
        }
    }

    /// What the syntax tree of `file` tells of the type a path written in it
    /// names: the repository type, or certainly none when the path leads
    /// into a crate no package of this repository is.
    fn rust_answer(&self, file: &str, ty: &crate::syntax::rust_receivers::TypeRef) -> Answer<'a> {
        use crate::syntax::rust_receivers::{Root, TypeRef};
        if let Some(found) = self.rust_type(file, ty) {
            return Answer::Known(found);
        }
        match ty {
            TypeRef::Elsewhere {
                module: (Root::Crate(head), _),
                ..
            } if !self.modules.rust_declares_crate(file, head) => Answer::Outside,
            _ => Answer::Unknown,
        }
    }

    /// What the syntax tree tells of the type of a value built from the
    /// type a path names: a struct literal is of that type, an associated
    /// call of the type the function's declaration returns. A function the
    /// owner does not declare, such as a derived `default()`, may return
    /// anything.
    fn rust_value(
        &self,
        idx: &Index<'_>,
        owner: &crate::syntax::rust_receivers::Owner,
        built: &crate::syntax::rust_receivers::Built,
        own: bool,
    ) -> Answer<'a> {
        use crate::syntax::rust_receivers::{Built, Owner};
        let owner = match owner {
            Owner::Type(ty) => self.rust_answer(&self.source.path, ty),
            Owner::Parameter => Answer::Outside,
            Owner::Unknown => Answer::Unknown,
        };
        let Answer::Known(owner) = owner else {
            return owner;
        };
        match built {
            Built::Literal => Answer::Known(owner),
            Built::Call(function) => self.rust_returned(idx, owner, function, false, own),
            Built::Tried(function) => self.rust_returned(idx, owner, function, true, own),
        }
    }

    /// How a call on the value the `let` initializer starting at file
    /// offset `at` binds types it, read as `rust_chains` reads a receiver
    /// built the same way: of an ordinary method, then of one a smart
    /// pointer answers itself. A Known type is kept as its symbol's id, an
    /// Outside value has no type; `None` where the tree cannot decide, or
    /// does not read the initializer.
    fn rust_bound(&self, idx: &Index<'_>, at: usize) -> [Option<(String, Source)>; 2] {
        use crate::syntax::rust_receivers::Built;
        let facts = self.rust_facts(&self.source.path);
        let Some(bound) = facts.as_ref().and_then(|facts| facts.bound(at)) else {
            return [None, None];
        };
        let source = match bound.built {
            Built::Literal => Source::Local,
            Built::Call(_) | Built::Tried(_) => Source::Factory,
        };
        [false, true].map(
            |own| match self.rust_value(idx, &bound.ty, &bound.built, own) {
                Answer::Known(ty) => Some((ty.id.clone(), source)),
                Answer::Outside => Some((String::new(), Source::Local)),
                Answer::Unknown => None,
            },
        )
    }

    /// The type an associated function's signature names after `->`, found
    /// by name nearest the owner: how a let binding is typed when the
    /// syntax tree cannot tell its type, as before the tree read it.
    fn rust_signature_return(
        &self,
        idx: &Index<'_>,
        owner: &'a Symbol,
        method: &str,
    ) -> Option<&'a Symbol> {
        let (ctor, _) = idx.lookup(&owner.id, method)?;
        let result = ctor.signature.split_once("->")?.1.trim();
        let ty = re!(r"^(?:\w+::)*(\w+)(?:<.*>)?(?:\s+where\s+.*)?$").captures(result)?;
        if &ty[1] == "Self" {
            Some(owner)
        } else {
            self.nearest(idx, owner, &ty[1], None)
        }
    }

    /// The type symbol a Rust type path written in `file` names. A type of
    /// another file is found by its crate and module path, as the Rust
    /// module registry places files and names this repository's crates, or
    /// else, for a path that names that module, as the one Rust type of
    /// that name outside `file`; when several remain, none. A path into a
    /// crate this repository does not declare names nothing.
    fn rust_type(
        &self,
        file: &str,
        ty: &crate::syntax::rust_receivers::TypeRef,
    ) -> Option<&'a Symbol> {
        use crate::syntax::rust_receivers::{Root, TypeRef};
        fn one<'s>(mut found: impl Iterator<Item = &'s Symbol>) -> Option<&'s Symbol> {
            match (found.next(), found.next()) {
                (Some(ty), None) => Some(ty),
                _ => None,
            }
        }
        // `r#Foo` and `Foo` are one name; a declaration keeps the `r#`.
        let named = |name: &str| {
            let raw = format!("r#{name}");
            self.named(name)
                .chain(self.named(&raw).collect::<Vec<_>>())
                .filter(|s| is_type(s))
        };
        match ty {
            TypeRef::Here { name, end } => {
                one(named(name).filter(|s| s.file_path == file && s.source_end_byte == *end))
            }
            TypeRef::Elsewhere {
                name,
                module: (root, path),
                exact,
            } => {
                let krate = match root {
                    Root::Own => self.modules.rust_place(file).map(|(krate, _)| krate),
                    Root::Crate(head) => self.modules.rust_crate(file, head),
                }?;
                let others = named(name).filter(|s| s.language == "Rust" && s.file_path != file);
                // Only a file whose module the path leads through is parsed.
                let mut at_path = others.clone().filter(|s| {
                    let Some((k, module)) = self.modules.rust_place(&s.file_path) else {
                        return false;
                    };
                    k == krate
                        && path.starts_with(&module)
                        && self.rust_facts(&s.file_path).is_some_and(|facts| {
                            facts
                                .inline_path(s.source_end_byte)
                                .is_some_and(|inline| path[module.len()..] == *inline)
                        })
                });
                match (at_path.next(), at_path.next()) {
                    (Some(ty), None) => Some(ty),
                    // Re-exported, or declared under a path attribute: the
                    // one Rust type of that name outside this file, within
                    // the named crate for a path into another package,
                    // which may re-export a dependency's namesake.
                    (None, _) if !exact => match root {
                        Root::Own => one(others),
                        Root::Crate(_) => one(others.filter(|s| {
                            self.modules
                                .rust_place(&s.file_path)
                                .is_some_and(|(k, _)| k == krate)
                        })),
                    },
                    _ => None,
                }
            }
        }
    }

    /// Whether a Rust method name at file offset `at` is called on a value
    /// built in the same expression whose type the syntax tree decides,
    /// which `rust_chains` resolves. A call whose type it cannot decide, or
    /// in the arguments of a macro a `macro_rules!` of the repository may
    /// stand for, is left to the passes that resolved it before the tree
    /// read it.
    pub(super) fn rust_chain_at(&self, idx: &Index<'_>, at: usize) -> bool {
        self.rust_facts(&self.source.path).is_some_and(|facts| {
            facts
                .chains
                .binary_search_by_key(&at, |c| c.method.start)
                .is_ok_and(|i| {
                    let c = &facts.chains[i];
                    !self.rust_shadowed(&facts, at)
                        && !self.rust_iterates(c)
                        && !matches!(
                            self.rust_value(idx, &c.ty, &c.built, pointer_method(&c.name)),
                            Answer::Unknown
                        )
                })
        })
    }

    /// Whether the receiver comes from a loop over a method, such as `iter`,
    /// that a trait of the repository gives the collection. That one can run
    /// before the standard one and yield anything. A name of one or two
    /// letters is taken for the parameter of an `impl` for every type.
    fn rust_iterates(&self, chain: &crate::syntax::rust_receivers::Chain) -> bool {
        chain.iterated.as_ref().is_some_and(|(collection, method)| {
            self.named(method).any(|s| {
                let path = s.qualified_name.rsplit_once('.');
                let owner = path.map_or("", |(owner, _)| owner);
                let owner = owner.rsplit(['.', ':']).next().unwrap_or(owner);
                s.language == "Rust"
                    && (owner == collection
                        || matches!(owner.len(), 1 | 2)
                            && !self
                                .named(owner)
                                .any(|o| is_type(o) && o.language == "Rust"))
            })
        })
    }

    /// Whether file offset `at` lies in Rust tokens that are not evaluated
    /// where they are written: the arguments of a standard macro that does
    /// not evaluate them, a `macro_rules!` body or an attribute. A binary
    /// search over the file's facts, which the tree pass parses once per
    /// run. The tokens of any other macro are left to the passes that read
    /// the source as text.
    pub(super) fn rust_unread_at(&self, at: usize) -> bool {
        self.rust_facts(&self.source.path)
            .is_some_and(|facts| facts.unread_at(at) && !self.rust_shadowed(&facts, at))
    }

    /// Whether file offset `at` lies in the arguments of a standard macro
    /// invoked by a bare name that a `macro_rules!` macro of the
    /// repository also declares: which of the two is invoked, and so what
    /// it does with its tokens, is not known.
    fn rust_shadowed(&self, facts: &crate::syntax::rust_receivers::Facts, at: usize) -> bool {
        facts.shadowed_at(at, self.rust_macros())
    }

    /// The names the `macro_rules!` definitions of the repository's Rust
    /// files declare, read from their facts once per run. A file that
    /// cannot be parsed in time adds none.
    fn rust_macros(&self) -> &HashSet<String> {
        self.rust_macros.get_or_init(|| {
            let mut macros = HashSet::new();
            for f in self.modules.rust_files() {
                if let Some(facts) = self.rust_facts(&f.path) {
                    macros.extend(facts.macros.iter().cloned());
                }
            }
            macros
        })
    }

    /// The method calls in `from` on a value built in the same expression
    /// whose type the syntax tree knows: the receiver's type, the method
    /// name, its offset in `block` and the call's text. A struct literal is
    /// of its type. An associated call is of the type its declaration
    /// returns.
    fn rust_chains<'s>(
        &'s self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
    ) -> Vec<(&'a Symbol, &'s str, usize, &'s str)> {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return Vec::new();
        };
        let chains = &facts.chains;
        let content = &self.source.content;
        let text = |r: &std::ops::Range<usize>| std::str::from_utf8(content.get(r.clone())?).ok();
        let first = chains.partition_point(|c| c.method.start < offset);
        let mut out = Vec::new();
        for c in chains[first..]
            .iter()
            .take_while(|c| c.method.end <= offset + block.len())
        {
            // The tree read a lossy copy of the source. The name must be at
            // the same offset in the original bytes, so a drifted offset
            // only drops the call.
            let (Some(name), Some(detail)) = (text(&c.method), text(&c.call)) else {
                continue;
            };
            if name != c.name {
                continue;
            }
            let at = c.method.start - offset;
            // The block masks what this symbol's scan must not read, such as
            // the bodies of other symbols, and a function nested in this one
            // owns its own calls.
            if block.get(at..at + name.len()) != Some(name)
                || c.function.as_ref().is_some_and(|f| {
                    from.source_end_byte > from.source_start_byte && f.end != from.source_end_byte
                })
            {
                continue;
            }
            if self.rust_shadowed(&facts, c.method.start) || self.rust_iterates(c) {
                continue;
            }
            if let Answer::Known(ty) =
                self.rust_value(idx, &c.ty, &c.built, pointer_method(&c.name))
            {
                out.push((ty, name, at, detail));
            }
        }
        out
    }

    // A let binding becomes visible only after its initializer. Delimiters
    // inside a struct literal or a call must not end the surrounding scope.
    // A call on a binding takes the type a chained call on its initializer
    // binds; where the syntax tree cannot decide that type, the binding
    // reads as it did before the tree read it.
    fn rust_locals(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &mut Variables,
    ) {
        if !block.contains("let") {
            return;
        }
        type Typed = Option<(String, Source)>;
        #[derive(Default)]
        struct Scope<'s> {
            pending: Option<(&'s str, [Typed; 2], Typed)>,
            active: Vec<(&'s str, usize)>,
        }
        let mut scopes = vec![Scope::default()];
        // The names whose bindings a call reads, and among them those the
        // name scan types, as it did before the tree read them.
        let mut tracked = HashSet::new();
        let mut scanned = HashSet::new();
        // Each binding: its name, its shadow, the tree's two answers and
        // the name scan's type, when the scan types it.
        let mut lets = Vec::new();
        let ctor =
            re!(r"^((?:\w+\s*::\s*)*)([A-Z]\w*)\s*(?:::\s*(\w+)(?:\s*::\s*<[^>\n]*>)?\s*\(|\{)");
        let returns = idx.returns.get(from.file_path.as_str());
        for c in
            re!(r"\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;{}]+)?=\s*|[;{}()\[\]]").captures_iter(block)
        {
            let token = c.get(0).unwrap();
            if let Some(name) = c.get(1) {
                let name = name.as_str();
                let value = &block[token.end()..];
                // The name scan: the owner and its signature by name.
                let scan = if let Some(init) = ctor.captures(value) {
                    Some(if let Some(method) = init.get(3) {
                        match self
                            .nearest(idx, from, &init[2], None)
                            .and_then(|t| self.rust_signature_return(idx, t, method.as_str()))
                        {
                            Some(ret) => (ret.name.clone(), Source::Factory),
                            None => (init[2].to_owned(), Source::Local),
                        }
                    } else if !rust_variant_prefix(&init[1]) {
                        (init[2].to_owned(), Source::Local)
                    } else {
                        (String::new(), Source::Local)
                    })
                } else {
                    returns
                        .and_then(|types| {
                            let factory = re!(r"^([a-z_]\w*)\s*\(").captures(value)?;
                            types.get(&factory[1])?.first()
                        })
                        .map(|ret| (ret.clone(), Source::Factory))
                };
                let tree = self.rust_bound(idx, offset + token.end());
                if scan.is_some() {
                    scanned.insert(name);
                }
                if scan.is_some() || tree.iter().any(Option::is_some) {
                    tracked.insert(name);
                }
                scopes.last_mut().unwrap().pending = Some((name, tree, scan));
            } else if matches!(token.as_str(), "{" | "(" | "[") {
                scopes.push(Scope::default());
            } else if token.as_str() == ";" {
                let scope = scopes.last_mut().unwrap();
                if let Some((name, tree, scan)) = scope.pending.take() {
                    let entries = vars.shadows.entry(name.to_owned()).or_default();
                    scope.active.push((name, entries.len()));
                    lets.push((name, entries.len(), tree, scan));
                    entries.push(variables::Shadow {
                        range: token.end()..block.len(),
                        ty: String::new(),
                        source: Source::Local,
                        rust: None,
                    });
                }
            } else if scopes.len() > 1 {
                for (name, index) in scopes.pop().unwrap().active {
                    vars.shadows.get_mut(name).unwrap()[index].range.end = token.start();
                }
            }
        }
        // What the tree cannot decide reads as before: the name scan's type,
        // no type for a binding of a name it types elsewhere, or else the
        // file-wide assignment scan's type, as for a name never tracked.
        for (name, index, tree, scan) in lets {
            let before = scan.or_else(|| {
                scanned
                    .contains(name)
                    .then(|| (String::new(), Source::Local))
            });
            let rust = tree.map(|answer| answer.or_else(|| before.clone()));
            let Some(shadow) = vars.shadows.get_mut(name).and_then(|s| s.get_mut(index)) else {
                continue;
            };
            (shadow.ty, shadow.source) = rust[0].clone().unwrap_or((String::new(), Source::Local));
            shadow.rust = Some(rust);
        }
        vars.shadows
            .retain(|name, _| tracked.contains(name.as_str()));
        // Restore parameters hidden by the file-wide assignment scan outside
        // a let, for the names the name scan types; any other name keeps
        // the file-wide type it read before.
        if !scanned.is_empty() {
            let mut parameters = variables::Types::new();
            variables::parameter_types(&from.signature, &mut parameters);
            for name in scanned {
                vars.methods.remove(name);
                if let Some(param) = parameters.remove(name) {
                    vars.methods.insert(name.to_owned(), param);
                }
            }
        }
    }

    pub(super) fn declared_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &mut Variables,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = from.language.as_str();
        let owner = if lang == "C++" && from.kind == "function" {
            from.cpp
                .as_ref()
                .and_then(|m| m.definition_name.rsplit_once("::"))
                .and_then(|(path, _)| self.nearest(idx, from, path, None))
                .map_or("", |s| s.id.as_str())
        } else {
            from.container_id.as_str()
        };
        let mut send = |container: &str, (name, at): (&str, usize), detail: &str| {
            let Some((to, _)) = idx.lookup(container, name) else {
                return;
            };
            let to = self.definition(to);
            if to.id == from.id {
                return;
            }
            let mut r = resolved_call(
                from,
                to,
                0.81,
                "method call resolved from declared receiver type",
                scope(from, to),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", detail);
            if let Some(output) = self.sites {
                output.token(&r, name, offset + at);
            }
            emit(r);
        };
        if matches!(lang, "Java" | "C++" | "Rust") {
            if lang == "Rust" {
                self.rust_locals(idx, from, block, offset, vars);
            } else {
                let params = idx.declared.java.parameters(self);
                // A timeout means we cannot prove that a bare field is
                // visible. Explicit this.field accesses remain available.
                if !matches!(params, Some(None)) {
                    for field in idx.fields.get(owner).into_iter().flat_map(|f| f.values()) {
                        if let Some(ty) = extensions::field_type(field) {
                            vars.methods
                                .entry(field.name.clone())
                                .or_insert((ty.to_owned(), Source::Property));
                        }
                    }
                }
                if let Some(Some(params)) = params {
                    let start = params.partition_point(|p| p.range.start < offset);
                    for p in params[start..]
                        .iter()
                        .take_while(|p| p.range.start < offset + block.len())
                    {
                        let ty = hierarchy::strip_generics(&p.ty);
                        vars.shadows
                            .entry(p.name.clone())
                            .or_default()
                            .push(variables::Shadow {
                                range: p.range.start - offset..p.range.end - offset,
                                ty: ty.split_whitespace().collect(),
                                source: Source::Parameter,
                                rust: None,
                            });
                    }
                }
            }
            for c in
                re!(r"\b(\w+)\s*(?:\.|->)\s*(\w+)\s*(?:\.|->)\s*(\w+)\s*\(").captures_iter(block)
            {
                // A suffix of a longer chain is not a bare receiver.
                let prefix = block[..c.get(0).unwrap().start()].trim_end();
                if prefix.ends_with('.') || lang != "Java" && prefix.ends_with("->") {
                    continue;
                }
                let parent = if matches!(&c[1], "this" | "self") {
                    owner
                } else {
                    let ty = vars
                        .shadow_at(&c[1], c.get(1).unwrap().start())
                        .map(|p| p.0)
                        .or_else(|| vars.methods.get(&c[1]).map(|p| p.0.as_str()))
                        .unwrap_or(&c[1]);
                    let Some(parent) = self.receiver_owner(idx, from, ty, None) else {
                        continue;
                    };
                    &parent.id
                };
                if idx
                    .declared
                    .constants
                    .get(parent)
                    .is_some_and(|values| values.contains(&c[2]))
                {
                    send(parent, token(c.get(3).unwrap()), c[0].trim_end_matches('('));
                } else if let Some(ty) = idx.field_declaration(parent, &c[2]).and_then(|field| {
                    self.nearest(idx, field, extensions::field_type(field)?, None)
                }) {
                    send(&ty.id, token(c.get(3).unwrap()), c[0].trim_end_matches('('));
                }
            }
        }
        match lang {
            "Rust" => {
                for (ty, name, at, detail) in self.rust_chains(idx, from, block, offset) {
                    send(&ty.id, (name, at), detail);
                }
                // A call on a literal or a `new()` whose type the syntax
                // tree cannot decide, or that it does not read (such as in
                // another crate's macro), is resolved as before the tree
                // read it: the receiver's type by name. Tokens that are not
                // evaluated hold no call.
                let pattern =
                    re!(r"\b([A-Z]\w*)\s*(?:::new\s*\([^()]*\)|\{[^{}]*\})\s*\.\s*(\w+)\s*\(");
                for c in pattern.captures_iter(block) {
                    let (Some(name), Some(method)) = (c.get(1), c.get(2)) else {
                        continue;
                    };
                    if self.rust_chain_at(idx, offset + method.start())
                        || [name, method]
                            .iter()
                            .any(|m| self.rust_unread_at(offset + m.start()))
                    {
                        continue;
                    }
                    let literal = block[name.end()..].trim_start().starts_with('{');
                    if literal && rust_variant_prefix(&block[..name.start()]) {
                        continue;
                    }
                    let Some(ty) = self.nearest(idx, from, name.as_str(), None) else {
                        continue;
                    };
                    let ty = if literal {
                        ty
                    } else {
                        let Some(ret) = self.rust_signature_return(idx, ty, "new") else {
                            continue;
                        };
                        ret
                    };
                    send(&ty.id, token(method), c[0].trim_end_matches('('));
                }
            }
            "C#" => {
                let pattern =
                    re!(r"\bnew\s+([A-Z]\w*)\s*<[^;{}()]+>\s*\([^()]*\)\s*\.\s*(\w+)\s*\(");
                for c in pattern.captures_iter(block) {
                    let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                        continue;
                    };
                    send(&ty.id, token(c.get(2).unwrap()), c[0].trim_end_matches('('));
                }
            }
            "Objective-C" if block.contains("self.") => {
                let Some((class, _)) = from.qualified_name.rsplit_once('.') else {
                    return;
                };
                // Objective-C interface and implementation records have
                // different IDs. Read the property on the interface and
                // dispatch to the implementation which owns the selector.
                let mut interfaces = self
                    .named(class)
                    .filter(|s| s.signature.starts_with("@interface "));
                let (Some(interface), None) = (interfaces.next(), interfaces.next()) else {
                    return;
                };
                for c in re!(r"\[\s*self\.(\w+)\s+(\w+)").captures_iter(block) {
                    let ty = re!(r"@property\s*(?:\([^)]*\))?\s*([A-Z]\w*)\s*\*\s*(\w+)\s*;")
                        .captures_iter(&interface.signature)
                        .find(|p| p[2] == c[1]);
                    if let Some(target) =
                        ty.and_then(|p| self.nearest(idx, from, &p[1], Some(&c[2])))
                    {
                        send(&target.id, token(c.get(2).unwrap()), &c[0]);
                    }
                }
            }
            "C++" if from.container_id.is_empty() && !owner.is_empty() => {
                for c in re!(r"\bthis\s*->\s*(\w+)\s*\(").captures_iter(block) {
                    send(owner, token(c.get(1).unwrap()), c[0].trim_end_matches('('));
                }
            }
            "PHP" => {
                if let Some(params) = idx.declared.params.get(from.id.as_str()) {
                    for (name, ty) in params {
                        vars.methods
                            .entry(name.clone())
                            .or_insert_with(|| ty.clone());
                    }
                }
                for c in re!(r"\$(\w+)\s*=\s*new\s+static\s*[(;]").captures_iter(block) {
                    if let Some((ty, _)) = from.qualified_name.rsplit_once('.') {
                        vars.methods.insert(
                            c[1].into(),
                            (hierarchy::last_segment(ty).into(), Source::Local),
                        );
                    }
                }
                for c in
                    re!(r"\b(\w+)::(\w+)\s*\([^()]*\)\s*\??->\s*(\w+)\s*\(").captures_iter(block)
                {
                    let class = if matches!(&c[1], "static" | "self") {
                        owner
                    } else {
                        let Some(ty) = self.nearest(idx, from, &c[1], None) else {
                            continue;
                        };
                        &ty.id
                    };
                    if idx
                        .lookup(class, &c[2])
                        .is_some_and(|(m, _)| idx.declared.late_static.contains(m.id.as_str()))
                    {
                        send(class, token(c.get(3).unwrap()), c[0].trim_end_matches('('));
                    }
                }
                for c in
                    re!(r"\bnew\s+static\s*\([^()]*\)\s*\)?\s*->\s*(\w+)\s*\(").captures_iter(block)
                {
                    send(owner, token(c.get(1).unwrap()), c[0].trim_end_matches('('));
                }
            }
            "JavaScript" | "TypeScript" if block.contains("this") || block.contains("new") => {
                if let Some(scan) = self.js.get(self.source.path.as_str()) {
                    let class = from.qualified_name.rsplit_once('.').map(|(class, _)| class);
                    let start = offset;
                    let end = start + block.len();
                    for (name, entries) in &scan.aliases {
                        let local = entries
                            .iter()
                            .filter(|e| start <= e.scope.start && e.scope.end <= end);
                        let commonjs = self.commonjs_object(idx, name).is_some();
                        if !local.clone().any(|e| {
                            e.ty == "this" && class.is_some() || commonjs && !e.ty.is_empty()
                        }) {
                            continue;
                        }
                        vars.methods.remove(name);
                        let shadows = vars.shadows.entry(name.clone()).or_default();
                        for entry in local {
                            let range = entry.scope.start - start..entry.scope.end - start;
                            let visible = entry.initialized.saturating_sub(start).max(range.start);
                            // The lexical binding hides an outer value even before initialization.
                            if visible > range.start {
                                shadows.push(variables::Shadow {
                                    range: range.start..visible,
                                    ty: String::new(),
                                    source: Source::Local,
                                    rust: None,
                                });
                            }
                            shadows.push(variables::Shadow {
                                range: visible..range.end,
                                ty: match entry.ty.as_str() {
                                    "this" if entry.this_owner == Some(from.source_start_byte) => {
                                        class
                                            .map(hierarchy::last_segment)
                                            .unwrap_or_default()
                                            .to_owned()
                                    }
                                    "this" => String::new(),
                                    _ => entry.ty.clone(),
                                },
                                source: Source::Local,
                                rust: None,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        if matches!(lang, "JavaScript" | "Python") && !self.bindings.is_empty() {
            // Untyped parameters and local bindings have no inferred type,
            // but still take precedence over an imported singleton.
            let mut shadowed = HashSet::new();
            if let Some(names) = from.parameter_names.as_deref().filter(|_| js(lang)) {
                shadowed.extend(names.iter().map(String::as_str));
            } else if let Some((_, rest)) = from.signature.split_once('(') {
                let args = rest.split_once(')').map_or(rest, |(args, _)| args);
                for c in re!(r"(?:^|,)\s*(?:\.\.\.|\*{1,2})?([\w$]+)").captures_iter(args) {
                    shadowed.insert(c.get(1).unwrap().as_str());
                }
            }
            let pattern = if lang == "JavaScript" {
                js_receiver_calls()
            } else {
                re!(r"\b([\w$]+)\s*\.\s*([\w$]+)\s*\(")
            };
            for c in pattern.captures_iter(block) {
                if selector_prefix(&block[..c.get(1).unwrap().start()])
                    || vars.methods.contains_key(&c[1])
                    || shadowed.contains(&c[1])
                {
                    continue;
                }
                if lang == "JavaScript" {
                    let Some((ty, path)) = self.js_singleton(idx, &c[1]) else {
                        continue;
                    };
                    let at = from.source_start_byte + c.get(1).unwrap().start();
                    if ty.is_empty()
                        || self
                            .js
                            .get(self.source.path.as_str())
                            .is_none_or(|scan| scan.shadows_receiver(&c[1], at))
                    {
                        continue;
                    }
                    let imported = idx
                        .declared
                        .js_constructors
                        .get(path)
                        .and_then(|bindings| bindings.get(ty));
                    let name = imported.and_then(|b| b.member.as_deref()).unwrap_or(ty);
                    let mut targets = self.named(name).filter(|s| {
                        is_type(s)
                            && !s.local
                            && imported.map_or(s.file_path == path, |b| {
                                !self.js_namespace(idx, b) && b.matches_call(path, &s.file_path)
                            })
                    });
                    if let (Some(target), None) = (targets.next(), targets.next()) {
                        send(
                            &target.id,
                            token(c.get(2).unwrap()),
                            c[0].trim_end_matches('('),
                        );
                    }
                    continue;
                }
                let open = offset + c.get(0).unwrap().end() - 1;
                let Some((member, spec)) = self
                    .py
                    .as_ref()
                    .and_then(|py| py.imported_receiver(&from.id, open))
                else {
                    continue;
                };
                let Some((ty, path, module)) = self.python_singleton(idx, member, spec) else {
                    continue;
                };
                // A Python instance can have a shadowed or unbound constructor.
                if ty.is_empty() {
                    continue;
                }
                let imported = python_module(path, module);
                let mut targets = self.named(ty).filter(|s| {
                    s.language == "Python"
                        && is_type(s)
                        && !s.local
                        && s.container_id.is_empty()
                        && if module.is_empty() {
                            s.file_path == path
                        } else {
                            imported(&s.file_path)
                        }
                });
                if let (Some(target), None) = (targets.next(), targets.next()) {
                    send(
                        &target.id,
                        token(c.get(2).unwrap()),
                        c[0].trim_end_matches('('),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn export_summary_retains_only_referenced_constructors() {
    let mut source =
        String::from("import {Worker} from './worker';\nexport const client = new Worker();\n");
    for i in 0..256 {
        source.push_str(&format!("import {{unused{i}}} from './lib{i}';\nfunction helper{i}(){{ const local{i} = new Other(); }}\n"));
    }
    let inv = Inventory {
        full: true,
        files: vec![File {
            path: "api.js".into(),
            language: "JavaScript".into(),
            content: source.into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut idx = Index::default();
    let file = &inv.files[0];
    let summary =
        crate::syntax::js_scopes::Scan::export_summary(file, None, &mut Vec::new()).unwrap();
    assert_eq!(
        summary.instances,
        [("client".to_owned(), "Worker".to_owned())]
    );
    idx.prepare_js_constructors(file, &modules::Modules::new(&inv), summary);
    let bindings = &idx.declared.js_constructors["api.js"];
    assert_eq!(bindings.len(), 1);
    assert!(bindings.contains_key("Worker"));
    assert!(bindings.capacity() < 8);
}
