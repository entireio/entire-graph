use super::*;
use crate::syntax::js_scopes::{ConstAlias, ModuleFacts, Scan};

pub(super) type Scans<'a> = HashMap<&'a str, Scan>;

// Longer chains of `const a = b` aliases stay unresolved.
const ALIAS_DEPTH: usize = 8;
pub(super) const SAME_FILE_ALIAS: &str = "call resolved through a same-file const alias";
pub(super) const IMPORTED_ALIAS: &str = "call resolved through a const alias across modules";

/// Whether a file's bytes contain the keyword at all, so a file without
/// one is never parsed for an alias. The syntax tree decides.
fn has_const(file: &File) -> bool {
    file.content.windows(5).any(|w| w == b"const")
}

// The function or class a top-level declaration of `file` binds to `name`,
// as its module facts record it: a function or class declaration of that
// name, or a variable of that name initialised by one. A symbol whose
// name comes from anything else, such as a base class, never counts.
fn top_level_values<'a>(
    aliases: &Aliases<'_, 'a>,
    file: &'a File,
    name: &str,
) -> Option<&'a Symbol> {
    // Visibility is decided where the name is declared: a named class or
    // function expression's own name binds inside the value only, and a
    // function's parameters bind inside the function, not at its name.
    let ranges: Vec<_> = aliases.with(&file.path, |facts| {
        let values = facts.values.get(name)?;
        values
            .iter()
            .all(|(at, r)| facts.declared_in(name, *at, r) == Some(&facts.program))
            .then(|| values.iter().map(|(_, r)| r.clone()).collect())
    })?;
    // Script declarations at a component's top level belong to that
    // component. A method or nested function still has a different owner.
    let component = file.symbols.iter().find(|s| s.kind == "component");
    let candidates: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| {
            (s.container_id.is_empty() || component.is_some_and(|owner| owner.id == s.container_id))
                && !s.local
                && matches!(s.kind.as_str(), "function" | "class")
        })
        .collect();
    // The outermost such symbol of each declared value.
    let mut found: Vec<&Symbol> = Vec::new();
    for r in &ranges {
        let overlaps = |s: &Symbol| s.source_start_byte < r.end && r.start < s.source_end_byte;
        for s in candidates.iter().copied().filter(|s| overlaps(s)) {
            let inner = candidates.iter().any(|o| {
                o.id != s.id
                    && overlaps(o)
                    && o.source_start_byte <= s.source_start_byte
                    && s.source_end_byte <= o.source_end_byte
            });
            if !inner && !found.iter().any(|f| f.id == s.id) {
                found.push(s);
            }
        }
    }
    if found.len() > 1 {
        // An overloaded function has bodyless signatures and one body.
        found.retain(|s| !s.bodyless);
    }
    match found.as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

// The anonymous function or class `file` exports as its default, for an
// import that reaches that export, under the name the module index maps
// `default` to: the one top-level symbol of that name and of the kind the
// module facts record, as a direct default import of the module binds it.
// A file that declares a value of that name has no such export.
fn anonymous_default<'a>(
    aliases: &Aliases<'_, 'a>,
    file: &'a File,
    name: &str,
) -> Option<&'a Symbol> {
    if aliases.modules.default_binding(&file.path) != Some(name) {
        return None;
    }
    let kind = aliases.with(&file.path, |facts| {
        facts
            .anonymous_default
            .filter(|_| !facts.values.contains_key(name))
    })?;
    let mut found = file
        .symbols
        .iter()
        .filter(|s| s.container_id.is_empty() && !s.local && s.name == name && s.kind == kind);
    match (found.next(), found.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

/// Each script file's module facts, keyed by path
/// and shared by the hierarchy pass and call resolution of one snapshot.
pub(super) type FactsCache = std::cell::RefCell<HashMap<String, Option<ModuleFacts>>>;

/// A file's module facts from `cache`, parsed on first use. A parse
/// failure is kept once per file in `reported`, and the file is never
/// parsed again for this snapshot.
pub(super) fn module_facts<'c>(
    modules: &modules::Modules<'_>,
    budget: Option<&(u64, String)>,
    reported: &std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    cache: &'c mut HashMap<String, Option<ModuleFacts>>,
    path: &str,
) -> Option<&'c ModuleFacts> {
    cache
        .entry(path.to_owned())
        .or_insert_with(|| {
            let file = modules.file(path)?;
            if !js(&file.language) {
                return None;
            }

            let mut found = Vec::new();
            let facts = Scan::module_facts(file, budget, &mut found);
            let mut reported = reported.borrow_mut();
            for d in found {
                reported.entry(path.to_owned()).or_insert(d);
            }
            facts
        })
        .as_ref()
}

/// What the files of a snapshot tell about const aliases, read from the
/// module facts the hierarchy pass and call resolution share. Every alias
/// question of both passes goes through it.
pub(super) struct Aliases<'m, 'a> {
    pub(super) modules: &'m modules::Modules<'a>,
    pub(super) budget: Option<&'m (u64, String)>,
    pub(super) reported: &'m std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    pub(super) cache: &'m FactsCache,
    // Files found without the `const` keyword, never parsed for an alias.
    pub(super) without_const: &'m std::cell::RefCell<HashSet<String>>,
}

// A binding of a file on the way to the declaration it names.
enum Step {
    TypeOnly,
    Import(String, String),
    Declared,
}

impl<'a> Aliases<'_, 'a> {
    /// Read the facts of `path` without keeping the cache borrowed.
    pub(super) fn with<T>(
        &self,
        path: &str,
        read: impl FnOnce(&ModuleFacts) -> Option<T>,
    ) -> Option<T> {
        let mut cache = self.cache.borrow_mut();
        read(module_facts(
            self.modules,
            self.budget,
            self.reported,
            &mut cache,
            path,
        )?)
    }

    fn private_value(&self, file: &File, name: &str) -> bool {
        matches!(file.language.as_str(), "JavaScript" | "TypeScript")
            && self.with(&file.path, |facts| {
                Some(facts.private_values.contains(name))
            }) == Some(true)
    }

    // Whether `path` can declare a const alias at all: a JavaScript,
    // TypeScript or Vue file whose bytes hold the keyword, checked once.
    fn may_declare(&self, path: &str) -> bool {
        let Some(file) = self.modules.file(path) else {
            return false;
        };
        if !matches!(file.language.as_str(), "JavaScript" | "TypeScript" | "Vue")
            || self.without_const.borrow().contains(path)
        {
            return false;
        }
        if self.cache.borrow().contains_key(path) || has_const(file) {
            return true;
        }
        self.without_const.borrow_mut().insert(path.to_owned());
        false
    }

    /// The top-level const alias `name` of `path`.
    pub(super) fn alias(&self, path: &str, name: &str) -> Option<ConstAlias> {
        if !self.may_declare(path) {
            return None;
        }
        self.with(path, |facts| facts.aliases.get(name).cloned())
    }

    /// Whether `path` declares any top-level const alias.
    pub(super) fn declares_any(&self, path: &str) -> bool {
        self.may_declare(path)
            && self
                .with(path, |facts| Some(!facts.aliases.is_empty()))
                .unwrap_or(false)
    }

    /// Whether `name` at `at` in `path` refers to a module-level binding,
    /// the file's const alias or its import, by `ModuleFacts::module_level`.
    /// A file whose facts could not be read answers no.
    pub(super) fn module_level(&self, path: &str, name: &str, at: usize) -> bool {
        self.with(path, |facts| Some(facts.module_level(name, at)))
            .unwrap_or(false)
    }

    /// Whether the binding `local` of `path` is introduced or re-exported
    /// type-only on its way to the module that declares it: by a type-only
    /// import, a re-export clause or specifier marked `type`, or an export
    /// clause of a type-only import. Such a binding carries no value, so it
    /// never leads through a const alias. A file on the way whose facts
    /// cannot be read counts as type-only, so nothing is resolved.
    pub(super) fn type_only(&self, path: &str, local: &str) -> bool {
        let modules = self.modules;
        let mut file = path.to_owned();
        let mut name = local.to_owned();
        let mut steps = 0;
        while steps < ALIAS_DEPTH {
            steps += 1;
            let step = self.with(&file, |facts| {
                Some(if facts.type_imports.contains(&name) {
                    Step::TypeOnly
                } else if let Some([(module, imported)]) =
                    facts.imports.get(&name).map(Vec::as_slice)
                {
                    Step::Import(module.clone(), imported.clone())
                } else {
                    Step::Declared
                })
            });
            let (module, mut current) = match step {
                None | Some(Step::TypeOnly) => return true,
                Some(Step::Declared) => return false,
                Some(Step::Import(module, imported)) => (module, imported),
            };
            if current == "*" {
                return false;
            }
            let Some((mut target, ..)) = modules.resolve(&file, &module) else {
                return false;
            };
            // Named re-exports up to the module that binds the name.
            loop {
                let exports = self.with(modules.path(target), |facts| {
                    Some((
                        facts.type_exports.contains(&current),
                        facts.type_exports.contains("*"),
                        facts.value_star,
                    ))
                });
                let Some((typed, typed_star, value_star)) = exports else {
                    return true;
                };
                if typed {
                    return true;
                }
                match modules.named_export(target, &current) {
                    Some((next, original))
                        if original != "*" && next != target && steps < ALIAS_DEPTH =>
                    {
                        steps += 1;
                        current = original.to_owned();
                        target = next;
                    }
                    Some(_) => return false,
                    None => {
                        // The module exports a binding of its own, renamed
                        // or under its own name, which may be an import
                        // again; else a star exports it. A type-only star
                        // hides nothing a value star exports, unless the
                        // type-only star's modules bind the name too.
                        if let Some(origin) = modules.local_export(target, &current) {
                            name = origin.to_owned();
                        } else if self
                            .with(modules.path(target), |facts| Some(facts.binds(&current)))
                            .unwrap_or(false)
                        {
                            name = current;
                        } else {
                            return typed_star
                                && (!value_star || self.type_star_binds(target, &current));
                        }
                        break;
                    }
                }
            }
            file = modules.path(target).to_owned();
        }
        true
    }

    // Whether a module the `export type *` statements of module `i` name,
    // or one it re-exports in turn, binds or exports `name`, under its own
    // name or renamed. A module whose facts cannot be read counts as
    // binding it.
    fn type_star_binds(&self, i: usize, name: &str) -> bool {
        let modules = self.modules;
        let Some(sources) = self.with(modules.path(i), |facts| Some(facts.type_stars.clone()))
        else {
            return true;
        };
        let mut seen = HashSet::new();
        for source in &sources {
            match modules.resolve(modules.path(i), source) {
                Some((start, ..)) => modules.follow(start, name, 0, &mut seen),
                None => return true,
            }
        }
        seen.into_iter().any(|path| {
            modules.index(path).is_none_or(|j| {
                modules.local_export(j, name).is_some() || modules.named_export(j, name).is_some()
            }) || self
                .with(path, |facts| Some(facts.binds(name)))
                .unwrap_or(true)
        })
    }
}

/// Where an imported name leads: the files its module resolves to, after
/// named re-exports and star re-exports, and the name it has there, as
/// declared and as exported.
pub(super) struct Imported<'a> {
    files: Vec<&'a File>,
    local: String,
    public: String,
}

impl<'a> Imported<'a> {
    /// An import binding of the calling file, already followed, naming
    /// `name` in its target module.
    pub(super) fn of_binding(
        modules: &modules::Modules<'a>,
        bound: &imports::Binding<'_>,
        name: &str,
    ) -> Self {
        Self {
            files: bound
                .resolved
                .iter()
                .filter(|p| !bound.js_forwarders.contains(p))
                .filter_map(|p| modules.file(p))
                .collect(),
            local: name.to_owned(),
            public: bound
                .js_export_key
                .clone()
                .unwrap_or_else(|| name.to_owned()),
        }
    }

    /// `import { imported as local } from "module"` in `path`, followed as
    /// the calling file's own import bindings are. A namespace is no value.
    fn of_import(
        modules: &modules::Modules<'a>,
        path: &str,
        (module, imported): &(String, String),
        local: &str,
    ) -> Option<Self> {
        if imported == "*" {
            return None;
        }
        let (start, ..) = modules.resolve(path, module)?;
        let mut member = (imported != local).then(|| imported.clone());
        let mut resolved = HashSet::new();
        let mut forwarders = Vec::new();
        let (target, key) = imports::follow_js_member(
            modules,
            start,
            local,
            &mut member,
            &mut resolved,
            &mut forwarders,
        );
        let local = member.unwrap_or_else(|| local.to_owned());
        modules.follow(target, &local, 0, &mut resolved);
        Some(Self {
            files: resolved
                .into_iter()
                .filter(|p| !forwarders.contains(p))
                .filter_map(|p| modules.file(p))
                .collect(),
            public: key.unwrap_or_else(|| local.clone()),
            local,
        })
    }

    /// The function or class this import names: one declared in the files
    /// it reaches, or one an exported const alias there finally names.
    pub(super) fn target(self, aliases: &Aliases<'_, 'a>) -> Option<&'a Symbol> {
        match self.reach(aliases)? {
            Reached::Value(to) => Some(to),
            Reached::Alias(file) => chain(aliases, file, self.local, Some(self.public)),
        }
    }

    /// The function or class this import names only through an exported
    /// const alias. A declaration the import reaches directly is left to
    /// the ordinary import resolution and its reasons.
    pub(super) fn through_alias(self, aliases: &Aliases<'_, 'a>) -> Option<&'a Symbol> {
        match self.reach(aliases)? {
            Reached::Value(_) => None,
            Reached::Alias(file) => chain(aliases, file, self.local, Some(self.public)),
        }
    }

    // A declaration every reached file agrees on, else the one reached
    // file that declares the name as a const alias.
    fn reach(&self, aliases: &Aliases<'_, 'a>) -> Option<Reached<'a>> {
        // A reached file whose facts cannot be read may declare the name.
        if !self
            .files
            .iter()
            .all(|f| aliases.with(&f.path, |_| Some(())).is_some())
        {
            return None;
        }
        if self.local == self.public
            && matches!(self.files.as_slice(), [f] if aliases.private_value(f, &self.local))
        {
            return None;
        }
        let default = self.public == "default";
        let mut values = self.files.iter().filter_map(|f| {
            top_level_values(aliases, f, &self.local)
                .or_else(|| default.then(|| anonymous_default(aliases, f, &self.local))?)
        });
        if let Some(to) = values.next() {
            return values
                .all(|other| other.id == to.id)
                .then_some(Reached::Value(to));
        }
        let mut found = self
            .files
            .iter()
            .filter(|f| aliases.alias(&f.path, &self.local).is_some());
        match (found.next(), found.next()) {
            (Some(file), None) => Some(Reached::Alias(file)),
            _ => None,
        }
    }
}

enum Reached<'a> {
    Value(&'a Symbol),
    Alias(&'a File),
}

/// The function or class a top-level `const name = target` in `file`
/// finally names: a declaration in that file, another such alias there,
/// or a name that file imports, followed for at most `ALIAS_DEPTH`
/// aliases. Reached through an import, the file must export the alias
/// under the imported name. A step that does not decide one declaration,
/// such as an unknown name, a cycle or a type-only import, resolves
/// nothing.
pub(super) fn alias_target<'a>(
    aliases: &Aliases<'_, 'a>,
    file: &'a File,
    name: &str,
) -> Option<&'a Symbol> {
    chain(aliases, file, name.to_owned(), None)
}

fn chain<'a>(
    aliases: &Aliases<'_, 'a>,
    mut file: &'a File,
    mut name: String,
    mut public: Option<String>,
) -> Option<&'a Symbol> {
    let mut seen = HashSet::new();
    for _ in 0..ALIAS_DEPTH {
        if !seen.insert((file.path.as_str(), name.clone())) {
            return None;
        }
        let alias = aliases.alias(&file.path, &name)?;
        if public.as_ref().is_some_and(|p| !alias.exported.contains(p)) {
            return None;
        }
        if let Some(to) = top_level_values(aliases, file, &alias.target) {
            return Some(to);
        }
        if aliases.alias(&file.path, &alias.target).is_some() {
            name = alias.target;
            public = None;
            continue;
        }
        if aliases.type_only(&file.path, &alias.target) {
            return None;
        }
        let next = Imported::of_import(
            aliases.modules,
            &file.path,
            alias.import.as_ref()?,
            &alias.target,
        )?;
        match next.reach(aliases)? {
            Reached::Value(to) => return Some(to),
            Reached::Alias(found) => file = found,
        }
        name = next.local;
        public = Some(next.public);
    }
    None
}

/// Whether a file's imports can reach a const alias, decided once per
/// file, and the files found without the keyword.
#[derive(Default)]
pub(super) struct AliasGate {
    open: std::cell::OnceCell<bool>,
    without_const: std::cell::RefCell<HashSet<String>>,
}

/// What the hierarchy pass, which runs before call resolution, asks of
/// const aliases.
pub(super) struct BaseFacts<'m, 'a> {
    pub(super) aliases: Aliases<'m, 'a>,
    // Import bindings of JavaScript files, which the hierarchy pass does
    // not keep, read once per file.
    pub(super) bindings: HashMap<String, imports::Bindings<'a>>,
}

impl<'a> BaseFacts<'_, 'a> {
    /// The class a class's `extends` expression names when that is a bare
    /// or parenthesized name leading to a class through an import, after
    /// default imports, renaming re-exports and const aliases, or through
    /// a const alias of the class's own file. `extends` says the heritage
    /// entry comes from the `extends` clause. Such a clause holds one entry,
    /// and its position is the name the module facts record for the class
    /// node; the alias is consulted only where that name refers to the
    /// module-level binding. An `implements` entry, an interface's
    /// `extends`, a mixin call and its argument have no such position and
    /// are left to the ordinary resolution, as is a type-only import.
    pub(super) fn base(
        &mut self,
        file: &File,
        from: &Symbol,
        spelling: &str,
        extends: bool,
        binding: Option<&imports::Binding<'_>>,
    ) -> Option<&'a Symbol> {
        if !extends
            || spelling.contains('.')
            || from.kind != "class"
            || !matches!(from.language.as_str(), "JavaScript" | "TypeScript" | "Vue")
        {
            return None;
        }
        let aliases = &self.aliases;
        // The class node of `from` is the outermost one in its range; a
        // class nested in its body has a heritage of its own.
        let at = aliases.with(&file.path, |facts| {
            facts
                .class_extends
                .iter()
                .filter(|(range, _)| {
                    from.source_start_byte <= range.start && range.end <= from.source_end_byte
                })
                .min_by_key(|(range, _)| range.start)
                .and_then(|(_, name)| name.clone())
        })?;
        if file.content.get(at.clone()) != Some(spelling.as_bytes())
            || !aliases.module_level(&file.path, spelling, at.start)
        {
            return None;
        }
        let modules = aliases.modules;
        let imported = |bound: &imports::Binding<'_>| {
            Imported::of_binding(modules, bound, bound.member.as_deref().unwrap_or(spelling))
        };
        let own = (from.language == "JavaScript" && binding.is_none())
            .then(|| {
                self.bindings
                    .entry(file.path.clone())
                    .or_insert_with(|| {
                        imports::template_bindings(file, &edge_source(file), modules)
                    })
                    .get(spelling)
            })
            .flatten();
        let to = if let Some(bound) = binding.or(own) {
            if aliases.type_only(&file.path, spelling) {
                return None;
            }
            imported(bound).target(aliases)?
        } else {
            alias_target(aliases, modules.file(&file.path)?, spelling)?
        };
        (to.kind == "class" && to.id != from.id).then_some(to)
    }
}

// Parameters and other bindings can shadow an imported local name even
// when there is no same-named callable symbol in this file.
pub(super) fn collisions<'a>(file: &'a File, bindings: &'a imports::Bindings) -> HashSet<&'a str> {
    if !js(&file.language) {
        return HashSet::new();
    }
    let local_script = (matches!(file.language.as_str(), "JavaScript" | "TypeScript")
        && crate::next::use_family(&file.language))
        || (file.language == "Svelte" && crate::next::selected("Svelte"));
    file.symbols
        .iter()
        .filter(|s| {
            s.kind == "function"
                && ((!s.local && resolver::formerly_filtered(&s.name)) || (s.local && local_script))
        })
        .map(|s| s.name.as_str())
        .chain(bindings.keys().map(String::as_str))
        .collect()
}

pub(super) fn reachable(from: &Symbol, to: &Symbol) -> bool {
    if from.file_path != to.file_path {
        return false;
    }
    if js(&from.language)
        && to.kind == "function"
        && !from.container_id.is_empty()
        && from.container_id == to.container_id
    {
        return to.js_block.is_empty() || to.js_block.contains(&(from.source_start_byte as u32));
    }
    (from.start_line..=from.end_line).contains(&to.start_line)
}

impl<'c> Calls<'c> {
    // A valid path alone cannot expose a private function. Check the
    // terminal module after named re-exports, before any by-name fallback.
    // A renamed local export has already supplied its public key. Multiple
    // targets (including star exports) still need ordinary arbitration.
    pub(super) fn private_import(&self, bound: &imports::Binding<'_>, name: &str) -> bool {
        if !bound.js_named_import
            || bound.js_export_key.is_some()
            || bound.raw.len() != 1
            || !crate::next::use_family(&self.source.language)
        {
            return false;
        }
        let mut targets = bound
            .resolved
            .iter()
            .filter(|p| !bound.js_forwarders.contains(p));
        let (Some(&path), None) = (targets.next(), targets.next()) else {
            return false;
        };
        self.modules
            .file(path)
            .is_some_and(|f| self.aliases().private_value(f, name))
    }

    // The alias reader of this file's call resolution.
    fn aliases(&self) -> Aliases<'_, 'c> {
        Aliases {
            modules: self.modules,
            budget: self.scope_timeout,
            reported: self.scope_failures,
            cache: self.js_scripts,
            without_const: &self.alias_gate.without_const,
        }
    }

    /// Resolve each use at its own byte offset. A direct call to the same
    /// function elsewhere in this body remains a distinct relation.
    pub(super) fn value_references(
        &self,
        top_owner: &str,
        template: &[vue::templates::TemplateValue<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut aliases = self.aliases();
        let path = &self.source.path;
        // Svelte can have a module script and an instance script in one
        // file. Use the masked script being resolved, including its own
        // imports, without publishing its bindings under the shared path.
        let scoped;
        if self
            .modules
            .file(path)
            .is_some_and(|f| f.svelte_module.is_some())
        {
            let mut failures = Vec::new();
            let facts = Scan::module_facts(self.source, self.scope_timeout, &mut failures);
            for d in failures {
                self.scope_failures
                    .borrow_mut()
                    .entry(path.clone())
                    .or_insert(d);
            }
            scoped = std::cell::RefCell::new(HashMap::from([(path.clone(), facts)]));
            aliases.cache = &scoped;
        }
        let Some((sites, locals, members)) = aliases.with(path, |facts| {
            Some((
                facts.value_sites.clone(),
                facts.local_values.clone(),
                facts.member_values.clone(),
            ))
        }) else {
            return;
        };
        self.template_values(&aliases, top_owner, template, emit);
        if sites.is_empty() {
            return;
        }
        // Function ranges nest. Walk them in source order alongside the
        // sorted sites, pushing and popping each owner at most once.
        let mut owners: Vec<_> = self
            .source
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .collect();
        // Many classes may use the same method name. Index the declarations
        // once instead of scanning every namesake at each use of this.method.
        let mut methods = HashMap::new();
        if !members.is_empty() {
            for &method in owners.iter().filter(|s| s.kind == "method") {
                methods
                    .entry((method.source_start_byte, method.name.as_str()))
                    .and_modify(|target| *target = None)
                    .or_insert(Some(method));
            }
        }
        owners.sort_by_key(|s| (s.source_start_byte, std::cmp::Reverse(s.source_end_byte)));
        let mut owners = owners.into_iter().peekable();
        let mut active = Vec::new();
        let mut targets = HashMap::new();
        let source = self
            .modules
            .file(path)
            .filter(|f| f.svelte_module.is_none())
            .unwrap_or(self.source);
        for site in &sites {
            let (name, at) = site.read(&source.content);
            let member = members.get(&at);
            let target = if let Some(start) = member {
                methods.get(&(*start, name)).copied().flatten()
            } else if let Some(start) = locals.get(&at) {
                self.local_callable(name, *start)
            } else {
                *targets
                    .entry(name)
                    .or_insert_with(|| self.value_target(&aliases, name))
            };
            let Some(to) = target else {
                continue;
            };
            if to.kind != "function" && member.is_none() || !js(&to.language) {
                continue;
            }
            while let Some(owner) = owners.next_if(|s| s.source_start_byte <= at) {
                active.push(owner);
            }
            while active.last().is_some_and(|s| s.source_end_byte <= at) {
                active.pop();
            }
            let from = active.last().map_or(top_owner, |s| &s.id);
            let line = self.line_starts.partition_point(|&start| start <= at);
            let edge = self.value_edge(from, to, name, line, None);
            if let Some(sites) = self.sites {
                sites.token(&edge, name, at);
            }
            emit(edge);
        }
    }

    /// The names a component's template passes on. The markup is not part of
    /// the script, so each name is looked up in the script's own scope.
    fn template_values(
        &self,
        aliases: &Aliases<'_, 'c>,
        owner: &str,
        vue: &[vue::templates::TemplateValue<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        let svelte = &self.source.template_values;
        if vue.is_empty() && svelte.is_empty() {
            return;
        }
        let mut targets = HashMap::new();
        let mut resolve = |name: &str| {
            *targets.entry(name.to_owned()).or_insert_with(|| {
                self.value_target(aliases, name)
                    .filter(|to| to.kind == "function" && js(&to.language))
            })
        };
        for value in vue {
            let to = match value.target {
                Some(to) if to.kind == "method" => Some(to),
                // The registry has already resolved the exact setup-local
                // declaration. A module lookup could pick a different function.
                Some(to) if to.local => aliases.with(&to.file_path, |facts| {
                    (!facts.unstable_locals.contains(&to.source_start_byte)).then_some(to)
                }),
                Some(to) => resolve(&to.name).filter(|found| found.id == to.id),
                None => resolve(value.import.as_deref().unwrap_or(&value.name)),
            };
            let Some(to) = to else {
                continue;
            };
            let edge = self.value_edge(owner, to, &value.name, value.line, value.import.as_deref());
            if let Some(sites) = self.sites {
                match value.at {
                    Some(at) => sites.markup(&edge, &value.name, at),
                    None => sites.omit(&edge, 1),
                }
            }
            emit(edge);
        }
        for (at, name) in svelte {
            let Some(to) = resolve(name) else {
                continue;
            };
            let line = self.line_starts.partition_point(|start| start <= at);
            let edge = self.value_edge(owner, to, name, line, None);
            if let Some(sites) = self.sites {
                sites.markup(&edge, name, *at);
            }
            emit(edge);
        }
    }

    fn value_edge(
        &self,
        from: &str,
        to: &Symbol,
        name: &str,
        line: usize,
        import: Option<&str>,
    ) -> Relation {
        let path = &self.source.path;
        let (scope, resolution, confidence) = if to.file_path == *path {
            ("file", "exact", 1.0)
        } else if self.bindings.contains_key(import.unwrap_or(name)) {
            ("module", "import_resolved", 0.86)
        } else {
            ("module", "name_only", 0.7)
        };
        Relation {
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
            evidence: vec![Evidence::new(
                "javascript_value_reference",
                path,
                line,
                line,
                name,
            )],
            ..Default::default()
        }
    }

    fn value_target(&self, aliases: &Aliases<'_, 'c>, name: &str) -> Option<&'c Symbol> {
        let file = self.modules.file(&self.source.path)?;
        // Check the terminal declaration as well as the consuming name.
        // This also covers aliases and re-exports without changing calls.
        let to = self.resolve_value(aliases, file, name)?;
        if to.file_path != file.path || to.name != name {
            aliases.with(&to.file_path, |facts| {
                (!facts.unstable_values.contains(&to.name)).then_some(())
            })?;
        }
        Some(to)
    }

    fn resolve_value(
        &self,
        aliases: &Aliases<'_, 'c>,
        file: &'c File,
        name: &str,
    ) -> Option<&'c Symbol> {
        let (bound, imports, module, pattern) = aliases.with(&file.path, |facts| {
            if facts.unstable_values.contains(name) {
                return None;
            }
            Some((
                facts.binds(name),
                facts.imports.get(name).cloned(),
                facts.module,
                facts
                    .require_patterns
                    .get(name)
                    .copied()
                    .filter(|_| !facts.binds("require")),
            ))
        })?;
        if let Some(imports) = imports {
            let [import] = imports.as_slice() else {
                return None;
            };
            return Imported::of_import(self.modules, &file.path, import, name)?.target(aliases);
        }
        if let Some(start) = pattern {
            let binding = self.destructured(name, start)?;
            let member = binding.member.as_deref().unwrap_or(name);
            return Imported::of_binding(self.modules, binding, member).target(aliases);
        }
        if bound {
            return top_level_values(aliases, file, name)
                .or_else(|| alias_target(aliases, file, name));
        }
        // The instance inherits the module script's bindings. Its own
        // imports and declarations above always take precedence. The
        // module pass itself never sees instance-only names.
        if let Some(range) = &file.svelte_module {
            if let Some(binding) = self.bindings.get(name) {
                let member = binding.member.as_deref().unwrap_or(name);
                return Imported::of_binding(self.modules, binding, member).target(aliases);
            }
            let [target] = self.file.get(name)?.as_slice() else {
                return None;
            };
            // Only the module script's own facts tell of its writes.
            let rewritten = || {
                let mut cache = aliases.cache.borrow_mut();
                let facts = cache
                    .entry(format!("{}#module", file.path))
                    .or_insert_with(|| {
                        let script = crate::fallback::components::scope(file, range, true);
                        Scan::module_facts(&script, self.scope_timeout, &mut Vec::new())
                    });
                facts
                    .as_ref()
                    .is_none_or(|f| f.unstable_values.contains(name))
            };
            return (range.contains(&target.source_start_byte) && !rewritten()).then_some(*target);
        }
        // A classic script can refer to a unique global in another
        // classic script. A module's private declarations cannot match.
        if module || self.source.language != "JavaScript" {
            return None;
        }
        let [target] = self.global.get(name)?.as_slice() else {
            return None;
        };
        if target.language != "JavaScript" {
            return None;
        }
        let script = self.modules.file(&target.file_path)?;
        // The only declaration may span the whole program (including
        // both endpoints). Check the global's declaration directly, since
        // excluding its own scope would exclude the program as well.
        aliases.with(&script.path, |facts| {
            let [(_, range)] = facts.values.get(name)?.as_slice() else {
                return None;
            };
            (!facts.module && range.contains(&target.source_start_byte)).then_some(*target)
        })
    }

    // Whether an import of this file reaches a file that declares a const
    // alias, decided once per file from the module facts of the files its
    // imports resolve to, never from this file's own.
    fn imports_alias(&self) -> bool {
        *self.alias_gate.open.get_or_init(|| {
            let aliases = self.aliases();
            self.bindings
                .values()
                .any(|b| b.resolved.iter().any(|p| aliases.declares_any(p)))
        })
    }

    /// The function or class `name` names in the caller only through a
    /// const alias: one the import `binding` reaches, where `name` is the
    /// name in the imported module, or, without one, one this file
    /// declares at the top level. The caller must invoke the name where it
    /// refers to that module-level binding. The edge's target, confidence,
    /// reason, scope and resolution.
    pub(super) fn alias_edge(
        &self,
        from: Option<&Symbol>,
        name: &str,
        binding: Option<&imports::Binding<'_>>,
    ) -> Option<(&Symbol, f64, &'static str, &'static str, &'static str)> {
        if !js(&self.source.language) {
            return None;
        }
        let aliases = self.aliases();
        let path = self.source.path.as_str();
        // The target first, so this file is parsed for its scopes only
        // where an alias can apply.
        let (to, local) = match binding {
            Some(bound) => {
                if !self.imports_alias() {
                    return None;
                }
                let to = Imported::of_binding(self.modules, bound, name).through_alias(&aliases)?;
                // The caller's own spelling: the binding's local name.
                let local = self
                    .bindings
                    .iter()
                    .find(|(_, b)| std::ptr::addr_eq(*b, bound))
                    .map(|(local, _)| local.as_str())?;
                if aliases.type_only(path, local) {
                    return None;
                }
                (to, local)
            }
            None => (
                alias_target(&aliases, self.modules.file(path)?, name)?,
                name,
            ),
        };
        if from.is_some_and(|caller| caller.id == to.id)
            || !self.invokes_module_binding(&aliases, from, local)
        {
            return None;
        }
        Some(if to.file_path == self.source.path {
            (to, 0.9, SAME_FILE_ALIAS, "file", "exact")
        } else {
            (to, 0.86, IMPORTED_ALIAS, "module", "import_resolved")
        })
    }

    // Whether the caller invokes `name` where it refers to the file's
    // module-level binding of it. A file-scope call is one inside no
    // symbol of the file.
    fn invokes_module_binding(
        &self,
        aliases: &Aliases<'_, 'c>,
        from: Option<&Symbol>,
        name: &str,
    ) -> bool {
        let symbols = &self.source.symbols;
        let body = from.map_or(0..self.source.content.len(), |caller| {
            caller.source_start_byte..caller.source_end_byte
        });
        aliases
            .with(&self.source.path, |facts| {
                let source = self.modules.file(&self.source.path).unwrap_or(self.source);
                Some(facts.invoked.positions(source, name, body).any(|at| {
                    let owned = from.is_some()
                        || !symbols
                            .iter()
                            .any(|s| s.source_start_byte <= at && at < s.source_end_byte);
                    owned && facts.module_level(name, at)
                }))
            })
            .unwrap_or(false)
    }
}

impl Calls<'_> {
    pub(super) fn destructured(&self, name: &str, start: usize) -> Option<&imports::Binding<'_>> {
        self.bindings.get(name)?.destructured.as_ref()?.get(&start)
    }

    pub(super) fn local_callable(&self, name: &str, start: usize) -> Option<&Symbol> {
        self.file
            .get(name)?
            .iter()
            .copied()
            .find(|s| (s.kind == "function" || is_type(s)) && s.source_start_byte == start)
    }

    pub(super) fn restore_local_calls<'a>(
        &'a self,
        from: &Symbol,
        names: &mut std::collections::BTreeMap<&'a str, bool>,
    ) {
        let Some(uses) = self
            .js
            .get(self.source.path.as_str())
            .and_then(|s| s.bare.get(&from.id))
        else {
            return;
        };
        for (name, sites) in uses {
            if resolver::formerly_filtered(name)
                && sites
                    .locals
                    .iter()
                    .any(|pos| self.local_callable(name, *pos).is_some())
            {
                names.insert(name, false);
            }
        }
    }

    fn raw_use(
        &self,
        from: Option<&Symbol>,
        name: &str,
    ) -> Option<&crate::syntax::js_scopes::ScopedUse> {
        let id = from.map_or(&self.source.id, |s| &s.id);
        self.js
            .get(self.source.path.as_str())?
            .bare
            .get(id)?
            .get(name)
    }

    // Both engines attributed ambiguous nested calls to the wrapper.
    // Keep the old name-only lookup in that case until phase 2. The
    // child still resolves its own invocation through lexical call sites.
    fn legacy_nested_lookup(
        &self,
        from: &Symbol,
        name: &str,
        sites: &crate::syntax::js_scopes::ScopedUse,
        allow_methods: bool,
    ) -> bool {
        sites.nested_call
            && sites.locals.is_empty()
            && !sites.imported
            && !self.bindings.contains_key(name)
            && self.file.get(name).is_some_and(|items| {
                items
                    .iter()
                    .filter(|s| {
                        (s.kind == "function" || allow_methods && s.kind == "method")
                            && s.id != from.id
                            && (!s.local || reachable(from, s))
                    })
                    .nth(1)
                    .is_some()
                    && items.iter().any(|s| {
                        s.kind == "function"
                            && from.source_start_byte < s.source_start_byte
                            && s.source_end_byte <= from.source_end_byte
                    })
            })
    }

    pub(super) fn scoped_use(
        &self,
        from: Option<&Symbol>,
        name: &str,
    ) -> Option<&crate::syntax::js_scopes::ScopedUse> {
        self.raw_use(from, name).filter(|sites| {
            !crate::next::use_family(&self.source.language)
                || !from.is_some_and(|s| {
                    !self.nested_declaration(s, name)
                        && self.legacy_nested_lookup(s, name, sites, false)
                })
        })
    }

    fn block_only(&self, from: &Symbol, name: &str) -> bool {
        matches!(from.language.as_str(), "JavaScript" | "TypeScript")
            && !self.bindings.contains_key(name)
            && self.file.get(name).is_some_and(|items| {
                !items.is_empty()
                    && items
                        .iter()
                        .all(|item| item.local && !item.js_block.is_empty())
            })
    }

    pub(super) fn scoped_flow_use(
        &self,
        from: &Symbol,
        name: &str,
        offsets: &[usize],
    ) -> Option<crate::syntax::js_scopes::ScopedUse> {
        let sites = self.raw_use(Some(from), name)?;
        if !crate::next::use_family(&from.language) {
            return Some(sites.at(offsets));
        }
        // A return flow can still be attributed to the wrapper when a
        // direct child declaration prevents a corresponding CALLS edge.
        let mut usage = sites.at(offsets);
        // A separate direct call may use the same name. Only the selected
        // flow sites determine whether the nested use needs compatibility.
        usage.nested_call = sites.nested_call;
        if self.legacy_nested_lookup(from, name, &usage, true) {
            return None;
        }
        // The legacy flow scanner attributes a nested return to the enclosing
        // method even outside the block. Keep that existing flow and its
        // confidence for phase 1, without creating an accompanying call.
        if usage.imported && usage.locals.is_empty() && self.block_only(from, name) {
            return None;
        }
        Some(usage)
    }

    pub(super) fn nested_declaration(&self, owner: &Symbol, name: &str) -> bool {
        // Python class blocks contain only evaluated AST expressions.
        // Method headers cannot leak into that scan, so a decorator can
        // safely share a name with a method.
        !(owner.language == "Python" && owner.kind == "class")
            && self.children.contains(&(owner.id.as_str(), name))
    }

    // Bare arguments can be callbacks. A parameter or destructured local
    // is not the same-file function with the same spelling. Keep a real
    // call elsewhere in the caller even if a block shadows another use.
    fn shadowed_file_function(&self, caller: &Symbol, name: &str) -> bool {
        if !self.file.get(name).is_some_and(|items| {
            items.iter().any(|s| {
                (s.kind == "function"
                    || (s.kind == "class" && crate::next::use_family(&caller.language)))
                    && !s.local
                    && (s.container_id.is_empty()
                        || (caller.language == "Svelte"
                            && (s.id == caller.container_id.as_str()
                                || s.container_id == caller.container_id)))
            }) && !items.iter().any(|s| s.kind == "function" && s.local)
        }) {
            return false;
        }
        let mut cache = self.js_scripts.borrow_mut();
        let Some(facts) = self.module_facts(&mut cache, &self.source.path) else {
            return false;
        };
        let i = facts.bindings.partition_point(|(n, _)| n.as_str() < name);
        let scopes = || {
            facts.bindings[i..]
                .iter()
                .take_while(|(n, _)| n == name)
                .map(|(_, scope)| scope)
                .filter(|scope| **scope != facts.program)
        };
        // An extracted local function owns its own references. Anonymous
        // closures without a graph symbol still belong to the parent.
        let nested = || {
            self.source.symbols.iter().filter(|s| {
                caller.language == "Svelte"
                    && s.kind == "function"
                    && s.local
                    && s.container_id == caller.id
                    && caller.source_start_byte < s.source_start_byte
                    && s.source_end_byte <= caller.source_end_byte
            })
        };
        if scopes().next().is_none() && (caller.language != "Svelte" || nested().next().is_none()) {
            return false;
        }
        let body = caller.source_start_byte..caller.source_end_byte;
        let mut seen = false;
        for pos in facts.invoked.positions(self.source, name, body) {
            // A function in a block or an unindexed generator can appear
            // file-owned in the inventory. Its own declaration is the
            // binding we want, while any narrower binding still hides it.
            let nearest = scopes()
                .filter(|scope| scope.contains(&pos))
                .min_by_key(|scope| scope.len());
            let visible = nearest.is_none_or(|scope| {
                matches!(caller.language.as_str(), "JavaScript" | "TypeScript")
                    && self.file.get(name).is_some_and(|items| {
                        items.iter().any(|target| {
                            target.kind == "function"
                                && !target.local
                                && scope.contains(&target.source_start_byte)
                                && facts.declared_in(
                                    name,
                                    target.source_start_byte,
                                    &(target.source_start_byte..target.source_end_byte),
                                ) == Some(scope)
                        })
                    })
            });
            // A visible block declaration still belongs to its actual
            // caller. Re-enabling the name for every ancestor would add
            // calls from wrappers that never invoke it.
            if visible
                && !(nearest.is_some()
                    && matches!(caller.language.as_str(), "JavaScript" | "TypeScript")
                    && self.source.symbols.iter().any(|s| {
                        matches!(s.kind.as_str(), "function" | "method")
                            && caller.source_start_byte < s.source_start_byte
                            && s.source_end_byte < caller.source_end_byte
                            && (s.source_start_byte..s.source_end_byte).contains(&pos)
                    }))
                && !(caller.language == "Svelte"
                    && nested().any(|s| (s.source_start_byte..s.source_end_byte).contains(&pos)))
            {
                return false;
            }
            seen = true;
        }
        seen
    }

    pub(super) fn skip_name(&self, from: Option<&Symbol>, name: &str, block: &str) -> bool {
        let owner = from.map_or(&self.source.id, |s| &s.id);
        if self
            .stores
            .handled
            .get(owner)
            .is_some_and(|calls| calls.contains(name))
            // The same owner can call both a store and a block-local
            // function shadowing its import. Keep those local call sites.
            && !self
                .scoped_use(from, name)
                .is_some_and(|u| !u.locals.is_empty())
        {
            return true;
        }
        let Some(s) = from else { return false };
        // A nested declaration looks like a call in a text scan, even on
        // a shared line. Prefer lexical sites for imported and local names.
        let script = matches!(s.language.as_str(), "JavaScript" | "TypeScript")
            && crate::next::use_family(&s.language);
        // A nested listener can hide the action's own name. A callback
        // parameter can also hide a sibling function in the script.
        // Only suppress a name when every candidate use is shadowed.
        if s.language == "Svelte"
            && s.kind == "function"
            && s.name != name
            && crate::next::selected("Svelte")
            && !self.bindings.contains_key(name)
            && self.shadowed_file_function(s, name)
        {
            return true;
        }
        // A Svelte script retains exact offsets for nested declarations
        // even when the surrounding markup and module script are masked.
        let nested_script = s.language == "Svelte"
            && crate::next::selected("Svelte")
            && self.nested_declaration(s, name);
        if script || nested_script || (js(&s.language) && self.bindings.contains_key(name)) {
            if let Some(sites) = self.raw_use(from, name) {
                // A bare call outside a block has no local target. A
                // workspace name lookup must not resurrect that function.
                if sites.locals.is_empty()
                    && self.block_only(s, name)
                    && (self.nested_declaration(s, name)
                        || !self.legacy_nested_lookup(s, name, sites, false))
                {
                    return true;
                }
                if s.name != name {
                    return false;
                }
                // Same-named methods still need the imported-call check below.
            } else if self.file.get(name).is_some_and(|items| {
                items.iter().any(|target| {
                    target.kind == "function"
                        && s.source_start_byte < target.source_start_byte
                        && target.source_end_byte <= s.source_end_byte
                })
            }) || (script
                && s.name != name
                && !self.bindings.contains_key(name)
                && self.shadowed_file_function(s, name))
            {
                return true;
            }
        }
        if self.nested_declaration(s, name) {
            return true;
        }
        // A test or task block is never a call target, so a call spelled
        // like its name is a call of something else.
        if s.name != name
            || matches!(s.kind.as_str(), "test" | "task")
            || self
                .py
                .as_ref()
                .is_some_and(|py| py.method_calls_name(s, name, &self.source.symbols))
        {
            return false;
        }
        // Object method names are property keys. The header alone is not
        // a call, but the body can call a same-named module function.
        // An arrow with a single unparenthesized argument has no ')'.
        !(js(&s.language)
            && s.kind == "method"
            && (self.bindings.contains_key(name)
                || self.file.get(name).is_some_and(|items| {
                    items.iter().any(|item| {
                        item.kind == "function" && !item.local && item.container_id.is_empty()
                    })
                }))
            && !flows::params(s).contains(name)
            && block
                .find(')')
                .into_iter()
                .chain(block.find("=>"))
                .min()
                .is_some_and(|offset| {
                    resolver::scan_names(&block[offset + 1..], false, &s.language, false)
                        .contains_key(name)
                }))
    }

    pub(super) fn namespace_call(
        &self,
        from: Option<&Symbol>,
        full: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some((path, name)) = full.rsplit_once('.') else {
            return;
        };
        let Some(scan) = self.js.get(self.source.path.as_str()) else {
            return;
        };
        let id = from.map_or(&self.source.id, |s| &s.id);
        let accessible = |to: &&Symbol| {
            &to.id != id
                && (!to.local
                    || from.is_some_and(|s| {
                        s.file_path == to.file_path
                            && (s.start_line..=s.end_line).contains(&to.start_line)
                    }))
        };
        let mut resolve = |to: &Symbol, confidence: f64, reason: &str, cross_file: bool| {
            emit(Relation {
                from_id: id.clone(),
                to_id: to.id.clone(),
                kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                confidence: if from.is_none() {
                    confidence.min(0.8)
                } else {
                    confidence
                },
                reason: if from.is_none() {
                    "top-level call expression resolved to symbol"
                } else {
                    reason
                }
                .into(),
                relation_scope: if cross_file { "workspace" } else { "file" }.into(),
                resolution: if cross_file { "name_only" } else { "exact" }.into(),
                target_kind: "symbol".into(),
                ..Default::default()
            });
        };
        let same = self
            .file
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(accessible);
        let mut direct = same.clone().filter(|s| {
            (s.kind != "method" || s.qualified_name == full)
                && scan.namespace.get(&s.id).is_some_and(|n| n == path)
        });
        if let Some(to) = direct.next() {
            if direct.next().is_none() {
                resolve(
                    to,
                    0.92,
                    "namespace-qualified call resolved to same-file declaration",
                    false,
                );
            }
            return;
        }
        let (prefix, receiver) = path.rsplit_once('.').unwrap_or(("", path));
        let mut merged = same.filter(|to| {
            matches!(to.kind.as_str(), "function" | "method")
                && self.source.symbols.iter().any(|s| {
                    s.id == to.container_id
                        && s.name == receiver
                        && matches!(s.kind.as_str(), "class" | "enum" | "object")
                        && scan.namespace.get(&s.id).map_or("", String::as_str) == prefix
                })
        });
        if let Some(to) = merged.next() {
            if merged.next().is_none() {
                resolve(
                    to,
                    0.9,
                    "namespace-qualified call resolved to merged same-file declaration member",
                    false,
                );
            }
            return;
        }
        if from.is_some_and(|s| s.name == name || self.nested_declaration(s, name)) {
            return;
        }
        let mut foreign = self
            .global
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(accessible)
            .filter(|s| {
                s.kind != "method"
                    && s.file_path != self.source.path
                    && self
                        .js
                        .get(s.file_path.as_str())
                        .and_then(|scan| scan.namespace.get(&s.id))
                        .is_some_and(|n| n == path)
            });
        if let (Some(to), None) = (foreign.next(), foreign.next()) {
            resolve(
                to,
                0.8,
                "namespace-qualified call resolved to namespace member reopened in another file",
                true,
            );
        }
    }
}

#[test]
fn named_imports_respect_private_values_and_export_lists() {
    for (lang, ext) in [("TypeScript", "ts"), ("JavaScript", "js")] {
        for full in [false, true] {
            let file = |stem: &str, src: &str| File {
                path: format!("{stem}.{ext}"),
                id: format!("file:{stem}.{ext}"),
                language: lang.into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            };
            let mut inv = Inventory {
                full,
                files: vec![
                    file(
                        "lib",
                        "function hidden() { return 1 }
export function local() { return hidden() }
function listed() { return 2 }
export {listed};
function renamed() { return 3 }
export {renamed as publicName};
export function visible() { return 4 }",
                    ),
                    file("barrel", "export {visible as forwarded} from './lib';"),
                    file(
                        "caller",
                        "import {hidden, listed as pick, publicName} from './lib';
import {forwarded} from './barrel';
export function run() { hidden(); pick(); publicName(); forwarded(); }",
                    ),
                ],
                ..Default::default()
            };
            crate::populate(&mut inv);
            let names: HashMap<_, _> = inv
                .files
                .iter()
                .flat_map(|f| &f.symbols)
                .map(|s| (s.id.clone(), s.name.clone()))
                .collect();
            let mut actual = Vec::new();
            crate::next::link::resolve_with_sites(
                &mut inv,
                |r| {
                    if r.kind == "CALLS" {
                        if let (Some(from), Some(to)) = (names.get(&r.from_id), names.get(&r.to_id))
                        {
                            actual.push((from.as_str(), to.as_str()));
                        }
                    }
                },
                None,
            );
            actual.sort_unstable();
            assert_eq!(
                actual,
                [
                    ("local", "hidden"),
                    ("run", "listed"),
                    ("run", "renamed"),
                    ("run", "visible"),
                ],
                "{lang} full={full}"
            );
        }
    }
}

#[test]
fn script_callbacks_and_local_calls_respect_the_declared_scope() {
    for (lang, path) in [("JavaScript", "sample.js"), ("TypeScript", "sample.ts")] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: path.into(),
                id: format!("file:{path}"),
                language: lang.into(),
                content: br#"function transform() { return 1 }
function pass(f) { return f }
function callback() { return pass(transform) }
function mixed() { pass(transform); return transform() }
function shadow(transform) { return pass(transform) }
function object(o) { const { transform } = o; return pass(transform) }
function genuine(o) { if(o) { const { transform } = o; pass(transform) } return transform() }
function outer() { const local = () => 1; return local() }
function unused() { function nested() {} }
"#
                .to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let names: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        let mut actual = Vec::new();
        let mut references = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "X-ENTIRE:REFERENCES"
                    && names.get(&r.to_id).is_some_and(|name| name == "transform")
                {
                    references.push(names[&r.from_id].as_str());
                }
                if r.kind == "CALLS" {
                    if let (Some(from), Some(to)) = (names.get(&r.from_id), names.get(&r.to_id)) {
                        if matches!(to.as_str(), "transform" | "local" | "nested") {
                            actual.push((from.as_str(), to.as_str()));
                        }
                    }
                }
            },
            None,
        );
        references.sort_unstable();
        assert_eq!(references, ["callback", "mixed"], "{lang}");
        actual.sort_unstable();
        assert_eq!(
            actual,
            [
                ("genuine", "transform"),
                ("mixed", "transform"),
                ("outer", "local")
            ],
            "{lang}"
        );
    }
}

#[test]
fn svelte_nested_script_uses_lexical_calls() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "Counter.svelte".into(),
            id: "file:Counter.svelte".into(),
            language: "Svelte".into(),
            content: br#"<script>
function action(node) {
    const handler = () => 1;
    function listener() {}
    node.addEventListener('focus', listener);
    node.addEventListener('click', handler);
    handler();
}
function unused() { function nested() {} }
function other(handler) { handler() }
</script>
<button use:action>Run</button>"#
                .to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let names: HashMap<_, _> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && names
                    .get(&r.to_id)
                    .is_some_and(|s| matches!(s.as_str(), "handler" | "listener" | "nested"))
            {
                calls.push((names[&r.from_id].as_str(), names[&r.to_id].as_str()));
            }
        },
        None,
    );
    if crate::next::selected("Svelte") {
        assert_eq!(calls, [("action", "handler")]);
    } else {
        assert!(calls.is_empty());
    }
}

#[test]
fn svelte_nested_listener_distinguishes_action_from_local_value() {
    if !crate::next::selected("Svelte") {
        return;
    }
    for shadow in [true, false] {
        let local = if shadow { "let tooltip = null;" } else { "" };
        let direct = if shadow { "" } else { "resolve();" };
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                path: "Action.svelte".into(),
                id: "file:Action.svelte".into(),
                language: "Svelte".into(),
                content: format!(
                    r#"<script>
function tooltip(node) {{
    {local}
    function onEnter() {{
        node.appendChild(tooltip);
    }}
    node.addEventListener('mouseenter',onEnter);
}}
function resolve() {{}}
function outer() {{
    const inner = () => resolve();
    {direct}
    return inner;
}}
function delay(value) {{
    {direct}
    return new Promise(resolve => setTimeout(() => resolve(value), 0));
}}
</script><button use:tooltip></button>"#
                )
                .into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let id = |name: &str| {
            inv.files[0]
                .symbols
                .iter()
                .find(|s| s.name == name)
                .expect("function")
                .id
                .clone()
        };
        let from = id("onEnter");
        let target = id("tooltip");
        let delay = id("delay");
        let resolve = id("resolve");
        let outer = id("outer");
        let inner = id("inner");
        let mut nested = (false, false);
        let mut emits_callback = false;
        let mut referenced = false;
        crate::next::link::resolve_with_sites(
            &mut inv,
            |r| {
                if r.kind == "CALLS" && r.to_id == resolve {
                    nested.0 |= r.from_id == outer;
                    nested.1 |= r.from_id == inner;
                }
                if r.kind == "CALLS" && r.from_id == delay && r.to_id == resolve {
                    emits_callback = true;
                }
                if r.from_id == from && r.to_id == target {
                    // appendChild receives tooltip as a value. It never invokes it.
                    assert_ne!(r.kind, "CALLS");
                    referenced |= r.kind == "X-ENTIRE:REFERENCES";
                }
            },
            None,
        );
        assert_eq!(referenced, !shadow);
        assert_eq!(emits_callback, !shadow);
        assert_eq!(nested, (!shadow, true));
    }
}

#[cfg(test)]
#[path = "phase1_calls.rs"]
mod phase1_calls;
