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

            #[cfg(test)]
            FACT_PARSES.with(|p| *p.borrow_mut().entry(path.to_owned()).or_default() += 1);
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
        && crate::next::registered(&file.language))
        || (file.language == "Svelte");
    file.symbols
        .iter()
        .filter(|s| {
            s.kind == "function"
                && ((!s.local && resolver::ignored_call(s.name.as_bytes(), false))
                    || (s.local && local_script))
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
            || !crate::next::registered(&self.source.language)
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
            if resolver::ignored_call(name.as_bytes(), false)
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
            !crate::next::registered(&self.source.language)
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
            // An unrelated block-local arrow can be the only callable
            // symbol here. A const alias has no callable row of its own.
            && self.alias_edge(Some(from), name, None).is_none()
    }

    pub(super) fn scoped_flow_use(
        &self,
        from: &Symbol,
        name: &str,
        offsets: &[usize],
    ) -> Option<crate::syntax::js_scopes::ScopedUse> {
        let sites = self.raw_use(Some(from), name)?;
        if !crate::next::registered(&from.language) {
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
                s.kind == "function"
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
            && crate::next::registered(&s.language);
        // A nested listener can hide the action's own name. A callback
        // parameter can also hide a sibling function in the script.
        // Only suppress a name when every candidate use is shadowed.
        if s.language == "Svelte"
            && s.kind == "function"
            && s.name != name
            && !self.bindings.contains_key(name)
            && self.shadowed_file_function(s, name)
        {
            return true;
        }
        // A Svelte script retains exact offsets for nested declarations
        // even when the surrounding markup and module script are masked.
        let nested_script = s.language == "Svelte" && self.nested_declaration(s, name);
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
                    resolver::scan_names(&block[offset + 1..], false, false, false)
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
    {
        assert_eq!(calls, [("action", "handler")]);
    }
}

#[test]
fn svelte_nested_listener_distinguishes_action_from_local_value() {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory(files: &[(&str, &str)], full: bool) -> Inventory {
        let mut inv = Inventory {
            full,
            key: "local/unit".into(),
            ..Default::default()
        };
        for &(path, text) in files {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: if path.ends_with(".js") {
                    "JavaScript"
                } else {
                    "TypeScript"
                }
                .into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        inv
    }

    // CALLS, CONSTRUCTS and EXTENDS of a JavaScript and TypeScript project.
    fn relations(files: &[(&str, &str)], full: bool) -> Vec<String> {
        let inv = inventory(files, full);
        let name = |id: &str| {
            inv.files
                .iter()
                .flat_map(|f| f.symbols.iter().map(move |s| (f, s)))
                .find(|(_, s)| s.id == id)
                .map_or_else(
                    || id.trim_start_matches("local/unit:").to_owned(),
                    |(f, s)| format!("{}:{}", f.path, s.qualified_name),
                )
        };
        let mut rows = Vec::new();
        resolve(&inv, &mut |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "EXTENDS") {
                rows.push(format!(
                    "{} {} -> {} {}",
                    r.kind,
                    name(&r.from_id),
                    name(&r.to_id),
                    r.resolution
                ));
            }
        });
        rows.sort();
        rows.dedup();
        rows
    }

    fn assert_rows(rows: &[String], expected: &[&str]) {
        for row in expected {
            assert!(rows.contains(&row.to_string()), "{row} missing: {rows:#?}");
        }
    }

    // No relation leaves `from`, so none of its calls was taken for an alias.
    fn assert_silent(rows: &[String], from: &str) {
        let prefix = format!(" {from} -> ");
        assert!(
            !rows.iter().any(|r| r.contains(&prefix)),
            "{from}: {rows:#?}"
        );
    }

    const BASE: &str = "export function baseRun(): number {\n  return 1;\n}\n\n\
        export class BaseStore {}\n";

    #[test]
    fn javascript_imported_values_and_commonjs_exports() {
        use std::collections::BTreeSet;
        let files = [
            (
                "lib.js",
                r#"function fn() {}
module.exports = {fn, other: fn};
module.exports.extra = fn;
exports.fn = fn;
module.exports = fn;"#,
            ),
            (
                "typed.ts",
                "export function transform(x: number) { return x; }",
            ),
            (
                "use.js",
                r#"const { fn: callback } = require("./lib");
const { transform } = require("./typed");
function use() { register(callback); }
function map(xs) { xs.map(transform); }
function shadow(callback) { register(callback); }
function outer() {
    function inner() { register(callback); }
    return { callback };
}
function fake(module) { module.exports = { callback }; }
module.exports = { x: register(callback) };
"#,
            ),
            (
                "esm.js",
                r#"import { transform as convert } from "./typed.ts";
function viaES() { register(convert); }"#,
            ),
            (
                "write.js",
                r#"let {fn} = require("./lib");
fn = other;
function mutated() { register(fn); }"#,
            ),
            (
                "fake.js",
                r#"function require() { return {}; }
const {fn} = require("./lib");
function custom() { register(fn); }"#,
            ),
        ];
        for full in [false, true] {
            let inv = inventory(&files, full);
            let mut refs = BTreeSet::new();
            resolve(&inv, &mut |edge| {
                if !edge.to_id.ends_with(":fn") && !edge.to_id.ends_with(":transform") {
                    return;
                }
                assert_ne!(edge.kind, "CALLS", "{}", edge.from_id);
                if edge.kind == "X-ENTIRE:REFERENCES" {
                    refs.insert((
                        edge.from_id
                            .rsplit(':')
                            .next()
                            .unwrap_or_default()
                            .to_owned(),
                        edge.to_id.rsplit(':').next().unwrap_or_default().to_owned(),
                    ));
                }
            });
            assert_eq!(
                refs,
                BTreeSet::from(
                    [
                        ("use", "fn"),
                        ("inner", "fn"),
                        ("outer", "fn"),
                        ("fake", "fn"),
                        ("use.js", "fn"),
                        ("map", "transform"),
                        ("viaES", "transform"),
                    ]
                    .map(|(from, to)| (from.to_owned(), to.to_owned()))
                ),
                "full={full}"
            );
        }
    }

    #[test]
    fn javascript_local_function_values_follow_their_bindings() {
        use std::collections::BTreeSet;
        let files = [(
            "local.js",
            r#"
function outer() { const cb = () => {}; register(cb); }
function expression() { const handler = function () {}; return { handler }; }
function many() { const first = () => 1, second = () => 2; register(first, second); }
function mutable() { let changed = () => {}; changed = other; register(changed); }
function block() { const pick = () => {}; { const pick = 0; register(pick); } }
function nesting() { const work = () => {}; function inner() { register(work); } }
function mixed() { const both = () => {}; register(both); both(); }
"#,
        )];
        for full in [false, true] {
            let inv = inventory(&files, full);
            let symbols = &inv.files[0].symbols;
            let name = |id: &str| symbols.iter().find(|s| s.id == id).map(|s| s.name.as_str());
            let mut refs = BTreeSet::new();
            let mut calls = BTreeSet::new();
            resolve(&inv, &mut |edge| {
                let (Some(from), Some(to)) = (name(&edge.from_id), name(&edge.to_id)) else {
                    return;
                };
                match edge.kind.as_str() {
                    "X-ENTIRE:REFERENCES" => {
                        refs.insert((from, to));
                    }
                    "CALLS"
                        if matches!(
                            to,
                            "cb" | "handler"
                                | "first"
                                | "second"
                                | "changed"
                                | "pick"
                                | "work"
                                | "both"
                        ) =>
                    {
                        calls.insert((from, to));
                    }
                    _ => {}
                }
            });
            assert_eq!(
                refs,
                BTreeSet::from([
                    ("outer", "cb"),
                    ("expression", "handler"),
                    ("many", "first"),
                    ("many", "second"),
                    ("inner", "work"),
                    ("mixed", "both")
                ]),
                "full={full}"
            );
            assert_eq!(calls, BTreeSet::from([("mixed", "both")]), "full={full}");
        }
    }

    #[test]
    fn typescript_values_follow_runtime_bindings_and_preserve_direct_calls() {
        let files = [
            (
                "lib.ts",
                "export function transform(x: number) { return x; }",
            ),
            (
                "use.ts",
                r#"import { transform as fn } from "./lib";
function pass(xs: number[]) { return xs.map(fn); }
function def(cb: typeof fn = fn) { return cb; }
function fallback(opts: {fn?: typeof fn}) { return opts.fn ?? fn; }
const arrow = () => fn;
function wrapped() { use((fn as typeof fn)!); }
function shadow(fn: typeof import("./lib").transform) { register(fn); }
function key() { return {fn: 42}; }
function mixed() { register(fn); fn(1); }
function store() { return { handler: fn }; }
function local() { const fn = () => 2; register(fn); }
"#,
            ),
            (
                "type.ts",
                r#"import type { transform as fn } from "./lib";
function invalid() { register(fn); }"#,
            ),
            // The scope walk succeeds without retaining any scope facts.
            // The imported callback still has to be resolved.
            (
                "simple.ts",
                r#"import { transform } from "./lib";
export function simple(reg: (cb: typeof transform) => void) { reg(transform); }"#,
            ),
        ];
        for full in [false, true] {
            let inv = inventory(&files, full);
            let target = &inv.files[0].symbols[0].id;
            let mut rows = Vec::new();
            resolve(&inv, &mut |r| {
                if &r.to_id == target && matches!(r.kind.as_str(), "CALLS" | "X-ENTIRE:REFERENCES")
                {
                    rows.push(format!(
                        "{} {}",
                        r.kind,
                        r.from_id.rsplit(':').next().unwrap_or_default()
                    ));
                }
            });
            rows.sort();
            assert_eq!(
                rows,
                [
                    "CALLS mixed",
                    "X-ENTIRE:REFERENCES arrow",
                    "X-ENTIRE:REFERENCES def",
                    "X-ENTIRE:REFERENCES fallback",
                    "X-ENTIRE:REFERENCES mixed",
                    "X-ENTIRE:REFERENCES pass",
                    "X-ENTIRE:REFERENCES simple",
                    "X-ENTIRE:REFERENCES store",
                    "X-ENTIRE:REFERENCES wrapped",
                ],
                "full={full}"
            );
        }
    }

    #[test]
    fn javascript_function_values_are_not_calls() {
        use std::collections::BTreeSet;
        let files = [
            ("lib.js", "export function transform(x) { return x; }"),
            (
                "use.js",
                r#"import { transform as fn } from "./lib.js";
function pass() { register(fn); }
function store() { return {fn, other: fn}; }
function fallback(opts) { return opts.fn ?? fn; }
function both() { register(fn); fn(); }
function shadow(fn) { register(fn); }
function nested() { { const fn = 1; register(fn); } }
function property(o) { register(o.fn); }
function key() { return {fn: 1}; }
function strings() { register("fn"); /* register(fn) */ }
function comments() { register(/* value */ (fn)); }
function replaced() {}
replaced = other;
function unknown() { register(replaced); }
"#,
            ),
        ];
        for full in [false, true] {
            let inv = inventory(&files, full);
            let target = &inv.files[0].symbols[0].id;
            let mut calls = BTreeSet::new();
            let mut refs = BTreeSet::new();
            resolve(&inv, &mut |edge| {
                assert!(!(edge.kind == "X-ENTIRE:REFERENCES" && edge.to_id.ends_with(":replaced")));
                if &edge.to_id != target {
                    return;
                }
                let from = edge
                    .from_id
                    .rsplit(':')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                match edge.kind.as_str() {
                    "CALLS" => {
                        calls.insert(from);
                    }
                    "X-ENTIRE:REFERENCES" => {
                        refs.insert(from);
                    }
                    _ => {}
                }
            });
            assert_eq!(calls, BTreeSet::from(["both".to_owned()]));
            assert_eq!(
                refs,
                BTreeSet::from(["pass", "store", "fallback", "both", "comments"].map(String::from))
            );
        }
    }

    #[test]
    fn a_const_alias_leads_to_its_target_through_imports() {
        let alias = "import { baseRun, BaseStore } from \"./base\";\n\
            export const run = baseRun;\n\
            export const Store = BaseStore;\n\
            const runLocal = baseRun;\n\
            export { runLocal };\n\
            const runTwice = run;\n\
            export { runTwice as runAgain };\n";
        let user = "import { run, Store, runLocal, runAgain } from \"./alias\";\n\
            export function callRun(): void {\n  run();\n}\n\
            export function callLocal(): void {\n  runLocal();\n}\n\
            export function callRenamed(): void {\n  runAgain();\n}\n\
            export function construct(): void {\n  new Store();\n}\n\
            export class FileStore extends Store {}\n";
        let files = [("base.ts", BASE), ("alias.ts", alias), ("use.ts", user)];
        let calls = [
            "CALLS use.ts:callRun -> base.ts:baseRun import_resolved",
            "CALLS use.ts:callLocal -> base.ts:baseRun import_resolved",
            "CALLS use.ts:callRenamed -> base.ts:baseRun import_resolved",
            "CONSTRUCTS use.ts:construct -> base.ts:BaseStore import_resolved",
        ];
        let full = relations(&files, true);
        assert_rows(&full, &calls);
        assert_rows(
            &full,
            &["EXTENDS use.ts:FileStore -> base.ts:BaseStore name_only"],
        );
        assert!(!full.iter().any(|r| r.contains("external")), "{full:#?}");
        // Fast resolves calls and constructions the same way.
        assert_rows(&relations(&files, false), &calls);
    }

    #[test]
    fn an_alias_reaches_through_re_exports_and_beside_a_type() {
        // A barrel re-exports the aliases, by name and by star. A type of
        // the same name may stand beside the value alias of a class.
        let alias = "import { baseRun, BaseStore } from \"./base\";\n\
            export const run = baseRun;\n\
            export const Store = BaseStore;\n\
            export const Typed = BaseStore;\n\
            export type Typed = BaseStore;\n";
        let named = "export { run, Store } from \"./alias\";\n";
        let star = "export * from \"./alias\";\n";
        let user = "import { run } from \"./named\";\n\
            import { Store, Typed } from \"./star\";\n\
            export function viaNamed(): void {\n  run();\n}\n\
            export function viaStar(): void {\n  new Store();\n}\n\
            export class Derived extends Typed {}\n";
        for full in [true, false] {
            let rows = relations(
                &[
                    ("base.ts", BASE),
                    ("alias.ts", alias),
                    ("named.ts", named),
                    ("star.ts", star),
                    ("use.ts", user),
                ],
                full,
            );
            assert_rows(
                &rows,
                &[
                    "CALLS use.ts:viaNamed -> base.ts:baseRun import_resolved",
                    "CONSTRUCTS use.ts:viaStar -> base.ts:BaseStore import_resolved",
                ],
            );
            if full {
                assert_rows(
                    &rows,
                    &["EXTENDS use.ts:Derived -> base.ts:BaseStore name_only"],
                );
            }
        }
    }

    #[test]
    fn an_extends_clause_follows_a_renaming_import() {
        // A default import and a renaming re-export name a class under
        // another name, as a const alias does.
        let base = "export default class EsmBase {}\nexport class Base {}\n";
        let named = "export { Base as Renamed } from \"./base\";\n";
        let user = "import EsmLocal from \"./base\";\n\
            import { Renamed } from \"./named\";\n\
            export class ViaDefault extends EsmLocal {}\n\
            export class ViaRename extends Renamed {}\n";
        let rows = relations(
            &[("base.ts", base), ("named.ts", named), ("use.ts", user)],
            true,
        );
        assert_rows(
            &rows,
            &[
                "EXTENDS use.ts:ViaDefault -> base.ts:EsmBase name_only",
                "EXTENDS use.ts:ViaRename -> base.ts:Base name_only",
            ],
        );
    }

    #[test]
    fn a_const_alias_leads_to_its_target_in_its_own_file() {
        let alias = "import { baseRun, BaseStore } from \"./base\";\n\
            const run = baseRun;\n\
            const Store = BaseStore;\n\
            function local(): number {\n  return 2;\n}\n\
            const near = local;\n\
            export function callImported(): void {\n  run();\n}\n\
            export function callLocal(): void {\n  near();\n}\n\
            export function construct(): void {\n  new Store();\n}\n\
            export function shadowed(run: () => number): void {\n  run();\n}\n\
            export function inner(): void {\n  const Store = Object;\n  new Store();\n}\n\
            export class LocalStore extends Store {}\n";
        let files = [("base.ts", BASE), ("alias.ts", alias)];
        let calls = [
            "CALLS alias.ts:callImported -> base.ts:baseRun import_resolved",
            "CALLS alias.ts:callLocal -> alias.ts:local exact",
            "CONSTRUCTS alias.ts:construct -> base.ts:BaseStore import_resolved",
        ];
        for full in [true, false] {
            let rows = relations(&files, full);
            assert_rows(&rows, &calls);
            // A parameter or a local of the same name hides the alias.
            assert_silent(&rows, "alias.ts:shadowed");
            assert_silent(&rows, "alias.ts:inner");
            if full {
                assert_rows(
                    &rows,
                    &["EXTENDS alias.ts:LocalStore -> base.ts:BaseStore name_only"],
                );
            }
        }
    }

    #[test]
    fn javascript_export_clauses_and_defaults_export_an_alias() {
        let base = "export function baseRun() {\n  return 1;\n}\nexport class BaseStore {}\n";
        let alias = "import { baseRun, BaseStore } from \"./base.js\";\n\
            const run = baseRun;\n\
            const Store = BaseStore;\n\
            export { run, Store };\n\
            export default run;\n";
        let user = "import runDefault, { run, Store } from \"./alias.js\";\n\
            export function callNamed() {\n  run();\n}\n\
            export function callDefault() {\n  runDefault();\n}\n\
            export function construct() {\n  return new Store();\n}\n\
            export class FileStore extends Store {}\n";
        let rows = relations(
            &[("base.js", base), ("alias.js", alias), ("use.js", user)],
            true,
        );
        assert_rows(
            &rows,
            &[
                "CALLS use.js:callNamed -> base.js:baseRun import_resolved",
                "CALLS use.js:callDefault -> base.js:baseRun import_resolved",
                "CONSTRUCTS use.js:construct -> base.js:BaseStore import_resolved",
                "EXTENDS use.js:FileStore -> base.js:BaseStore name_only",
            ],
        );
    }

    #[test]
    fn other_declarations_are_values_not_aliases() {
        // A call, a member access, an assertion, a cycle, an unknown name,
        // let and var, a name the file does not export, one it exports
        // under another name or only as a type: none decides a target.
        let alias = "import { baseRun, BaseStore } from \"./base\";\n\
            export const made = makeRunner();\n\
            export const member = BaseStore.prototype.constructor;\n\
            export const asserted = baseRun as () => number;\n\
            export const loopA = loopB;\n\
            export const loopB = loopA;\n\
            export const unknown = missing;\n\
            export let mutable = baseRun;\n\
            export var hoisted = baseRun;\n\
            export const Made = makeStore();\n\
            const hidden = baseRun;\n\
            const renamed = baseRun;\n\
            export { renamed as other };\n\
            const typed = baseRun;\n\
            export type { typed };\n\
            function makeRunner() {\n  return baseRun;\n}\n\
            function makeStore() {\n  return BaseStore;\n}\n";
        let names = [
            "made", "member", "asserted", "loopA", "unknown", "mutable", "hoisted", "hidden",
            "renamed", "typed",
        ];
        let mut user = format!(
            "import {{ {}, Made }} from \"./alias\";\n",
            names.join(", ")
        );
        for name in names {
            user.push_str(&format!(
                "export function use_{name}(): void {{\n  {name}();\n}}\n"
            ));
        }
        user.push_str("export class Derived extends Made {}\n");
        for full in [true, false] {
            let rows = relations(
                &[("base.ts", BASE), ("alias.ts", alias), ("use.ts", &user)],
                full,
            );
            for name in names {
                assert_silent(&rows, &format!("use.ts:use_{name}"));
            }
            assert!(
                !rows.iter().any(|r| r.contains("use.ts:Derived -> base.ts")),
                "{rows:#?}"
            );
        }
    }

    #[test]
    fn alias_chains_are_followed_to_a_depth_limit() {
        // A chain of `links` aliases, the last one reached through an import.
        let chain = |links: usize| {
            let mut text =
                String::from("import { baseRun } from \"./base\";\nconst a0 = baseRun;\n");
            for i in 1..links {
                text.push_str(&format!("const a{i} = a{};\n", i - 1));
            }
            text.push_str(&format!("export {{ a{} as last }};\n", links - 1));
            text
        };
        let user =
            "import { last } from \"./chain\";\nexport function caller(): void {\n  last();\n}\n";
        for full in [true, false] {
            let within = chain(ALIAS_DEPTH);
            let rows = relations(
                &[("base.ts", BASE), ("chain.ts", &within), ("use.ts", user)],
                full,
            );
            assert_rows(
                &rows,
                &["CALLS use.ts:caller -> base.ts:baseRun import_resolved"],
            );
            let beyond = chain(ALIAS_DEPTH + 1);
            let rows = relations(
                &[("base.ts", BASE), ("chain.ts", &beyond), ("use.ts", user)],
                full,
            );
            assert_silent(&rows, "use.ts:caller");
        }
    }

    #[test]
    fn a_plain_import_keeps_its_own_reason() {
        // No const alias on the way: the ordinary import resolution answers.
        let user = "import { baseRun, BaseStore } from \"./base\";\n\
            export function call(): void {\n  baseRun();\n  new BaseStore();\n}\n";
        for full in [false, true] {
            let inv = inventory(&[("base.ts", BASE), ("use.ts", user)], full);
            let mut reasons = Vec::new();
            resolve(&inv, &mut |r| {
                if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                    reasons.push(r.reason.clone());
                }
            });
            assert_eq!(reasons.len(), 2, "{reasons:?}");
            assert!(
                !reasons
                    .iter()
                    .any(|r| r == IMPORTED_ALIAS || r == SAME_FILE_ALIAS),
                "full={full}: {reasons:?}"
            );
        }
    }

    // Relations of `kinds` in the full profile, each endpoint with its
    // kind, so a const and a type of one name stay apart.
    fn typed(files: &[(&str, &str)], kinds: &[&str]) -> Vec<String> {
        typed_in(files, kinds, true)
    }

    fn typed_in(files: &[(&str, &str)], kinds: &[&str], full: bool) -> Vec<String> {
        let inv = inventory(files, full);
        let name = |id: &str| {
            inv.files
                .iter()
                .flat_map(|f| f.symbols.iter().map(move |s| (f, s)))
                .find(|(_, s)| s.id == id)
                .map_or_else(
                    || id.trim_start_matches("local/unit:").to_owned(),
                    |(f, s)| format!("{}:{}[{}]", f.path, s.qualified_name, s.kind),
                )
        };
        let mut rows = Vec::new();
        resolve(&inv, &mut |r| {
            if kinds.contains(&r.kind.as_str()) {
                rows.push(format!(
                    "{} {} -> {} {} {}",
                    r.kind,
                    name(&r.from_id),
                    name(&r.to_id),
                    r.resolution,
                    r.confidence
                ));
            }
        });
        rows.sort();
        rows.dedup();
        rows
    }

    const HERITAGE: &[&str] = &["EXTENDS", "IMPLEMENTS", "INHERITS"];

    // The rows of `rows` whose relation leaves a symbol of `path`.
    fn leaving<'r>(rows: &'r [String], path: &str) -> Vec<&'r str> {
        let from = format!(" {path}:");
        rows.iter()
            .filter(|r| r.contains(&from) && r.find(&from) < r.find(" -> "))
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn type_positions_never_bind_through_a_const_alias() {
        // A const and a type share each name. Only a class's `extends`
        // clause names the value; an interface's `extends` and an
        // `implements` clause name the type.
        let merge = "import { BaseStore } from \"./base\";\n\
            export const MStore = BaseStore;\n\
            export interface MStore { kind: string }\n\
            export interface Local extends MStore {}\n";
        let user = "import { MStore } from \"./merge\";\n\
            export interface Viewer extends MStore {}\n\
            export class Impl implements MStore { kind = \"x\"; }\n\
            export class Sub extends MStore {}\n";
        let typed_merge = "import { BaseStore } from \"./base\";\n\
            export const TStore = BaseStore;\n\
            export type TStore = { kind: string };\n\
            export interface IFace extends TStore {}\n";
        let typed_user = "import { TStore } from \"./typed\";\n\
            export class Impl2 implements TStore { kind = \"x\"; }\n\
            export class Sub2 extends TStore {}\n";
        let rows = typed(
            &[
                ("base.ts", BASE),
                ("merge.ts", merge),
                ("use.ts", user),
                ("typed.ts", typed_merge),
                ("typed_use.ts", typed_user),
            ],
            HERITAGE,
        );
        let mut expected = vec![
            "EXTENDS merge.ts:Local[interface] -> merge.ts:MStore[interface] exact 0.9",
            "EXTENDS typed.ts:IFace[interface] -> typed.ts:TStore[type] exact 0.9",
            "EXTENDS typed_use.ts:Sub2[class] -> base.ts:BaseStore[class] name_only 0.85",
            "EXTENDS use.ts:Sub[class] -> base.ts:BaseStore[class] name_only 0.85",
            "EXTENDS use.ts:Viewer[interface] -> merge.ts:MStore[interface] name_only 0.85",
            "IMPLEMENTS typed_use.ts:Impl2[class] -> typed.ts:TStore[type] name_only 0.85",
            "IMPLEMENTS use.ts:Impl[class] -> merge.ts:MStore[interface] name_only 0.85",
            "INHERITS merge.ts:Local[interface] -> merge.ts:MStore[interface] exact 0.9",
            "INHERITS typed.ts:IFace[interface] -> typed.ts:TStore[type] exact 0.9",
            "INHERITS typed_use.ts:Sub2[class] -> base.ts:BaseStore[class] name_only 0.85",
            "INHERITS use.ts:Sub[class] -> base.ts:BaseStore[class] name_only 0.85",
            "INHERITS use.ts:Viewer[interface] -> merge.ts:MStore[interface] name_only 0.85",
        ];
        expected.sort_unstable();
        assert_eq!(rows, expected);
    }

    #[test]
    fn an_alias_alone_binds_only_where_a_value_is_named() {
        let base = "export class BaseStore {\n  static create(): BaseStore {\n    \
            return new BaseStore();\n  }\n}\n";
        let alone = "import { BaseStore } from \"./base\";\n\
            export const Store = BaseStore;\n\
            export class Paren extends (Store) {}\n\
            export class Mixed extends mixin(Store) {}\n\
            export interface I extends Store {}\n\
            let x: Store;\n\
            export function f(s: Store): void {}\n\
            export function g(): void { new Store<number>(); }\n\
            export function h(): void { Store.create(); }\n\
            function mixin<T>(b: T): T { return b; }\n";
        let ns_alias = "import { BaseStore } from \"./base\";\nexport const Store = BaseStore;\n";
        let ns = "import * as ns from \"./nsalias\";\nexport class NsSub extends ns.Store {}\n";
        let view = "import { Store } from \"./alone\";\n\
            export function View() { return <Store />; }\n";
        let rows = typed(
            &[
                ("base.ts", base),
                ("alone.ts", alone),
                ("nsalias.ts", ns_alias),
                ("ns.ts", ns),
                ("view.tsx", view),
            ],
            &[
                "EXTENDS",
                "IMPLEMENTS",
                "INHERITS",
                "CALLS",
                "CONSTRUCTS",
                "USES_TYPE",
                "PARAM_TYPE",
            ],
        );
        // A parenthesized base and a construction name the value. The
        // mixin call's argument, an interface's `extends`, the annotations
        // and `ns.Store` keep what they have without the alias: the
        // unresolved name. `Store.create()` reaches no static method and
        // `<Store />` renders nothing through the alias: neither has an edge.
        let mut expected = vec![
            "CONSTRUCTS alone.ts:g[function] -> base.ts:BaseStore[class] import_resolved 0.86",
            "EXTENDS alone.ts:I[interface] -> external:type:Store name_only 0.8",
            "EXTENDS alone.ts:Mixed[class] -> external:type:Store name_only 0.8",
            "EXTENDS alone.ts:Mixed[class] -> external:type:mixin name_only 0.8",
            "EXTENDS alone.ts:Paren[class] -> base.ts:BaseStore[class] name_only 0.85",
            "INHERITS alone.ts:I[interface] -> external:type:Store name_only 0.8",
            "INHERITS alone.ts:Mixed[class] -> external:type:Store name_only 0.8",
            "INHERITS alone.ts:Mixed[class] -> external:type:mixin name_only 0.8",
            "INHERITS alone.ts:Paren[class] -> base.ts:BaseStore[class] name_only 0.85",
        ];
        expected.sort_unstable();
        assert_eq!(leaving(&rows, "alone.ts"), expected);
        assert_eq!(
            leaving(&rows, "ns.ts"),
            [
                "EXTENDS ns.ts:NsSub[class] -> external:type:Store name_only 0.8",
                "INHERITS ns.ts:NsSub[class] -> external:type:Store name_only 0.8",
            ]
        );
        assert_eq!(leaving(&rows, "view.tsx"), Vec::<&str>::new());
    }

    #[test]
    fn decorated_abstract_and_enclosing_classes_extend_the_alias_value() {
        // A class nested in a method has its own heritage; the enclosing
        // class's clause is the one that names the alias.
        let source = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\n\
            function dec(c: any) { return c; }\n\
            @dec\nexport class Deco extends Store {}\n\
            export abstract class Abs extends Store {}\n\
            export class Outer extends Store {\n  \
            make() { return class Inner extends Other {}; }\n}\n\
            class Other {}\n";
        let rows = typed(&[("base.ts", BASE), ("deco.ts", source)], &["EXTENDS"]);
        assert_eq!(
            leaving(&rows, "deco.ts"),
            [
                "EXTENDS deco.ts:Abs[class] -> base.ts:BaseStore[class] name_only 0.85",
                "EXTENDS deco.ts:Deco[class] -> base.ts:BaseStore[class] name_only 0.85",
                "EXTENDS deco.ts:Inner[class] -> deco.ts:Other[class] exact 0.9",
                "EXTENDS deco.ts:Outer[class] -> base.ts:BaseStore[class] name_only 0.85",
            ]
        );
    }

    #[test]
    fn a_nested_class_lends_no_heritage_to_its_enclosing_class() {
        // The inner class expressions extend the alias; the enclosing
        // classes name it only in `implements` and in a mixin call.
        let source = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\n\
            export interface Store { kind: string }\n\
            export class Impl implements Store {\n  kind = \"x\";\n  \
            m() { return class extends Store {}; }\n}\n\
            export class Mixed extends mixin(Store) {\n  \
            m() { return class extends Store {}; }\n}\n\
            function mixin<T>(b: T): T { return b; }\n";
        let rows = typed(&[("base.ts", BASE), ("nested.ts", source)], HERITAGE);
        // Each anonymous class is extracted as a class named after its
        // base, so `Store` names no single type here, and the enclosing
        // clauses have no edge to it.
        assert_eq!(
            leaving(&rows, "nested.ts"),
            [
                "EXTENDS nested.ts:Mixed[class] -> external:type:mixin name_only 0.8",
                "INHERITS nested.ts:Mixed[class] -> external:type:mixin name_only 0.8",
            ]
        );
    }

    #[test]
    fn class_expressions_extend_the_alias_value_only_when_named() {
        // An anonymous class expression contributes no base of its own. A
        // named one is a class whose extends clause is a value.
        let anonymous = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\nexport const C = class extends Store {};\n";
        let rows = typed(&[("base.ts", BASE), ("expr.ts", anonymous)], HERITAGE);
        assert_eq!(leaving(&rows, "expr.ts"), Vec::<&str>::new());
        let named = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\nexport const D = class Named extends Store {};\n";
        let rows = typed(&[("base.ts", BASE), ("expr.ts", named)], HERITAGE);
        assert_eq!(
            leaving(&rows, "expr.ts"),
            [
                "EXTENDS expr.ts:Named[class] -> base.ts:BaseStore[class] name_only 0.85",
                "INHERITS expr.ts:Named[class] -> base.ts:BaseStore[class] name_only 0.85",
            ]
        );
    }

    #[test]
    fn each_file_is_parsed_once_for_its_module_facts() {
        // The inheritance pass and call resolution both read the module
        // facts of these files: the aliases, the extends clause and calls.
        FACT_PARSES.with(|p| p.borrow_mut().clear());
        let alias = "import { baseRun, BaseStore } from \"./base\";\n\
            export const Store = BaseStore;\nexport const run = baseRun;\n\
            export class Local extends Store {}\n\
            export function caller(): void {\n  run();\n}\n";
        let user = "import { Store, run } from \"./alias\";\n\
            export class Remote extends Store {}\n\
            export function call(): void {\n  run();\n  new Store();\n}\n";
        let rows = relations(
            &[("base.ts", BASE), ("alias.ts", alias), ("use.ts", user)],
            true,
        );
        assert_rows(
            &rows,
            &[
                "EXTENDS alias.ts:Local -> base.ts:BaseStore name_only",
                "EXTENDS use.ts:Remote -> base.ts:BaseStore name_only",
                "CALLS alias.ts:caller -> base.ts:baseRun import_resolved",
                "CALLS use.ts:call -> base.ts:baseRun import_resolved",
            ],
        );
        let parses = FACT_PARSES.with(|p| p.borrow().clone());
        assert_eq!(parses.get("alias.ts"), Some(&1), "{parses:?}");
        assert!(parses.values().all(|&n| n == 1), "{parses:?}");
    }

    #[test]
    fn a_timed_out_alias_file_is_reported_once() {
        // The inheritance pass and call resolution share one parse of this
        // file for its module facts. Other scope walks report their own
        // timeouts.
        let source = format!(
            "import {{ baseRun, BaseStore }} from \"./base\";\n\
             const Store = BaseStore;\nconst run = baseRun;\n\
             export class Local extends Store {{}}\n\
             export function caller(): void {{\n{}}}\n",
            "  run();\n".repeat(2000)
        );
        let mut inv = inventory(&[("base.ts", BASE), ("alias.ts", &source)], true);
        inv.scope_timeout = Some((1, "1µs".into()));
        let failures = resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new());
        let timeouts: Vec<_> = failures
            .iter()
            .filter(|d| {
                d.file_path == "alias.ts"
                    && d.code == "E_PARSE_TIMEOUT"
                    && d.effect_on_semantic_completeness
                        .contains("treated as a module")
            })
            .collect();
        assert_eq!(timeouts.len(), 1, "{failures:?}");
    }

    const ALIAS: &str = "import { baseRun, BaseStore } from \"./base\";\n\
        export const run = baseRun;\n\
        export const Store = BaseStore;\n";

    fn sorted(rows: &[&str]) -> Vec<String> {
        let mut rows: Vec<String> = rows.iter().map(|r| r.to_string()).collect();
        rows.sort_unstable();
        rows
    }

    #[test]
    fn extends_and_implements_of_one_name_take_their_own_clause() {
        // A const and an interface share the name, declared in either
        // order. The `extends` entry names the value, the `implements`
        // entry the interface, which it implements without inheriting.
        let before = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\n\
            interface Store { kind: string }\n\
            export class Child extends Store implements Store { kind = \"x\"; }\n";
        let after = "import { BaseStore } from \"./base\";\n\
            interface Store { kind: string }\n\
            const Store = BaseStore;\n\
            export class Child2 extends Store implements Store { kind = \"x\"; }\n";
        let rows = typed(
            &[
                ("base.ts", BASE),
                ("before.ts", before),
                ("after.ts", after),
            ],
            HERITAGE,
        );
        assert_eq!(
            rows,
            sorted(&[
                "EXTENDS after.ts:Child2[class] -> base.ts:BaseStore[class] name_only 0.85",
                "EXTENDS before.ts:Child[class] -> base.ts:BaseStore[class] name_only 0.85",
                "IMPLEMENTS after.ts:Child2[class] -> after.ts:Store[interface] exact 0.9",
                "IMPLEMENTS before.ts:Child[class] -> before.ts:Store[interface] exact 0.9",
                "INHERITS after.ts:Child2[class] -> base.ts:BaseStore[class] name_only 0.85",
                "INHERITS before.ts:Child[class] -> base.ts:BaseStore[class] name_only 0.85",
            ])
        );
    }

    #[test]
    fn a_type_only_binding_never_leads_through_a_const_alias() {
        // A type-only import, an inline `type` specifier, a type-only
        // re-export and a value export of a type-only import carry no
        // value: the classes extend the unresolved name and the calls and
        // constructions have no edge. The value import beside them leads
        // to the aliased function and class.
        let tonly = "import type { Store, run } from \"./alias\";\n\
            export class TOnly extends Store {}\n\
            export function tn(): void { new Store(); run(); }\n";
        let tinline = "import { type Store, type run } from \"./alias\";\n\
            export class TInline extends Store {}\n\
            export function ti(): void { new Store(); run(); }\n";
        let reexp = "export type { Store, run } from \"./alias\";\n";
        let tre = "import { Store, run } from \"./reexp\";\n\
            export class TRe extends Store {}\n\
            export function tr(): void { new Store(); run(); }\n";
        let barrel = "import type { Store, run } from \"./alias\";\nexport { Store, run };\n";
        let tval = "import { Store, run } from \"./barrel\";\n\
            export class TVal extends Store {}\n\
            export function tv(): void { new Store(); run(); }\n";
        let value = "import { Store, run } from \"./alias\";\n\
            export class Value extends Store {}\n\
            export function vv(): void { new Store(); run(); }\n";
        let files = [
            ("base.ts", BASE),
            ("alias.ts", ALIAS),
            ("tonly.ts", tonly),
            ("tinline.ts", tinline),
            ("reexp.ts", reexp),
            ("tre.ts", tre),
            ("barrel.ts", barrel),
            ("tval.ts", tval),
            ("value.ts", value),
        ];
        let mut expected = vec![
            "CALLS value.ts:vv[function] -> base.ts:baseRun[function] import_resolved 0.86",
            "CONSTRUCTS value.ts:vv[function] -> base.ts:BaseStore[class] import_resolved 0.86",
            "EXTENDS value.ts:Value[class] -> base.ts:BaseStore[class] name_only 0.85",
            "INHERITS value.ts:Value[class] -> base.ts:BaseStore[class] name_only 0.85",
        ];
        for class in [
            "tinline.ts:TInline",
            "tonly.ts:TOnly",
            "tre.ts:TRe",
            "tval.ts:TVal",
        ] {
            for kind in ["EXTENDS", "INHERITS"] {
                expected.push(
                    format!("{kind} {class}[class] -> external:type:Store name_only 0.8").leak(),
                );
            }
        }
        let kinds = ["CALLS", "CONSTRUCTS", "EXTENDS", "IMPLEMENTS", "INHERITS"];
        assert_eq!(typed(&files, &kinds), sorted(&expected));
        assert_eq!(
            typed_in(&files, &["CALLS", "CONSTRUCTS"], false),
            sorted(&expected[..2])
        );
    }

    // Each form of nested binding hides the module-level `Store` and `run`
    // from the class `extends` clause, the construction and the call in
    // its scope; `free` and `Free` see the module-level binding.
    const SHADOWS: &str = "export function param(Store: any, run: any) {\n  \
        new Store();\n  run();\n  return class P extends Store {};\n}\n\
        export function local() {\n  const Store = Object;\n  const run = () => 1;\n  \
        new Store();\n  run();\n  return class L extends Store {};\n}\n\
        export function block() {\n  {\n    const Store = Object;\n    \
        const run = () => 1;\n    new Store();\n    run();\n    class B extends Store {}\n  }\n}\n\
        export function caught() {\n  try {\n  } catch (Store) {\n    new Store();\n    \
        class C extends Store {}\n  }\n  try {\n  } catch (run) {\n    run();\n  }\n}\n\
        export function loop(xs: any[]) {\n  for (const Store of xs) {\n    new Store();\n    \
        class F extends Store {}\n  }\n  for (let run = xs[0]; ; ) {\n    run();\n    break;\n  }\n}\n\
        export class Member {\n  m(Store: any, run: any) {\n    new Store();\n    run();\n    \
        return class M extends Store {};\n  }\n  static {\n    const Store = Object;\n    \
        new Store();\n  }\n}\n\
        export function free() {\n  new Store();\n  run();\n}\n\
        export class Free extends Store {}\n";

    #[test]
    fn a_nested_binding_hides_a_const_alias_from_extends_calls_and_new() {
        let imported = format!("import {{ Store, run }} from \"./alias\";\n{SHADOWS}");
        let same = format!(
            "import {{ BaseStore, baseRun }} from \"./base\";\n\
             const Store = BaseStore;\nconst run = baseRun;\n{SHADOWS}"
        );
        let files = [
            ("base.ts", BASE),
            ("alias.ts", ALIAS),
            ("imported.ts", imported.as_str()),
            ("samefile.ts", same.as_str()),
        ];
        // Both local arrows bind in their own scopes. Neither can hide
        // a module-level alias in the separate caller free().
        let mut expected: Vec<&str> = vec![];
        for file in ["imported.ts", "samefile.ts"] {
            for caller in ["local", "block"] {
                expected.push(
                    &*format!("CALLS {file}:{caller}[function] -> {file}:run[function] exact 0.92")
                        .leak(),
                );
            }
            expected.push(
                format!(
                    "CALLS {file}:free[function] -> base.ts:baseRun[function] import_resolved 0.86"
                )
                .leak(),
            );
            expected.push(
                format!(
                    "CONSTRUCTS {file}:free[function] -> base.ts:BaseStore[class] import_resolved 0.86"
                )
                .leak(),
            );
            for kind in ["EXTENDS", "INHERITS"] {
                expected.push(
                    format!("{kind} {file}:Free[class] -> base.ts:BaseStore[class] name_only 0.85")
                        .leak(),
                );
                for class in ["B", "C", "F", "L", "M", "P"] {
                    expected.push(
                        format!(
                            "{kind} {file}:{class}[class] -> external:type:Store name_only 0.8"
                        )
                        .leak(),
                    );
                }
            }
        }
        let kinds = ["CALLS", "CONSTRUCTS", "EXTENDS", "IMPLEMENTS", "INHERITS"];
        assert_eq!(typed(&files, &kinds), sorted(&expected));
        let calls: Vec<&str> = expected
            .iter()
            .copied()
            .filter(|r| r.starts_with("CALLS") || r.starts_with("CONSTRUCTS"))
            .collect();
        assert_eq!(
            typed_in(&files, &["CALLS", "CONSTRUCTS"], false),
            sorted(&calls)
        );
    }

    #[test]
    fn a_type_only_star_hides_only_the_names_it_exports() {
        // `export type *` exports types only, whether or not the parser
        // sees the keyword. A module that also declares the name itself
        // still exports that value.
        let star = "export type * from \"./alias\";\n";
        let own = "import { baseRun } from \"./base\";\n\
            export type * from \"./types\";\n\
            export const run = baseRun;\n";
        let types = "export interface Shape { kind: string }\n";
        let user = "import { run } from \"./star\";\n\
            export function viaStar(): void { run(); }\n";
        let own_user = "import { run } from \"./own\";\n\
            export function viaOwn(): void { run(); }\n";
        let files = [
            ("base.ts", BASE),
            ("alias.ts", ALIAS),
            ("star.ts", star),
            ("own.ts", own),
            ("types.ts", types),
            ("use.ts", user),
            ("own_use.ts", own_user),
        ];
        for full in [true, false] {
            assert_eq!(
                typed_in(&files, &["CALLS", "CONSTRUCTS"], full),
                ["CALLS own_use.ts:viaOwn[function] -> base.ts:baseRun[function] import_resolved 0.86"],
                "full={full}"
            );
        }
    }

    #[test]
    fn a_nested_abstract_class_hides_a_const_alias() {
        let source = "import { BaseStore } from \"./base\";\n\
            const Store = BaseStore;\n\
            export function f() {\n  abstract class Store {}\n  class D extends Store {}\n}\n\
            export class Top extends Store {}\n";
        let rows = typed(&[("base.ts", BASE), ("abs.ts", source)], &["EXTENDS"]);
        assert_eq!(
            leaving(&rows, "abs.ts"),
            [
                "EXTENDS abs.ts:D[class] -> abs.ts:Store[class] exact 0.9",
                "EXTENDS abs.ts:Top[class] -> base.ts:BaseStore[class] name_only 0.85",
            ]
        );
    }

    #[test]
    fn an_alias_target_is_found_by_declaration_not_by_symbol_name() {
        // The inventory names an anonymous class expression after its base,
        // so a symbol `BaseStore` stands in the alias's file. Only a
        // declaration binding the name counts: the alias follows the import.
        let alias = "import { BaseStore } from \"./base\";\n\
            export const Store = BaseStore;\n\
            export const Mixed = class extends BaseStore {};\n";
        let user = "import { Store } from \"./alias\";\n\
            export function make() { return new Store(); }\n\
            export class Child extends Store {}\n";
        let same = "import { BaseStore } from \"./base\";\n\
            const Same = BaseStore;\n\
            export const Other = class extends BaseStore {};\n\
            export function mk() { return new Same(); }\n";
        let files = [
            ("base.ts", BASE),
            ("alias.ts", alias),
            ("use.ts", user),
            ("same.ts", same),
        ];
        let kinds = ["CALLS", "CONSTRUCTS", "EXTENDS", "INHERITS"];
        let rows = typed(&files, &kinds);
        assert_eq!(
            leaving(&rows, "use.ts"),
            [
                "CONSTRUCTS use.ts:make[function] -> base.ts:BaseStore[class] import_resolved 0.86",
                "EXTENDS use.ts:Child[class] -> base.ts:BaseStore[class] name_only 0.85",
                "INHERITS use.ts:Child[class] -> base.ts:BaseStore[class] name_only 0.85",
            ]
        );
        assert_eq!(
            leaving(&rows, "same.ts"),
            ["CONSTRUCTS same.ts:mk[function] -> base.ts:BaseStore[class] import_resolved 0.86"]
        );
        assert!(
            !rows
                .iter()
                .any(|r| r.contains("-> alias.ts:") || r.contains("-> same.ts:")),
            "{rows:#?}"
        );
    }

    #[test]
    fn a_named_class_expression_binds_only_its_variable() {
        // `A` binds the class; its own name `B` binds inside it only, and
        // its base `C` stays the imported class. A class or function
        // expression named like its variable is the variable's value; a
        // function expression's other own name `H` binds inside it only.
        let named = "import { C } from \"./c\";\n\
            const A = class B extends C {};\n\
            const Same = class Same {};\n\
            const Fn = function Fn() { return 1; };\n\
            const G = function H() { return 2; };\n\
            const ToA = A;\n\
            const ToB = B;\n\
            const ToC = C;\n\
            const ToSame = Same;\n\
            const ToFn = Fn;\n\
            const ToH = H;\n\
            export function na() { return new ToA(); }\n\
            export function nb() { return new ToB(); }\n\
            export function nc() { return new ToC(); }\n\
            export function ns() { return new ToSame(); }\n\
            export function nf() { return ToFn(); }\n\
            export function nh() { return ToH(); }\n\
            export class SubSame extends ToSame {}\n\
            export class SubB extends ToB {}\n";
        let files = [("c.ts", "export class C {}\n"), ("named.ts", named)];
        for full in [true, false] {
            let rows = typed_in(&files, &["CALLS", "CONSTRUCTS"], full);
            assert_eq!(
                leaving(&rows, "named.ts"),
                [
                    "CALLS named.ts:nf[function] -> named.ts:Fn[function] exact 0.9",
                    "CONSTRUCTS named.ts:na[function] -> named.ts:B[class] exact 0.9",
                    "CONSTRUCTS named.ts:nc[function] -> c.ts:C[class] import_resolved 0.86",
                    "CONSTRUCTS named.ts:ns[function] -> named.ts:Same[class] exact 0.9",
                ],
                "full={full}"
            );
        }
        assert_eq!(
            leaving(&typed(&files, &["EXTENDS"]), "named.ts"),
            [
                "EXTENDS named.ts:B[class] -> c.ts:C[class] name_only 0.85",
                "EXTENDS named.ts:SubB[class] -> external:type:ToB name_only 0.8",
                "EXTENDS named.ts:SubSame[class] -> named.ts:Same[class] exact 0.9",
            ]
        );
    }

    #[test]
    fn a_member_named_like_the_target_is_no_declaration() {
        // An object-literal method and a class field share the target's
        // name; neither is a top-level declaration of it.
        let members = "import { Target } from \"./target\";\n\
            const o = { Target() { return 1; }, Lone() { return 3; } };\n\
            class Holder { Target = () => 2; Lone = () => 4; }\n\
            const T = Target;\n\
            const L = Lone;\n\
            export function mt() { return T(); }\n\
            export function ml() { return L(); }\n\
            export { o, Holder };\n";
        let files = [
            ("target.ts", "export function Target() { return 0; }\n"),
            ("members.ts", members),
        ];
        for full in [true, false] {
            let rows = typed_in(&files, &["CALLS", "CONSTRUCTS"], full);
            assert_eq!(
                leaving(&rows, "members.ts"),
                ["CALLS members.ts:mt[function] -> target.ts:Target[function] import_resolved 0.86"],
                "full={full}"
            );
        }
    }

    #[test]
    fn a_type_only_star_hides_no_value_star() {
        // A type-only star contributes no value; the value comes from the
        // value star in either order. Two value stars supplying the name
        // decide nothing, and a type-only star alone supplies no value.
        let types = "export interface Shape { kind: string }\n";
        let alias2 = "import { baseRun } from \"./base\";\nexport const run = baseRun;\n";
        let user = "import { run } from \"./typed_first\";\n\
            import { run as run2 } from \"./value_first\";\n\
            import { run as run3 } from \"./plain\";\n\
            import { run as run4 } from \"./two\";\n\
            import { run as run5 } from \"./types_only\";\n\
            export function u1(): void { run(); }\n\
            export function u2(): void { run2(); }\n\
            export function u3(): void { run3(); }\n\
            export function u4(): void { run4(); }\n\
            export function u5(): void { run5(); }\n";
        let files = [
            ("base.ts", BASE),
            ("alias.ts", ALIAS),
            ("alias2.ts", alias2),
            ("types.ts", types),
            (
                "typed_first.ts",
                "export type * from \"./types\";\nexport * from \"./alias\";\n",
            ),
            (
                "value_first.ts",
                "export * from \"./alias\";\nexport type * from \"./types\";\n",
            ),
            ("plain.ts", "export * from \"./alias\";\n"),
            (
                "two.ts",
                "export * from \"./alias\";\nexport * from \"./alias2\";\n",
            ),
            ("types_only.ts", "export type * from \"./alias\";\n"),
            ("use.ts", user),
        ];
        for full in [true, false] {
            let rows = typed_in(&files, &["CALLS", "CONSTRUCTS"], full);
            assert_eq!(
                leaving(&rows, "use.ts"),
                [
                    "CALLS use.ts:u1[function] -> base.ts:baseRun[function] import_resolved 0.86",
                    "CALLS use.ts:u2[function] -> base.ts:baseRun[function] import_resolved 0.86",
                    "CALLS use.ts:u3[function] -> base.ts:baseRun[function] import_resolved 0.86",
                ],
                "full={full}"
            );
        }
    }

    #[test]
    fn a_name_a_type_only_star_also_supplies_decides_no_alias() {
        // The value star supplies `Shape` through an alias, and the
        // type-only star's module supplies a `Shape` too: declared, exported
        // under a new name, or re-exported from another module. Which one
        // the import names is not decided, so no edge goes through the
        // alias; a declared `Shape` keeps the ordinary resolution.
        let variants = [
            "export class Shape {}\n",
            "class Impl {}\nexport { Impl as Shape };\n",
            "export { X as Shape } from \"./y\";\n",
        ];
        for (n, types) in variants.into_iter().enumerate() {
            let files = [
                ("base.ts", "export class BaseShape {}\n"),
                (
                    "other.ts",
                    "import { BaseShape } from \"./base\";\nexport const Shape = BaseShape;\n",
                ),
                ("types.ts", types),
                ("y.ts", "export class X {}\n"),
                (
                    "mixed.ts",
                    "export type * from \"./types\";\nexport * from \"./other\";\n",
                ),
                (
                    "use.ts",
                    "import { Shape } from \"./mixed\";\n\
                     export class C extends Shape {}\n\
                     export function k() { return new Shape(); }\n",
                ),
            ];
            let kinds = ["CALLS", "CONSTRUCTS", "EXTENDS", "INHERITS"];
            for full in [true, false] {
                let rows = typed_in(&files, &kinds, full);
                let from_use = leaving(&rows, "use.ts");
                assert!(
                    !from_use.iter().any(|r| r.contains("-> base.ts:")),
                    "variant {n}, full={full}: {from_use:#?}"
                );
                assert!(
                    n > 0
                        || from_use.iter().any(|r| r
                            .starts_with("CONSTRUCTS use.ts:k[function] -> types.ts:Shape[class]")),
                    "full={full}: {from_use:#?}"
                );
            }
        }
    }

    #[test]
    fn a_call_sees_the_declaration_at_its_own_position() {
        // `early` calls `run` in the dead zone of its local `run`, and
        // `caller` reads the module-level `run` but calls the block's. A
        // file-scope call in a block that declares `run` calls that one;
        // one outside any block calls the imported alias.
        let tdz = "import { baseRun } from \"./base\";\n\
            const run = baseRun;\n\
            function other(): number {\n  return 2;\n}\n\
            export function early(): void {\n  run();\n  const run = other;\n}\n\
            export function caller(): void {\n  const saved = run;\n  {\n    \
            const run = other;\n    run();\n  }\n}\n\
            {\n  const run = other;\n  run();\n}\n";
        let hidden = "import { run } from \"./alias\";\n\
            function other(): number {\n  return 2;\n}\n\
            {\n  const run = other;\n  run();\n}\n";
        let top = "import { run } from \"./alias\";\nrun();\n";
        let files = [
            ("base.ts", BASE),
            ("alias.ts", ALIAS),
            ("tdz.ts", tdz),
            ("hidden.ts", hidden),
            ("top.ts", top),
        ];
        for full in [true, false] {
            assert_eq!(
                typed_in(&files, &["CALLS", "CONSTRUCTS"], full),
                ["CALLS file:top.ts -> base.ts:baseRun[function] import_resolved 0.8"],
                "full={full}"
            );
        }
    }

    #[test]
    fn namespace_walk_skips_unrelated_bare_calls() {
        let file = File {
            path: "scope.ts".into(),
            id: "file".into(),
            language: "TypeScript".into(),
            content: b"namespace N { function first() {} function second() {} first(); second(); }"
                .to_vec(),
            symbols: ["first", "second"]
                .into_iter()
                .map(|name| Symbol {
                    name: name.into(),
                    kind: "function".into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let mut bindings = imports::Bindings::new();
        let scan = |bindings: &imports::Bindings| {
            Scan::new_with_validation(
                &file,
                crate::syntax::js_scopes::ScopeRequest {
                    collisions: &collisions(&file, bindings),
                    aliases: false,
                    receivers: false,
                    instances: false,
                    captures: false,
                },
                None,
                &mut Vec::new(),
                None,
                None,
                None,
                None,
            )
            .unwrap()
            .unwrap()
        };
        assert!(Scan::needs_namespace(&file));
        assert!(scan(&bindings).bare.is_empty());
        bindings.insert("second".into(), imports::Binding::default());
        let result = scan(&bindings);
        assert!(result.bare["file"].contains_key("second"));
        assert!(!result.bare["file"].contains_key("first"));
    }

    // The target and confidence class of the `kind` rows leaving `caller`
    // of `path`, without the resolution, which names how the edge was
    // found: a same-file alias edge has 0.9 where a direct local call has
    // 0.92, both high.
    fn targets(rows: &[String], kind: &str, path: &str, caller: &str) -> Vec<String> {
        let from = format!("{kind} {path}:{caller}[");
        rows.iter()
            .filter(|r| r.starts_with(&from))
            .filter_map(|r| {
                let (_, to) = r.split_once(" -> ")?;
                let mut parts = to.split(' ');
                let target = parts.next()?;
                let confidence: f64 = parts.nth(1)?.parse().ok()?;
                let class = if confidence >= 0.85 {
                    "high"
                } else if confidence >= 0.6 {
                    "mid"
                } else {
                    "low"
                };
                Some(format!("{target} {class}"))
            })
            .collect()
    }

    // Callers of a default import `d`/`D` directly, through a same-file
    // alias and through an alias another module exports.
    fn default_users(source_f: &str, source_c: &str) -> (String, String) {
        let imports = format!("import d from \"./{source_f}\";\nimport D from \"./{source_c}\";\n");
        let alias = format!("{imports}export const run = d;\nexport const K = D;\n");
        let user = format!(
            "{imports}import {{ run, K }} from \"./alias\";\n\
             const lrun = d;\nconst LK = D;\n\
             export function direct_call() {{ d(); }}\n\
             export function local_call() {{ lrun(); }}\n\
             export function imported_call() {{ run(); }}\n\
             export function direct_new() {{ new D(); }}\n\
             export function local_new() {{ new LK(); }}\n\
             export function imported_new() {{ new K(); }}\n\
             export class direct_ext extends D {{}}\n\
             export class local_ext extends LK {{}}\n\
             export class imported_ext extends K {{}}\n"
        );
        (alias, user)
    }

    #[test]
    fn an_alias_of_a_default_import_leads_where_the_default_import_does() {
        // For every default export form, the alias's call, construction
        // and inheritance edges equal those of the default import itself.
        let forms: &[(&str, &[(&str, &str)], &str, &str)] = &[
            (
                "anonymous",
                &[
                    ("fm.ts", "export default function () {}\n"),
                    ("cm.ts", "export default class {}\n"),
                ],
                "fm",
                "cm",
            ),
            (
                "anonymous arrow and async",
                &[
                    ("fm.ts", "export default async () => {};\n"),
                    ("cm.ts", "export default class {}\n"),
                ],
                "fm",
                "cm",
            ),
            (
                "named",
                &[
                    ("fm.ts", "export default function f() {}\n"),
                    ("cm.ts", "export default class C {}\n"),
                ],
                "fm",
                "cm",
            ),
            (
                "export as default",
                &[
                    ("fm.ts", "function f() {}\nexport { f as default };\n"),
                    ("cm.ts", "class C {}\nexport { C as default };\n"),
                ],
                "fm",
                "cm",
            ),
            (
                "re-exported anonymous",
                &[
                    ("fm.ts", "export default function () {}\n"),
                    ("cm.ts", "export default class {}\n"),
                    ("fb.ts", "export { default } from \"./fm\";\n"),
                    ("cb.ts", "export { default } from \"./cm\";\n"),
                ],
                "fb",
                "cb",
            ),
            (
                "re-exported named",
                &[
                    ("fm.ts", "export default function f() {}\n"),
                    ("cm.ts", "export default class C {}\n"),
                    ("fb.ts", "export { default } from \"./fm\";\n"),
                    ("cb.ts", "export { default } from \"./cm\";\n"),
                ],
                "fb",
                "cb",
            ),
        ];
        for (form, modules, f, c) in forms {
            let (alias, user) = default_users(f, c);
            let mut files: Vec<(&str, &str)> = modules.to_vec();
            files.extend([("alias.ts", alias.as_str()), ("use.ts", user.as_str())]);
            for full in [true, false] {
                let rows = typed_in(&files, &["CALLS", "CONSTRUCTS", "EXTENDS"], full);
                for (kind, verb) in [("CALLS", "call"), ("CONSTRUCTS", "new"), ("EXTENDS", "ext")] {
                    let direct = targets(&rows, kind, "use.ts", &format!("direct_{verb}"));
                    let bound = direct
                        .iter()
                        .any(|t| t.starts_with("fm.ts:") || t.starts_with("cm.ts:"));
                    // Without the full profile's hierarchy pass, no class is
                    // extended through an import.
                    assert!(
                        bound || (kind == "EXTENDS" && !full),
                        "{form} full={full} {kind}: {rows:#?}"
                    );
                    if !bound {
                        continue;
                    }
                    for via in ["local", "imported"] {
                        assert_eq!(
                            targets(&rows, kind, "use.ts", &format!("{via}_{verb}")),
                            direct,
                            "{form} full={full} {kind} {via}: {rows:#?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn an_anonymous_default_is_reached_only_through_its_default_export() {
        // The anonymous default's symbol is named after its file, but
        // nothing binds that name: a same-file alias of it, or of a named
        // import the module does not export, names no value.
        let module = "export default function () {}\n\
            export const own = fm;\n\
            export function inner() { own(); }\n";
        let user = "import { fm } from \"./fm\";\n\
            const viaNamed = fm;\n\
            export function named() { viaNamed(); }\n";
        let files = [("fm.ts", module), ("use.ts", user)];
        for full in [true, false] {
            let rows = typed_in(&files, &["CALLS"], full);
            assert!(
                targets(&rows, "CALLS", "fm.ts", "inner")
                    .iter()
                    .all(|t| !t.starts_with("fm.ts:fm[")),
                "{rows:#?}"
            );
            assert_eq!(
                targets(&rows, "CALLS", "use.ts", "named"),
                Vec::<String>::new(),
                "full={full}"
            );
        }
    }

    #[test]
    fn a_function_named_like_its_parameter_is_an_alias_target() {
        // A function declares its name where it stands; its parameters
        // bind inside it, so a parameter of the same name does not hide it.
        let src = "function Foo(Foo) { return Foo; }\n\
            function Bar(x, Bar) { return Bar; }\n\
            const ToFoo = Foo;\n\
            const ToBar = Bar;\n\
            export function direct() { Foo(); Bar(); }\n\
            export function aliased() { ToFoo(); ToBar(); }\n";
        let files = [("p.ts", src)];
        for full in [true, false] {
            let rows = typed_in(&files, &["CALLS"], full);
            let direct = targets(&rows, "CALLS", "p.ts", "direct");
            assert_eq!(direct.len(), 2, "{rows:#?}");
            assert_eq!(
                targets(&rows, "CALLS", "p.ts", "aliased"),
                direct,
                "full={full}"
            );
        }
    }
}

#[cfg(test)]
thread_local! {
    // How many times each path was parsed for its module facts.
    pub(super) static FACT_PARSES: std::cell::RefCell<HashMap<String, usize>> =
        Default::default();
}
