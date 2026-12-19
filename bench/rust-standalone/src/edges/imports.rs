use super::*;
use std::collections::BTreeSet;

pub type Bindings<'a> = HashMap<String, Binding<'a>>;
#[derive(Default)]
pub struct Binding<'a> {
    pub(super) raw: Vec<String>,
    resolved: HashSet<&'a str>,
}

impl Binding<'_> {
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
        let base = stem(target);
        self.raw.iter().any(|s| {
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

fn python(content: &str, specs: &mut BTreeSet<String>, bind: &mut impl FnMut(&str, &str)) {
    for c in
        re!(r"(?m)^\s*import\s+([A-Za-z0-9_.]+)(?:\s+as\s+([A-Za-z0-9_]+))?").captures_iter(content)
    {
        specs.insert(c[1].to_owned());
        bind(c.get(2).map_or(&c[1], |m| m.as_str()), &c[1]);
    }
    let joined = re!(r"\\\r?\n").replace_all(content, " ");
    for c in re!(r"(?m)^\s*from\s+([A-Za-z0-9_.]+)\s+import\s+(?:\(([^)]*)\)|([^\n#]+))")
        .captures_iter(&joined)
    {
        let module = &c[1];
        let relative = module.trim_matches('.').is_empty();
        if !relative {
            specs.insert(module.into());
        }
        for item in c.get(2).or_else(|| c.get(3)).unwrap().as_str().split(',') {
            let (name, local) = names(item);
            if name.is_empty() || name == "*" {
                continue;
            }
            if relative {
                let target = format!("{module}{name}");
                specs.insert(target.clone());
                bind(local, &target);
            } else {
                if !module.contains('.') {
                    specs.insert(format!("{module}.{name}"));
                }
                bind(local, module);
            }
        }
    }
    for c in re!(r#"\b(?:importlib\s*\.\s*import_module|__import__)\s*\(\s*["']([^"']+)["']"#)
        .captures_iter(content)
    {
        specs.insert(c[1].trim().into());
    }
}

pub fn scan<'a>(
    f: &File,
    content: &str,
    modules: &modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
) -> Bindings<'a> {
    let mut specs = BTreeSet::<String>::new();
    let mut bindings = Bindings::new();
    let mut bind = |local: &str, spec: &str| {
        let local = local.trim();
        let spec = spec.trim();
        if !local.is_empty() && !spec.is_empty() {
            let binding = bindings.entry(local.into()).or_default();
            binding.raw.push(spec.into());
            if let Some((i, ..)) = modules.resolve(&f.path, spec) {
                modules.follow(i, local, 0, &mut binding.resolved);
            }
        }
    };
    let ext = extension(&f.path).to_ascii_lowercase();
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
        "js" | "ts" | "jsx" | "tsx" => {
            for line in lines.filter(|line| line.contains("import") || line.contains("require")) {
                if let Some(c)=re!(r#"^\s*import\s+.*?\s+from\s+['"]([^'"]+)['"]|^\s*import\s+['"]([^'"]+)['"]|(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)"#).captures(line){
                    for m in c.iter().skip(1).flatten(){specs.insert(m.as_str().trim().to_owned());}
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
                    }
                }
            }
            for re in [
                re!(r#"(?m)^\s*import\s+(?:type\s+)?\{([^}]+)\}\s+from\s+['"]([^'"]+)['"]"#),
                re!(
                    r#"(?m)^\s*import\s+(?:type\s+|\*\s+as\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s+from\s+['"]([^'"]+)['"]"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+\{([^}]+)\}\s*=\s*require\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
                re!(
                    r#"\b(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)"#
                ),
            ] {
                for c in re.captures_iter(content) {
                    for item in c[1].split(',') {
                        bind(names(item).1, &c[2]);
                    }
                }
            }
        }
        "py" => python(content, &mut specs, &mut bind),
        _ if f.language == "Python" => python(content, &mut BTreeSet::new(), &mut bind),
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
                "java" | "kt" | "kts" | "scala" | "sc" | "sbt" => {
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
    for spec in specs {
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
        emit(r);
    }
    bindings
}
