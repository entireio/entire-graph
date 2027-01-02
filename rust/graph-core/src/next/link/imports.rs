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
    pub(super) js_named_import: bool,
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
                | "metal" => c_family_import_scan::include(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_instances_use_the_constructor_loader_in_scope() {
        let mut inv = crate::inventory::fixture_bytes(&[
            ("widget.ts", b"export class Widget { run() {} }"),
            ("other.ts", b"export class Widget { run() {} }"),
            ("main.ts", br#"import { Widget } from './other';
                export function outer() { const w = new Widget(); w.run(); }
                export function local() { const { Widget } = require('./widget'); const w = new Widget(); w.run(); }
                export function renamed() { const { Widget: W } = require('./widget'); const w = new W(); w.run(); }
                export function changed(other: any) { let { Widget } = require('./widget'); Widget = other; const w = new Widget(); w.run(); }
                export function hidden(require: any) { const { Widget } = require('./widget'); const w = new Widget(); w.run(); }"#),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.to_id.ends_with(":method:Widget.run") {
                assert_eq!(r.resolution, "type_inferred");
                calls.push((r.from_id, r.to_id));
            }
        });
        for (caller, target) in [
            ("outer", "other"),
            ("local", "widget"),
            ("renamed", "widget"),
        ] {
            assert!(
                calls
                    .iter()
                    .any(|(from, to)| from.ends_with(&format!(":function:{caller}"))
                        && to.ends_with(&format!(":{target}.ts:method:Widget.run"))),
                "{calls:?}"
            );
        }
        assert_eq!(calls.len(), 3, "{calls:?}");
    }

    #[test]
    fn typescript_namespace_calls_use_the_visible_loader_declaration() {
        let mut inv = crate::inventory::fixture_bytes(&[
            ("lib/package.json", br#"{"name":"lib","exports":{"import":"./esm.mts","require":"./cjs.cts"}}"#),
            ("lib/esm.mts", b"export function run() {}"),
            ("lib/cjs.cts", b"export function run() {}"),
            ("main.mts", br#"import * as api from "lib";
                export function outer() { api.run(); }
                export function inner() { const api = require("lib"); api.run(); }
                export function both() { api.run(); { const api = require("lib"); api.run(); } }
                export function restored() { { const api = unknown(); api.run(); } api.run(); }
                export function parameter(api: any) { api.run(); }
                export function changed(other: any) { let api = require("lib"); api = other; api.run(); }
                export function missing() { api.run(); const api = require("lib"); }
                export function localOnly() { const other = require("lib"); other.run(); }
                export function fulfilled() { return import("lib").then(m => m.run()); }
                export function annotated() { return import("lib").then((m: any) => m.run()); }
                export function rejected() { return import("lib").then(undefined, m => m.run()); }
                export function unrelated() { return import("lib").catch(m => m.run()); }
                export function sibling() { other.run(); }"#),
            ("hidden.mts", br#"import * as api from "lib";
                export function lookalike(require) { const api = require("lib"); api.run(); }"#),
            ("main.cts", br#"import * as api from "lib";
                export function common() { api.run(); }
                export async function dynamic() { const api = await import("lib"); api.run(); }"#),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.to_id.ends_with(":function:run") {
                assert_eq!(r.resolution, "import_resolved");
                calls.push((r.from_id, r.to_id));
            }
        });
        for (caller, want) in [
            ("outer", vec!["esm.mts"]),
            ("inner", vec!["cjs.cts"]),
            ("both", vec!["cjs.cts", "esm.mts"]),
            ("restored", vec!["esm.mts"]),
            ("lookalike", vec![]),
            ("parameter", vec![]),
            ("changed", vec![]),
            ("missing", vec![]),
            ("localOnly", vec!["cjs.cts"]),
            ("fulfilled", vec!["esm.mts"]),
            ("annotated", vec!["esm.mts"]),
            ("rejected", vec![]),
            ("unrelated", vec![]),
            ("sibling", vec![]),
            ("common", vec!["cjs.cts"]),
            ("dynamic", vec!["esm.mts"]),
        ] {
            let mut actual: Vec<_> = calls
                .iter()
                .filter(|(from, _)| from.ends_with(&format!(":function:{caller}")))
                .map(|(_, to)| {
                    to.rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .trim_end_matches(":function:run")
                })
                .collect();
            actual.sort_unstable();
            assert_eq!(actual, want, "{caller}: {calls:?}");
        }
    }

    #[test]
    fn typescript_loader_entries_only_split_distinct_package_targets() {
        let mut inv = crate::inventory::fixture_bytes(&[
            ("main.mts", br#"import same = require("./local");
                import { run } from "lib";
                export function show() { const api = require("lib"); api.run(); same.run(); run(); }"#),
            ("local.ts", b"export function run() {}"),
            ("lib/package.json", br#"{"name":"lib","exports":{"import":"./shared.ts","require":"./shared.ts"}}"#),
            ("lib/shared.ts", b"export function run() {}"),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let modules = modules::Modules::new(&inv);
        let file = inv.files.iter().find(|f| f.path == "main.mts").unwrap();
        let source = std::str::from_utf8(&file.content).unwrap();
        let (_, specs) = declarations(file, source, &modules, false);
        assert!(specs.alternate.is_empty());
        assert_eq!(
            specs.names,
            BTreeSet::from(["./local".into(), "lib".into()])
        );
        assert!(specs.deferred.is_empty());
    }

    #[test]
    fn typescript_assertions_keep_only_the_runtime_loader_binding() {
        let mut inv = crate::inventory::fixture_bytes(&[
            ("lib.ts", b"export function run() {}"),
            (
                "main.ts",
                br#"
                const api = require("./lib") as typeof import("./lib");
                const checked = (require("./lib") satisfies typeof import("./lib"))!;
                const cast = <typeof import("./lib")>require("./lib");
                const named = (require("./lib") as any).run!;
                const {run: invoke} = require("./lib") as any;
                export function asserted() { api.run(); }
                export function constrained() { checked.run(); }
                export function angle() { cast.run(); }
                export function member() { named(); }
                export function pattern() { invoke(); }
                export async function awaited() {
                    const value = (await (import("./lib") as Promise<any>))!;
                    value.run();
                }
                export function shadow(require: any) {
                    const {run: invoke} = require("./lib") as any;
                    invoke();
                }
                export function unrelated(other: any) {
                    const fake = other as typeof import("./lib");
                    const result = require("./lib").factory() as any;
                    const pending = import("./lib") as any;
                    fake.run(); result.run(); pending.run();
                }
            "#,
            ),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut callers = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.to_id.ends_with("lib.ts:function:run") {
                assert_eq!(r.resolution, "import_resolved");
                callers.push(r.from_id);
            }
        });
        callers.sort();
        let names: Vec<_> = callers
            .iter()
            .filter_map(|id| id.rsplit(':').next())
            .collect();
        assert_eq!(
            names,
            [
                "angle",
                "asserted",
                "awaited",
                "constrained",
                "member",
                "pattern"
            ]
        );
    }

    #[test]
    fn typescript_private_package_targets_skip_importer_aliases() {
        let mut inv = crate::inventory::fixture_bytes(&[
            (
                "app/tsconfig.json",
                br##"{"compilerOptions":{
                "customConditions":["source"],
                "paths":{"lib":["./shim.ts"],"#override":["./shim.ts"]}
            }}"##,
            ),
            (
                "import-map.json",
                br#"{"imports":{"lib/part":"./app/shim.ts"}}"#,
            ),
            (
                "app/package.json",
                br##"{"imports":{
                "#via":"lib","#part":"lib/part","#override":"lib"
            }}"##,
            ),
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{
                ".":{"source":"./src.ts","import":"./dist.ts"},
                "./part":{"source":"./src.ts","import":"./dist.ts"}
            }}"#,
            ),
            ("lib/src.ts", b"export function run() {}"),
            ("lib/dist.ts", b"export function run() {}"),
            ("app/shim.ts", b"export function run() {}"),
            (
                "app/direct.ts",
                br#"import {run} from "lib"; export function direct(){ run(); }"#,
            ),
            (
                "app/via.ts",
                br##"import {run} from "#via"; export function via(){ run(); }"##,
            ),
            (
                "app/map.ts",
                br#"import {run} from "lib/part"; export function map(){ run(); }"#,
            ),
            (
                "app/part.ts",
                br##"import {run} from "#part"; export function part(){ run(); }"##,
            ),
            (
                "app/override.ts",
                br##"import {run} from "#override"; export function override(){ run(); }"##,
            ),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "IMPORTS" || r.kind == "CALLS" {
                assert_eq!(r.resolution, "import_resolved");
                edges.push((r.from_id, r.to_id));
            }
        });
        for (name, target) in [
            ("direct", "app/shim.ts"),
            ("map", "app/shim.ts"),
            ("override", "app/shim.ts"),
            ("via", "lib/src.ts"),
            ("part", "lib/src.ts"),
        ] {
            assert!(
                edges.contains(&(
                    format!("{}:file:app/{name}.ts", inv.key),
                    format!("{}:file:{target}", inv.key),
                )),
                "{name}: {edges:?}"
            );
            assert!(
                edges.contains(&(
                    format!("{}:TypeScript:app/{name}.ts:function:{name}", inv.key),
                    format!("{}:TypeScript:{target}:function:run", inv.key),
                )),
                "{name}: {edges:?}"
            );
        }
        assert_eq!(edges.len(), 10);
    }

    #[test]
    fn typescript_omitted_workspace_builds_keep_imports_and_calls() {
        for (output, source) in [
            ("lib/index.js", "lib/src/index.ts"),
            ("build/index.js", "lib/src/index.ts"),
            ("esm/index.js", "lib/src/index.ts"),
            ("dist/esm/index.js", "lib/src/index.ts"),
            ("dist/index.mjs", "lib/src/index.ts"),
            ("dist/index.js", "lib/src/index.tsx"),
            ("esm/index.mjs", "lib/src/index.mts"),
            ("dist/cjs/index.cjs", "lib/src/index.cts"),
            ("build/index.jsx", "lib/src/index.tsx"),
            ("dist/index.js", "lib/src/index.ts"),
            (".build/src/index.js", "lib/src/index.ts"),
        ] {
            let manifest = serde_json::json!({
                "name": "lib", "exports": {".": {"import": format!("./{output}")}}
            })
            .to_string();
            // Test each layout both on its own and with a competing root
            // entry. Missing outputs must keep ordinary package precedence.
            for with_root in [false, true] {
                let mut files: Vec<(&str, &[u8])> = vec![
                    ("lib/package.json", manifest.as_bytes()),
                    (source, b"export function run() {}"),
                    (
                        "app/tsconfig.json",
                        br#"{"compilerOptions":{"customConditions":["source"]}}"#,
                    ),
                    (
                        "app/main.ts",
                        br#"import { run } from "lib";
                        export function use() { run(); }"#,
                    ),
                ];
                if with_root {
                    files.push(("lib/index.ts", b"export function run() {}"));
                }
                let expected = if with_root { "lib/index.ts" } else { source };
                let mut inv = crate::inventory::fixture_bytes(&files);
                crate::populate_with_options(&mut inv, 1, false);
                assert!(inv.failures.is_empty(), "{:?}", inv.failures);
                let mut imports = Vec::new();
                let mut calls = Vec::new();
                super::super::resolve(&inv, &mut |r| {
                    if r.kind == "IMPORTS" && r.from_id.ends_with("app/main.ts") {
                        assert_eq!(r.resolution, "import_resolved", "{output}");
                        imports.push(r.to_id);
                    } else if r.kind == "CALLS" && r.from_id.ends_with(":function:use") {
                        assert_eq!(r.resolution, "import_resolved", "{output}");
                        calls.push(r.to_id);
                    }
                });
                assert_eq!(
                    imports,
                    [format!("{}:file:{expected}", inv.key)],
                    "{output}, root {with_root}"
                );
                assert_eq!(
                    calls,
                    [format!("{}:TypeScript:{expected}:function:run", inv.key)],
                    "{output}, root {with_root}"
                );
            }
        }
    }

    #[test]
    fn typescript_self_targets_end_selection_before_edge_suppression() {
        let direct = r#"{"source":"./index.ts","import":"./dist.ts"}"#;
        for (spec, exports, target) in [
            ("lib", direct, "index"),
            ("#local", direct, "index"),
            ("#stem", direct, "index"),
            ("#via", direct, "index"),
            ("lib", r#"["./index.ts","./dist.ts"]"#, "index"),
            (
                "lib",
                r#"{"source":"./index.js","import":"./dist.ts"}"#,
                "index",
            ),
            ("#via", r#""./dist/index.js""#, "index"),
            ("#via", "null", "index"),
            (
                "lib",
                r#"{"source":"./missing.ts","import":"./dist.ts"}"#,
                "dist",
            ),
        ] {
            let manifest = format!(
                r##"{{
                "name":"lib","exports":{exports},
                "imports":{{
                    "#local":{direct},
                    "#stem":{{"source":"./index","import":"./dist.ts"}},
                    "#via":{{"source":"lib","import":"./dist.ts"}}
                }}
            }}"##
            );
            let caller = format!(
                r#"import {{run as selected}} from "{spec}";
                export function use() {{ selected(); }}"#
            );
            let entry = format!("{caller}\nexport function run() {{}}");
            let mut inv = crate::inventory::fixture_bytes(&[
                (
                    "lib/tsconfig.json",
                    br#"{"compilerOptions":{"customConditions":["source"]}}"#,
                ),
                ("lib/package.json", manifest.as_bytes()),
                ("lib/index.ts", entry.as_bytes()),
                ("lib/sibling.ts", caller.as_bytes()),
                ("lib/dist.ts", b"export function run() {}"),
            ]);
            crate::populate_with_options(&mut inv, 1, false);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut edges = Vec::new();
            super::super::resolve(&inv, &mut |r| {
                if (r.kind == "IMPORTS" || r.kind == "CALLS") && !r.to_id.starts_with("external:") {
                    assert_eq!(r.resolution, "import_resolved");
                    edges.push((r.from_id, r.to_id));
                }
            });
            let mut expected = Vec::new();
            for from in ["index", "sibling"] {
                if from != target {
                    expected.push((
                        format!("{}:file:lib/{from}.ts", inv.key),
                        format!("{}:file:lib/{target}.ts", inv.key),
                    ));
                    expected.push((
                        format!("{}:TypeScript:lib/{from}.ts:function:use", inv.key),
                        format!("{}:TypeScript:lib/{target}.ts:function:run", inv.key),
                    ));
                }
            }
            edges.sort();
            expected.sort();
            assert_eq!(edges, expected, "{spec} with exports {exports}");
        }
    }

    #[test]
    fn typescript_missing_active_export_keeps_root_self_reference() {
        for (config, resolved) in [
            (None, true),
            (
                Some(r#"{"compilerOptions":{"outDir":"dist","rootDir":"."}}"#),
                true,
            ),
            (Some(r#"{"compilerOptions":{"outDir":"dis"}}"#), false),
            (Some(r#"{"compilerOptions":{"rootDir":"src"}}"#), false),
            (Some(r#"{"compilerOptions":{"rootDir":".."}}"#), false),
            (Some(r#"{"compilerOptions":{"outDir":"/dist"}}"#), false),
        ] {
            let mut files: Vec<(&str, &[u8])> = vec![
                (
                    "package.json",
                    br#"{"name":"app","exports":"./dist/index.js"}"#,
                ),
                ("index.ts", b"export function run() {}"),
                ("src/index.ts", b"export function run() {}"),
                (
                    "main.ts",
                    br#"import { run } from "app"; export function use() { run(); }"#,
                ),
            ];
            if let Some(project) = config {
                files.push(("tsconfig.json", project.as_bytes()));
            }
            let mut inv = crate::inventory::fixture_bytes(&files);
            crate::populate_with_options(&mut inv, 1, false);
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
            let mut edges = Vec::new();
            super::super::resolve(&inv, &mut |r| {
                if (r.kind == "IMPORTS" || r.kind == "CALLS") && !r.to_id.starts_with("external:") {
                    assert_eq!(r.resolution, "import_resolved");
                    edges.push((r.from_id, r.to_id));
                }
            });
            let expected = if resolved {
                vec![
                    (
                        format!("{}:TypeScript:main.ts:function:use", inv.key),
                        format!("{}:TypeScript:index.ts:function:run", inv.key),
                    ),
                    (
                        format!("{}:file:main.ts", inv.key),
                        format!("{}:file:index.ts", inv.key),
                    ),
                ]
            } else {
                vec![]
            };
            edges.sort();
            assert_eq!(edges, expected, "{config:?}");
        }
    }

    #[test]
    fn typescript_missing_exports_do_not_bind_conventional_files() {
        let mut inv = crate::inventory::fixture_bytes(&[
            ("app/tsconfig.json", br#"{"compilerOptions":{"moduleResolution":"bundler","customConditions":["source"]}}"#),
            ("app/package.json", br##"{"imports":{"#via":"lib"}}"##),
            ("lib/package.json", br#"{"name":"lib","exports":{
                ".":{"source":"./missing.ts","import":"./dist.ts"},
                "./feature":{"source":"./missing.ts","import":"./dist.ts"},
                "./denied":{"source":null,"import":"./dist.ts"},
                "./unknown":{"source":"./missing.ts"}
            }}"#),
            ("lib/dist.ts", b"export function run() {}"),
            ("lib/index.ts", b"export function run() {}"),
            ("lib/feature.ts", b"export function run() {}"),
            ("lib/denied.ts", b"export function run() {}"),
            ("lib/unknown.ts", b"export function run() {}"),
            ("app/main.ts", br##"
                import {run as direct} from "lib";
                import {run as forwarded} from "#via";
                import {run as feature} from "lib/feature";
                import {run as denied} from "lib/denied";
                import {run as unknown} from "lib/unknown";
                export function first() { direct(); }
                export function second() { forwarded(); }
                export function third() { feature(); }
                export function blocked() { denied(); unknown(); }
            "##),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut callers = Vec::new();
        let mut imports = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "IMPORTS"
                && r.from_id.ends_with("app/main.ts")
                && r.resolution == "import_resolved"
            {
                imports.push(r.to_id);
            } else if r.kind == "CALLS" && r.to_id.ends_with(":function:run") {
                assert!(
                    r.to_id.ends_with("lib/dist.ts:function:run"),
                    "{:?}",
                    r.to_id
                );
                assert_eq!(r.resolution, "import_resolved");
                callers.push(r.from_id);
            }
        });
        let dist = inv.files.iter().find(|file| file.path == "lib/dist.ts");
        assert!(
            dist.is_some_and(|file| {
                !imports.is_empty() && imports.iter().all(|id| id == &file.id)
            }),
            "{imports:?}"
        );
        callers.sort();
        let names: Vec<_> = callers
            .iter()
            .filter_map(|id| id.rsplit(':').next())
            .collect();
        assert_eq!(names, ["first", "second", "third"]);
    }

    #[test]
    fn typescript_bindings_follow_their_parsed_loader_and_deferred_site() {
        let mut inv = crate::inventory::fixture_bytes(&[
            (
                "lib/package.json",
                br#"{"name":"lib","exports":{"import":"./esm.mts","require":"./cjs.cts"}}"#,
            ),
            ("lib/esm.mts", b"export function run() {}"),
            ("lib/cjs.cts", b"export function run() {}"),
            (
                "main.cts",
                br#"import { run } from "lib";
                export function early() { run(); }
                export async function later() { const { run } = await import("lib"); run(); }"#,
            ),
            (
                "mixed.mts",
                br#"import { run } from "lib";
                export function outer() { run(); }
                export function inner() { const { run } = require("lib"); run(); }"#,
            ),
            (
                "other.ts",
                br#"const name = "li";
                const { run: pick } = require(/* loader */ "lib");
                const { run: computed } = require(name + "b");
                export function first() { pick(); }
                export function second() { computed(); }
                const named = require("lib").run;
                export function third() { named(); }
                export async function fourth() { const api = await import(/* loader */ "lib"); api.run(); }
                const result = require("lib").run();
                export function chained() { result(); }
                function shadow(require) { const { run } = require("lib"); run(); }"#,
            ),
        ]);
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = Vec::new();
        let mut imports = Vec::new();
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.resolution == "import_resolved" {
                calls.push((r.from_id, r.to_id));
            } else if r.kind == "IMPORTS" && r.from_id.ends_with("main.cts") {
                imports.push((
                    r.to_id,
                    r.evidence.iter().any(|e| e.kind == "breakable_import"),
                ));
            }
        });
        assert_eq!(imports.len(), 2, "{imports:?}");
        assert!(imports
            .iter()
            .all(|(id, deferred)| id.ends_with("esm.mts") == *deferred));
        for (caller, file) in [
            ("early", "cjs.cts"),
            ("later", "esm.mts"),
            ("outer", "esm.mts"),
            ("inner", "cjs.cts"),
            ("first", "cjs.cts"),
            ("second", "cjs.cts"),
            ("third", "cjs.cts"),
            ("fourth", "esm.mts"),
        ] {
            let targets: Vec<_> = calls
                .iter()
                .filter(|(from, _)| from.ends_with(caller))
                .collect();
            assert_eq!(targets.len(), 1, "{caller}: {calls:?}");
            assert!(
                targets[0].1.ends_with(&format!("{file}:function:run")),
                "{targets:?}"
            );
        }
        for name in ["shadow", "chained"] {
            assert!(
                !calls.iter().any(|(from, _)| from.ends_with(name)),
                "{calls:?}"
            );
        }
    }

    #[test]
    fn type_can_be_the_default_import_identifier() {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, source) in [
            ("api.js", "export default class Api { static run() {} }"),
            (
                "main.js",
                "import type from './api';\nexport function start() { type.run(); }",
            ),
            ("other.js", "export default class Other { static run() {} }"),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "JavaScript".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut calls = vec![];
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "CALLS" && r.from_id.ends_with("start") {
                calls.push(r);
            }
        });
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].to_id.ends_with("api.js:method:Api.run"),
            "{calls:?}"
        );
    }

    #[test]
    fn mixed_imports_bind_in_scripts_and_report_component_lines() {
        let inv = Inventory {
            files: vec![File {
                path: "lib.ts".into(),
                language: "TypeScript".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let modules = modules::Modules::new(&inv);
        for (language, suffix) in [
            ("JavaScript", "js"),
            ("TypeScript", "ts"),
            ("Vue", "vue"),
            ("Astro", "astro"),
            ("Svelte", "svelte"),
        ] {
            let file = File {
                path: format!("Page.{suffix}"),
                language: language.into(),
                ..Default::default()
            };
            if language == "TypeScript" {
                let typed = scan(
                    &file,
                    "import type Panel from './lib'\nimport type { Props } from './lib'",
                    &modules,
                    &mut |_| {},
                );
                assert!(typed.contains_key("Panel") && typed.contains_key("Props"));
                assert!(!typed.contains_key("type"));
            }
            let mut edges = Vec::new();
            let bindings = scan(
                &file,
                "\nimport Panel, { run as execute } from './lib'",
                &modules,
                &mut |r| edges.push(r),
            );
            assert_eq!(edges.len(), 1);
            let component = matches!(language, "Astro" | "Svelte");
            for (local, member) in [("Panel", "default"), ("execute", "run")] {
                assert!(bindings[local].resolved.contains("lib.ts"));
                assert_eq!(bindings[local].js_authored_member.as_deref(), Some(member));
            }
            assert_eq!(
                edges[0].evidence[0].start_line,
                if component { 2 } else { 0 }
            );
        }
    }

    #[test]
    fn async_component_bindings_preserve_local_names() {
        let inv = Inventory {
            files: vec![
                File {
                    path: "jsconfig.json".into(),
                    content: include_bytes!(
                        "../../../../../internal/sem/testdata/vue-resolution/jsconfig.json"
                    )
                    .to_vec(),
                    ..Default::default()
                },
                File {
                    path: "src/Dialog.vue".into(),
                    language: "Vue".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let modules = modules::Modules::new(&inv);
        for (path, local, source) in [
            (
                "src/Pane.vue",
                "LazyDialog",
                include_str!("../../../../../internal/sem/testdata/vue-resolution/src/Pane.vue"),
            ),
            (
                "src/Options.vue",
                "Popup",
                include_str!("../../../../../internal/sem/testdata/vue-resolution/src/Options.vue"),
            ),
        ] {
            let file = File {
                path: path.into(),
                language: "Vue".into(),
                ..Default::default()
            };
            let bindings = scan(&file, source, &modules, &mut |_| {});
            assert!(bindings[local].resolved.contains("src/Dialog.vue"));
        }
    }

    #[test]
    fn python_runtime_imports_expand_only_known_constants() {
        let source = r#"
PREFIX = "acme"
MODULE = Fr"{PREFIX}.handlers"
__import__(MODULE)
__import__(f"{PREFIX}.tasks")
__import__(rf"{unknown}.other")
__import__(f"{PREFIX!r}.unknown")
"#;
        let mut file = File {
            path: "loader.py".into(),
            language: "Python".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        };
        file.import_sites = crate::parse(&file).import_sites;
        let inv = Inventory::default();
        let modules = modules::Modules::new(&inv);
        let mut imports = Vec::new();
        scan(&file, source, &modules, &mut |r| imports.push(r.to_id));
        assert_eq!(
            imports,
            [
                "external:import:acme.handlers",
                "external:import:acme.tasks"
            ]
        );
    }

    #[test]
    fn kotlin_top_level_function_and_import_aliases() {
        let file = File {
            path: "src/p/Main.kt".into(),
            language: "Kotlin".into(),
            ..Default::default()
        };
        let inv = Inventory::default();
        let modules = modules::Modules::new(&inv);
        let bindings = scan(
            &file,
            "import org.p.api.flatten\nimport org.p.Type as Name\nimport org.p.wild.*",
            &modules,
            &mut |_| {},
        );
        assert!(bindings["flatten"].matches(&file.path, "src/org/p/api/Module.kt"));
        assert!(bindings.contains_key("Name"));
        assert!(!bindings.contains_key("Type"));
        assert!(!bindings.contains_key("*"));
    }

    #[test]
    fn relative_python_ffi_modules_use_their_own_directory() {
        let sibling = Binding::python(".", "compute");
        let parent = Binding::python("..", "compute");
        let source = "pkg/sub/app.py";
        assert!(sibling.matches(source, "pkg/sub/compute.c"));
        assert!(!sibling.matches(source, "pkg/compute.c"));
        assert!(parent.matches(source, "pkg/compute.c"));
        assert!(!parent.matches(source, "pkg/sub/compute.c"));
    }
}
