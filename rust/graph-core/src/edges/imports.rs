use super::*;
use std::collections::BTreeSet;

pub type Bindings<'a> = HashMap<String, Binding<'a>>;
#[derive(Default)]
pub struct Binding<'a> {
    pub(super) raw: Vec<String>,
    pub(super) js_member: Option<String>,
    pub(super) js_authored_member: Option<String>,
    // A named re-export forwards this binding. Its private declarations
    // cannot supply the final member name, even when the spelling is unchanged.
    js_forwarders: Vec<&'a str>,
    pub(super) js_non_default: bool,
    pub(super) js_client: bool,
    pub(super) python_modules: Vec<String>,
    // Preserve renamed members for parse recovery, when the AST cannot
    // provide lexical import contexts. An empty member is a module object.
    pub(super) python_aliases: Vec<(String, String)>,
    pub(super) resolved: HashSet<&'a str>,
    pub(super) missing_alias: bool,
}

impl Binding<'_> {
    pub fn python(module: &str, name: &str) -> Self {
        let spec = if module.trim_matches('.').is_empty() {
            format!("{module}{name}")
        } else {
            module.to_owned()
        };
        Self {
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
        // Do not expand a known JS/TS target to every matching suffix.
        if self.missing_alias || (!self.resolved.is_empty() && js_importer(path)) {
            return false;
        }
        let base = stem(target);
        self.raw.iter().any(|s| {
            if path.ends_with(".py") && s.starts_with('.') {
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
            if !s.starts_with('.') && matches!(extension(s), "js" | "ts" | "jsx" | "tsx") {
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
            base.ends_with(stem(spec.strip_prefix("src/").unwrap_or(spec)))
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

fn python<'a>(
    f: &File,
    content: &str,
    specs: &mut BTreeSet<String>,
    modules: &modules::Modules<'a>,
    bindings: &mut Bindings<'a>,
) {
    let mut bind = |local: &str, spec: &str, target: Option<&str>, member: &str| {
        if local.is_empty() {
            return;
        }
        let entry = bindings.entry(local.into()).or_default();
        entry.raw.push(spec.to_owned());
        if modules.full() && member != local {
            entry
                .python_aliases
                .push((spec.to_owned(), member.to_owned()));
        }
        if let Some((i, ..)) = modules.resolve(&f.path, spec) {
            entry.resolved.insert(modules.path(i));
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
    let mut importlib = HashSet::from(["importlib".to_owned()]);
    let mut functions = HashSet::from(["__import__".to_owned()]);
    for c in re!(r"(?m)^\s*import\s+([^\n#]+)").captures_iter(content) {
        for (i, item) in c[1].split(',').enumerate() {
            let item = item.trim();
            let Some(name) = re!(r"^[A-Za-z0-9_.]+").find(item).map(|s| s.as_str()) else {
                continue;
            };
            if i == 0 && !name.trim_matches('.').is_empty() {
                specs.insert(name.to_owned());
            }
            let alias = item[name.len()..].trim().strip_prefix("as ").and_then(|s| {
                re!(r"^[A-Za-z_]\w*")
                    .find(s.trim_start())
                    .map(|m| m.as_str())
            });
            let first = name.split('.').next().unwrap();
            let local = alias.unwrap_or(first);
            if name == "importlib" {
                importlib.insert(local.to_owned());
            }
            bind(
                local,
                name,
                Some(if alias.is_some() { name } else { first }),
                "",
            );
        }
    }
    let joined = re!(r"\\\r?\n").replace_all(content, " ");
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
        let relative = module.trim_matches('.').is_empty();
        if !relative {
            specs.insert(module.into());
        }
        for item in items
            .lines()
            .flat_map(|line| line.split('#').next().unwrap().split(','))
        {
            let (name, local) = names(item);
            if name.is_empty() || name == "*" {
                continue;
            }
            if module == "importlib" && name == "import_module" {
                functions.insert(local.to_owned());
            }
            let child = if relative {
                format!("{module}{name}")
            } else {
                format!("{module}.{name}")
            };
            if relative || !module.contains('.') {
                specs.insert(child.clone());
            }
            let submodule = modules
                .python_module_exists(&child)
                .then_some(child.as_str());
            bind(
                local,
                if relative { &child } else { module },
                submodule,
                name,
            );
        }
    }
    let constants = std::cell::OnceCell::new();
    for c in re!(r"(?m)\b([a-zA-Z_]\w*)\s*(\.\s*import_module)?\s*\(\s*([^,\n)]+)")
        .captures_iter(content)
    {
        if !(if c.get(2).is_some() {
            importlib.contains(&c[1])
        } else {
            functions.contains(&c[1])
        }) {
            continue;
        }
        if let Some(lit) = re!(r#"^["']([^"']+)["']"#).captures(&c[3]) {
            specs.insert(lit[1].trim().to_owned());
        }
        if let Some(spec) =
            routes::expression(&c[3], constants.get_or_init(|| routes::constants(content)))
        {
            if !spec.trim().is_empty() {
                specs.insert(spec.trim().to_owned());
            }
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
) -> usize {
    for _ in 0..8 {
        let current = member.as_deref().unwrap_or(local);
        let Some((next, original)) = modules.named_export(target, current) else {
            if let Some(origin) = modules.local_export(target, current) {
                *member = Some(origin.to_owned());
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
    }
    target
}

pub fn scan<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
) -> Bindings<'a> {
    scan_with_options(f, content, modules, emit, true)
}

pub(super) fn template_bindings<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
) -> Bindings<'a> {
    scan_with_options(f, content, modules, &mut |_| {}, false)
}

fn scan_with_options<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
    include_options: bool,
) -> Bindings<'a> {
    let mut specs = BTreeSet::<String>::new();
    let mut bindings = Bindings::new();
    let mut bind_member = |local: &str, spec: &str, member: Option<&str>, non_default: bool| {
        let local = local.trim();
        let spec = spec.trim();
        if !local.is_empty() && !spec.is_empty() {
            let binding = bindings.entry(local.into()).or_default();
            binding.raw.push(spec.into());
            binding.js_member = member.map(str::to_owned);
            binding.js_authored_member = binding.js_member.clone();
            binding.js_non_default |= non_default;
            if let Some((i, ..)) = modules.resolve(&f.path, spec) {
                let target = if js(&f.language) {
                    follow_js_member(
                        modules,
                        i,
                        local,
                        &mut binding.js_member,
                        &mut binding.resolved,
                        &mut binding.js_forwarders,
                    )
                } else {
                    i
                };

                modules.follow(
                    target,
                    binding.js_member.as_deref().unwrap_or(local),
                    0,
                    &mut binding.resolved,
                );
                if js(&f.language) && routes::js::http_verb(local) {
                    let member = binding.js_member.as_deref().unwrap_or(local);
                    binding.js_client = binding.resolved.iter().any(|path| {
                        !binding.js_forwarders.contains(path)
                            && modules
                                .js_source(path)
                                .is_some_and(|source| routes::js::client_wrapper(member, source))
                    });
                }
            } else if js_importer(&f.path)
                && !spec.starts_with('.')
                && modules
                    .js_maps
                    .ts_targets(spec)
                    .is_some_and(|(pattern, _, _)| pattern != "*")
            {
                binding.missing_alias = true;
            }
        }
    };
    let mut import_lines = HashMap::new();
    if js(&f.language) {
        // Keep the existing JS/TS/Vue contract: only line-leading plain
        // default or named imports bind here, and the line scanner below
        // still owns their file-level import edges. Svelte and Astro also
        // support mixed imports and multiple statements on one line.
        let component = matches!(f.language.as_str(), "Svelte" | "Astro");
        let mut line = 1;
        let mut offset = 0;
        // A type modifier must precede a binding. In "import type from"
        // the identifier itself is the default binding.
        let imports = re!(r#"(?mx)
            (?:(?P<after>;)[\x20\t]*|^\s*)(?P<keyword>import)\s+
            (?:
                (?:type\s+)?
                (?:
                    (?P<default>[A-Za-z_$][A-Za-z0-9_$]*)\s+
                  |
                    (?:(?P<mixed>[A-Za-z_$][A-Za-z0-9_$]*)\s*,\s*)?
                    (?:\{(?P<named>[^}]+)\}|\*\s+as\s+[\w$]+)\s*
                )
                from\s+
            )?
            ['"](?P<module>[^'"]+)['"]
        "#);
        for c in imports.captures_iter(content) {
            let module = c.name("module").unwrap().as_str();
            let mixed = c.name("mixed");
            let default = c.name("default").or(mixed);
            let named = c.name("named");
            if component {
                let start = c.name("keyword").unwrap().start();
                line += content[offset..start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count();
                offset = start;
                import_lines.entry(module).or_insert(line);
                specs.insert(module.to_owned());
            } else if c.name("after").is_some() || mixed.is_some() {
                continue;
            }
            if let Some(default) = default {
                bind_member(default.as_str(), module, Some("default"), false);
            }
            if let Some(named) = named {
                specs.insert(module.to_owned());
                for item in named.as_str().split(',') {
                    let (member, local) = names(item);
                    bind_member(
                        local,
                        module,
                        (local != member).then_some(member),
                        member != "default",
                    );
                }
            }
        }
    }
    let mut bind = |local: &str, spec: &str| bind_member(local, spec, None, false);
    let ext = extension(&f.path).to_ascii_lowercase();
    if ext == "rs" {
        modules::rust_bindings(content, &mut bind);
    }
    let lines = content.lines().take_while(|line| line.len() < 65536);
    match ext.as_str() {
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
        "js" | "ts" | "jsx" | "tsx" | "vue" | "svelte" | "astro" => {
            for line in lines.filter(|line| line.contains("import") || line.contains("require")) {
                if let Some(c)=re!(r#"^\s*import\s+.*?\s+from\s+['"]([^'"]+)['"]|^\s*import\s+['"]([^'"]+)['"]|(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)"#).captures(line){
                    for m in c.iter().skip(1).flatten(){specs.insert(m.as_str().trim().to_owned());}
                }
            }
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
            // Dynamic imports may use multiline strings, constants, templates
            // and concatenation. Ignore methods named "import" or "require".
            let values = std::cell::OnceCell::new();
            for call in re!(r"\b(?:require|import)\s*\(").find_iter(content) {
                if content[..call.start()].ends_with(['.', '$']) {
                    continue;
                }
                let rest = &content[call.end()..];
                let rest = re!(r"^(?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))+")
                    .find(rest)
                    .map_or(rest, |hint| &rest[hint.end()..]);
                let Some(end) = routes::delimiter(rest, ')') else {
                    continue;
                };
                let arg = &rest[..end];
                if routes::delimiter(arg, ',').is_some() {
                    continue;
                }
                if let Some(value) =
                    routes::expression(arg, values.get_or_init(|| routes::constants(content)))
                {
                    if !value.trim().is_empty() {
                        specs.insert(value.trim().to_owned());
                        // Nonliteral CommonJS expressions need a name binding
                        // in addition to the file-level IMPORTS record.
                        if modules.full() && !arg.trim().starts_with(['\'', '"']) {
                            let prefix = &content[..call.start()];
                            let line = prefix.rsplit([';', '\n']).next().unwrap();
                            if let Some(c) = re!(r"\b(?:const|let|var)\s+(?:\{([^}]+)\}|([A-Za-z_$][\w$]*))\s*=\s*(?:await\s+)?$").captures(line) {
                                for item in c.get(1).or_else(|| c.get(2)).unwrap().as_str().split(',') {
                                    let (member, local) = names(item);
                                    bind_member(local, value.trim(), None, c.get(1).is_some() && member != "default");
                                }
                            }
                        }
                    }
                }
            }
            for re in [
                re!(
                    r#"(?m)^\s*import\s+\*\s+as\s+(?P<namespace>[A-Za-z_$][A-Za-z0-9_$]*)\s+from\s+['"]([^'"]+)['"]"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+\{(?P<members>[^}]+)\}\s*=\s*require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
            ] {
                for c in re.captures_iter(content) {
                    for item in c[1].split(',') {
                        let (member, local) = names(item);
                        bind_member(
                            local,
                            &c[2],
                            None,
                            c.name("namespace").is_some()
                                || c.name("members").is_some() && member != "default",
                        );
                    }
                }
            }
        }
        "py" => python(f, content, &mut specs, modules, &mut bindings),
        _ if f.language == "Python" => {
            python(f, content, &mut BTreeSet::new(), modules, &mut bindings)
        }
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
            let imported = re!(
                r"(?m)^\s*import\s+([A-Za-z_][A-Za-z0-9_.]*(?:\.\*)?)(?:\s+as\s+([A-Za-z_][A-Za-z0-9_]*))?"
            );
            for c in imported.captures_iter(content) {
                let module = &c[1];
                if module.ends_with(".*") {
                    continue;
                }
                let local = c.get(2).map_or_else(
                    || module.rsplit('.').next().unwrap(),
                    |alias| alias.as_str(),
                );
                bind(local, module);
            }
        }
        ext => {
            let re = match ext {
                "sh" | "bash" | "zsh" => re!(r#"^\s*(?:source|\.)\s+["']?([^"'\s]+)"#),
                "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" => {
                    re!(r#"^\s*#\s*include\s+[<"]([^>"]+)[>"]"#)
                }
                "cs" => re!(r"^\s*using\s+([A-Za-z0-9_.]+)\s*;"),
                "cue" => re!(r#"^\s*import\s+(?:\(\s*)?"([^"]+)""#),
                "ex" | "exs" => re!(r"^\s*(?:alias|import|require|use)\s+([A-Za-z0-9_.]+)"),
                "gradle" | "groovy" | "gvy" => re!(r"^\s*import\s+([A-Za-z0-9_.]+)"),
                "java" | "scala" | "sc" | "sbt" => {
                    re!(r"^\s*import\s+(?:static\s+)?([A-Za-z0-9_.*]+)")
                }
                "lua" => re!(r#"require\s*(?:\(|\s)\s*["']([^"']+)["']"#),
                "ml" | "mli" => re!(r"^\s*open\s+([A-Za-z0-9_.]+)"),
                "php" => {
                    re!(r#"^\s*(?:use|include|require|include_once|require_once)\s+['"]?([^'";]+)"#)
                }
                "proto" => re!(r#"^\s*import\s+"([^"]+)""#),
                "rb" => re!(r#"^\s*require(?:_relative)?\s+['"]([^'"]+)['"]"#),
                "rs" => re!(r"^\s*use\s+([^;]+);"),
                "swift" => re!(r"^\s*import\s+([A-Za-z0-9_]+)"),
                _ => return bindings,
            };
            for line in lines {
                if let Some(c) = re.captures(line) {
                    specs.insert(c[1].trim().into());
                }
            }
        }
    }
    for spec in specs.into_iter().chain(f.script_sources.iter().cloned()) {
        let mut r = Relation {
            from_id: f.id.clone(),
            kind: "IMPORTS".into(),
            ..Default::default()
        };
        if let Some((i, confidence, reason)) = modules.resolve(&f.path, &spec) {
            r.to_id = modules.id(i).to_owned();
            r.confidence = confidence;
            r.reason = reason.into();
            r.relation_scope = "module".into();
            r.resolution = "import_resolved".into();
            r.target_kind = "file".into();
        } else {
            r.to_id = format!("external:import:{spec}");
            r.confidence = 0.8;
            r.reason = "import declaration matched by language-specific scanner".into();
            r.relation_scope = "external".into();
            r.resolution = "name_only".into();
            r.target_kind = "external".into();
            if (js(&f.language) && (spec.starts_with("./") || spec.starts_with("../")))
                || (ext == "py" && spec.starts_with('.'))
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
            "PHP namespace import resolved through composer PSR-4 autoload" => {
                "composer_psr4_import"
            }
            reason if reason.starts_with("PHP namespace import") => "php_namespace_import",
            _ => "import_statement",
        };
        let line = import_lines.get(spec.as_str()).copied().unwrap_or(0);
        r.evidence
            .push(Evidence::new(kind, &f.path, line, line, &spec));
        emit(r);
    }
    bindings
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn mixed_imports_preserve_the_existing_js_contract() {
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
            let bindings = if component {
                bindings
            } else {
                assert!(bindings.is_empty(), "mixed binding drift for {language}");
                scan(
                    &file,
                    "import Panel from './lib'\nimport {run as execute} from './lib'",
                    &modules,
                    &mut |_| {},
                )
            };
            for (local, member) in [("Panel", "default"), ("execute", "run")] {
                assert!(bindings[local].resolved.contains("lib.ts"));
                assert_eq!(bindings[local].js_member.as_deref(), Some(member));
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
        let file = File {
            path: "loader.py".into(),
            language: "Python".into(),
            ..Default::default()
        };
        let inv = Inventory::default();
        let modules = modules::Modules::new(&inv);
        let mut imports = Vec::new();
        scan(
            &file,
            r#"
PREFIX = "acme"
MODULE = Fr"{PREFIX}.handlers"
__import__(MODULE)
__import__(f"{PREFIX}.tasks")
__import__(rf"{unknown}.other")
__import__(f"{PREFIX!r}.unknown")
"#,
            &modules,
            &mut |r| imports.push(r.to_id),
        );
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
