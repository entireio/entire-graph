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

#[cfg(test)]
mod tests {
    use super::*;

    fn run(sources: &[(&str, &str)]) -> Vec<Relation> {
        run_with_files(sources, [])
    }

    fn run_with_files(
        sources: &[(&str, &str)],
        extra: impl IntoIterator<Item = File>,
    ) -> Vec<Relation> {
        let mut inv = Inventory {
            files: sources
                .iter()
                .map(|&(path, source)| File {
                    id: path.into(),
                    path: path.into(),
                    language: "PowerShell".into(),
                    content: source.as_bytes().to_vec(),
                    ..Default::default()
                })
                .chain(extra)
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        crate::edges::resolve(&inv, &mut |r| edges.push(r));
        edges
    }

    #[test]
    fn qualified_commands_select_the_exporting_module() {
        let edges = run(&[
            (
                "main.ps1",
                r#"Import-Module ./Tools.psm1
Import-Module ./Other.psm1
Tools\Get-Thing
OTHER\get-thing
Tools\Get-Hidden
Unrelated\Get-Thing
Get-Thing"#,
            ),
            (
                "Tools.psm1",
                "function Get-Thing {}\nfunction Get-Hidden {}\nExport-ModuleMember Get-Thing",
            ),
            ("Other.psm1", "function Get-Thing {}"),
            ("Unrelated.psm1", "function Get-Thing {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(
            targets,
            [
                ":PowerShell:Tools.psm1:function:Get-Thing",
                ":PowerShell:Other.psm1:function:Get-Thing"
            ]
        );
    }

    #[test]
    fn dot_sources_preserve_cwd_and_expand_the_current_script_root() {
        let edges = run(&[
            (
                "main.ps1",
                ". ./scripts/lib.ps1\nFromRoot\nFromChild\nFromSibling",
            ),
            (
                "scripts/lib.ps1",
                r#". ./helpers.ps1
. "${PSScriptRoot}\sibling.ps1"
Import-Module ./Tools.psm1
Import-Module "$PSScriptRoot/Local.psm1"
"#,
            ),
            ("helpers.ps1", "function FromRoot {}"),
            ("scripts/helpers.ps1", "function FromChild {}"),
            ("scripts/sibling.ps1", "function FromSibling {}"),
            ("Tools.psm1", "function Top {}"),
            ("scripts/Tools.psm1", "function Shadow {}"),
            ("scripts/Local.psm1", "function Local {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .filter(|r| r.from_id == "scripts/lib.ps1")
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(
            targets,
            [
                "helpers.ps1",
                "scripts/sibling.ps1",
                "Tools.psm1",
                "scripts/Local.psm1"
            ]
        );
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect();
        assert_eq!(calls, ["FromRoot", "FromSibling"]);
    }

    #[test]
    fn missing_cwd_paths_do_not_fall_back_to_a_nested_scripts_siblings() {
        // A sibling alone is not evidence that the working directory changed.
        for (base, expected) in [(".", 0), ("$PSScriptRoot", 2)] {
            let script = format!(
                ". {base}/common.ps1\nImport-Module {base}/Tools.psm1\nRead-Local\nUse-Tool"
            );
            let edges = run(&[
                ("tools/build.ps1", &script),
                ("tools/common.ps1", "function Read-Local {}"),
                ("tools/Tools.psm1", "function Use-Tool {}"),
            ]);
            if expected == 0 {
                assert_eq!(edges.len(), 1, "{edges:?}");
                assert_eq!(edges[0].to_id, "external:import:./tools.psm1");
                assert_eq!(edges[0].evidence[0].detail, "./Tools.psm1");
            } else {
                for kind in ["IMPORTS", "CALLS"] {
                    assert_eq!(
                        edges.iter().filter(|r| r.kind == kind).count(),
                        expected,
                        "{base} {kind}: {edges:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn relative_dot_sources_and_module_names() {
        let edges = run(&[
            (
                "run/main.ps1",
                r#". $PSScriptRoot/../src/lib.ps1
Import-Module -Force Jobs
function Run { get-job | Send-Result }
"#,
            ),
            ("src/lib.ps1", "filter Get-Job { $_ }"),
            ("src/Jobs.psm1", "function Send-Result {}"),
            ("unrelated.ps1", "function Get-Job {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .map(|r| (r.kind.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                ("IMPORTS", "src/lib.ps1"),
                ("IMPORTS", "src/Jobs.psm1"),
                ("CALLS", ":PowerShell:src/lib.ps1:function:Get-Job"),
                ("CALLS", ":PowerShell:src/Jobs.psm1:function:Send-Result"),
            ]
        );
    }

    #[test]
    fn using_module_loads_exports_relative_to_the_script() {
        let edges = run(&[
            (
                "scripts/run.ps1",
                r#"# first directive
using namespace Example
UsInG MoDuLe '.\My Tools.psm1' # comment
using module More
function Invoke-Test { Get-ItemCount; Get-More; Hidden }"#,
            ),
            (
                "scripts/My Tools.psm1",
                "function Get-ItemCount {}\nfunction Hidden {}\nExport-ModuleMember Get-ItemCount",
            ),
            ("My Tools.psm1", "function Get-ItemCount {}"),
            ("lib/More.psm1", "function Get-More {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .map(|r| (r.kind.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                ("IMPORTS", "scripts/My Tools.psm1"),
                ("IMPORTS", "lib/More.psm1"),
                (
                    "CALLS",
                    ":PowerShell:scripts/My Tools.psm1:function:Get-ItemCount"
                ),
                ("CALLS", ":PowerShell:lib/More.psm1:function:Get-More"),
            ]
        );
        assert_eq!(edges[0].evidence[0].start_line, 3);
        assert!(edges.iter().all(|r| r.resolution == "import_resolved"));
    }

    #[test]
    fn explicit_using_module_paths_select_siblings_among_duplicates() {
        let edges = run(&[
            (
                "scripts/run.ps1",
                "using module ./Weights.psm1\nusing module \".\\Rates.PSD1\"\nGet-Weight\nGet-Rate",
            ),
            ("scripts/Weights.psm1", "function Get-Weight {}"),
            ("other/Weights.psm1", "function Get-Weight {}"),
            ("scripts/Rates.psd1", "@{RootModule='Values.psm1'}"),
            ("scripts/Values.psm1", "function Get-Rate {}"),
            ("Rates.psd1", "@{RootModule='Other.psm1'}"),
            ("Other.psm1", "function Get-Rate {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .map(|r| (r.kind.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                ("IMPORTS", "scripts/Weights.psm1"),
                ("IMPORTS", "scripts/Rates.psd1"),
                (
                    "CALLS",
                    ":PowerShell:scripts/Weights.psm1:function:Get-Weight"
                ),
                ("CALLS", ":PowerShell:scripts/Values.psm1:function:Get-Rate"),
            ]
        );
        assert!(edges.iter().all(|r| r.resolution == "import_resolved"));
    }

    #[test]
    fn explicit_using_module_files_must_exist_as_written() {
        let edges = run(&[
            (
                "scripts/run.ps1",
                "using module ./Weights.psm1\nusing module './Rates.psd1'\nGet-Weight\nGet-Rate",
            ),
            ("other/Weights.psm1", "function Get-Weight {}"),
            ("scripts/Weights.psm1.psm1", "function Get-Weight {}"),
            ("Rates.psd1", "@{RootModule='Other.psm1'}"),
            ("Other.psm1", "function Get-Rate {}"),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, name, key) in [
            (&edges[0], "./Weights.psm1", "./scripts/weights.psm1"),
            (&edges[1], "./Rates.psd1", "./scripts/rates.psd1"),
        ] {
            assert_eq!(edge.kind, "IMPORTS");
            assert_eq!(edge.to_id, format!("external:import:{key}"));
            assert_eq!(edge.evidence[0].detail, name);
            assert_eq!(edge.resolution, "name_only");
        }
    }

    #[test]
    fn missing_module_files_do_not_acquire_a_second_extension() {
        for command in ["Import-Module", "Import-Module -Name", "using module"] {
            let edges = run(&[
                (
                    "run.ps1",
                    &format!("{command} ./Rates.psm1\n{command} ./Fees.psd1\nGet-Rate\nGet-Fee"),
                ),
                ("Rates.psm1.psm1", "function Get-Rate {}"),
                ("Fees.psd1.psm1", "function Get-Fee {}"),
            ]);
            assert_eq!(edges.len(), 2, "{command}: {edges:?}");
            for (edge, path) in edges.iter().zip(["./rates.psm1", "./fees.psd1"]) {
                assert_eq!(edge.kind, "IMPORTS");
                assert_eq!(edge.to_id, format!("external:import:{path}"));
                assert_eq!(edge.resolution, "name_only");
            }
        }
    }

    #[test]
    fn module_directories_select_the_contained_module() {
        for command in ["using module", "Import-Module"] {
            for spec in ["./Rates/", r"'.\Rates\'", "./Rates/.", "./Rates"] {
                let script = format!("{command} {spec}\nfunction Show-Rate {{ Get-Rate }}");
                let files = [
                    ("run.ps1", script.as_str()),
                    ("Rates/Rates.psm1", "function Get-Rate { 17 }"),
                    ("Rates.psm1", "function Get-Rate { 42 }"),
                ];
                for sources in [&files[..2], &files[..]] {
                    let edges = run(sources);
                    assert_eq!(edges.len(), 2, "{sources:?}: {edges:?}");
                    assert_eq!(edges[0].kind, "IMPORTS");
                    assert_eq!(edges[0].to_id, "Rates/Rates.psm1");
                    assert_eq!(edges[1].kind, "CALLS");
                    assert_eq!(
                        edges[1].to_id,
                        ":PowerShell:Rates/Rates.psm1:function:Get-Rate"
                    );
                    assert!(edges
                        .iter()
                        .all(|edge| edge.resolution == "import_resolved"));
                }
            }
        }
    }

    fn assert_rate_import(edges: &[Relation], target: &str) {
        assert_eq!(edges.len(), 2, "{target}: {edges:?}");
        assert_eq!(edges[0].kind, "IMPORTS");
        assert_eq!(edges[0].from_id, "run.ps1");
        assert_eq!(edges[0].to_id, target);
        assert_eq!(edges[1].kind, "CALLS");
        assert_eq!(edges[1].from_id, ":PowerShell:run.ps1:function:Show-Rate");
        assert_eq!(
            edges[1].to_id,
            format!(":PowerShell:{target}:function:Get-Rate")
        );
        assert!(edges
            .iter()
            .all(|edge| edge.resolution == "import_resolved"));
    }

    #[test]
    fn dotted_module_paths_are_distinct_from_bare_names() {
        for command in ["Import-Module", "using module"] {
            // Use separate consumers so an explicit import cannot supply
            // the call target for an unresolved path in the same scope.
            let load = |spec: &str| {
                let script = format!("{command} {spec}\nfunction Show-Rate {{ Get-Rate }}");
                run(&[
                    ("run.ps1", &script),
                    ("Contoso.Tools.psm1", "function Get-Rate { 12 }"),
                ])
            };
            let edges = load("./Contoso.Tools");
            assert_eq!(edges.len(), 1, "{command}: {edges:?}");
            assert_eq!(edges[0].kind, "IMPORTS");
            assert_eq!(edges[0].resolution, "name_only");
            assert_eq!(edges[0].to_id, "external:import:./contoso.tools");
            assert_eq!(edges[0].evidence[0].detail, "./Contoso.Tools");

            assert_rate_import(&load("Contoso.Tools"), "Contoso.Tools.psm1");
            assert_rate_import(&load("./Contoso.Tools.psm1"), "Contoso.Tools.psm1");
        }
    }

    #[test]
    fn dotted_directories_do_not_block_module_lookup() {
        for command in ["Import-Module", "using module"] {
            let script = format!("{command} ./Contoso.Tools\nfunction Show-Rate {{ Get-Rate }}");
            let edges = run(&[
                ("run.ps1", &script),
                ("Contoso.Tools.psm1", "function Get-Rate { 12 }"),
                (
                    "Contoso.Tools/Contoso.Tools.psm1",
                    "function Get-Rate { 29 }",
                ),
            ]);
            assert_rate_import(&edges, "Contoso.Tools/Contoso.Tools.psm1");
        }

        let load = |command: &str| {
            let script = format!("{command} ./v1.2/Rates\nfunction Show-Rate {{ Get-Rate }}");
            run(&[
                ("run.ps1", &script),
                ("v1.2/Rates.psm1", "function Get-Rate {}"),
            ])
        };
        assert_rate_import(&load("Import-Module"), "v1.2/Rates.psm1");
        let edges = load("using module");
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].kind, "IMPORTS");
        assert_eq!(edges[0].to_id, "external:import:./v1.2/rates");
        assert_eq!(edges[0].resolution, "name_only");
    }

    #[test]
    fn extension_inference_respects_module_paths() {
        let edges = run(&[
            (
                "run.ps1",
                "using module ./Weights\nImport-Module ./Rates\nImport-Module ./Fees\nGet-Weight\nGet-Rate\nGet-Fee",
            ),
            ("Weights.psm1", "function Get-Weight {}"),
            ("Rates.psm1", "function Get-Rate {}"),
            ("Fees.psm1", "function Get-Fee {}"),
            ("Fees/Other.psm1", "function Get-Other {}"),
        ]);
        let targets: Vec<_> = edges
            .iter()
            .map(|edge| (edge.kind.as_str(), edge.to_id.as_str()))
            .collect();
        assert_eq!(
            targets,
            [
                ("IMPORTS", "external:import:./weights"),
                ("IMPORTS", "Rates.psm1"),
                ("IMPORTS", "external:import:./fees"),
                ("CALLS", ":PowerShell:Rates.psm1:function:Get-Rate"),
            ]
        );
    }

    #[test]
    fn module_directories_include_non_powershell_and_skipped_children() {
        for (path, language, skip) in [
            ("Rates/Readme.md", "Markdown", false),
            ("Rates/other.ts", "TypeScript", false),
            ("Rates/docs/guide.md", "Markdown", false),
            ("Rates/Other.psm1", "PowerShell", true),
        ] {
            let child = File {
                id: path.into(),
                path: path.into(),
                language: language.into(),
                skip,
                ..Default::default()
            };
            let edges = run_with_files(
                &[
                    (
                        "run.ps1",
                        "Import-Module ./Rates\nfunction Show-Rate { Get-Rate }",
                    ),
                    ("Rates.psm1", "function Get-Rate { 42 }"),
                ],
                [child],
            );
            assert_eq!(edges.len(), 1, "{path}: {edges:?}");
            assert_eq!(edges[0].kind, "IMPORTS");
            assert_eq!(edges[0].to_id, "external:import:./rates");
            assert_eq!(edges[0].resolution, "name_only");
        }
    }

    #[test]
    fn module_directory_manifests_and_missing_directories_never_use_siblings() {
        for command in ["using module", "Import-Module"] {
            let edges = run(&[
                (
                    "run.ps1",
                    &format!("{command} ./Rates/\n{command} ./Fees/\nGet-Rate\nGet-Fee"),
                ),
                ("Rates/Rates.psd1", "@{RootModule='Impl.psm1'}"),
                ("Rates/Impl.psm1", "function Get-Rate {}"),
                ("Rates/Rates.psm1", "function Get-Rate {}"),
                ("Rates.psm1", "function Get-Rate {}"),
                ("Fees.psm1", "function Get-Fee {}"),
            ]);
            let targets: Vec<_> = edges
                .iter()
                .map(|edge| (edge.kind.as_str(), edge.to_id.as_str()))
                .collect();
            assert_eq!(
                targets,
                [
                    ("IMPORTS", "Rates/Rates.psd1"),
                    ("IMPORTS", "external:import:./fees/"),
                    ("CALLS", ":PowerShell:Rates/Impl.psm1:function:Get-Rate"),
                ],
                "{command}"
            );
        }
    }

    #[test]
    fn bare_using_names_never_bind_to_matching_filenames() {
        for dir in ["scripts/", "", "other/"] {
            let edges = run(&[
                (
                    "scripts/run.ps1",
                    "using module Weights.psm1\nusing module 'Rates.PSD1'\nusing module WEIGHTS.PSM1\nGet-Weight\nGet-Rate",
                ),
                (&format!("{dir}Weights.psm1"), "function Get-Weight {}"),
                (&format!("{dir}Rates.psd1"), "@{RootModule='Values.psm1'}"),
                (&format!("{dir}Values.psm1"), "function Get-Rate {}"),
            ]);
            assert_eq!(edges.len(), 2, "{dir}: {edges:?}");
            for (edge, name, key) in [
                (&edges[0], "Weights.psm1", "weights.psm1"),
                (&edges[1], "Rates.PSD1", "rates.psd1"),
            ] {
                assert_eq!(edge.kind, "IMPORTS");
                assert_eq!(edge.to_id, format!("external:import:{key}"));
                assert_eq!(edge.resolution, "name_only");
                assert_eq!(edge.evidence[0].detail, name);
            }
        }
    }

    #[test]
    fn bare_using_names_include_the_suffix_in_module_lookup() {
        let edges = run(&[
            (
                "scripts/run.ps1",
                "using module \"Weights.psm1\"\nGet-Weight\nGet-Sibling",
            ),
            ("scripts/Weights.psm1", "function Get-Sibling {}"),
            (
                "lib/Weights.psm1/Weights.psm1.psm1",
                "function Get-Weight {}",
            ),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert_eq!(edges[0].to_id, "lib/Weights.psm1/Weights.psm1.psm1");
        assert_eq!(
            edges[1].to_id,
            ":PowerShell:lib/Weights.psm1/Weights.psm1.psm1:function:Get-Weight"
        );
        assert!(edges.iter().all(|r| r.resolution == "import_resolved"));
    }

    #[test]
    fn missing_modules_keep_one_unbound_import_per_literal() {
        let edges = run(&[
            ("main.ps1", "using module Absent\nImport-Module -Name 'Absent'\nImport-Module ./missing.psm1\nGet-Value"),
            ("other/missing.psm1", "function Get-Value {}"),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, name, key, line) in [
            (&edges[0], "Absent", "absent", 1),
            (&edges[1], "./missing.psm1", "./missing.psm1", 3),
        ] {
            assert_eq!(edge.kind, "IMPORTS");
            assert_eq!(edge.from_id, "main.ps1");
            assert_eq!(edge.to_id, format!("external:import:{key}"));
            assert_eq!(edge.resolution, "name_only");
            assert_eq!(edge.target_kind, "external");
            assert_eq!(edge.evidence[0].start_line, line);
            assert_eq!(edge.evidence[0].detail, name);
        }
    }

    #[test]
    fn missing_script_relative_imports_are_keyed_by_repository_path() {
        let script = r#"using module ./Util.psm1
Import-Module "$PSScriptRoot/Other.psm1"
Import-Module ./Util.psm1
Import-Module Missing
Get-Util
Get-Other"#;
        let edges = run(&[("a/run.ps1", script), ("b/run.ps1", script)]);
        assert_eq!(edges.len(), 8, "{edges:?}");
        for (dir, imports) in ["a", "b"].into_iter().zip(edges.chunks_exact(4)) {
            let file = format!("{dir}/run.ps1");
            for (edge, (key, detail)) in imports.iter().zip([
                (format!("./{dir}/util.psm1"), "./Util.psm1"),
                (format!("./{dir}/other.psm1"), "$PSScriptRoot/Other.psm1"),
                ("./util.psm1".into(), "./Util.psm1"),
                ("missing".into(), "Missing"),
            ]) {
                assert_eq!(edge.from_id, file);
                assert_eq!(edge.kind, "IMPORTS");
                assert_eq!(edge.resolution, "name_only");
                assert_eq!(edge.to_id, format!("external:import:{key}"));
                assert_eq!(edge.evidence[0].detail, detail);
            }
        }
    }

    #[test]
    fn equivalent_missing_paths_share_an_id_across_scripts() {
        let edges = run(&[
            (
                "A/run.ps1",
                r#"using module '.\Util.psm1'
Import-Module "$PSScriptRoot/./UTIL.psm1""#,
            ),
            (
                "b/run.ps1",
                r#"using module ../A/Util.psm1
Import-Module "${PSScriptRoot}\..\a\util.psm1""#,
            ),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, file) in edges.iter().zip(["A/run.ps1", "b/run.ps1"]) {
            assert_eq!(edge.from_id, file);
            assert_eq!(edge.to_id, "external:import:./a/util.psm1");
            assert_eq!(edge.resolution, "name_only");
        }
    }

    #[test]
    fn unbound_module_ids_ignore_case_across_files() {
        let edges = run(&[
            ("a.ps1", "Import-Module IcePetal\nImport-Module ICEPETAL"),
            ("b.ps1", "using module 'iCEpETAL'"),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, file, name) in [
            (&edges[0], "a.ps1", "IcePetal"),
            (&edges[1], "b.ps1", "iCEpETAL"),
        ] {
            assert_eq!(edge.kind, "IMPORTS");
            assert_eq!(edge.from_id, file);
            assert_eq!(edge.to_id, "external:import:icepetal");
            assert_eq!(edge.resolution, "name_only");
            assert_eq!(edge.evidence[0].detail, name);
            assert_eq!(edge.evidence[0].start_line, 1);
        }
    }

    #[test]
    fn ambiguous_and_rooted_imports_never_select_a_local_module() {
        let edges = run(&[
            (
                "main.ps1",
                r#"using module Tools
Import-Module 'C:\Tools.psm1'
Import-Module /modules/Tools.psm1
Get-Thing"#,
            ),
            ("modules/Tools.psm1", "function Get-Thing {}"),
            ("other/Tools.psm1", "function Get-Thing {}"),
        ]);
        let targets: Vec<_> = edges.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(
            targets,
            [
                "external:import:tools",
                r"external:import:c:\tools.psm1",
                "external:import:/modules/tools.psm1",
            ]
        );
    }

    #[test]
    fn bare_module_names_do_not_prefer_a_root_copy() {
        for (command, name, key) in [
            ("using module", "Mosaic", "mosaic"),
            ("Import-Module -Name", "MOSAIC", "mosaic"),
            ("Import-Module", "Mosaic.psm1", "mosaic.psm1"),
        ] {
            for root in ["Mosaic.psm1", "Mosaic/Mosaic.psm1"] {
                let edges = run(&[
                    ("run.ps1", &format!("{command} {name}\nGet-Tile")),
                    (root, "function Get-Tile {}"),
                    ("nested/Mosaic.psm1", "function Get-Tile {}"),
                ]);
                assert_eq!(edges.len(), 1, "{command}, {root}: {edges:?}");
                assert_eq!(edges[0].kind, "IMPORTS");
                assert_eq!(edges[0].resolution, "name_only");
                assert_eq!(edges[0].to_id, format!("external:import:{key}"));
                assert_eq!(edges[0].evidence[0].detail, name);
            }
        }
        let edges = run(&[
            ("run.ps1", "Import-Module ./Mosaic.psm1\nGet-Tile"),
            ("Mosaic.psm1", "function Get-Tile {}"),
            ("nested/Mosaic.psm1", "function Get-Tile {}"),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert_eq!(edges[0].to_id, "Mosaic.psm1");
        assert_eq!(edges[1].to_id, ":PowerShell:Mosaic.psm1:function:Get-Tile");
    }

    #[test]
    fn quoted_module_paths_preserve_literal_characters() {
        for command in ["using module", "Import-Module", "Import-Module -Name"] {
            let edges = run(&[
                (
                    "run.ps1",
                    &format!(
                        r#"{command} "./O'Brien.psm1"
{command} './With$Tag.psm1'
{command} './Can''t$Find.psm1'
Get-Book
Get-Tag"#
                    ),
                ),
                ("O'Brien.psm1", "function Get-Book {}"),
                ("With$Tag.psm1", "function Get-Tag {}"),
            ]);
            let targets: Vec<_> = edges
                .iter()
                .map(|r| (r.kind.as_str(), r.to_id.as_str()))
                .collect();
            assert_eq!(
                targets,
                [
                    ("IMPORTS", "O'Brien.psm1"),
                    ("IMPORTS", "With$Tag.psm1"),
                    ("IMPORTS", "external:import:./can't$find.psm1"),
                    ("CALLS", ":PowerShell:O'Brien.psm1:function:Get-Book"),
                    ("CALLS", ":PowerShell:With$Tag.psm1:function:Get-Tag"),
                ],
                "{command}"
            );
            assert_eq!(edges[2].evidence[0].detail, "./Can't$Find.psm1");
        }
    }

    #[test]
    fn escaped_dollars_are_literal_but_interpolation_is_not() {
        for command in ["using module", "Import-Module", "Import-Module -Name"] {
            let edges = run(&[
                (
                    "run.ps1",
                    &format!(
                        r#"{command} "./One`$Coin.psm1"
{command} "./Two`$Coin$Var.psm1"
{command} "./Two``$Coin.psm1"
{command} "./Missing`$Coin.psm1"
function Show-Rate {{ Get-Rate; Get-Other }}"#
                    ),
                ),
                ("One$Coin.psm1", "function Get-Rate {}"),
                ("Two$Coin$Var.psm1", "function Get-Other {}"),
                ("Two`$Coin.psm1", "function Get-Other {}"),
            ]);
            assert_eq!(edges.len(), 3, "{command}: {edges:?}");
            assert_eq!(edges[0].kind, "IMPORTS");
            assert_eq!(edges[0].to_id, "One$Coin.psm1");
            assert_eq!(edges[1].to_id, "external:import:./missing$coin.psm1");
            assert_eq!(edges[1].evidence[0].detail, "./Missing$Coin.psm1");
            assert_eq!(edges[2].kind, "CALLS");
            assert_eq!(
                edges[2].to_id,
                ":PowerShell:One$Coin.psm1:function:Get-Rate"
            );
        }
    }

    #[test]
    fn only_static_module_arguments_and_standalone_directives_are_imports() {
        let edges = run(&[
            (
                "run.ps1",
                r#"using namespace Tools
using assembly Tools
using module $variable
using module @{ModuleName='Tools'}
using module "$PSScriptRoot/Tools.psm1"
using module "./With$Tag.psm1"
# using module Tools
& using module Tools
Write-Output 'using module Tools'
using module Tools
function Test { using module Tools }
Write-Output 1 | using module Tools
Import-Module (Get-Name)
Import-Module @options
Import-Module -Name @{ModuleName='Tools'}
Import-Module "$dir/Tools.psm1"
Import-Module "./With$Tag.psm1"
Import-Module -Name "./With$Tag.psm1"
Get-Tag
Get-Thing"#,
            ),
            ("Tools.psm1", "function Get-Thing {}"),
            ("With$Tag.psm1", "function Get-Tag {}"),
        ]);
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn no_dynamic_or_unrelated_commands() {
        let edges = run(&[
            (
                "deploy.ps1",
                r#"
# . ./unrelated.ps1
. '$PSScriptRoot/unrelated.ps1'
Import-Module $target
Import-Module Missing
Import-Module $PSScriptRoot/Other.psm1
Import-Module ./Other.psm1
function Test-Local { Write-Host "Invoke-Hidden" }
function Run {
    & 'Test-Local'
    Invoke-Expression "Test-Local"
    Write-Host 'Test-Local'
    Invoke-Hidden
}
"#,
            ),
            ("unrelated.ps1", "function Invoke-Hidden {}"),
            ("src/Other.psm1", "function Invoke-Other {}"),
        ]);
        let targets: Vec<_> = edges.iter().map(|r| r.to_id.as_str()).collect();
        // The call operator with a quoted literal name is a call.
        assert_eq!(
            targets,
            [
                "external:import:missing",
                "external:import:./other.psm1",
                ":PowerShell:deploy.ps1:function:Test-Local"
            ]
        );
        assert_eq!(edges[1].evidence[0].detail, "$PSScriptRoot/Other.psm1");
    }

    #[test]
    fn local_import_is_scoped_and_ambiguous_calls_are_omitted() {
        let edges = run(&[
            (
                "main.ps1",
                r#"function Run {
    . ./lib.ps1
    Import-Module $PSScriptRoot/Other.psm1
    Start-Work
    Get-Value
}
Start-Work
"#,
            ),
            ("lib.ps1", "function Start-Work {}\nfunction Get-Value {}"),
            ("Other.psm1", "function Get-Value {}"),
        ]);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{edges:?}");
        assert!(calls[0].from_id.ends_with(":Run"));
        assert!(calls[0].to_id.ends_with(":Start-Work"));
    }

    #[test]
    fn same_scope_replacements_do_not_pick_a_stale_function() {
        for (source, lib) in [
            (
                "function Get-State {}\n. ./lib.ps1\nGet-State",
                "function get-state {}",
            ),
            (
                "function Run { function Get-State {}; . ./lib.ps1; Get-State }",
                "function get-state {}",
            ),
            (
                ". ./lib.ps1\n. ./other.ps1",
                "function get-state {}\nfunction Read { Get-State }",
            ),
        ] {
            let edges = run(&[
                ("main.ps1", source),
                ("lib.ps1", lib),
                ("other.ps1", "function GET-STATE {}"),
            ]);
            assert!(edges.iter().any(|r| r.kind == "IMPORTS"), "{edges:?}");
            assert!(!edges.iter().any(|r| r.kind == "CALLS"), "{edges:?}");
        }
    }

    #[test]
    fn malformed_script_surfaces_a_partial_failure() {
        let parsed = crate::syntax::powershell::parse("bad.ps1", b"function Bad {");
        assert_eq!(parsed.failures[0].code, "E_PARSE_ERROR");
        assert_eq!(parsed.failures[0].file_path, "bad.ps1");
    }

    #[test]
    fn private_dot_sourced_functions_are_visible_only_in_the_loading_scope() {
        let edges = run(&[
            (
                "main.ps1",
                ". ./lib.ps1\n. ./peer.ps1\nSecret\nfunction Child { Secret }",
            ),
            ("lib.ps1", "function private:Secret {}"),
            ("peer.ps1", "Secret\nfunction Sibling { Secret }"),
            (
                "local.ps1",
                "function Run { . ./other.ps1; Other; function Nested { Other } }\nOther",
            ),
            ("other.ps1", "function private:Other {}"),
            (
                "Tools.psm1",
                ". ./module-lib.ps1\nHidden\nfunction Child { Hidden }",
            ),
            ("module-lib.ps1", "function private:Hidden {}"),
            ("client.ps1", "Import-Module Tools\nHidden"),
        ]);
        let mut calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        calls.sort_unstable();
        assert_eq!(
            calls,
            [
                ("Run", "Other"),
                ("Tools.psm1", "Hidden"),
                ("main.ps1", "Secret"),
                ("peer.ps1", "Secret")
            ]
        );
    }

    #[test]
    fn scoped_function_names_bind_without_the_modifier() {
        let edges = run(&[
            ("main.ps1", r#"
function ScRiPt:Get-Thing {}
function private:Secret {}
function local:Here {}
function Load { function global:Later {}; $unused = { function script:Hidden {} }; Secret; Get-Thing; Here }
Get-Thing
Secret
Later
Load
Later
Import-Module ./Tools.psm1
Get-Tool
NoExport
Hidden
"#),
            ("Tools.psm1", "function script:Get-Tool {}\nfunction private:NoExport {}\nExport-ModuleMember -Function Get-Tool,NoExport"),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.evidence[0].start_line,
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                (5, "Get-Thing"),
                (5, "Here"),
                (6, "Get-Thing"),
                (7, "Secret"),
                (9, "Load"),
                (10, "Load.Later"),
                (12, "Get-Tool")
            ]
        );
    }

    fn symbols(sources: &[(&str, &str)]) -> Vec<(String, String, String)> {
        let mut inv = Inventory {
            files: sources
                .iter()
                .map(|&(path, source)| File {
                    id: path.into(),
                    path: path.into(),
                    language: "PowerShell".into(),
                    content: source.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| {
                (
                    s.id.trim_start_matches(":PowerShell:").to_string(),
                    s.name.to_string(),
                    s.signature.to_string(),
                )
            })
            .collect()
    }

    fn calls(edges: &[Relation]) -> Vec<(usize, &str, &str)> {
        edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.evidence[0].start_line,
                    r.to_id.rsplit(':').next().unwrap(),
                    r.resolution.as_str(),
                )
            })
            .collect()
    }

    // The G_powershell_scope_prefix fixture: a scope modifier is not part
    // of the function's name, in its declaration or in a call.
    const SCOPE_PREFIX_FIXTURE: &str = r#"function script:Write-Log {
    param($m)
    $m
}
function Start-Work {
    Write-Log "hi"
}
function Plain-Fn {
    param($m)
    $m
}
function Other-Work {
    script:Plain-Fn "x"
    Plain-Fn "y"
}
function global:Helper {
    param($m)
    $m
}
function Call-Helper {
    Helper 1
}
"#;

    #[test]
    fn scope_prefix_fixture_names_functions_without_the_modifier() {
        assert_eq!(
            symbols(&[("a.ps1", SCOPE_PREFIX_FIXTURE)]),
            [
                (
                    "a.ps1:function:Write-Log",
                    "Write-Log",
                    "function script:Write-Log"
                ),
                (
                    "a.ps1:function:Start-Work",
                    "Start-Work",
                    "function Start-Work"
                ),
                ("a.ps1:function:Plain-Fn", "Plain-Fn", "function Plain-Fn"),
                (
                    "a.ps1:function:Other-Work",
                    "Other-Work",
                    "function Other-Work"
                ),
                ("a.ps1:function:Helper", "Helper", "function global:Helper"),
                (
                    "a.ps1:function:Call-Helper",
                    "Call-Helper",
                    "function Call-Helper"
                ),
            ]
            .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        );
        let edges = run(&[("a.ps1", SCOPE_PREFIX_FIXTURE)]);
        assert_eq!(
            calls(&edges),
            [
                (6, "Write-Log", "exact"),
                (13, "Plain-Fn", "exact"),
                (14, "Plain-Fn", "exact"),
                (21, "Helper", "exact")
            ]
        );
    }

    #[test]
    fn each_scope_modifier_is_dropped_from_declarations_and_calls() {
        // PowerShell is case-insensitive, so the modifier is too.
        for (modifier, written) in [
            ("script", "SCRIPT"),
            ("global", "Global"),
            ("local", "lOcAl"),
            ("private", "private"),
        ] {
            let source = format!(
                "function {written}:Get-{modifier} {{}}\n{modifier}:Get-{modifier}\nGet-{modifier}\nfunction Use-It {{ Get-{modifier}; {written}:Get-{modifier} }}\n"
            );
            let found = symbols(&[("a.ps1", &source)]);
            assert_eq!(found[0].0, format!("a.ps1:function:Get-{modifier}"));
            assert_eq!(found[0].1, format!("Get-{modifier}"));
            assert_eq!(found[0].2, format!("function {written}:Get-{modifier}"));
            let edges = run(&[("a.ps1", &source)]);
            let target = format!("Get-{modifier}");
            let mut expected = vec![(2, target.as_str(), "exact"), (3, target.as_str(), "exact")];
            // Inside Use-It, the declaration's modifier still sets its
            // visibility (a private function is hidden from the child
            // scope), and the call's modifier still selects the scope
            // (`local:` looks only in Use-It, `script:` and `global:` at
            // file scope).
            let child = match modifier {
                "private" => 0,
                "local" => 1,
                _ => 2,
            };
            expected.extend(std::iter::repeat_n((4, target.as_str(), "exact"), child));
            assert_eq!(calls(&edges), expected, "{modifier}");
        }
    }

    #[test]
    fn a_comment_before_the_name_keeps_the_declared_scope() {
        // The modifier comes from the syntax tree, not the signature text.
        let source = "function <# note #> private:Hidden {}\nHidden\nfunction Use-It { Hidden }\n";
        let found = symbols(&[("a.ps1", source)]);
        assert_eq!(found[0].0, "a.ps1:function:Hidden");
        assert_eq!(calls(&run(&[("a.ps1", source)])), [(2, "Hidden", "exact")]);
    }

    #[test]
    fn a_call_modifier_selects_the_scope_it_names() {
        let edges = run(&[(
            "a.ps1",
            r#"function Get-X {}
function script:Only {}
function Run {
    function Get-X {}
    script:Get-X
    Get-X
    local:Get-X
    local:Only
    private:Only
    global:Only
    global:Get-X
}
Run
global:Get-X
"#,
        )]);
        // script: skips Run's own Get-X; local: and private: never look
        // past Run; global: reaches only a function declared global:.
        assert_eq!(
            calls(&edges),
            [
                (5, "Get-X", "exact"),
                (6, "Run.Get-X", "exact"),
                (7, "Run.Get-X", "exact"),
                (13, "Run", "exact")
            ]
        );
    }

    #[test]
    fn call_and_dot_operators_run_a_literal_command_name() {
        let edges = run(&[
            (
                "main.ps1",
                r#"function Write-Log {}
function global:Helper {}
function Run {
    Write-Log "x"
    & Write-Log "x"
    & "Write-Log" "x"
    & 'Write-Log' "x"
    . Write-Log "x"
    . 'Write-Log'
    & "global:Helper"
    & 'GLOBAL:Helper'
    global:Helper
    Helper
    & $cmd
    & (Get-Command x)
    & "$dir\tool.ps1"
    & "Write-$x"
    & "$(Get-Name)"
    & Mod\Write-Log
    & ./lib.ps1
    & 'lib.ps1'
    & { Write-Log }
}
"#,
            ),
            ("lib.ps1", "function Write-Log {}"),
            ("Mod.psm1", "function Write-Log {}"),
        ]);
        assert!(!edges.iter().any(|r| r.kind == "IMPORTS"), "{edges:?}");
        // The script block is a separate command; its body still calls.
        assert_eq!(
            calls(&edges),
            [
                (4, "Write-Log", "exact"),
                (5, "Write-Log", "exact"),
                (6, "Write-Log", "exact"),
                (7, "Write-Log", "exact"),
                (8, "Write-Log", "exact"),
                (9, "Write-Log", "exact"),
                (10, "Helper", "exact"),
                (11, "Helper", "exact"),
                (12, "Helper", "exact"),
                (13, "Helper", "exact"),
                (22, "Write-Log", "exact"),
            ]
        );
    }

    #[test]
    fn dot_operator_paths_stay_file_sources() {
        let edges = run(&[
            (
                "main.ps1",
                ". ./lib.ps1\n. Deploy\n. 'Tools.ps1'\nStart-Work\nGet-Tool\n",
            ),
            ("lib.ps1", "function Start-Work {}"),
            ("Deploy.ps1", "function Deploy-Thing {}"),
            ("Tools.ps1", "function Get-Tool {}"),
        ]);
        let imports: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "IMPORTS")
            .map(|r| r.to_id.as_str())
            .collect();
        // `. Deploy` names a command, never the file Deploy.ps1.
        assert_eq!(imports, ["lib.ps1", "Tools.ps1"], "{edges:?}");
        assert_eq!(
            calls(&edges),
            [
                (4, "Start-Work", "import_resolved"),
                (5, "Get-Tool", "import_resolved")
            ]
        );
    }

    #[test]
    fn a_global_and_a_plain_declaration_split_their_calls() {
        let source = "function global:Helper { 1 }\nfunction Helper { 2 }\nfunction Run {\n    global:Helper\n    Helper\n    & 'global:Helper'\n    script:Helper\n}\n";
        let ids = symbols(&[("a.ps1", source)]);
        let edges = run(&[("a.ps1", source)]);
        let targets: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                let id = r.to_id.trim_start_matches(":PowerShell:");
                let (_, _, signature) = ids.iter().find(|(s, _, _)| s == id).unwrap();
                (r.evidence[0].start_line, signature.as_str())
            })
            .collect();
        assert_eq!(
            targets,
            [
                (4, "function global:Helper"),
                (5, "function Helper"),
                (6, "function global:Helper"),
                (7, "function Helper"),
            ]
        );
        // Two `global:` declarations, a third one, or a `global:` one beside
        // a `script:` or `private:` one stay ambiguous.
        for source in [
            "function global:Helper {}\nfunction script:Helper {}\nglobal:Helper\nHelper\nscript:Helper\n",
            "function private:Helper {}\nfunction global:Helper {}\nglobal:Helper\nHelper\n",
            "function global:Helper {}\nfunction global:Helper {}\nglobal:Helper\nHelper\n",
            "function global:Helper {}\nfunction Helper {}\nfunction Helper {}\nglobal:Helper\nHelper\n",
            "function global:Helper {}\nfunction Helper {}\nfunction global:Helper {}\nglobal:Helper\nHelper\n",
        ] {
            assert_eq!(calls(&run(&[("a.ps1", source)])), [], "{source}");
        }
        // A dot-sourced declaration of the name leaves `global:` unbound.
        let edges = run(&[
            (
                "a.ps1",
                "function global:Helper {}\nfunction Helper {}\n. ./lib.ps1\nglobal:Helper\nHelper\n",
            ),
            ("lib.ps1", "function global:Helper {}"),
        ]);
        assert_eq!(calls(&edges), []);
        // Without a sibling declaration the split holds in a dot-source
        // group, both in the loading script and in the sourced one.
        let twins = "function global:Helper { 1 }\nfunction Helper { 2 }\n";
        let calls_in = |edges: &[Relation]| -> Vec<(String, usize, String)> {
            edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| {
                    (
                        r.evidence[0].file_path.clone(),
                        r.evidence[0].start_line,
                        r.to_id.trim_start_matches(":PowerShell:").to_string(),
                    )
                })
                .collect()
        };
        let ids = symbols(&[("a.ps1", twins)]);
        let (global, plain) = (ids[0].0.clone(), ids[1].0.clone());
        assert_eq!(ids[0].2, "function global:Helper");
        let loading = format!("{twins}. ./lib.ps1\nglobal:Helper\nHelper\n");
        let edges = run(&[("a.ps1", &loading), ("lib.ps1", "function Other {}")]);
        assert_eq!(
            calls_in(&edges),
            [
                ("a.ps1".into(), 4, global.clone()),
                ("a.ps1".into(), 5, plain.clone())
            ]
        );
        let sourced = format!("{twins}global:Helper\nHelper\n");
        let edges = run(&[("main.ps1", ". ./a.ps1\n"), ("a.ps1", &sourced)]);
        assert_eq!(
            calls_in(&edges),
            [("a.ps1".into(), 3, global), ("a.ps1".into(), 4, plain)]
        );
    }

    #[test]
    fn a_lone_global_declaration_binds_both_call_forms() {
        let source = "function global:Helper {}\nglobal:Helper\nHelper\n& 'global:Helper'\n";
        assert_eq!(
            calls(&run(&[("a.ps1", source)])),
            [
                (2, "Helper", "exact"),
                (3, "Helper", "exact"),
                (4, "Helper", "exact")
            ]
        );
    }

    #[test]
    fn a_modified_and_a_plain_declaration_of_one_name_keep_distinct_ids() {
        // Both now share the name `Foo`. The second replaces the first at
        // run time, so a call cannot pick one and is omitted.
        let source = "function script:Foo { 1 }\nfunction Foo { 2 }\nFoo\nscript:Foo\n";
        let first = symbols(&[("a.ps1", source)]);
        assert_eq!(first.len(), 2);
        assert_ne!(first[0].0, first[1].0);
        assert!(first
            .iter()
            .all(|(id, name, _)| name == "Foo" && id.starts_with("a.ps1:function:Foo")));
        assert_eq!(symbols(&[("a.ps1", source)]), first);
        assert_eq!(calls(&run(&[("a.ps1", source)])), []);
    }

    #[test]
    fn other_qualifiers_are_not_scope_modifiers() {
        // Drive-qualified names (`function:`, `env:`) are out of scope and
        // keep their written name. A plain call cannot reach them.
        let source = "function function:Get-Drive {}\nfunction env:Get-Env {}\nfunction scripts:Get-Near {}\nGet-Drive\nGet-Env\nGet-Near\nscripts:Get-Near\n";
        let names: Vec<_> = symbols(&[("a.ps1", source)])
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        assert_eq!(
            names,
            ["function:Get-Drive", "env:Get-Env", "scripts:Get-Near"]
        );
        assert_eq!(
            calls(&run(&[("a.ps1", source)])),
            [(7, "Get-Near", "exact")]
        );
    }

    #[test]
    fn modifier_still_controls_visibility_after_leaving_the_name() {
        // private: hides the function from a dot-sourcing caller's child
        // scope; script: inside a function publishes it after the call.
        let edges = run(&[(
            "main.ps1",
            "function Load { function script:Later {} }\nLater\nLoad\nLater\n",
        )]);
        assert_eq!(
            calls(&edges),
            [(3, "Load", "exact"), (4, "Load.Later", "exact")]
        );
    }

    #[test]
    fn pipeline_calls_see_block_and_enclosing_functions_without_leaking() {
        let edges = run(&[(
            "main.ps1",
            r#"
function Test-X {}
function Run {
    function Helper {}
    $items | ForEach-Object { function Inside {}; Inside; Helper $_ }
    Inside
    $items | Where-Object { Test-X $_ }
}
& { Test-X }
"#,
        )]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                    r.evidence[0].start_line,
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("Run", "Run.Inside", 5),
                ("Run", "Run.Helper", 5),
                ("Run", "Test-X", 7),
                ("main.ps1", "Test-X", 9)
            ]
        );
    }

    #[test]
    fn unexecuted_blocks_do_not_install_commands_in_the_enclosing_scope() {
        let edges = run(&[
            ("main.ps1", "$block = { function Hidden {} }; Hidden\nfunction Outer { $unused = { function Nested {} }; Nested }\n. ./lib.ps1\nFromLib\nGet-Thing"),
            ("lib.ps1", "$block = { function FromLib {}; Import-Module ./Tools.psm1 }"),
            ("Tools.psm1", "function Get-Thing {}"),
        ]);
        assert!(!edges.iter().any(|r| r.kind == "CALLS"), "{edges:?}");
        assert_eq!(edges.iter().filter(|r| r.kind == "IMPORTS").count(), 1);
    }

    #[test]
    fn default_import_scope_depends_on_the_loading_file() {
        for (path, option, visible) in [
            ("main.ps1", "", true),
            ("main.ps1", "-Scope Local", false),
            ("main.psm1", "", false),
            ("main.psm1", "-Global", true),
        ] {
            let source =
                format!("function Load {{ Import-Module ./Tools.psm1 {option} }}\nLoad\nGet-Thing");
            let edges = run(&[(path, &source), ("Tools.psm1", "function Get-Thing {}")]);
            assert!(edges
                .iter()
                .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":Load")));
            assert_eq!(
                edges
                    .iter()
                    .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":Get-Thing")),
                visible,
                "{path} {option}: {edges:?}"
            );
        }
    }

    #[test]
    fn global_module_imports_take_effect_when_the_loader_is_called() {
        for options in ["-Global", "-Scope Global", "-sCoPe 'GLOBAL'"] {
            let main = format!(
                "function Load {{ Import-Module ./Tools.psm1 {options} -Prefix Repo }}\n\
                Get-RepoThing\nLoad\nGet-RepoThing\nGet-Thing"
            );
            let edges = run(&[
                ("main.ps1", &main),
                ("Tools.psm1", "function Get-Thing {}"),
                ("other.ps1", "Get-RepoThing"),
            ]);
            let calls: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| {
                    (
                        r.from_id.as_str(),
                        r.to_id.rsplit(':').next().unwrap(),
                        r.evidence[0].start_line,
                    )
                })
                .collect();
            assert_eq!(
                calls,
                [("main.ps1", "Load", 3), ("main.ps1", "Get-Thing", 4)],
                "{options}"
            );
        }
    }

    #[test]
    fn shared_scope_includes_private_siblings_and_excludes_unrelated_files() {
        let edges = run(&[
            ("Tools.psm1", ". ./src/Public.ps1\n. ./Private.ps1\nfunction Root {}\nExport-ModuleMember -Function Public"),
            ("src/Public.ps1", "function Public { Private; Root; Other; Duplicate }"),
            ("Private.ps1", ". ./nested.ps1\nfunction Private {}\nfunction Duplicate {}"),
            ("nested.ps1", "function Duplicate {}"),
            ("Other.psm1", "function Other {}"),
            ("main.ps1", "Import-Module Tools\nPublic\nPrivate\nRoot"),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("Public", "Private"),
                ("Public", "Root"),
                ("main.ps1", "Public")
            ]
        );
        assert!(!edges
            .iter()
            .any(|e| e.from_id == "src/Public.ps1" && e.kind == "IMPORTS"));
    }

    #[test]
    fn local_dot_source_inherits_its_unique_callers_scope_chain() {
        let edges = run(&[
            (
                "main.ps1",
                r#"function Helper {}
function private:OuterSecret {}
function Run {
    function Local {}
    function private:Secret {}
    Import-Module ./Tools.psm1 -Scope Local
    . ./lib.ps1
}
Run
"#,
            ),
            (
                "lib.ps1",
                "Helper; Local; Secret; OuterSecret; Tool\n. ./nested.ps1",
            ),
            (
                "nested.ps1",
                "function Inner { Helper; Local; Secret; Tool }",
            ),
            ("Tools.psm1", "function Tool {}"),
        ]);
        let mut calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        calls.sort_unstable();
        assert_eq!(
            calls,
            [
                ("Inner", "Helper"),
                ("Inner", "Run.Local"),
                ("Inner", "Tool"),
                ("lib.ps1", "Helper"),
                ("lib.ps1", "Run.Local"),
                ("lib.ps1", "Run.Secret"),
                ("lib.ps1", "Tool"),
                ("main.ps1", "Run"),
            ]
        );
    }

    #[test]
    fn local_dot_sources_respect_shadowing_ambiguity_and_cycles() {
        let edges = run(&[
            ("main.ps1", "function Pick {}\nfunction Run { function Pick {}; . ./one.ps1; . ./shared.ps1 }\nfunction Other { . ./shared.ps1 }"),
            ("one.ps1", "Pick\nfunction Nested { . ./two.ps1 }"),
            ("two.ps1", "Pick\nfunction Cycle { . ./one.ps1 }"),
            ("shared.ps1", "Pick"),
        ]);
        assert!(!edges.iter().any(|r| r.kind == "CALLS"), "{edges:?}");

        let edges = run(&[
            (
                "main.ps1",
                "function Pick {}\nfunction Run { function Pick {}; . ./one.ps1 }",
            ),
            ("one.ps1", "Pick\nfunction Nested { . ./two.ps1 }"),
            ("two.ps1", "Pick"),
        ]);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 2, "{edges:?}");
        assert!(calls.iter().all(|r| r.to_id.ends_with(":Run.Pick")));
    }

    #[test]
    fn local_dot_sources_bring_top_level_imports_into_the_function() {
        let edges = run(&[
            ("main.ps1", "function Run { . ./lib.ps1; Get-Thing; Use-Tool; Get-Hidden; Get-Nested }\nRun\nGet-Thing"),
            ("lib.ps1", "Import-Module ./Tools.psm1 -Scope Local -Function Get-Thing\n. ./helper.ps1\nfunction Nested { Import-Module ./Private.psm1 }"),
            ("helper.ps1", "function Use-Tool { Get-Thing }"),
            ("Tools.psm1", "function Get-Thing {}\nfunction Get-Hidden {}"),
            ("Private.psm1", "function Get-Nested {}"),
        ]);
        let mut calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        calls.sort_unstable();
        assert_eq!(
            calls,
            [
                ("Run", "Get-Thing"),
                ("Run", "Use-Tool"),
                ("Use-Tool", "Get-Thing"),
                ("main.ps1", "Run")
            ]
        );
        assert!(!edges
            .iter()
            .any(|r| r.kind == "IMPORTS" && r.from_id == "main.ps1" && r.to_id == "Tools.psm1"));
    }

    #[test]
    fn sourced_module_imports_retain_scope_in_a_cycle() {
        for (path, option, promoted) in [
            ("main.ps1", "-Scope Local", false),
            ("main.ps1", "", true),
            ("main.psm1", "", false),
            ("main.psm1", "-Global", true),
        ] {
            let lib = format!(". ./first.ps1\nImport-Module ./Tools.psm1 {option} -Prefix Repo");
            let edges = run(&[
                (
                    path,
                    "function Run { . ./first.ps1; Get-RepoX }\nGet-RepoX\nRun\nGet-RepoX",
                ),
                ("first.ps1", ". ./second.ps1"),
                ("second.ps1", &lib),
                ("Tools.psm1", "function Get-X {}"),
            ]);
            let calls: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == "CALLS" && r.to_id.ends_with(":Get-X"))
                .map(|r| r.evidence[0].start_line)
                .collect();
            assert_eq!(
                calls,
                if promoted { vec![1, 4] } else { vec![1] },
                "{path} {option}"
            );
        }
    }

    #[test]
    fn sourced_script_sees_only_top_level_imports_with_their_prefixes() {
        let edges = run(&[
            ("main.ps1", "Import-Module Tools -Prefix Repo\n. ./shared.ps1\nfunction Load { Import-Module Tools -Scope Local }"),
            ("Tools.psm1", "function Get-Thing {}"),
            ("shared.ps1", "function Public { Get-RepoThing\nGet-Thing }"),
        ]);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{edges:?}");
        assert!(calls[0].from_id.ends_with(":Public"));
        assert!(calls[0].to_id.ends_with(":Get-Thing"));
        assert_eq!(calls[0].evidence[0].start_line, 1);
    }

    #[test]
    fn a_shared_script_cannot_pick_between_loading_modules() {
        let edges = run(&[
            ("A.psm1", ". ./shared.ps1\nfunction Private {}"),
            ("B.psm1", ". ./shared.ps1\nfunction Private {}"),
            ("shared.ps1", "function Public { Private }"),
        ]);
        assert!(edges.iter().all(|r| r.kind == "IMPORTS"), "{edges:?}");
    }

    #[test]
    fn dots_in_command_names_do_not_create_scopes_or_suffix_aliases() {
        let edges = run(&[
            (
                "main.ps1",
                r#"function Test {}
function Test.Widget {}
Test.Widget
Widget
function Outer {
    function Inner.Widget {}
    inner.widget
    Widget
}
Inner.Widget
Import-Module Tools -Function Get-Data.Item -Prefix Repo
Get-RepoData.Item
Tools\Get-RepoData.Item
Item
"#,
            ),
            (
                "Tools.psm1",
                "function Get-Data.Item {}\nExport-ModuleMember -Function Get-Data.Item",
            ),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.evidence[0].start_line,
                    r.from_id.as_str(),
                    r.to_id.as_str(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                (3, "main.ps1", ":PowerShell:main.ps1:function:Test.Widget"),
                (
                    7,
                    ":PowerShell:main.ps1:function:Outer",
                    ":PowerShell:main.ps1:function:Outer.Inner.Widget"
                ),
                (
                    12,
                    "main.ps1",
                    ":PowerShell:Tools.psm1:function:Get-Data.Item"
                ),
                (
                    13,
                    "main.ps1",
                    ":PowerShell:Tools.psm1:function:Get-Data.Item"
                ),
            ]
        );
    }

    #[test]
    fn enclosing_scopes_shadow_file_and_include_parent_imports() {
        let edges = run(&[
            (
                "main.ps1",
                r#"
function Helper {}
function Outer {
    function Helper {}
    . ./lib.ps1
    Import-Module -Scope Local ./Tools
    function Inner { Helper; Invoke-Dot; Invoke-Module }
    Inner
}
Invoke-Dot
Invoke-Module
"#,
            ),
            ("lib.ps1", "function Invoke-Dot {}"),
            ("Tools/Tools.psm1", "function Invoke-Module {}"),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| {
                (
                    r.from_id.rsplit(':').next().unwrap(),
                    r.to_id.rsplit(':').next().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            [
                ("Outer.Inner", "Outer.Helper"),
                ("Outer.Inner", "Invoke-Dot"),
                ("Outer.Inner", "Invoke-Module"),
                ("Outer", "Outer.Inner"),
            ]
        );
        assert!(edges
            .iter()
            .any(|r| r.kind == "IMPORTS" && r.to_id == "Tools/Tools.psm1"));
    }

    #[test]
    fn imported_functions_must_be_exported_but_dot_sources_share_scope() {
        let edges = run(&[
            (
                "main.ps1",
                "Import-Module -ErrorAction Stop ./tools.psm1\nHidden\nPublic\nGet-Item\n",
            ),
            ("dot.ps1", ". ./tools.psm1\nHidden\n"),
            (
                "tools.psm1",
                r#"
function Hidden {}; function Public {}; Export-ModuleMember -Function Public
function Get-Item {}
Export-ModuleMember -Function 'Get-*'
"#,
            ),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| (r.from_id.as_str(), r.to_id.rsplit(':').next().unwrap()))
            .collect();
        assert_eq!(
            calls,
            [
                ("main.ps1", "Public"),
                ("main.ps1", "Get-Item"),
                ("dot.ps1", "Hidden")
            ]
        );
    }

    #[test]
    fn manifest_resolves_relative_root_and_intersects_exports() {
        let edges = run(&[
            ("main.ps1", r#"Import-Module ./Mod/Mod.psd1
Public
Hidden
Internal
"#),
            ("Mod/Mod.psd1", r#"@{
    RootModule = 'src/Commands.psm1'
    FunctionsToExport = @('Public', 'Hidden')
    PrivateData = @{ RootModule = 'Wrong.psm1' }
}"#),
            ("Mod/src/Commands.psm1", "function Hidden {}; function Public {}; function Internal {}\nExport-ModuleMember -Function 'Public', 'Internal'"),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert_eq!(edges[0].kind, "IMPORTS");
        assert_eq!(edges[0].to_id, "Mod/Mod.psd1");
        assert_eq!(edges[1].kind, "CALLS");
        assert_eq!(
            edges[1].to_id,
            ":PowerShell:Mod/src/Commands.psm1:function:Public"
        );
    }

    #[test]
    fn manifest_data_is_never_dot_sourced_or_evaluated() {
        let edges = run(&[
            (
                "main.ps1",
                ". ./Mod.psd1\nImport-Module ./Data.psd1\nHidden\n",
            ),
            ("Mod.psd1", "@{ RootModule = 'Data.psm1' }"),
            ("Data.psd1", "@{ RootModule = $dynamic }"),
            ("Data.psm1", "function Hidden {}"),
        ]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].to_id, "Data.psd1");
    }

    #[test]
    fn explicit_implementation_and_static_export_list() {
        let edges = run(&[
            ("scripts/main.ps1", "Import-Module -Scope Local -ErrorAction Stop $PSScriptRoot/Tools.psd1\nFirst\nSecond\nHidden\n"),
            ("scripts/Tools.psd1", "@{ ModuleVersion = '1.0'; RootModule = 'Tools.psm1' }"),
            ("scripts/Tools.psm1", "function First {}; function Second {}; function Hidden {}\nExport-ModuleMember -Function First, Second\n"),
        ]);
        let targets: Vec<_> = edges.iter().map(|r| r.to_id.as_str()).collect();
        assert_eq!(
            targets,
            [
                "scripts/Tools.psd1",
                ":PowerShell:scripts/Tools.psm1:function:First",
                ":PowerShell:scripts/Tools.psm1:function:Second"
            ]
        );
    }

    #[test]
    fn bare_module_name_honors_the_manifest_before_its_root() {
        let edges = run(&[
            ("modules/Tools/en-US/Tools.psd1", "@{Message='Hello'}"),
            ("settings/Tools.psd1", "@{Debug=$true}"),
            ("main.ps1", "Import-Module Tools\nGet-Thing\nGet-Hidden\n"),
            (
                "modules/Tools/Tools.psd1",
                "@{RootModule='Tools.psm1'; FunctionsToExport='Get-Thing'}",
            ),
            (
                "modules/Tools/Tools.psm1",
                "function Get-Thing {}\nfunction Get-Hidden {}",
            ),
        ]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(edges
            .iter()
            .any(|e| e.kind == "IMPORTS" && e.to_id == "modules/Tools/Tools.psd1"));
        assert!(edges
            .iter()
            .any(|e| e.kind == "CALLS" && e.to_id.ends_with(":Get-Thing")));
    }

    #[test]
    fn manifest_without_root_does_not_load_a_sibling_script() {
        let edges = run(&[
            ("main.ps1", "Import-Module ./Tools.psd1\nGet-Thing\n"),
            (
                "Tools.psd1",
                "@{ ModuleVersion = '1.0'; FunctionsToExport = '*' }",
            ),
            ("Tools.psm1", "function Get-Thing {}"),
        ]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].kind, "IMPORTS");
        assert_eq!(edges[0].to_id, "Tools.psd1");
    }

    #[test]
    fn module_collects_top_level_dot_sources_once_across_cycles() {
        let edges = run(&[
            (
                "main.ps1",
                "Import-Module ./Tools.psm1\nGet-Thing\nGet-Private\nGet-Nested\n",
            ),
            (
                "Tools.psm1",
                r#". "$PSScriptRoot/src/lib.ps1"
. ./src/shared.ps1
function Setup { . ./private.ps1 }
"#,
            ),
            (
                "src/lib.ps1",
                ". $PSScriptRoot/shared.ps1\nfunction Get-Thing {}",
            ),
            (
                "src/shared.ps1",
                ". $PSScriptRoot/lib.ps1\nfunction Outer { function Get-Nested {} }",
            ),
            ("private.ps1", "function Get-Private {}"),
        ]);
        let from_main: Vec<_> = edges
            .iter()
            .filter(|r| r.from_id == "main.ps1")
            .map(|r| (r.kind.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            from_main,
            [
                ("IMPORTS", "Tools.psm1"),
                ("CALLS", ":PowerShell:src/lib.ps1:function:Get-Thing"),
            ]
        );
    }

    #[test]
    fn transitive_exports_obey_script_and_manifest_filters() {
        let edges = run(&[
            (
                "main.ps1",
                "Import-Module ./Mod.psd1\nPublic\nHidden\nInternal\nExtra\n",
            ),
            (
                "Mod.psd1",
                "@{ RootModule = 'Mod.psm1'; FunctionsToExport = @('Public', 'Hidden', 'Extra') }",
            ),
            (
                "Mod.psm1",
                ". ./lib.ps1\nExport-ModuleMember -Function Public",
            ),
            (
                "lib.ps1",
                ". ./sub/items.ps1\nExport-ModuleMember -Function 'Extra', 'Internal'",
            ),
            (
                "sub/items.ps1",
                "function Public {}; function Hidden {}; function Internal {}; function Extra {}",
            ),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| (r.from_id.as_str(), r.to_id.as_str()))
            .collect();
        assert_eq!(
            calls,
            [
                ("main.ps1", ":PowerShell:sub/items.ps1:function:Public"),
                ("main.ps1", ":PowerShell:sub/items.ps1:function:Extra"),
            ]
        );
    }

    #[test]
    fn prefix_before_and_after_the_path_only_installs_prefixed_names() {
        for import in [
            "Import-Module ./Tools.psm1 -Prefix Repo",
            "Import-Module -Prefix 'Repo' ./Tools.psm1",
            "Import-Module -Name ./Tools.psm1 -Prefix \"Repo\" -Force",
            "Import-Module -prefix Repo -Name Tools",
            "Import-Module -Prefix 'Repo' -Name $PSScriptRoot/Tools.psm1",
        ] {
            let caller = format!("{import}\nGet-Thing\nGet-RepoThing\nHelper\nrepoHelper\n");
            let edges = run(&[
                ("main.ps1", &caller),
                ("Tools.psm1", "function Get-Thing {}; function Helper {}"),
            ]);
            let calls: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| (r.evidence[0].start_line, r.to_id.as_str()))
                .collect();
            assert_eq!(
                calls,
                [
                    (3, ":PowerShell:Tools.psm1:function:Get-Thing"),
                    (5, ":PowerShell:Tools.psm1:function:Helper"),
                ],
                "{import}"
            );
        }
    }

    #[test]
    fn separate_imports_filter_original_names_before_applying_prefixes() {
        let edges = run(&[
            ("main.ps1", r#"Import-Module ./Tools.psd1 -Function Get-Thing, Get-Other -Prefix Repo
Import-Module -Prefix Alt -Function 'Set-*' -Name ./Tools.psd1
Get-RepoThing
Get-RepoOther
Set-RepoThing
Set-AltThing
Get-AltThing
Set-AltPrivate
Set-AltHidden
Get-Thing
"#),
            ("Tools.psd1", "@{ RootModule = 'Tools.psm1'; FunctionsToExport = @('Get-*','Set-Thing','Set-Private') }"),
            ("Tools.psm1", r#"function Get-Thing {}
function Get-Other {}
function Set-Thing {}
function Set-Private {}
function Set-Hidden {}
Export-ModuleMember -Function 'Get-*','Set-Thing','Set-Hidden'
"#),
        ]);
        assert_eq!(edges.iter().filter(|r| r.kind == "IMPORTS").count(), 1);
        let lines: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| r.evidence[0].start_line)
            .collect();
        assert_eq!(lines, [3, 4, 6], "{edges:?}");
    }

    #[test]
    fn explicit_prefix_overrides_a_manifest_default() {
        let edges = run(&[
            (
                "default.ps1",
                "Import-Module ./Tools.psd1\nGet-DefaultThing\nGet-Thing",
            ),
            (
                "override.ps1",
                "Import-Module ./Tools.psd1 -Prefix New\nGet-NewThing\nGet-DefaultThing",
            ),
            (
                "Tools.psd1",
                "@{ RootModule = 'Tools.psm1'; DefaultCommandPrefix = 'Default' }",
            ),
            ("Tools.psm1", "function Get-Thing {}"),
        ]);
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .map(|r| (r.from_id.as_str(), r.evidence[0].start_line))
            .collect();
        assert_eq!(calls, [("default.ps1", 2), ("override.ps1", 2)]);
    }

    #[test]
    fn dynamic_or_unsupported_bindings_do_not_expose_unprefixed_functions() {
        for options in [
            "-Prefix $dynamic",
            "-Function $wanted",
            "-Alias *",
            "-Cmdlet *",
            "-NoClobber",
        ] {
            let caller = format!("Import-Module ./Tools.psm1 {options}\nGet-Thing\n");
            let edges = run(&[
                ("main.ps1", &caller),
                ("Tools.psm1", "function Get-Thing {}"),
            ]);
            assert_eq!(edges.len(), 1, "{options}: {edges:?}");
            assert_eq!(edges[0].kind, "IMPORTS");
        }
    }
}
