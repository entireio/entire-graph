use super::*;
use crate::syntax::js_scopes::{ConstAlias, ModuleFacts, Scan};

pub(super) type Scans<'a> = HashMap<&'a str, Scan>;

// Longer chains of `const a = b` aliases stay unresolved.
const ALIAS_DEPTH: usize = 8;
pub(super) const SAME_FILE_ALIAS: &str = "call resolved through a same-file const alias";
pub(super) const IMPORTED_ALIAS: &str = "call resolved through a const alias across modules";

/// What `alias_target` asks of a file: its top-level const alias `name`,
/// read from the parsed tree.
pub(super) type AliasFacts<'f> = dyn FnMut(&str, &str) -> Option<ConstAlias> + 'f;

/// Whether `file` can declare a top-level `const name = ...`. A top-level
/// function or class of that name rules it out without a parse.
fn may_alias(file: &File, name: &str) -> bool {
    matches!(file.language.as_str(), "JavaScript" | "TypeScript" | "Vue")
        && !file.symbols.iter().any(|s| {
            s.name == name
                && s.container_id.is_empty()
                && !s.local
                && matches!(s.kind.as_str(), "function" | "class")
        })
}

/// Whether a file's bytes contain the keyword at all, so a file without
/// one is never parsed for an alias. The syntax tree decides.
fn has_const(file: &File) -> bool {
    file.content.windows(5).any(|w| w == b"const")
}

/// Whether a use of `name` at `at` sees the module-scope alias rather than
/// a nested binding of the same name, such as a parameter or a local.
fn alias_visible(facts: &ModuleFacts, name: &str, at: usize) -> bool {
    !facts
        .bindings
        .iter()
        .any(|(bound, scope)| bound == name && scope.contains(&at) && *scope != facts.program)
}

// A function or class declared at the top level of its file: the values
// a call, a construction or an extends clause can name through an alias.
fn top_level_values<'a>(file: &'a File, name: &str) -> Option<&'a Symbol> {
    let mut found: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| {
            s.name == name
                && s.container_id.is_empty()
                && !s.local
                && matches!(s.kind.as_str(), "function" | "class")
        })
        .collect();
    if found.len() > 1 {
        // An overloaded function has bodyless signatures and one body.
        found.retain(|s| !s.bodyless);
    }
    match found.as_slice() {
        [one] => Some(one),
        _ => None,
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
    pub(super) fn target(
        self,
        modules: &modules::Modules<'a>,
        aliases: &mut AliasFacts<'_>,
    ) -> Option<&'a Symbol> {
        match self.reach(aliases)? {
            Reached::Value(to) => Some(to),
            Reached::Alias(file) => chain(modules, aliases, file, self.local, Some(self.public)),
        }
    }

    /// The function or class this import names only through an exported
    /// const alias. A declaration the import reaches directly is left to
    /// the ordinary import resolution and its reasons.
    pub(super) fn through_alias(
        self,
        modules: &modules::Modules<'a>,
        aliases: &mut AliasFacts<'_>,
    ) -> Option<&'a Symbol> {
        match self.reach(aliases)? {
            Reached::Value(_) => None,
            Reached::Alias(file) => chain(modules, aliases, file, self.local, Some(self.public)),
        }
    }

    // A declaration every reached file agrees on, else the one reached
    // file that declares the name as a const alias.
    fn reach(&self, aliases: &mut AliasFacts<'_>) -> Option<Reached<'a>> {
        let mut values = self
            .files
            .iter()
            .filter_map(|f| top_level_values(f, &self.local));
        if let Some(to) = values.next() {
            return values
                .all(|other| other.id == to.id)
                .then_some(Reached::Value(to));
        }
        let mut found = self
            .files
            .iter()
            .filter(|f| aliases(&f.path, &self.local).is_some());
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
/// such as an unknown name or a cycle, resolves nothing.
pub(super) fn alias_target<'a>(
    modules: &modules::Modules<'a>,
    aliases: &mut AliasFacts<'_>,
    file: &'a File,
    name: &str,
) -> Option<&'a Symbol> {
    chain(modules, aliases, file, name.to_owned(), None)
}

fn chain<'a>(
    modules: &modules::Modules<'a>,
    aliases: &mut AliasFacts<'_>,
    mut file: &'a File,
    mut name: String,
    mut public: Option<String>,
) -> Option<&'a Symbol> {
    let mut seen = HashSet::new();
    for _ in 0..ALIAS_DEPTH {
        if !seen.insert((file.path.as_str(), name.clone())) {
            return None;
        }
        let alias = aliases(&file.path, &name)?;
        if public.as_ref().is_some_and(|p| !alias.exported.contains(p)) {
            return None;
        }
        if let Some(to) = top_level_values(file, &alias.target) {
            return Some(to);
        }
        if aliases(&file.path, &alias.target).is_some() {
            name = alias.target;
            public = None;
            continue;
        }
        let next = Imported::of_import(modules, &file.path, alias.import.as_ref()?, &alias.target)?;
        match next.reach(aliases)? {
            Reached::Value(to) => return Some(to),
            Reached::Alias(found) => file = found,
        }
        name = next.local;
        public = Some(next.public);
    }
    None
}

/// Each JavaScript, TypeScript or Vue file's module facts, keyed by path
/// and shared by the hierarchy pass and call resolution of one snapshot.
pub(super) type FactsCache = std::cell::RefCell<HashMap<String, Option<ModuleFacts>>>;

#[cfg(test)]
thread_local! {
    // How many times each path was parsed for its module facts.
    pub(super) static FACT_PARSES: std::cell::RefCell<HashMap<String, usize>> =
        Default::default();
}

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
            if !matches!(file.language.as_str(), "JavaScript" | "TypeScript" | "Vue") {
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

/// What the hierarchy pass, which runs before call resolution, asks of
/// const aliases. It reads the module facts call resolution reads.
pub(super) struct BaseFacts<'m, 'a> {
    pub(super) modules: &'m modules::Modules<'a>,
    pub(super) budget: Option<&'m (u64, String)>,
    pub(super) reported: &'m std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    pub(super) cache: &'m FactsCache,
    // Import bindings of JavaScript files, which the hierarchy pass does
    // not keep, read once per file.
    pub(super) bindings: HashMap<String, imports::Bindings<'a>>,
}

impl<'a> BaseFacts<'_, 'a> {
    // Read the facts of `path` without keeping the cache borrowed.
    fn with<T>(&self, path: &str, read: impl FnOnce(&ModuleFacts) -> Option<T>) -> Option<T> {
        let mut cache = self.cache.borrow_mut();
        read(module_facts(
            self.modules,
            self.budget,
            self.reported,
            &mut cache,
            path,
        )?)
    }

    fn alias(&self, path: &str, name: &str) -> Option<ConstAlias> {
        let file = self.modules.file(path)?;
        if !may_alias(file, name) || !self.cache.borrow().contains_key(path) && !has_const(file) {
            return None;
        }
        self.with(path, |facts| facts.aliases.get(name).cloned())
    }

    /// The class an extends clause names through a `const Name = Base`
    /// alias: imported through `binding`, or declared at the top level of
    /// the class's own file and not hidden by a nested binding. An alias
    /// is a value, so only a class's own `extends` clause naming `spelling`
    /// as a bare value consults it; `implements`, an interface's `extends`
    /// and a call such as a mixin application are type positions or other
    /// values, left to the ordinary resolution.
    pub(super) fn base(
        &mut self,
        file: &File,
        from: &Symbol,
        spelling: &str,
        binding: Option<&imports::Binding<'_>>,
    ) -> Option<&'a Symbol> {
        if spelling.contains('.')
            || from.kind != "class"
            || !matches!(from.language.as_str(), "JavaScript" | "TypeScript" | "Vue")
        {
            return None;
        }
        let modules = self.modules;
        let imported = |bound: &imports::Binding<'_>| {
            Imported::of_binding(modules, bound, bound.member.as_deref().unwrap_or(spelling))
        };
        let to = if let Some(bound) = binding {
            imported(bound).target(modules, &mut |p, n| self.alias(p, n))?
        } else if let Some(import) = (from.language == "JavaScript")
            .then(|| {
                let own = self.bindings.entry(file.path.clone()).or_insert_with(|| {
                    imports::template_bindings(file, &edge_source(file), modules)
                });
                own.get(spelling).map(imported)
            })
            .flatten()
        {
            import.target(modules, &mut |p, n| self.alias(p, n))?
        } else {
            self.alias(&file.path, spelling)?;
            if !self.with(&file.path, |facts| {
                Some(alias_visible(facts, spelling, from.source_start_byte))
            })? {
                return None;
            }
            let file = modules.file(&file.path)?;
            alias_target(modules, &mut |p, n| self.alias(p, n), file, spelling)?
        };
        if to.kind != "class" || to.id == from.id {
            return None;
        }
        // The class node of `from` is the outermost one in its range; a
        // class nested in its body has a heritage of its own, even where
        // the outer clause names nothing bare.
        let value = self.with(&file.path, |facts| {
            facts
                .class_extends
                .iter()
                .filter(|(range, _)| {
                    from.source_start_byte <= range.start && range.end <= from.source_end_byte
                })
                .min_by_key(|(range, _)| range.start)
                .map(|(_, names)| names.iter().any(|name| name == spelling))
        });
        value.unwrap_or(false).then_some(to)
    }
}

// Parameters and other bindings can shadow an imported local name even
// when there is no same-named callable symbol in this file.
pub(super) fn collisions<'a>(file: &'a File, bindings: &'a imports::Bindings) -> HashSet<&'a str> {
    if !js(&file.language) {
        return HashSet::new();
    }
    file.symbols
        .iter()
        .filter(|s| {
            s.kind == "function" && !s.local && resolver::ignored_call(s.name.as_bytes(), false)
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

impl Calls<'_> {
    fn const_alias(&self, path: &str, name: &str) -> Option<ConstAlias> {
        let file = self.modules.file(path)?;
        if !may_alias(file, name) {
            return None;
        }
        let mut cache = self.js_scripts.borrow_mut();
        if !cache.contains_key(path) && !has_const(file) {
            return None;
        }
        self.module_facts(&mut cache, path)?
            .aliases
            .get(name)
            .cloned()
    }

    /// The function or class `name` names in the caller only through a
    /// const alias: one the import `binding` reaches, or, without one, one
    /// this file declares at the top level that no nested binding hides.
    /// The edge's target, confidence, reason, scope and resolution.
    pub(super) fn alias_edge(
        &self,
        from: Option<&Symbol>,
        name: &str,
        binding: Option<&imports::Binding<'_>>,
    ) -> Option<(&Symbol, f64, &'static str, &'static str, &'static str)> {
        if !js(&self.source.language) {
            return None;
        }
        let mut facts = |p: &str, n: &str| self.const_alias(p, n);
        let to = match binding {
            Some(bound) => Imported::of_binding(self.modules, bound, name)
                .through_alias(self.modules, &mut facts)?,
            None => self.local_alias(from, name)?,
        };
        if from.is_some_and(|caller| caller.id == to.id) {
            return None;
        }
        Some(if to.file_path == self.source.path {
            (to, 0.9, SAME_FILE_ALIAS, "file", "exact")
        } else {
            (to, 0.86, IMPORTED_ALIAS, "module", "import_resolved")
        })
    }

    fn local_alias(&self, from: Option<&Symbol>, name: &str) -> Option<&Symbol> {
        self.const_alias(&self.source.path, name)?;
        {
            let mut cache = self.js_scripts.borrow_mut();
            let facts = self.module_facts(&mut cache, &self.source.path)?;
            let inside = |at: usize| {
                from.is_none_or(|caller| {
                    caller.source_start_byte <= at && at < caller.source_end_byte
                })
            };
            if !facts
                .calls
                .iter()
                .any(|(used, at)| used == name && inside(*at) && alias_visible(facts, name, *at))
            {
                return None;
            }
        }
        let file = self.modules.file(&self.source.path)?;
        alias_target(self.modules, &mut |p, n| self.const_alias(p, n), file, name)
    }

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

    pub(super) fn scoped_use(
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

    pub(super) fn nested_declaration(&self, owner: &Symbol, name: &str) -> bool {
        // Python class blocks contain only evaluated AST expressions.
        // Method headers cannot leak into that scan, so a decorator can
        // safely share a name with a method.
        !(owner.language == "Python" && owner.kind == "class")
            && self.children.contains(&(owner.id.as_str(), name))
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
        // a shared line. Prefer real call sites for imported names.
        if js(&s.language) && self.bindings.contains_key(name) {
            if self.scoped_use(from, name).is_some() {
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
            }) {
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
        let inv = inventory(files, true);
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
        // base, so `Store` names no single type here; main gives the
        // enclosing clauses no edge either.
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
        // An anonymous class expression contributes no base of its own, as
        // on main. A named one is a class whose extends clause is a value.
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
            Scan::new(
                &file,
                crate::syntax::js_scopes::ScopeRequest {
                    collisions: &collisions(&file, bindings),
                    aliases: false,
                    receivers: false,
                    instances: false,
                },
                None,
                &mut Vec::new(),
                None,
                None,
                None,
            )
            .unwrap()
        };
        assert!(Scan::needs_namespace(&file));
        assert!(scan(&bindings).bare.is_empty());
        bindings.insert("second".into(), imports::Binding::default());
        let result = scan(&bindings);
        assert!(result.bare["file"].contains_key("second"));
        assert!(!result.bare["file"].contains_key("first"));
    }
}
