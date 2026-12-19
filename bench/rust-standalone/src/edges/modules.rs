use super::*;
use serde_json::Value;

pub struct Modules<'a> {
    local: structure::Index,
    inv: &'a Inventory,
    go: HashMap<String, usize>,
    javascript: HashMap<&'a str, usize>,
    packages: Vec<Package>,
    exports: HashMap<usize, HashMap<String, Vec<usize>>>,
}

struct Package {
    root: String,
    name: String,
    exports: Value,
}
fn target(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) => Some(s.trim()).filter(|s| !s.is_empty()),
        Value::Array(values) => values.iter().find_map(target),
        Value::Object(m) => ["import", "module", "browser", "default", "types", "require"]
            .iter()
            .filter_map(|&k| m.get(k))
            .chain(m.values())
            .find_map(target),
        _ => None,
    }
}

fn lookup_export(exports: &Value, key: &str) -> Option<String> {
    if let Some(map) = exports
        .as_object()
        .filter(|m| m.keys().any(|k| k.starts_with('.')))
    {
        if let Some(v) = map.get(key).and_then(target) {
            return Some(v.to_owned());
        }
        for (pat, value) in map {
            if let Some((prefix, suffix)) = pat.split_once('*') {
                if let Some(capture) = key
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_suffix(suffix))
                {
                    return target(value).map(|s| s.replace('*', capture));
                }
            }
        }
        None
    } else if key == "." {
        target(exports).map(str::to_owned)
    } else {
        None
    }
}

pub fn clean(root: &str, module: &str) -> String {
    let mut parts = Vec::new();
    for piece in root.split('/').chain(module.split('/')) {
        match piece {
            "" | "." => {}
            ".." if parts.last().is_some_and(|s| *s != "..") => {
                parts.pop();
            }
            _ => parts.push(piece),
        }
    }
    parts.join("/")
}
fn go_module(content: &[u8]) -> Option<&str> {
    std::str::from_utf8(content).ok()?.lines().find_map(|s| {
        s.trim()
            .strip_prefix("module ")
            .map(|s| s.trim().trim_matches('"'))
    })
}

impl<'a> Modules<'a> {
    pub fn new(inv: &'a Inventory) -> Self {
        let mut this = Self {
            local: Default::default(),
            inv,
            go: HashMap::new(),
            javascript: HashMap::new(),
            packages: Vec::new(),
            exports: HashMap::new(),
        };
        let module = inv.manifests.get("go.mod").and_then(|s| go_module(s));
        for (i, f) in inv.files.iter().enumerate() {
            this.local.push_file(&f.path, i);
            let dir = directory(&f.path);
            if f.path.ends_with(".go") {
                if let Some(module) = module {
                    let key = if dir.is_empty() {
                        module.to_owned()
                    } else {
                        format!("{module}/{dir}")
                    };
                    let old = this.go.entry(key).or_insert(i);
                    if inv.files[*old].path.ends_with("_test.go") && !f.path.ends_with("_test.go") {
                        *old = i;
                    }
                }
            }
            if js(&f.language) {
                let key = stem(&f.path);
                this.javascript.entry(key).or_insert(i);
                if let Some(root) = key.strip_suffix("/index") {
                    this.javascript.entry(root).or_insert(i);
                }
            }
            if f.path == "package.json" || f.path.ends_with("/package.json") {
                if let Ok(mut v) = serde_json::from_slice::<Value>(&f.content) {
                    if let Some(name) = v
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        this.packages.push(Package {
                            root: dir.to_owned(),
                            name: name.to_owned(),
                            exports: v["exports"].take(),
                        });
                    }
                }
            }
        }
        this.packages
            .sort_by(|a, b| (&a.name, &a.root).cmp(&(&b.name, &b.root)));
        for (i, file) in inv
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| js(&f.language))
        {
            let source = String::from_utf8_lossy(&file.content);
            if !source.contains("export") {
                continue;
            }
            for cap in
                re!(r#"(?m)^\s*export\s+(?:type\s+)?(?:\{([^}]+)\}|\*)\s+from\s+['"]([^'"]+)['"]"#)
                    .captures_iter(&source)
            {
                let Some((to, ..)) = this.resolve(&file.path, &cap[2]) else {
                    continue;
                };
                let entries = this.exports.entry(i).or_default();
                if let Some(names) = cap.get(1) {
                    let names = re!(r"//[^\n]*").replace_all(names.as_str(), "");
                    for item in names.split(',') {
                        let (original, local) = imports::names(item);
                        for name in [original, local] {
                            if !name.is_empty() {
                                entries.entry(name.to_owned()).or_default().push(to);
                            }
                        }
                    }
                } else {
                    entries.entry("*".to_owned()).or_default().push(to);
                }
            }
        }
        this
    }

    fn javascript_target(&self, pkg: &Package, module: &str) -> Option<usize> {
        let module = module.trim().strip_prefix("./").unwrap_or(module);
        let module = if matches!(extension(module), "js" | "jsx" | "ts" | "tsx") {
            stem(module)
        } else {
            module
        };
        self.javascript
            .get(clean(&pkg.root, module).as_str())
            .or_else(|| {
                if pkg.root.is_empty() {
                    None
                } else {
                    self.javascript
                        .get(clean(&pkg.root, &format!("src/{module}")).as_str())
                }
            })
            .copied()
    }

    pub fn resolve(&self, path: &str, spec: &str) -> Option<(usize, f64, &'static str)> {
        if let Some(i) = self.local.import(path, spec) {
            return Some((i, 0.95, "relative import resolved to local file"));
        }
        let different = |&i: &usize| self.inv.files[i].path != path;
        match extension(path) {
            "go" => self
                .go
                .get(spec.trim())
                .copied()
                .filter(different)
                .map(|i| (i, 0.93, "Go module import resolved through go.mod")),
            "js" | "jsx" | "ts" | "tsx" if !spec.starts_with('.') => {
                for pkg in &self.packages {
                    let Some(rest) = spec.strip_prefix(&pkg.name) else {
                        continue;
                    };
                    if !rest.is_empty() && !rest.starts_with('/') {
                        continue;
                    }
                    let key = format!(".{rest}");
                    let root = pkg.root.is_empty();
                    if let Some(i) = lookup_export(&pkg.exports, &key)
                        .and_then(|v| self.javascript_target(pkg, &v))
                        .filter(different)
                    {
                        return Some(if root {
                            (
                                i,
                                0.92,
                                "JS/TS package export resolved through package.json exports",
                            )
                        } else {
                            (i,0.91,"JS/TS workspace package export resolved through nested package.json")
                        });
                    }
                    if let Some(i) = self
                        .javascript_target(pkg, if rest.is_empty() { "index" } else { &rest[1..] })
                        .filter(different)
                    {
                        return Some(if root {
                            (
                                i,
                                0.9,
                                "JS/TS package self-import resolved through package.json",
                            )
                        } else {
                            (i,0.89,"JS/TS workspace package import resolved through nested package.json")
                        });
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub fn path(&self, i: usize) -> &'a str {
        &self.inv.files[i].path
    }
    pub fn id(&self, i: usize) -> &'a str {
        &self.inv.files[i].id
    }
    pub fn follow(&self, i: usize, name: &str, depth: usize, seen: &mut HashSet<&'a str>) {
        if depth > 8 || !seen.insert(self.path(i)) {
            return;
        }
        let Some(exports) = self.exports.get(&i) else {
            return;
        };
        if let Some(list) = exports.get(name) {
            for &j in list {
                self.follow(j, name, depth + 1, seen);
            }
        }
        if name != "*" {
            if let Some(list) = exports.get("*") {
                for &j in list {
                    self.follow(j, "*", 1, seen);
                }
            }
        }
    }
}
