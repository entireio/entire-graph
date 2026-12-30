use super::modules::Mode;
use super::*;
use crate::syntax::import_context::Site as ImportSite;
use std::collections::{BTreeMap, BTreeSet};

#[path = "../lang/beam/import_scan.rs"]
mod beam_import_scan;
#[path = "../lang/c_family/import_scan.rs"]
mod c_family_import_scan;
#[path = "../lang/data/import_scan.rs"]
mod data_import_scan;
#[path = "../lang/dotnet/import_scan.rs"]
mod dotnet_import_scan;
#[path = "../lang/functional/import_scan.rs"]
mod functional_import_scan;
#[path = "../lang/go/import_scan.rs"]
mod go_import_scan;
#[path = "../lang/javascript/import_scan.rs"]
mod javascript_import_scan;
#[path = "../lang/jvm/import_scan.rs"]
mod jvm_import_scan;
#[path = "../lang/php/import_scan.rs"]
mod php_import_scan;
#[path = "../lang/python/import_scan.rs"]
mod python_import_scan;
#[path = "../lang/ruby/import_scan.rs"]
mod ruby_import_scan;
#[path = "../lang/rust/import_scan.rs"]
mod rust_import_scan;
#[path = "../lang/scala/import_scan.rs"]
mod scala_import_scan;
#[path = "../lang/scripting/import_scan.rs"]
mod scripting_import_scan;
#[path = "../lang/shell/import_scan.rs"]
mod shell_import_scan;

pub(super) use javascript_import_scan::follow_js_member;
pub(super) use jvm_import_scan::{kotlin_imports, JAVA_STATIC_ON_DEMAND};
pub(super) use php_import_scan::{php_code, php_function_path, php_includes};
pub type Bindings<'a> = HashMap<String, Binding<'a>>;

// Call matching receives only the original file path. Keep the policy
// chosen from the effective suffix when the binding was created.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ImportMatch {
    #[default]
    Suffix,
    Exact,
    JavaScript,
    Python,
}

#[derive(Default)]
pub struct Binding<'a> {
    pub(super) policy: ImportMatch,
    pub(super) raw: Vec<String>,
    // A namespace import denotes the module itself even when it exports
    // a class with the same spelling.
    pub(super) module: bool,
    // A local loader binding belongs to the declaration selected by the
    // lexical scope walk. Different functions may bind the same local name.
    pub(super) destructured: Option<Box<HashMap<usize, Binding<'a>>>>,
    // Original declaration name, independent of the imported local spelling.
    pub(super) member: Option<String>,
    pub(super) js_authored_member: Option<String>,
    // Public key in the final module before resolving its local alias.
    pub(super) js_export_key: Option<String>,
    // A named re-export forwards this binding. Its private declarations
    // cannot supply the final member name, even when the spelling is unchanged.
    pub(super) js_forwarders: Vec<&'a str>,
    pub(super) js_non_default: bool,
    pub(super) js_namespace: bool,
    pub(super) js_whole_require: bool,
    pub(super) js_client: bool,
    // File-wide call resolution can see function-local imports, while a
    // module-level base or annotation may use only a module binding.
    pub(super) python_top_level: bool,
    pub(super) python_modules: Vec<String>,
    // Preserve renamed members for parse recovery, when the AST cannot
    // provide lexical import contexts. An empty member is a module object.
    pub(super) python_aliases: Vec<(String, String)>,
    // Whether any import for this local names an exported instance.
    // The actual binding is still selected separately at every call.
    pub(super) python_has_object: std::sync::OnceLock<bool>,
    pub(super) resolved: HashSet<&'a str>,
    pub(super) missing_alias: bool,
    // Java `import static X.*;`: `raw` lists every X, and only a member of
    // one of those classes is a target.
    pub(super) java_on_demand: bool,
}

impl Binding<'_> {
    pub(super) fn external_package(&self) -> bool {
        self.resolved.is_empty()
            && self.raw.iter().all(|s| {
                !s.starts_with('.')
                    && (!s.contains('/') || (s.starts_with('@') && !s.starts_with("@/")))
            })
    }

    pub(super) fn matches_call(&self, path: &str, target: &str) -> bool {
        !self.js_forwarders.contains(&target) && self.matches(path, target)
    }

    pub fn matches(&self, path: &str, target: &str) -> bool {
        let same_go_package = |s: &str| go_import_scan::same_package(s, target);
        if self.resolved.contains(target)
            || (target.ends_with(".go") && self.resolved.iter().any(|s| same_go_package(s)))
        {
            return true;
        }
        // A resolved module must not match unrelated declarations that
        // happen to share its basename or package directory.
        // A resolved Java import names its class, never a package: a
        // same-named member of another class in that package is a decoy.
        if self.missing_alias || (!self.resolved.is_empty() && self.policy != ImportMatch::Suffix) {
            return false;
        }
        let base = stem(target);
        self.raw.iter().any(|s| {
            if self.policy == ImportMatch::Python && s.starts_with('.') {
                return python_import_scan::relative_path(path, base, s);
            }
            if !s.starts_with('.') && matches!(extension(s), "js" | "ts" | "jsx" | "tsx" | "ets") {
                return s == target;
            }
            if s.contains('.') && !s.contains('/') {
                let dotted = s.replace('.', "/");
                let dir = directory(&dotted);
                if base == dotted
                    || base.ends_with(&format!("/{dotted}"))
                    || (!dir.is_empty()
                        && (directory(target) == dir
                            || directory(target).ends_with(&format!("/{dir}"))))
                {
                    return true;
                }
            }
            if s.starts_with('.') {
                let key = modules::clean(directory(path), s);
                return base == key || base.strip_suffix("/index") == Some(key.as_str());
            }
            if same_go_package(s) {
                return true;
            }
            let spec = s.strip_prefix("@/").unwrap_or(s);
            let suffix = stem(spec.strip_prefix("src/").unwrap_or(spec));
            if self.policy == ImportMatch::JavaScript && s.contains('/') {
                // Root-relative module keys must begin on a path component.
                return base
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('/'));
            }
            base.ends_with(suffix)
        })
    }
}

pub fn names(item: &str) -> (&str, &str) {
    let item = item.trim();
    let item = item.strip_prefix("type ").unwrap_or(item).trim();
    if let Some((a, b)) = item.split_once(':') {
        return (a.trim(), b.trim());
    }
    let mut fields = item.split_whitespace();
    let original = fields.next().unwrap_or("");
    let local = if let Some(last) = fields.next_back() {
        if fields.next_back() == Some("as") {
            last
        } else {
            original
        }
    } else {
        original
    };
    (original, local)
}

pub fn scan<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
) -> Bindings<'a> {
    let (bindings, specs) = declarations(f, content, modules, true);
    emit_specs(f, modules, specs, emit);
    bindings
}

pub(super) fn template_bindings<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
) -> Bindings<'a> {
    declarations(f, content, modules, false).0
}

#[derive(Default)]
pub(super) struct ImportSpecs {
    names: BTreeSet<String>,
    lines: HashMap<String, usize>,
    deferred: HashMap<String, ImportSite>,
    // A require in an ES module (or a dynamic import in a .cts file)
    // can resolve to a different file than a static import of the same name.
    alternate: BTreeMap<String, (Mode, Option<ImportSite>)>,
}

impl ImportSpecs {
    pub(super) fn extend(&mut self, other: Self) {
        for name in other.names {
            self.record_site(&name, other.deferred.get(&name).copied());
        }
        for (name, line) in other.lines {
            self.lines.entry(name).or_insert(line);
        }
        for (name, (mode, site)) in other.alternate {
            self.record_alternate(&name, mode, site);
        }
    }

    fn record_alternate(&mut self, name: &str, mode: Mode, site: Option<ImportSite>) {
        let entry = self
            .alternate
            .entry(name.to_owned())
            .or_insert((mode, site));
        if site.is_none() {
            entry.1 = None;
        }
    }

    fn entries<'a>(
        &'a self,
        f: &'a File,
        mode: Mode,
    ) -> impl Iterator<Item = (&'a str, Mode, Option<ImportSite>)> {
        self.names
            .iter()
            .chain(&f.script_sources)
            .map(move |name| (name.as_str(), mode, self.deferred.get(name).copied()))
            .chain(
                self.alternate
                    .iter()
                    .map(|(name, &(mode, site))| (name.as_str(), mode, site)),
            )
    }

    // Keep the first deferred site only if every occurrence of this
    // specifier is deferred. An earlier static import also vetoes the label.
    fn record(&mut self, f: &File, name: &str, offset: usize) {
        let site = match &f.import_sites {
            Some(sites) => match sites.locations.get(&offset) {
                Some(site) => *site,
                // A spelling in a string, comment, method or shadowed
                // call does not have a loader at the matched position.
                None => return,
            },
            None => None,
        };
        self.record_site(name, site);
    }

    fn record_site(&mut self, name: &str, site: Option<crate::syntax::import_context::Site>) {
        let first = self.names.insert(name.to_owned());
        if let Some(site) = site {
            if first {
                self.deferred.insert(name.to_owned(), site);
            }
        } else {
            self.deferred.remove(name);
        }
    }
}

fn import_lines(content: &str) -> impl Iterator<Item = &str> {
    content.lines().take_while(|line| line.len() < 65536)
}

// All import scanners add bindings to the same file-local table. The ordered
// relation pass consumes their collected specifiers after declarations close.
struct Binder<'file, 'a> {
    f: &'file File,
    modules: &'file modules::Modules<'a>,
    bindings: Bindings<'a>,
    default_mode: Mode,
    policy: ImportMatch,
}
impl Binder<'_, '_> {
    fn bind(&mut self, local: &str, spec: &str) {
        self.bind_member(local, spec, None, false, false)
    }
    fn bind_member(
        &mut self,
        local: &str,
        spec: &str,
        member: Option<&str>,
        non_default: bool,
        module: bool,
    ) {
        self.bind_at(
            local,
            spec,
            member,
            non_default,
            module,
            None,
            self.default_mode,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn bind_at(
        &mut self,
        local: &str,
        spec: &str,
        member: Option<&str>,
        non_default: bool,
        module: bool,
        at: Option<usize>,
        mode: Mode,
    ) {
        let f = self.f;
        let modules = self.modules;
        let local = local.trim();
        let spec = spec.trim();
        if !local.is_empty() && !spec.is_empty() {
            let binding = self.bindings.entry(local.into()).or_default();
            let binding = match at {
                Some(pos) => binding
                    .destructured
                    .get_or_insert_with(Default::default)
                    .entry(pos)
                    .or_default(),
                None => binding,
            };
            binding.policy = self.policy;
            binding.raw.push(spec.into());
            binding.member = member.map(str::to_owned);
            binding.js_authored_member = binding.member.clone();
            binding.js_non_default |= non_default;
            binding.module |= module && f.language == "TypeScript";
            binding.js_namespace |= module && js(&f.language);
            binding.js_whole_require |= at.is_some() && member.is_none() && mode == Mode::Require;
            if let Some((i, ..)) = modules.resolve_in(&f.path, spec, mode) {
                let target = if js(&f.language) {
                    binding.forwarded_target(modules, i, local)
                } else {
                    i
                };

                modules.follow(
                    target,
                    binding.member.as_deref().unwrap_or(local),
                    0,
                    &mut binding.resolved,
                );

                if js(&f.language) {
                    binding.record_client(modules, local);
                }
            } else if javascript_import_scan::blocked(f, modules, spec) {
                // Suffix matching must not restore a blocked package subpath.
                binding.missing_alias = true;
            }
        }
    }
}
pub(super) fn declarations<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
    include_options: bool,
) -> (Bindings<'a>, ImportSpecs) {
    // Async components and expression-based imports must ignore the
    // same non-executable TypeScript text.
    let code = (f.language == "TypeScript")
        .then(|| crate::syntax::call_sites::filtered(f, content))
        .flatten();
    let content = code.as_deref().unwrap_or(content);
    let mut imports_found = ImportSpecs::default();

    let mut binder = Binder {
        f,
        modules,
        bindings: Bindings::new(),
        policy: match f.import_suffix() {
            ext if js_import_extension(ext) => ImportMatch::JavaScript,
            "java" | "php" | "rs" => ImportMatch::Exact,
            _ => ImportMatch::Suffix,
        },
        default_mode: modules.js_maps.static_mode(&f.path, f.import_suffix()),
    };
    if js(&f.language) {
        binder.static_imports(content, &mut imports_found);
    }
    let ext = f.import_suffix().to_ascii_lowercase();
    if ext == "rs" {
        binder.rust(content);
    }
    let specs = &mut imports_found.names;
    let lines = import_lines(content);
    match ext.as_str() {
        "razor" | "cshtml" => dotnet_import_scan::razor(content, specs),
        _ if f.module_sites.is_some() => {
            if let Some(sites) = &f.module_sites {
                specs.extend(sites.parts.iter().chain(&sites.part_of).cloned());
                for import in sites
                    .imports
                    .iter()
                    .filter(|i| i.base == crate::syntax::bash_scopes::Base::Caller)
                    .filter(|i| !modules.shell_hidden(f, i.runner.as_deref()))
                    .chain(&sites.exports)
                {
                    imports_found.record_site(import.target(), import.deferred);
                }
            }
        }

        "go" => binder.go(content, &mut imports_found),
        "js" | "ts" | "jsx" | "tsx" | "ets" | "vue" | "astro" | "svelte" | "mjs" | "cjs"
        | "mts" | "cts" => {
            binder.loaders(content, &mut imports_found, include_options);
        }
        "py" | "pyi" => python_import_scan::scan(
            f,
            content,
            &mut imports_found,
            modules,
            &mut binder.bindings,
        ),
        _ if f.language == "Python" => python_import_scan::scan(
            f,
            content,
            &mut ImportSpecs::default(),
            modules,
            &mut binder.bindings,
        ),

        "kt" | "kts" => binder.kotlin(content, &mut imports_found),
        // emit_specs reads C# using directives together with their scoped targets.
        "cs" => {}
        "java" | "swift" => {
            specs.extend(modules.type_imports.specs(&f.path).cloned());
            if ext == "java" {
                binder.java(content);
            }
        }
        "php" => {
            specs.extend(modules.type_imports.specs(&f.path).cloned());

            php_import_scan::scan_includes(f, content, &mut imports_found);
        }
        ext => {
            let re = match ext {
                "sh" | "bash" => shell_import_scan::source(),
                "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "cu" | "cuh" | "ino"
                | "metal" => {
                    #[cfg(metal_gpu)]
                    if let Some(items) = crate::next::gpu::extract::modules(f, content, false) {
                        specs.extend(items.map(|(name, _)| name.trim().to_owned()));
                        return (binder.bindings, imports_found);
                    }
                    c_family_import_scan::include()
                }
                "cue" => data_import_scan::cue(),
                "ex" | "exs" => beam_import_scan::elixir(),
                "gradle" | "groovy" | "gvy" => jvm_import_scan::groovy(),
                "scala" | "sc" | "sbt" => scala_import_scan::scala(),
                "lua" | "luau" => scripting_import_scan::lua(),
                "ml" | "mli" => functional_import_scan::ocaml(),
                "rb" => ruby_import_scan::require(),
                "rs" => rust_import_scan::rust_use(),
                _ => return (binder.bindings, imports_found),
            };
            for line in lines {
                if let Some(c) = re.captures(line) {
                    specs.insert(c[1].trim().into());
                }
            }
        }
    }
    (binder.bindings, imports_found)
}

pub(super) fn emit_specs(
    f: &File,
    modules: &modules::Modules<'_>,
    specs: ImportSpecs,
    emit: &mut dyn FnMut(Relation),
) {
    let ext = f.import_suffix().to_ascii_lowercase();
    // Several spellings can resolve to one file. The stream coalesces
    // identical endpoints, so an eager spelling must veto the marker before
    // the first relation for that pair leaves the engine.
    let mut eager = HashSet::new();
    // Resolve script-relative paths before emitting either spelling. A
    // missing file here has no external name to stand for.
    let mut own_dir = BTreeMap::new();
    for import in (f.module_sites.iter().flat_map(|s| &s.imports))
        .filter(|i| i.base != crate::syntax::bash_scopes::Base::Caller)
        .filter(|i| !modules.shell_hidden(f, i.runner.as_deref()))
    {
        let Some(i) = modules
            .import_file(f, import)
            .filter(|&i| modules.id(i) != f.id)
        else {
            continue;
        };
        if import.deferred.is_none() {
            eager.insert(i);
        }
        own_dir
            .entry((import.spec.as_str(), i))
            .or_insert(import.deferred);
    }
    let default_mode = modules.js_maps.static_mode(&f.path, f.import_suffix());
    if !specs.deferred.is_empty()
        || specs.alternate.values().any(|(_, site)| site.is_some())
        || own_dir.values().any(Option::is_some)
    {
        for (name, mode, site) in specs.entries(f, default_mode) {
            if site.is_some() {
                continue;
            }
            if let Some((i, ..)) = modules.resolve_in(&f.path, name, mode) {
                eager.insert(i);
            }
        }
    }
    let marker = |i, site: Option<crate::syntax::import_context::Site>| {
        let site = site.filter(|_| !eager.contains(&i))?;
        Some(Evidence::new(
            "breakable_import",
            &f.path,
            site.line,
            site.line,
            site.reason.as_str(),
        ))
    };
    let mut usings = BTreeSet::new();
    if ext == "cs" {
        usings.extend(modules.type_imports.csharp_usings(&f.path));
    }
    let usings = usings
        .into_iter()
        .map(|(target, spec)| (target, spec, Mode::Import, None));
    let ordinary = specs
        .entries(f, default_mode)
        .map(|(name, mode, site)| (name, name, mode, site));
    // Resolve each Luau instance by path, retaining its final segment
    // for the import evidence and any unresolved external endpoint.
    let instances: HashMap<_, _> = f
        .module_sites
        .iter()
        .flat_map(|sites| &sites.imports)
        .filter_map(|i| Some((i.instance_path.as_deref()?, i.spec.as_str())))
        .collect();
    for (target, spec, mode, site) in usings.chain(ordinary) {
        let instance = instances.get(target).copied();
        let spec = instance.unwrap_or(spec);
        let mut r = Relation {
            from_id: f.id.clone(),
            kind: "IMPORTS".into(),
            ..Default::default()
        };
        // `using static T;` and `using A = T;` name a type before a namespace.

        let named_type = ext == "cs" && dotnet_import_scan::named_type(spec);
        let found = if named_type {
            modules.csharp_type(target)
        } else {
            modules.resolve_in(&f.path, target, mode)
        };
        if let Some((i, confidence, reason)) = found {
            r.to_id = modules.id(i).to_owned();
            r.confidence = confidence;
            r.reason = reason.into();
            r.relation_scope = "module".into();
            r.resolution = "import_resolved".into();
            r.target_kind = "file".into();
        } else {
            r.to_id = match (ext == "php").then(|| php_function_path(spec)).flatten() {
                Some(path) => format!("external:import:function {path}"),
                None => format!("external:import:{}", instance.unwrap_or(target)),
            };
            r.confidence = 0.8;
            r.reason = "import declaration matched by language-specific scanner".into();
            r.relation_scope = "external".into();
            r.resolution = "name_only".into();
            r.target_kind = "external".into();
            if (js(&f.language) && (spec.starts_with("./") || spec.starts_with("../")))
                || (matches!(ext.as_str(), "py" | "pyi") && spec.starts_with('.'))
            {
                r.warning_codes.push("UNRESOLVED_RELATIVE_IMPORT".into());
            }
        }
        let kind = match r.reason.as_str() {
            "Go module import resolved through go.mod" => "go_mod_import",
            "JS/TS workspace package import resolved through nested package.json" => {
                "package_workspace_import"
            }
            "JS/TS workspace package export resolved through nested package.json" => {
                "package_workspace_exports_import"
            }
            "JS/TS package export resolved through package.json exports" => {
                "package_exports_import"
            }
            "JS/TS package self-import resolved through package.json" => "package_json_import",
            "Rust crate import resolved through local module files" => {
                if matches!(spec.split("::").next(), Some("crate" | "self" | "super")) {
                    "rust_crate_import"
                } else {
                    "cargo_package_import"
                }
            }
            "Python module import resolved through local module files" => "python_module_import",
            "Python namespace package import resolved through discovered source roots" => {
                "python_namespace_import"
            }
            "Python package import resolved through project metadata" => "python_project_import",
            "JS/TS package import alias resolved through package.json imports" => {
                "package_imports_import"
            }
            "JS/TS import resolved through scoped import map" => "import_map_scoped_import",
            "JS/TS import resolved through import map" => "import_map_import",
            "JS/TS path alias resolved through tsconfig.json"
            | "JS/TS path alias resolved through jsconfig.json" => "tsconfig_paths_import",
            "JS/TS bare module import resolved through tsconfig.json baseUrl"
            | "JS/TS bare module import resolved through jsconfig.json baseUrl" => {
                "tsconfig_baseurl_import"
            }
            "JVM package import resolved through package declaration" => "jvm_package_import",
            "JVM package import resolved through Maven/Gradle package identity" => {
                "jvm_manifest_package_import"
            }
            "C# namespace import resolved through .csproj root namespace" => {
                "csharp_csproj_namespace_import"
            }
            "C# namespace import resolved through local namespace" => "csharp_namespace_import",
            "C# type import resolved through local type declaration" => "csharp_type_import",
            "PHP include resolved to local file" => "php_include",
            "PHP namespace import resolved through composer PSR-4 autoload" => {
                "composer_psr4_import"
            }
            reason if reason.starts_with("PHP namespace import") => "php_namespace_import",
            _ => "import_statement",
        };
        let line = specs.lines.get(spec).copied().unwrap_or(0);
        r.evidence
            .push(Evidence::new(kind, &f.path, line, line, spec));
        if let Some((i, ..)) = found {
            r.evidence.extend(marker(i, site));
        }
        emit(r);
    }
    for ((spec, i), site) in own_dir {
        let line = specs.lines.get(spec).copied().unwrap_or(0);
        let mut evidence = vec![Evidence::new("import_statement", &f.path, line, line, spec)];
        evidence.extend(marker(i, site));
        emit(Relation {
            from_id: f.id.clone(),
            kind: "IMPORTS".into(),
            to_id: modules.id(i).to_owned(),
            confidence: 0.9,
            reason: "module reference resolved to local file".into(),
            relation_scope: "module".into(),
            resolution: "import_resolved".into(),
            target_kind: "file".into(),
            evidence,
            ..Default::default()
        });
    }
}
