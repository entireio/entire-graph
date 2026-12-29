use super::modules::Mode;
use super::*;
use crate::syntax::import_context::Site as ImportSite;
use std::collections::{BTreeMap, BTreeSet};

// Both IMPORTS and the incremental dependency planner use this spelling.
pub(super) fn rust_use_pattern() -> &'static regex::Regex {
    re!(r"^\s*use\s+([^;]+);")
}

pub type Bindings<'a> = HashMap<String, Binding<'a>>;
// The binding of a Java file's `import static X.*;` classes. No identifier
// spells this key, so it is read only for a call no other binding names.
pub(super) const JAVA_STATIC_ON_DEMAND: &str = "import static *";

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
    /// One unambiguous "from mod import name [as local]" or "mod.name".
    pub(super) fn python_member<'s>(
        &'s self,
        local: &'s str,
        attribute: Option<&'s str>,
    ) -> Option<(&'s str, &'s str)> {
        let [module] = self.raw.as_slice() else {
            return None;
        };
        if self.module != attribute.is_some() {
            return None;
        }
        // An unaliased dotted import binds the root package. An alias
        // or a from-import of a submodule binds the submodule itself.
        let module = if self.module {
            self.python_modules.first()?
        } else {
            module
        };
        let member = attribute
            .unwrap_or_else(|| self.python_aliases.first().map_or(local, |(_, name)| name));
        Some((module, member))
    }

    pub(super) fn external_package(&self) -> bool {
        self.resolved.is_empty()
            && self.raw.iter().all(|s| {
                !s.starts_with('.')
                    && (!s.contains('/') || (s.starts_with('@') && !s.starts_with("@/")))
            })
    }

    pub fn python(module: &str, name: &str) -> Self {
        let spec = if module.trim_matches('.').is_empty() {
            format!("{module}{name}")
        } else {
            module.to_owned()
        };
        Self {
            policy: ImportMatch::Python,
            raw: vec![spec],
            ..Default::default()
        }
    }

    pub(super) fn matches_call(&self, path: &str, target: &str) -> bool {
        !self.js_forwarders.contains(&target) && self.matches(path, target)
    }

    pub fn matches(&self, path: &str, target: &str) -> bool {
        let same_go_package = |s: &str| {
            s.ends_with(".go")
                && target.ends_with(".go")
                && !target.ends_with("_test.go")
                && directory(target) == directory(s)
        };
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
                // In a bare relative import, each dot after the first
                // moves up a package. This also applies to foreign targets
                // that are not in the Python module registry.
                let module = s.trim_start_matches('.');
                let mut dir = directory(path);
                for _ in 1..s.len() - module.len() {
                    if dir.is_empty() {
                        return false;
                    }
                    dir = directory(dir);
                }
                let key = modules::clean(dir, &module.replace('.', "/"));
                return base == key || base.strip_suffix("/__init__") == Some(key.as_str());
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

fn python_from(content: &str, mut visit: impl FnMut(&str, &str, usize)) {
    let joined =
        re!(r"\\\r?\n").replace_all(content, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
    for c in
        re!(r"(?m)^[ \t]*from[ \t]+([A-Za-z0-9_.]+)[ \t]+import\b[ \t]*").captures_iter(&joined)
    {
        let module = &c[1];
        let tail = &joined[c.get(0).unwrap().end()..];
        let items = if let Some(list) = tail.strip_prefix('(') {
            // Recover at the next statement when a continued import
            // never closes. A later function's ')' is not its terminator.
            let Some(items) = re!(r"^((?:[^()#:;]|#[^\n]*)*)\)").captures(list) else {
                continue;
            };
            let items = items.get(1).unwrap().as_str();
            if items
                .lines()
                .any(|line| line.trim_start().starts_with("from "))
            {
                continue;
            }
            items
        } else {
            tail.split([';', '\n', '#']).next().unwrap()
        };
        visit(module, items, c.get(0).unwrap().start());
    }
}

fn python<'a>(
    f: &File,
    content: &str,
    specs: &mut ImportSpecs,
    modules: &modules::Modules<'a>,
    bindings: &mut Bindings<'a>,
) {
    let mut bind =
        |local: &str, spec: &str, target: Option<&str>, member: &str, top_level: bool| {
            if local.is_empty() {
                return;
            }
            let entry = bindings.entry(local.into()).or_default();
            entry.policy = ImportMatch::Python;
            entry.python_top_level |= top_level;
            entry.raw.push(spec.to_owned());
            entry.module |= member.is_empty() || target.is_some();
            if modules.full() && member != local {
                entry
                    .python_aliases
                    .push((spec.to_owned(), member.to_owned()));
            }
            if let Some((i, ..)) = modules.resolve(&f.path, spec) {
                entry.resolved.insert(modules.path(i));
            } else if !spec.starts_with('.')
                && modules.in_python_package(&f.path)
                && modules.resolve(&f.path, &format!(".{spec}")).is_some()
            {
                // Prevent suffix matching from restoring an implicit relative import.
                entry.missing_alias = true;
            }
            if let Some(name) = target {
                if name.starts_with('.') {
                    if let Some((i, ..)) = modules.resolve(&f.path, name) {
                        let path = stem(modules.path(i));
                        entry.python_modules.push(
                            path.strip_suffix("/__init__")
                                .unwrap_or(path)
                                .replace('/', "."),
                        );
                    }
                } else {
                    entry.python_modules.push(name.to_owned());
                }
            }
        };
    // Control-flow suites such as TYPE_CHECKING and try/except are
    // module scope unless a function or class encloses the import.
    // Build the owner ranges lazily for indented imports only.
    let owners = std::cell::OnceCell::new();
    let module_scope = |at: usize| {
        if (at == 0 || content.as_bytes().get(at - 1) == Some(&b'\n'))
            && !matches!(content.as_bytes().get(at), Some(b' ' | b'\t'))
        {
            return true;
        }
        let (lines, ranges) = owners.get_or_init(|| {
            let lines = content
                .match_indices('\n')
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let mut ranges = f
                .symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "class" | "method" | "function"))
                .map(|s| (s.start_line, s.end_line))
                .collect::<Vec<_>>();
            ranges.sort_unstable();
            let mut last = 0;
            for (_, end) in &mut ranges {
                last = last.max(*end);
                *end = last;
            }
            (lines, ranges)
        });
        let line = lines.partition_point(|&i| i < at) + 1;
        let i = ranges.partition_point(|&(start, _)| start <= line);
        i == 0 || ranges[i - 1].1 < line
    };
    // A statement can appear after a colon or semicolon. Use only parsed
    // statements when the tree is available, including for multiline forms.
    let statements = || {
        f.import_sites
            .iter()
            .flat_map(|sites| sites.declarations.iter())
            .filter_map(|(&at, span)| content.get(span.clone()).map(|s| (at, s)))
            .chain(f.import_sites.is_none().then_some((0, content)))
    };
    for (base, text) in statements() {
        let joined =
            re!(r"\\\r?\n").replace_all(text, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
        for c in re!(r"(?m)^[ \t]*import\s+([^\n#]+)").captures_iter(&joined) {
            let offset = base + c.get(0).unwrap().start();
            for (i, item) in c[1].split(',').enumerate() {
                let item = item.trim();
                let Some(name) = re!(r"^[A-Za-z0-9_.]+").find(item).map(|s| s.as_str()) else {
                    continue;
                };
                if (i == 0 || modules.resolve(&f.path, name).is_some())
                    && !name.trim_matches('.').is_empty()
                {
                    specs.record(f, name, offset);
                }
                let alias = item[name.len()..].trim().strip_prefix("as ").and_then(|s| {
                    re!(r"^[A-Za-z_]\w*")
                        .find(s.trim_start())
                        .map(|m| m.as_str())
                });
                let first = name.split('.').next().unwrap();
                let local = alias.unwrap_or(first);
                bind(
                    local,
                    name,
                    Some(if alias.is_some() { name } else { first }),
                    "",
                    module_scope(offset),
                );
            }
        }
    }
    let mut from = |module: &str, items: &str, offset| {
        let parent = modules.resolve(&f.path, module);
        let relative = module.trim_matches('.').is_empty();
        if !relative {
            specs.record(f, module, offset);
        }
        for item in items
            .lines()
            .flat_map(|line| line.split('#').next().unwrap().split(','))
        {
            let (name, local) = names(item);
            if name.is_empty() || name == "*" {
                continue;
            }
            let child = if relative {
                format!("{module}{name}")
            } else {
                format!("{module}.{name}")
            };
            // Python loads a child only when the initializer does not
            // already expose an attribute of this name.
            if parent.is_some_and(|(i, ..)| modules.python_attribute(i, name)) {
                bind(local, module, None, name, module_scope(offset));
                continue;
            }
            let resolved_child = modules.resolve(&f.path, &child).is_some();
            if relative || !module.contains('.') || (resolved_child && parent.is_some()) {
                specs.record(f, &child, offset);
            }
            let submodule =
                (resolved_child || modules.python_module_exists(&child)).then_some(child.as_str());
            bind(
                local,
                if relative || resolved_child {
                    &child
                } else {
                    module
                },
                submodule,
                name,
                module_scope(offset),
            );
        }
    };
    for (base, statement) in statements() {
        python_from(statement, |module, items, at| {
            from(module, items, base + at)
        });
    }
    if let Some(sites) = &f.import_sites {
        for (&at, loader) in &sites.loaders {
            specs.record(f, &loader.target, at);
        }
    }
}

// Calls and JSX tags follow the same bounded named re-export chain.
pub(super) fn follow_js_member<'a>(
    modules: &modules::Modules<'a>,
    mut target: usize,
    local: &str,
    member: &mut Option<String>,
    resolved: &mut HashSet<&'a str>,
    forwarders: &mut Vec<&'a str>,
) -> (usize, Option<String>) {
    for _ in 0..8 {
        let current = member.as_deref().unwrap_or(local);
        let Some((next, original)) = modules.named_export(target, current) else {
            if let Some(origin) = modules.local_export(target, current) {
                let exported = member
                    .replace(origin.to_owned())
                    .unwrap_or_else(|| local.to_owned());
                return (target, Some(exported));
            }
            break;
        };
        forwarders.push(modules.path(target));
        *member = Some(original.to_owned());
        if next == target || resolved.contains(modules.path(next)) {
            break;
        }
        resolved.insert(modules.path(target));
        target = next;
        if original == "*" {
            break;
        }
    }
    (target, None)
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
    let specs = &mut imports_found.names;
    let import_lines = &mut imports_found.lines;
    let mut bindings = Bindings::new();
    let policy = match f.import_suffix() {
        ext if js_import_extension(ext) => ImportMatch::JavaScript,
        "java" | "php" | "rs" => ImportMatch::Exact,
        _ => ImportMatch::Suffix,
    };
    let default_mode = modules.js_maps.static_mode(&f.path, f.import_suffix());
    // Mode only affects package maps. Keep a single IMPORTS entry (and
    // its eager/deferred status) when both loaders reach the same file.
    let alternate = |spec: &str, mode: Mode| {
        mode != default_mode
            && !spec.starts_with('.')
            && modules.resolve_in(&f.path, spec, mode).map(|r| r.0)
                != modules.resolve_in(&f.path, spec, default_mode).map(|r| r.0)
    };
    let mut bind_at = |local: &str,
                       spec: &str,
                       member: Option<&str>,
                       non_default: bool,
                       module: bool,
                       at: Option<usize>,
                       mode: Mode| {
        let local = local.trim();
        let spec = spec.trim();
        if !local.is_empty() && !spec.is_empty() {
            let binding = bindings.entry(local.into()).or_default();
            let binding = match at {
                Some(pos) => binding
                    .destructured
                    .get_or_insert_with(Default::default)
                    .entry(pos)
                    .or_default(),
                None => binding,
            };
            binding.policy = policy;
            binding.raw.push(spec.into());
            binding.member = member.map(str::to_owned);
            binding.js_authored_member = binding.member.clone();
            binding.js_non_default |= non_default;
            binding.module |= module && f.language == "TypeScript";
            binding.js_namespace |= module && js(&f.language);
            binding.js_whole_require |= at.is_some() && member.is_none() && mode == Mode::Require;
            if let Some((i, ..)) = modules.resolve_in(&f.path, spec, mode) {
                let target = if js(&f.language) {
                    let (target, key) = follow_js_member(
                        modules,
                        i,
                        local,
                        &mut binding.member,
                        &mut binding.resolved,
                        &mut binding.js_forwarders,
                    );
                    binding.js_export_key = key;
                    target
                } else {
                    i
                };

                modules.follow(
                    target,
                    binding.member.as_deref().unwrap_or(local),
                    0,
                    &mut binding.resolved,
                );
                if js(&f.language) && routes::js::http_verb(local) {
                    let member = binding.member.as_deref().unwrap_or(local);
                    binding.js_client = binding.resolved.iter().any(|path| {
                        !binding.js_forwarders.contains(path)
                            && modules
                                .js_source(path)
                                .is_some_and(|source| routes::js::client_wrapper(member, source))
                    });
                }
            } else if policy == ImportMatch::JavaScript
                && !spec.starts_with('.')
                && (modules
                    .js_maps
                    .ts_targets(&f.path, spec)
                    .is_some_and(|(pattern, _, _)| pattern != "*")
                    || (f.language == "TypeScript" && modules.has_export_map(spec)))
            {
                // Suffix matching must not restore a blocked package subpath.
                binding.missing_alias = true;
            }
        }
    };
    let mut bind_member =
        |local: &str, spec: &str, member: Option<&str>, non_default: bool, module: bool| {
            bind_at(local, spec, member, non_default, module, None, default_mode)
        };
    if js(&f.language) {
        if let Some(sources) = modules.reexports.get(f.path.as_str()) {
            specs.extend(sources.iter().cloned());
        }
        let component = matches!(f.language.as_str(), "Svelte" | "Astro");
        if let Some(sites) = &f.import_sites {
            for (&at, span) in &sites.declarations {
                if let Some(module) = content.get(span.clone()).filter(|s| !s.trim().is_empty()) {
                    if f.language == "TypeScript"
                        && sites.ts_loaders.contains_key(&at)
                        && alternate(module, Mode::Require)
                    {
                        imports_found
                            .alternate
                            .insert(module.to_owned(), (Mode::Require, None));
                    } else {
                        specs.insert(module.to_owned());
                    }
                }
            }
        }
        let mut line = 1;
        let mut offset = 0;
        // A type modifier must precede a binding. In "import type from"
        // the identifier itself is the default binding.
        let imports = re!(r#"(?mx)
            (?:^|;)\s*(?P<keyword>import)\s+
            (?:
                (?:type\s+)?
                (?:
                    (?P<default>[A-Za-z_$][\w$]*)\s+
                  |
                    (?:(?P<mixed>[A-Za-z_$][\w$]*)\s*,\s*)?
                    (?:\{(?P<named>[^}]*)\}|\*\s+as\s+(?P<namespace>[A-Za-z_$][\w$]*))\s*
                )
                from\s*
            )?
            ['"](?P<module>[^'"]+)['"]
        "#);
        for c in imports.captures_iter(content) {
            let start = c.name("keyword").unwrap().start();
            if f.import_sites
                .as_ref()
                .is_some_and(|sites| !sites.declarations.contains_key(&start))
            {
                continue;
            }
            let module = c.name("module").unwrap().as_str();
            let default = c.name("default").or_else(|| c.name("mixed"));
            let named = c.name("named");
            let namespace = c.name("namespace");
            if component {
                line += content[offset..start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                offset = start;
                import_lines.entry(module.to_owned()).or_insert(line);
            }
            specs.insert(module.to_owned());
            if let Some(default) = default {
                bind_member(default.as_str(), module, Some("default"), false, false);
            }
            if let Some(namespace) = namespace {
                bind_member(namespace.as_str(), module, None, true, true);
            }
            for item in named
                .into_iter()
                .flat_map(|items| items.as_str().split(','))
            {
                let (member, local) = names(item);
                bind_member(
                    local,
                    module,
                    (local != member).then_some(member),
                    member != "default",
                    false,
                );
            }
        }
    }
    let ext = f.import_suffix().to_ascii_lowercase();
    if ext == "rs" {
        modules::rust_bindings(content, &mut |local, spec| {
            let original = spec.rsplit("::").next().unwrap();
            bind_member(
                local,
                spec,
                (original != local).then_some(original),
                false,
                false,
            );
        });
    }

    let mut bind = |local: &str, spec: &str| bind_member(local, spec, None, false, false);
    let lines = content.lines().take_while(|line| line.len() < 65536);
    match ext.as_str() {
        "razor" | "cshtml" => {
            use crate::fallback::templates::{scan, Site};
            scan("Razor", content, |_, site| {
                if let Site::Using(namespace) = site {
                    specs.insert(namespace.to_string());
                }
            });
        }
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
        "go" => {
            let mut in_block = false;
            for line in lines.map(str::trim) {
                if !in_block && line.starts_with("import (") {
                    in_block = true;
                    continue;
                }
                if in_block && line.starts_with(')') {
                    in_block = false;
                    continue;
                }
                if !in_block && !line.starts_with("import") {
                    continue;
                }
                let re = if in_block {
                    re!(r#"^(?:([A-Za-z0-9_]+)\s+)?"([^"]+)""#)
                } else {
                    re!(r#"^import\s+(?:([A-Za-z0-9_]+)\s+)?"([^"]+)""#)
                };
                if let Some(c) = re.captures(line) {
                    let module = &c[2];
                    specs.insert(module.into());
                    let alias = c.get(1).map_or_else(
                        || {
                            module
                                .trim_matches('/')
                                .rsplit('/')
                                .next()
                                .unwrap()
                                .trim_end_matches(".git")
                                .replace('-', "_")
                        },
                        |m| m.as_str().to_owned(),
                    );
                    if alias != "_" {
                        bind(&alias, module)
                    }
                }
            }
        }
        "js" | "ts" | "jsx" | "tsx" | "ets" | "vue" | "astro" | "svelte" | "mjs" | "cjs"
        | "mts" | "cts" => {
            // Bind static async loaders for template consumers. Router
            // component factories outside the components option are imports only.
            for c in re!(r#"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*defineAsyncComponent\s*\(\s*\(\s*\)\s*=>\s*import\s*\((?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))*\s*['"]([^'"]+)['"]\s*\)"#).captures_iter(content) {
                bind(&c[1], &c[2]);
            }
            if include_options {
                for option in re!(r"\bcomponents\s*:\s*\{([^{}]*)\}").captures_iter(content) {
                    for c in re!(r#"\b([A-Za-z_$][\w$]*)\s*:\s*\(\s*\)\s*=>\s*import\s*\((?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))*\s*['"]([^'"]+)['"]\s*\)"#).captures_iter(&option[1]) {
                        bind(&c[1], &c[2]);
                    }
                }
            }
            // An immediate property selects a named export. Chained calls
            // or accesses no longer bind the exported value itself.
            fn loader_member<'s>(
                item: &'s str,
                module_tail: Option<&'s str>,
                require: bool,
                namespaces: &mut Vec<(&'s str, bool)>,
            ) -> (&'s str, Option<&'s str>, bool) {
                let (member, local) = names(item);
                if let Some(tail) = module_tail {
                    if let Some(selected) = re!(r"^\s*\.\s*([A-Za-z_$][\w$]*)[ \t]*(?:[;,\r\n]|$)")
                        .captures(tail)
                        .and_then(|c| c.get(1))
                    {
                        return (
                            local,
                            Some(selected.as_str()),
                            selected.as_str() != "default",
                        );
                    }
                    namespaces.push((local, require));
                    return (local, None, !require);
                }
                (
                    local,
                    (local != member).then_some(member),
                    member != "default",
                )
            }
            let mut namespaces = Vec::new();
            if f.language == "TypeScript" {
                if let Some(sites) = &f.import_sites {
                    for (&at, parsed) in &sites.ts_loaders {
                        let mode = if parsed.require {
                            Mode::Require
                        } else {
                            Mode::Import
                        };
                        let value = if let Some(loader) = sites.loaders.get(&at) {
                            let value = loader.target.as_str();
                            if !alternate(value, mode) {
                                imports_found.record(f, value, at);
                            } else if let Some(site) = sites.locations.get(&at) {
                                imports_found.record_alternate(value, mode, *site);
                            }
                            if loader.computed && !modules.full() {
                                continue;
                            }
                            value
                        } else if let Some(source) = sites
                            .declarations
                            .get(&at)
                            .and_then(|s| content.get(s.clone()))
                        {
                            // An import-equals declaration was recorded with the other static imports.
                            source
                        } else {
                            continue;
                        };
                        for binding in &parsed.bindings {
                            let Some(local) = content.get(binding.local.clone()) else {
                                continue;
                            };
                            let member =
                                binding.member.as_ref().and_then(|m| content.get(m.clone()));
                            let named = member.is_some_and(|m| m != "default");
                            // The receiver and bare-call passes select locals by
                            // declaration. Only module bindings belong to the file.
                            let namespace = member.is_none() && !parsed.require;
                            if let Some(pos) = binding.declaration {
                                bind_at(local, value, member, named, namespace, Some(pos), mode);
                                if member.is_none()
                                    || sites.locations.get(&at).is_some_and(Option::is_some)
                                {
                                    continue;
                                }
                            } else if member.is_none() {
                                namespaces.push((local, parsed.require));
                            }
                            bind_at(local, value, member, named, namespace, None, mode);
                        }
                    }
                }
            } else {
                // Bind computed loaders at their parsed call boundaries. A
                // comment between the callee and its argument is immaterial.
                let destructured: HashMap<_, _> =
                    re!(r"\b(?:const|let|var)\s+\{([^{}]+)\}\s*=\s*await\s+(import)\s*\(")
                        .captures_iter(content)
                        .map(|c| (c.get(2).unwrap().start(), c.get(1).unwrap()))
                        .collect();
                let mut pending = Vec::new();
                for (&at, loader) in f.import_sites.iter().flat_map(|sites| &sites.loaders) {
                    let value = loader.target.as_str();
                    imports_found.record(f, value, at);
                    if let Some(items) = destructured.get(&at) {
                        for item in items.as_str().split(',') {
                            let (member, local) = names(item);
                            pending.push((local, value.to_owned(), member, items.start() - 1));
                        }
                        continue;
                    }
                    if modules.full() && loader.computed {
                        let Some(prefix) = content.get(..at) else {
                            continue;
                        };
                        let line = prefix.rsplit([';', '\n']).next().unwrap_or_default();
                        if let Some(c) = re!(r"\b(?:const|let|var)\s+(?:\{([^}]+)\}|([A-Za-z_$][\w$]*))\s*=\s*(?:await\s+)?$").captures(line) {
                            let Some(names) = c.get(1).or_else(|| c.get(2)) else { continue };
                            let require = content[at..].starts_with("require");
                            for item in names.as_str().split(',') {
                                let tail = c.get(2).and_then(|_| content.get(loader.end..));
                                let (local, selected, named) = loader_member(item, tail, require, &mut namespaces);
                                bind_member(local, value, selected, named, tail.is_some() && selected.is_none() && !require);
                            }
                        }
                    }
                }
                for re in [
                    re!(
                        r#"\b(?:const|let|var)\s+\{(?P<members>[^}]+)\}\s*=\s*require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                    ),
                    re!(
                        r#"\b(?:const|let|var)\s+(?P<namespace>[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?import\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                    ),
                    re!(
                        r#"\b(?:const|let|var)\s+(?P<require>[A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                    ),
                ] {
                    for c in re.captures_iter(content) {
                        let require = c.name("require").is_some();
                        let tail = (require || c.name("namespace").is_some())
                            .then(|| &content[c.get(0).unwrap().end()..]);
                        // The lexical scope walk reports a destructured name as a
                        // local declaration at its pattern. Bind it there as well.
                        let pattern = c.name("members").map(|m| m.start() - 1);
                        for item in c.get(1).unwrap().as_str().split(',') {
                            let (local, selected, named) =
                                loader_member(item, tail, require, &mut namespaces);
                            let module = !require && tail.is_some() && selected.is_none();
                            bind_member(local, &c[2], selected, named, module);
                            if let Some(pos) = pattern {
                                pending.push((
                                    local,
                                    c[2].to_owned(),
                                    selected.unwrap_or(local),
                                    pos,
                                ));
                            }
                        }
                    }
                }
                for (local, spec, member, pos) in pending {
                    bind_at(
                        local,
                        &spec,
                        Some(member),
                        member != "default",
                        false,
                        Some(pos),
                        default_mode,
                    );
                }
            }
            for (local, require) in namespaces {
                if let Some(binding) = bindings.get_mut(local) {
                    binding.js_namespace |= !require;
                    binding.js_whole_require |= require;
                }
            }
        }
        "py" | "pyi" => python(f, content, &mut imports_found, modules, &mut bindings),
        _ if f.language == "Python" => python(
            f,
            content,
            &mut ImportSpecs::default(),
            modules,
            &mut bindings,
        ),
        "kt" | "kts" => {
            // IMPORTS is file-oriented. A Kotlin function can instead be
            // declared at package scope in a differently named .kt file,
            // so retain the authored name for the call resolver as well.
            let spec = re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)");
            for line in lines {
                if let Some(c) = spec.captures(line) {
                    specs.insert(c[1].to_owned());
                }
            }
            for (module, alias) in kotlin_imports(content) {
                if module.ends_with(".*") {
                    continue;
                }
                bind(
                    alias.unwrap_or_else(|| module.rsplit('.').next().unwrap()),
                    module,
                );
            }
        }
        // emit_specs reads C# using directives together with their scoped targets.
        "cs" => {}
        "java" | "swift" => {
            specs.extend(modules.type_imports.specs(&f.path).cloned());
            if ext == "java" {
                // A static import names the class that declares the member.
                // The binding resolves through that class, so an external
                // import never falls back to a same-named workspace method.
                // A class this repository's package may declare in another
                // file is not external: leave its call to the workspace match.
                // `import static X.*;` binds every other name through X the
                // same way, unless a class may be declared in another file.
                let mut wildcard = Binding {
                    policy,
                    java_on_demand: true,
                    ..Default::default()
                };
                let mut known = true;
                for import in java_header::java_class_header(content).static_imports {
                    let class = import.class.as_str();
                    let package = class.rsplit_once('.').map_or("", |p| p.0);
                    let resolved = modules.resolve(&f.path, class);
                    match import.member {
                        Some(member) => {
                            if resolved.is_some() || !modules.jvm_package(package) {
                                bind(&member, class);
                            }
                        }
                        None => {
                            match resolved {
                                Some((i, ..)) => {
                                    modules.follow(i, class, 0, &mut wildcard.resolved)
                                }
                                None if !modules.jvm_package(package) => {}
                                None => known = false,
                            }
                            wildcard.raw.push(class.to_owned());
                        }
                    }
                }
                if known && !wildcard.raw.is_empty() {
                    bindings.insert(JAVA_STATIC_ON_DEMAND.to_owned(), wildcard);
                }
            }
        }
        "php" => {
            specs.extend(modules.type_imports.specs(&f.path).cloned());
            for (at, spec) in php_include_sites(content) {
                imports_found.record(f, &spec, at);
            }
        }
        ext => {
            let re = match ext {
                "sh" | "bash" => re!(r#"^\s*(?:source|\.)\s+["']?([^"'\s]+)"#),
                "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "cu" | "cuh" | "ino"
                | "metal" => {
                    re!(r#"^\s*#\s*include\s+[<"]([^>"]+)[>"]"#)
                }
                "cue" => re!(r#"^\s*import\s+(?:\(\s*)?"([^"]+)""#),
                "ex" | "exs" => re!(r"^\s*(?:alias|import|require|use)\s+([A-Za-z0-9_.]+)"),
                "gradle" | "groovy" | "gvy" => re!(r"^\s*import\s+([A-Za-z0-9_.]+)"),
                "scala" | "sc" | "sbt" => {
                    re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)")
                }
                "lua" | "luau" => re!(r#"require\s*(?:\(|\s)\s*["']([^"']+)["']"#),
                "ml" | "mli" => re!(r"^\s*open\s+([A-Za-z0-9_.]+)"),
                "rb" => re!(r#"^\s*require(?:_relative)?\s+['"]([^'"]+)['"]"#),
                "rs" => rust_use_pattern(),
                _ => return (bindings, imports_found),
            };
            for line in lines {
                if let Some(c) = re.captures(line) {
                    specs.insert(c[1].trim().into());
                }
            }
        }
    }
    (bindings, imports_found)
}

// A PHP include names a file by a string literal, optionally after
// __DIR__ or dirname(__FILE__). The directory form is relative to the
// including file. Any other expression has no static target.
pub(super) fn php_includes(content: &str) -> Vec<String> {
    php_include_sites(content)
        .into_iter()
        .map(|(_, path)| path)
        .collect()
}

fn php_include_sites(content: &str) -> Vec<(usize, String)> {
    if !content.contains("include") && !content.contains("require") {
        return vec![];
    }
    // Strings, comments, heredocs and text outside PHP tags are blank in
    // the mask, at the same offsets: an include keyword there is text.
    let masked = php_code(content);
    // The operand is the whole path: a following `.` would concatenate.
    re!(r#"(?i)\b(?:include|require)(?:_once)?\b[ \t]*\(?[ \t]*((?:__DIR__|dirname[ \t]*\([ \t]*__FILE__[ \t]*\))[ \t]*\.[ \t]*)?(?:'([^'\\\n]+)'|"([^"\\$\n]+)")"#)
        .captures_iter(content)
        .filter_map(|c| {
            // Only a statement position: not a method, a comment or a string.
            let start = c.get(0)?.start();
            if masked.get(start..start + 7) != content.get(start..start + 7) {
                return None;
            }
            // An include is an expression: it may follow `=`, `return`, `(`,
            // `,` or `=>`. Only a member access, a declaration name or a
            // variable sigil makes the keyword something else. Newlines do
            // not end a PHP statement, so `$loader->` on the line before counts.
            let statement = |before: &str| {
                let before = before.trim_end();
                let word = before
                    .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
                    .next()
                    .unwrap_or_default();
                !(before.ends_with("->")
                    || before.ends_with("::")
                    || before.ends_with(['\\', '$'])
                    || ["function", "fn", "const"]
                        .iter()
                        .any(|k| word.eq_ignore_ascii_case(k)))
            };
            if !statement(masked.get(..start)?) {
                return None;
            }
            // What follows the literal, comments blanked: a `.` (after an
            // optional closing parenthesis) continues the path expression.
            let tail = masked.get(c.get(0)?.end()..)?.trim_start();
            let tail = tail.strip_prefix(')').map_or(tail, str::trim_start);
            if tail.starts_with('.') {
                return None;
            }
            let path = c.get(2).or_else(|| c.get(3))?.as_str().trim();
            if path.is_empty() {
                return None;
            }
            if c.get(1).is_some() {
                // `__DIR__ . 'x.php'` without a slash appends to the directory
                // name itself (`app` + `x.php`), a sibling path this scan does
                // not reconstruct: no edge rather than the wrong file.
                let rest = path.strip_prefix('/')?;
                return Some((start, format!("./{rest}")));
            }
            Some((start, path.to_owned()))
        })
        .collect()
}

// Blank every byte that is not PHP code: text outside <?php ... ?>, string
// literals (which may span lines), comments, and heredoc or nowdoc bodies.
// Quotes and newlines stay, so offsets and line starts are preserved.
pub(super) fn php_code(content: &str) -> String {
    let b = content.as_bytes();
    let mut out = b.to_vec();
    let mut blank = |from: usize, to: usize| {
        for byte in &mut out[from..to.min(b.len())] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let (mut i, mut code) = (0, false);
    while i < b.len() {
        let rest = &b[i..];
        if !code {
            let tag = [&b"<?php"[..], b"<?="]
                .into_iter()
                .find(|t| rest.len() >= t.len() && rest[..t.len()].eq_ignore_ascii_case(t))
                .map_or(if rest.starts_with(b"<?") { 2 } else { 0 }, <[u8]>::len);
            if tag > 0 {
                code = true;
                i += tag;
            } else {
                blank(i, i + 1);
                i += 1;
            }
            continue;
        }
        match rest {
            [b'?', b'>', ..] => {
                code = false;
                i += 2;
            }
            [q @ (b'\'' | b'"' | b'`'), ..] => {
                let mut j = i + 1;
                while j < b.len() && b[j] != *q {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                blank(i + 1, j);
                i = j + 1;
            }
            [b'/', b'*', ..] => {
                let end = content[i + 2..]
                    .find("*/")
                    .map_or(b.len(), |e| i + 2 + e + 2);
                blank(i, end);
                i = end;
            }
            [b'/', b'/', ..] | [b'#', ..] if !rest.starts_with(b"#[") => {
                let line = content[i..].find('\n').map_or(b.len(), |e| i + e);
                let end = content[i..line].find("?>").map_or(line, |e| i + e);
                blank(i, end);
                i = end;
            }
            [b'<', b'<', b'<', ..] => {
                let header = &content[i + 3..];
                let label = header
                    .trim_start_matches([' ', '\t'])
                    .trim_start_matches(['\'', '"']);
                let label: String = label
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                let body = content[i..].find('\n').map_or(b.len(), |e| i + e + 1);
                if label.is_empty() {
                    i += 3;
                    continue;
                }
                // The body ends at a line whose first token is the label.
                let mut end = b.len();
                let mut at = body;
                while at < b.len() {
                    let line_end = content[at..].find('\n').map_or(b.len(), |e| at + e);
                    let line = content[at..line_end].trim_start();
                    if line.strip_prefix(label.as_str()).is_some_and(|after| {
                        !after.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    }) {
                        end = at + (content[at..line_end].len() - line.len()) + label.len();
                        break;
                    }
                    at = line_end + 1;
                }
                blank(body, end);
                i = end;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

// PHP's namespace scanner expands groups into individual specs. Strip
// the marker and local alias only for identity, keeping the spec as evidence.
pub(super) fn php_function_path(spec: &str) -> Option<&str> {
    let mut parts = spec.split_whitespace();
    if !parts.next()?.eq_ignore_ascii_case("function") {
        return None;
    }
    let path = parts.next()?.trim_start_matches('\\');
    (!path.is_empty()).then_some(path)
}

/// Each Kotlin import directive as its path, star imports keeping their
/// `.*`, and its `as` alias.
pub(super) fn kotlin_imports(content: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    re!(r"(?m)^\s*import\s+([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*(?:\.\*)?)(?:\s+as\s+([A-Za-z_][A-Za-z0-9_]*))?")
        .captures_iter(content)
        .map(|c| (c.get(1).unwrap().as_str(), c.get(2).map(|a| a.as_str())))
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
        let named_type =
            ext == "cs" && (spec.split_whitespace().next() == Some("static") || spec.contains('='));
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
                        "../../../../internal/sem/testdata/vue-resolution/jsconfig.json"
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
                include_str!("../../../../internal/sem/testdata/vue-resolution/src/Pane.vue"),
            ),
            (
                "src/Options.vue",
                "Popup",
                include_str!("../../../../internal/sem/testdata/vue-resolution/src/Options.vue"),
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
