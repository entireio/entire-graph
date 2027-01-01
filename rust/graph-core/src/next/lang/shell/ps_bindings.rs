//! PowerShell command resolution is case insensitive and limited to the
//! current scope and explicitly loaded repository files.
use super::*;
use crate::syntax::powershell::{Invocation, ModuleImport, Scope as Visibility};

type Names<'a> = HashMap<String, Option<&'a Symbol>>;
type Loader<'a> = (&'a File, usize);

#[derive(Default)]
pub(super) struct Index<'a> {
    paths: HashMap<String, Option<&'a File>>,
    directories: HashSet<String>,
    modules: HashMap<String, Option<String>>,
    scope_ids: HashMap<&'a str, Option<usize>>,
    scopes: Vec<Names<'a>>,
    loaders: Vec<Option<Loader<'a>>>,
    frames: HashMap<&'a str, HashMap<Option<usize>, Names<'a>>>,
    // Functions declared with a scope modifier other than `local:`.
    modifiers: HashMap<&'a str, Visibility>,
}

fn bind<'a, K: std::hash::Hash + Eq>(
    bindings: &mut HashMap<K, Option<&'a Symbol>>,
    key: K,
    symbol: &'a Symbol,
) {
    bindings
        .entry(key)
        .and_modify(|v| {
            if v.is_some_and(|s| s.id != symbol.id) {
                *v = None;
            }
        })
        .or_insert(Some(symbol));
}

struct LiteralPath {
    name: String,
    path: String,
    script_relative: bool,
}

impl LiteralPath {
    fn module(import: &ModuleImport) -> Option<Self> {
        let mut spec = static_path(&import.path)?;
        spec.script_relative |= import.using && spec.path.contains('/');
        Some(spec)
    }

    // A rooted or drive-qualified path is a literal dependency, but it
    // cannot be looked up relative to the repository.
    fn is_relative(&self) -> bool {
        !self.path.starts_with('/') && !self.path.contains(':')
    }

    fn repository_path(&self, from: &File) -> String {
        // The working directory stays at the repository root even when
        // dot-sourcing changes the script that supplies $PSScriptRoot.
        let base = if self.script_relative {
            directory(&from.path)
        } else {
            ""
        };
        modules::clean(&base.to_lowercase(), &self.path)
    }

    fn names_directory(&self) -> bool {
        matches!(self.path.rsplit('/').next(), Some("" | "." | ".."))
    }

    fn unbound_key(&self, from: &File) -> String {
        if !self.is_relative() || !self.path.contains('/') {
            return self.name.to_lowercase();
        }
        // Keep a path distinct from a bare name, and a directory-only
        // import distinct from one that can infer a sibling file.
        let mut key = format!("./{}", self.repository_path(from));
        if self.names_directory() && !key.ends_with('/') {
            key.push('/');
        }
        key
    }
}

fn literal(text: &str) -> Option<LiteralPath> {
    static_path(text).filter(LiteralPath::is_relative)
}

fn static_path(text: &str) -> Option<LiteralPath> {
    let mut name = match text.chars().next()? {
        quote @ ('\'' | '"') => {
            // Only the matching delimiter needs doubling. A lone inner
            // delimiter would mean this is not a single string literal.
            let mut chars = text[1..].strip_suffix(quote)?.chars();
            let mut value = String::new();
            while let Some(ch) = chars.next() {
                if ch == quote && chars.next() != Some(quote) {
                    return None;
                }
                value.push(ch);
            }
            value
        }
        _ if text.contains(['"', '\'']) => return None,
        _ => text.to_owned(),
    };
    let mut path = name.replace('\\', "/").to_lowercase();
    let mut script_relative = false;
    if !text.starts_with('\'') {
        for prefix in ["$psscriptroot/", "${psscriptroot}/"] {
            if path.starts_with(prefix) {
                // Preserve the explicit directory. A missing rooted path
                // must never fall back to name-only module resolution.
                script_relative = true;
                path.replace_range(..prefix.len(), "./");
                break;
            }
        }
        if path.contains(['$', '`']) {
            // Check the raw escapes before decoding. A quoted `$ is literal,
            // but a second backtick or an unescaped variable is not.
            if !text.starts_with('"') || path.split("`$").any(|part| part.contains(['$', '`'])) {
                return None;
            }
            name = name.replace("`$", "$");
            path = path.replace("`$", "$");
        }
    }
    (!path.is_empty() && !path.contains(['*', '?'])).then_some(LiteralPath {
        name,
        path,
        script_relative,
    })
}

fn literal_prefix(text: &str) -> Option<&str> {
    let prefix = match text.chars().next() {
        Some(quote @ ('\'' | '"')) => text[1..].strip_suffix(quote)?,
        _ => text,
    };
    prefix
        .chars()
        .all(|c| c.is_alphanumeric() || "_-.".contains(c))
        .then_some(prefix)
}

fn module_prefix<'a>(raw: &'a str, target: &'a File) -> Option<&'a str> {
    let prefix = literal_prefix(raw)?;
    if prefix.is_empty() {
        literal_prefix(&target.powershell.as_ref()?.default_prefix)
    } else {
        Some(prefix)
    }
}

fn binding_name(name: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return name.to_lowercase();
    }
    match name.split_once('-') {
        Some((verb, noun)) => format!("{verb}-{prefix}{noun}"),
        None => format!("{prefix}{name}"),
    }
    .to_lowercase()
}

impl<'a> Index<'a> {
    pub(super) fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        for file in inv
            .files
            .iter()
            .filter(|f| f.language == "PowerShell" && !f.skip)
        {
            let path = file.path.to_lowercase();
            // A .psd1 can also hold settings or translated messages. A
            // sibling .psm1 already registers the shared stem, so a lone
            // data file needs a root declaration to enter the name index.
            if path.ends_with(".psm1")
                || (path.ends_with(".psd1")
                    && file
                        .powershell
                        .as_ref()
                        .is_some_and(|p| p.root_module.is_some()))
            {
                // Count distinct locations, not files. A module's
                // manifest and its root script can share one stem.
                let base = stem(&path);
                let name = base.rsplit('/').next().unwrap_or_default();
                index
                    .modules
                    .entry(name.into())
                    .and_modify(|current| {
                        if current.as_deref() != Some(base) {
                            *current = None;
                        }
                    })
                    .or_insert_with(|| Some(base.to_owned()));
            }
            if let Some(script) = &file.powershell {
                for (symbol, &modifier) in file.symbols.iter().zip(&script.modifiers) {
                    if modifier != Visibility::Local {
                        index.modifiers.insert(symbol.id.as_str(), modifier);
                    }
                }
            }
            index
                .paths
                .entry(path)
                .and_modify(|v| *v = None)
                .or_insert(Some(file));
        }
        if index.paths.is_empty() {
            return index;
        }
        // Every inventory path establishes its parent directories. For example,
        // Rates/Readme.md blocks ./Rates from falling back to Rates.psm1.
        for file in &inv.files {
            let mut parent = directory(&file.path);
            while !parent.is_empty() && index.directories.insert(parent.to_lowercase()) {
                parent = directory(parent);
            }
        }
        index.index_scopes();
        index
    }

    // A function's name never carries its scope modifier. The parser
    // records the modifier, which decides where the declaration is visible.
    fn visibility(&self, symbol: &Symbol) -> Visibility {
        self.modifiers
            .get(symbol.id.as_str())
            .copied()
            .unwrap_or_default()
    }

    fn module_at(&self, base: &str) -> Option<&'a File> {
        *self
            .paths
            .get(&format!("{base}.psd1"))
            .or_else(|| self.paths.get(&format!("{base}.psm1")))?
    }

    fn target(&self, from: &File, invocation: &Invocation) -> Option<&'a File> {
        let (literal_path, module) = match invocation {
            Invocation::Source(path) => (literal(path)?, false),
            Invocation::Module(import) => {
                let spec = LiteralPath::module(import).filter(LiteralPath::is_relative)?;
                // Without a separator the entire literal is a module
                // name. Never retry it as a filename or a shorter name.
                if import.using && !spec.path.contains('/') {
                    let base = self.modules.get(&spec.path)?.as_deref()?;
                    return self.module_at(base);
                }
                (spec, true)
            }
            Invocation::Call(_) => return None,
        };
        let spec = literal_path.path.as_str();
        // Import-Module accepts both names and filenames. Check uniqueness
        // before trying the working directory to avoid preferring a root copy.
        if module && !spec.contains('/') {
            let name = spec
                .strip_suffix(".psm1")
                .or_else(|| spec.strip_suffix(".psd1"))
                .unwrap_or(spec);
            if let Some(location) = self.modules.get(name) {
                let base = location.as_ref()?;
                let suffix = &spec[name.len()..];
                if !suffix.is_empty() {
                    return *self.paths.get(&format!("{base}{suffix}"))?;
                }
                return self.module_at(base);
            }
        }
        let path = literal_path.repository_path(from);
        // Cleaning drops a trailing separator. A directory selects its own
        // same-named manifest or script, never a file beside the directory.
        if module && (literal_path.names_directory() || self.directories.contains(&path)) {
            let name = path.rsplit('/').next()?;
            return self.module_at(&format!("{path}/{name}"));
        }
        if let Some(target) = self.paths.get(&path) {
            if !module && path.ends_with(".psd1") {
                return None;
            }
            return *target;
        }
        // After checking directories and exact files, Import-Module can
        // append an extension only to an undotted final component. Even
        // ./Contoso.Tools is a filename here. Bare Contoso.Tools uses the
        // module index above.
        if matches!(invocation, Invocation::Module(import) if !import.using)
            && !path.rsplit('/').next()?.contains('.')
        {
            return self.module_at(&path);
        }
        None
    }

    // Keep the IMPORTS endpoint on the specified manifest, but look for
    // callable declarations in its implementation, relative to the manifest.
    fn implementation(&self, target: &'a File) -> Option<&'a File> {
        let path = target.path.to_lowercase();
        if !path.ends_with(".psd1") {
            return Some(target);
        }
        // A same-named script is not loaded by a manifest without a root.
        let root = target.powershell.as_ref()?.root_module.as_deref()?;
        let root = modules::clean(directory(&path), &literal(root)?.path);
        self.paths.get(&root).copied().flatten()
    }

    // Top-level dot-sources execute in the same scope. Visit each file
    // at most once, even when two scripts source one another.
    fn scope_files(&self, root: &'a File) -> Vec<&'a File> {
        let mut files = vec![root];
        let mut seen = HashSet::from([root.path.as_str()]);
        let mut index = 0;
        while let Some(&file) = files.get(index) {
            index += 1;
            let Some(script) = &file.powershell else {
                continue;
            };
            for cmd in &script.commands {
                if cmd.owner.is_some() || !matches!(cmd.kind, Invocation::Source(_)) {
                    continue;
                }
                if let Some(next) = self.target(file, &cmd.kind) {
                    if seen.insert(next.path.as_str()) {
                        files.push(next);
                    }
                }
            }
        }
        files
    }

    // Two declarations of one name in one scope replace each other, except
    // a `global:` one beside one plain one: a `global:` call reaches the
    // first and any other lookup finds the second. Returns the binding of
    // the name and that `global:` twin.
    fn declared<'s>(&self, symbols: &[&'s Symbol]) -> (Option<&'s Symbol>, Option<&'s Symbol>) {
        match *symbols {
            [only] => (Some(only), None),
            [a, b] => match (self.visibility(a), self.visibility(b)) {
                (Visibility::Global, Visibility::Local) => (Some(b), Some(a)),
                (Visibility::Local, Visibility::Global) => (Some(a), Some(b)),
                _ => (None, None),
            },
            _ => (None, None),
        }
    }

    // Dot-sourcing installs declarations and imports together. The caller
    // walks scope_files once, so cycles cannot re-enter this traversal.
    fn sourced_bindings(
        &self,
        file: &'a File,
        default_global: bool,
        mut add: impl FnMut(String, &'a Symbol, bool),
    ) {
        let functions: Vec<_> = file
            .symbols
            .iter()
            .filter(|s| s.kind == "function" && !s.local)
            .collect();
        let mut by_name = HashMap::<String, Vec<&Symbol>>::new();
        for &symbol in &functions {
            by_name
                .entry(symbol.name.to_lowercase())
                .or_default()
                .push(symbol);
        }
        for symbol in functions {
            let name = symbol.name.to_lowercase();
            // A `global:` twin never takes the bare name.
            if self.declared(&by_name[&name]).1.map(|s| &s.id) == Some(&symbol.id) {
                continue;
            }
            let promote = matches!(
                self.visibility(symbol),
                Visibility::Script | Visibility::Global
            );
            add(name, symbol, promote);
        }
        let Some(script) = &file.powershell else {
            return;
        };
        for cmd in &script.commands {
            let Invocation::Module(import) = &cmd.kind else {
                continue;
            };
            if cmd.scope.is_some() {
                continue;
            }
            if let Some(target) = self.target(file, &cmd.kind) {
                self.imported_functions(target, import, |name, symbol| {
                    add(name, symbol, import.global.unwrap_or(default_global));
                });
            }
        }
    }

    // Import-Module exposes only the selected module's exports. Do not
    // recursively load the module's own dependencies into its caller.
    fn imported_functions(
        &self,
        target: &'a File,
        import: &ModuleImport,
        mut add: impl FnMut(String, &'a Symbol),
    ) {
        let Some(prefix) = module_prefix(&import.prefix, target) else {
            return;
        };
        let filter = import.functions.as_ref();
        if filter.is_some_and(|set| set.is_empty()) {
            return;
        }
        let Some(source) = self.implementation(target) else {
            return;
        };
        let scope = self.scope_files(source);
        // Export-ModuleMember is additive across the entire script scope.
        // A manifest can only narrow the resulting set of functions.
        let exports: Vec<_> = scope
            .iter()
            .filter_map(|f| f.powershell.as_ref()?.exports.as_ref())
            .collect();
        let manifest_exports = (target.id != source.id)
            .then(|| target.powershell.as_ref()?.exports.as_ref())
            .flatten();
        for s in scope
            .iter()
            .flat_map(|f| &f.symbols)
            .filter(|s| s.kind == "function" && !s.local)
        {
            if self.visibility(s) == Visibility::Private {
                continue;
            }
            let bare = s.name.as_str();
            if filter.is_some_and(|set| !set.is_match(bare))
                || (!exports.is_empty() && !exports.iter().any(|set| set.is_match(bare)))
                || manifest_exports.is_some_and(|set| !set.is_match(bare))
            {
                continue;
            }
            let name = binding_name(bare, prefix);
            // Qualification selects one imported module even if two
            // modules export the same name. Use the manifest's stem.
            let module = stem(&target.path)
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_lowercase();
            add(format!("{module}\\{name}"), s);
            add(name, s);
        }
    }

    // A dot-sourced script participates in the loader's session state.
    // Share one name table across the group. When independent roots load
    // the same script, its caller context is unknown.
    fn index_scopes(&mut self) {
        let mut sourced = HashSet::new();
        let mut roots = HashSet::new();
        let mut local_roots = HashMap::<&str, Option<Loader>>::new();
        for file in self.paths.values().flatten().copied() {
            let Some(script) = &file.powershell else {
                continue;
            };
            let mut loads = false;
            for cmd in &script.commands {
                if !matches!(cmd.kind, Invocation::Source(_)) {
                    continue;
                }
                if let Some(target) = self.target(file, &cmd.kind) {
                    if let Some(scope) = cmd.scope {
                        // Only inherit a loader when all sites agree on a scope.
                        local_roots
                            .entry(target.path.as_str())
                            .and_modify(|prior| {
                                if prior.is_some_and(|(p, i)| p.path != file.path || i != scope) {
                                    *prior = None;
                                }
                            })
                            .or_insert(Some((file, scope)));
                        roots.insert(target.path.as_str());
                    } else {
                        sourced.insert(target.path.as_str());
                        loads = true;
                    }
                }
            }
            if loads {
                roots.insert(file.path.as_str());
            }
        }
        for root in self.paths.values().flatten().copied() {
            if !roots.contains(root.path.as_str())
                || sourced.contains(root.path.as_str())
                    && !root.path.to_ascii_lowercase().ends_with(".psm1")
                    && !local_roots.contains_key(root.path.as_str())
            {
                continue;
            }
            let mut names = HashMap::new();
            let id = self.scopes.len();
            for file in self.scope_files(root) {
                self.scope_ids
                    .entry(file.path.as_str())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
                self.sourced_bindings(file, false, |name, symbol, _| {
                    bind(&mut names, name, symbol)
                });
            }
            let loader = local_roots.get(root.path.as_str()).copied().flatten();
            if let Some((file, scope)) = loader {
                if !self.frames.contains_key(file.path.as_str()) {
                    let frames = self.loader_frames(file);
                    self.frames.insert(&file.path, frames);
                }
                // Dot-sourcing runs in this exact frame, including private
                // commands. Its ancestors are consulted only for missing names.
                if let Some(frame) = self.frames[file.path.as_str()].get(&Some(scope)) {
                    for (name, symbol) in frame {
                        if let Some(s) = symbol {
                            bind(&mut names, name.clone(), s);
                        } else {
                            names.insert(name.clone(), None);
                        }
                    }
                }
            }
            self.loaders.push(loader);
            self.scopes.push(names);
        }
    }

    fn loader_frames(&self, file: &'a File) -> HashMap<Option<usize>, Names<'a>> {
        let mut frames = HashMap::<Option<usize>, Names>::new();
        let Some(script) = &file.powershell else {
            return frames;
        };
        for (symbol, &body) in file.symbols.iter().zip(&script.body_scopes) {
            if symbol.kind == "function" {
                bind(
                    frames.entry(script.parents[body]).or_default(),
                    symbol.name.to_lowercase(),
                    symbol,
                );
            }
        }
        for cmd in &script.commands {
            if let Some(target) = self.target(file, &cmd.kind) {
                let frame = frames.entry(cmd.scope).or_default();
                self.install(target, &cmd.kind, false, |name, symbol, _| {
                    bind(frame, name, symbol)
                });
            }
        }
        frames
    }

    fn inherited(&self, mut group: usize, name: &str) -> Option<&'a Symbol> {
        // Each hop follows one unique loading scope. A cycle cannot add
        // new candidates after the number of registered groups.
        for _ in 0..self.loaders.len() {
            let (file, scope) = self.loaders[group]?;
            let frames = self.frames.get(file.path.as_str())?;
            let script = file.powershell.as_ref()?;
            let mut outer = script.parents[scope];
            let visible = |s: &&Option<&Symbol>| {
                !s.is_some_and(|v| self.visibility(v) == Visibility::Private)
            };
            loop {
                let binding = frames
                    .get(&outer)
                    .and_then(|names| names.get(name))
                    .filter(visible);
                if let Some(i) = outer {
                    if let Some(found) = binding {
                        return *found;
                    }
                    outer = script.parents[i];
                    continue;
                }
                let parent = self.scope_ids.get(file.path.as_str()).copied().flatten();
                let shared = parent
                    .and_then(|id| self.scopes[id].get(name))
                    .filter(visible);
                if let Some(found) = shared.or(binding) {
                    return *found;
                }
                group = parent?;
                break;
            }
        }
        None
    }

    fn install(
        &self,
        target: &'a File,
        kind: &Invocation,
        default_global: bool,
        mut install: impl FnMut(String, &'a Symbol, bool),
    ) {
        match kind {
            Invocation::Source(_) => {
                for member in self.scope_files(target) {
                    self.sourced_bindings(member, default_global, &mut install);
                }
            }
            Invocation::Module(import) => {
                self.imported_functions(target, import, |name, symbol| {
                    install(name, symbol, import.global.unwrap_or(default_global));
                });
            }
            Invocation::Call(_) => {}
        }
    }

    pub(super) fn resolve(&self, file: &File, emit: &mut dyn FnMut(Relation)) {
        let Some(script) = file.powershell.as_ref() else {
            return;
        };
        let group = self.scope_ids.get(file.path.as_str()).copied().flatten();
        let shared = group.map(|id| &self.scopes[id]);
        // Import-Module defaults to global scope in a script, and to
        // the caller's scope inside a script module.
        let default_global = file.path.to_ascii_lowercase().ends_with(".ps1");
        let mut globals = HashMap::<usize, Vec<(String, &Symbol)>>::new();
        let mut imported = HashSet::new();
        let mut unbound = HashSet::new();
        let mut bindings = HashMap::<(Option<usize>, String), Option<&Symbol>>::new();
        // A file-scope `global:` declaration and the plain declaration of
        // its name, by name. A `global:` call looks only at file scope.
        let mut global_twins = HashMap::<String, (&Symbol, &Symbol)>::new();
        let mut declared = HashMap::<(Option<usize>, String), Vec<&Symbol>>::new();
        let ids: HashMap<_, _> = file
            .symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        for (i, s) in file.symbols.iter().enumerate() {
            if s.kind != "function" {
                continue;
            }
            let Some(&body) = script.body_scopes.get(i) else {
                continue;
            };
            let scope = script.parents[body];
            let name = s.name.to_lowercase();
            if matches!(self.visibility(s), Visibility::Script | Visibility::Global) {
                // A named owner can also contain an unexecuted anonymous block.
                if let Some(owner) =
                    script.owners[i].filter(|&o| Some(script.body_scopes[o]) == scope)
                {
                    globals.entry(owner).or_default().push((name.clone(), s));
                }
            }
            declared.entry((scope, name)).or_default().push(s);
        }
        for (key, symbols) in declared {
            let (binding, twin) = self.declared(&symbols);
            if let (None, Some(other), Some(twin)) = (key.0, binding, twin) {
                global_twins.insert(key.1.clone(), (twin, other));
            }
            bindings.insert(key, binding);
        }
        for cmd in &script.commands {
            let Some(target) = self.target(file, &cmd.kind) else {
                // A literal module specifier is still a dependency when
                // it has no unique local target. Never install its names.
                let Invocation::Module(import) = &cmd.kind else {
                    continue;
                };
                let Some(spec) = LiteralPath::module(import) else {
                    continue;
                };
                let key = spec.unbound_key(file);
                let to_id = format!("external:import:{key}");
                if !unbound.insert(key) {
                    continue;
                }
                emit(Relation {
                    record_type: "relation",
                    from_id: file.id.clone(),
                    to_id,
                    kind: "IMPORTS".into(),
                    confidence: 0.8,
                    reason: "PowerShell module has no unique repository target".into(),
                    relation_scope: "external".into(),
                    resolution: "name_only".into(),
                    target_kind: "external".into(),
                    evidence: vec![Evidence::new(
                        "import", &file.path, cmd.line, cmd.line, &spec.name,
                    )],
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
                continue;
            };
            if target.id == file.id {
                continue;
            }
            // Distinct imports of the same file can install different names.
            if imported.insert(&target.path) {
                emit(Relation {
                    record_type: "relation",
                    from_id: file.id.clone(),
                    to_id: target.id.clone(),
                    kind: "IMPORTS".into(),
                    confidence: 0.95,
                    reason: "PowerShell command resolved to repository file".into(),
                    relation_scope: "module".into(),
                    resolution: "import_resolved".into(),
                    target_kind: "file".into(),
                    evidence: vec![Evidence::new(
                        "import",
                        &file.path,
                        cmd.line,
                        cmd.line,
                        &target.path,
                    )],
                    provenance: "EXTRACTED".into(),
                    ..Default::default()
                });
            }
            let install = |name: String, symbol, global: bool| {
                if let Some(owner) = cmd.owner.filter(|_| global) {
                    globals
                        .entry(owner)
                        .or_default()
                        .push((name.clone(), symbol));
                }
                bind(&mut bindings, (cmd.scope, name), symbol);
            };
            self.install(target, &cmd.kind, default_global, install);
        }
        for cmd in &script.commands {
            let Invocation::Call(name) = &cmd.kind else {
                continue;
            };
            // Stop at the nearest binding, even if ambiguous. A child
            // inherits imports and functions from every enclosing scope.
            // `script:` and `global:` start the lookup at file scope;
            // `local:` and `private:` look in the current scope only.
            let mut key = (cmd.scope, name.clone());
            if matches!(cmd.selector, Some(Visibility::Script | Visibility::Global)) {
                key.0 = None;
            }
            let current_only =
                matches!(cmd.selector, Some(Visibility::Local | Visibility::Private));
            let target = loop {
                // A private command is visible in this exact scope, even
                // when a dot-sourced sibling installed it here.
                let visible = |candidate: &Option<&Symbol>| {
                    key.0 == cmd.scope
                        || !candidate.is_some_and(|s| self.visibility(s) == Visibility::Private)
                };
                let bound = bindings.get(&key).copied().filter(visible);
                let Some(i) = key.0 else {
                    // Dot-sourced scripts share this scope. A different
                    // declaration in a sibling can replace our own function.
                    let common = shared
                        .and_then(|scope| scope.get(&key.1))
                        .copied()
                        .filter(visible);
                    break match (bound, common) {
                        (None, None) => group.and_then(|id| self.inherited(id, &key.1)),
                        (Some(None), _) | (_, Some(None)) => None,
                        (Some(Some(a)), Some(Some(b))) if a.id != b.id => None,
                        _ => bound.or(common).flatten(),
                    };
                };
                if let Some(found) = bound {
                    break found;
                }
                if current_only {
                    break None;
                }
                key.0 = script.parents[i];
            };
            let Some(mut target) = target else { continue };
            // Where lookup finds the partner of a `global:` twin, and so no
            // import or sibling script has rebound the name, `global:`
            // reaches the twin.
            if cmd.selector == Some(Visibility::Global) {
                if let Some(&(twin, other)) = global_twins.get(name) {
                    if other.id == target.id {
                        target = twin;
                    }
                }
            }
            // The global scope depends on how the script is run. Only a
            // function declared `global:` is known to live there.
            if cmd.selector == Some(Visibility::Global)
                && self.visibility(target) != Visibility::Global
            {
                continue;
            }
            // Publish script/global declarations and imports only after
            // a direct top-level call to the loader.
            if cmd.scope.is_none() {
                if let Some(exports) = ids.get(target.id.as_str()).and_then(|i| globals.remove(i)) {
                    for (name, symbol) in exports {
                        bind(&mut bindings, (None, name), symbol);
                    }
                }
            }
            let local = target.file_path == file.path;
            let from = match cmd.owner {
                Some(i) => {
                    let Some(symbol) = file.symbols.get(i) else {
                        continue;
                    };
                    &symbol.id
                }
                None => &file.id,
            };
            emit(Relation {
                record_type: "relation",
                from_id: from.clone(),
                to_id: target.id.clone(),
                kind: "CALLS".into(),
                confidence: if local { 0.95 } else { 0.9 },
                reason: "PowerShell command resolved to visible function".into(),
                relation_scope: if local { "file" } else { "module" }.into(),
                resolution: if local { "exact" } else { "import_resolved" }.into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new("call", &file.path, cmd.line, cmd.line, name)],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            });
        }
    }
}
