// Rails uses the controller index below. Laravel resolves PHP names in its own module.
use super::*;

struct RailsControllers<'a> {
    methods: HashMap<(&'a str, &'a str), &'a Symbol>,
    rows: Vec<Relation>,
    source: &'a str,
}

impl<'a> RailsControllers<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let mut methods = HashMap::new();
        for f in &inv.files {
            let owners = f
                .symbols
                .iter()
                .map(|s| (s.id.as_str(), s.name.as_str()))
                .collect::<HashMap<_, _>>();
            for s in &f.symbols {
                if s.kind == "method" && !s.container_id.is_empty() {
                    if let Some(&owner) = owners.get(s.container_id.as_str()) {
                        methods.insert((owner, s.name.as_str()), s);
                    }
                }
            }
        }
        Self {
            methods,
            source: "",
            rows: vec![],
        }
    }

    fn register(&mut self, route: String, owner: &str, action: &str, kind: &str) {
        let class = camelize(owner);
        let detail = format!("{route} -> {}#{action}", owner.trim_matches('/'));
        let owner = class.as_str();
        let short = owner.rsplit(['.', '\\']).next().unwrap_or(owner);
        let Some(handler) = self
            .methods
            .get(&(owner, action))
            .or_else(|| self.methods.get(&(short, action)))
        else {
            return;
        };
        self.rows.push(Relation {
            from_id: handler.id.clone(),
            to_id: format!("external:route:{route}"),
            kind: "HANDLES_ROUTE".into(),
            confidence: 0.82,
            reason: "Rails route declaration resolved to controller action".into(),
            relation_scope: "external".into(),
            resolution: "exact".into(),
            target_kind: "route".into(),
            evidence: vec![Evidence::new(kind, self.source, 0, 0, &detail)],
            ..Default::default()
        });
    }
}

#[path = "../../lang/php/routes.rs"]
mod laravel;
pub(crate) use laravel::laravel;

fn camelize(path: &str) -> String {
    let mut class = path
        .trim_matches('/')
        .split('/')
        .map(|part| {
            let mut result = String::new();
            for word in part.split(['_', '-']).filter(|s| !s.is_empty()) {
                let mut chars = word.chars();
                result.extend(chars.next().into_iter().flat_map(char::to_uppercase));
                result.push_str(chars.as_str());
            }
            result
        })
        .collect::<Vec<_>>()
        .join(".");
    class.push_str("Controller");
    class
}

fn resources(
    routes: &mut RailsControllers,
    prefix: &str,
    controller: &str,
    name: &str,
    options: &str,
    suffix: &str,
) {
    let mut only = HashSet::new();
    let mut except = HashSet::new();
    for c in re!(r"(?i)\b(only|except):\s*(?:(?:%i)?\[([^\]]*)\]|:([A-Za-z_][A-Za-z0-9_]*))")
        .captures_iter(options)
    {
        let set = if c[1].eq_ignore_ascii_case("only") {
            &mut only
        } else {
            &mut except
        };
        set.extend(
            c.get(2)
                .or_else(|| c.get(3))
                .map_or("", |m| m.as_str())
                .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                .filter(|action| !action.is_empty()),
        );
    }
    let modifier = if !only.is_empty() {
        "_only"
    } else if !except.is_empty() {
        "_except"
    } else {
        ""
    };
    let suffix = if options.trim_end().ends_with("do") {
        "_nested_parent"
    } else {
        suffix
    };
    let kind = format!("rails_resources{modifier}{suffix}");
    let base = join(prefix, name);
    for (action, suffix) in [
        ("index", ""),
        ("create", ""),
        ("new", "/new"),
        ("show", "/:id"),
        ("edit", "/:id/edit"),
        ("update", "/:id"),
        ("destroy", "/:id"),
    ] {
        if if only.is_empty() {
            !except.contains(action)
        } else {
            only.contains(action)
        } {
            routes.register(format!("{base}{suffix}"), controller, action, &kind);
        }
    }
}

pub(crate) fn rails(inv: &Inventory) -> Vec<Relation> {
    let mut files = inv
        .files
        .iter()
        .filter(|f| f.path.ends_with(".rb"))
        .peekable();
    if files.peek().is_none() {
        return vec![];
    }
    let mut routes = RailsControllers::new(inv);
    for f in files {
        let source = String::from_utf8_lossy(&f.content);
        if !f.path.ends_with("config/routes.rb") && !source.contains(".routes.draw") {
            continue;
        }
        routes.source = &f.path;
        let mut scopes = vec![(String::new(), String::new(), "")];
        for line in source.lines().map(str::trim) {
            if line == "end" {
                if scopes.len() > 1 {
                    scopes.pop();
                }
                continue;
            }
            let Some((prefix, namespace, suffix)) = scopes.last() else {
                break;
            };
            if let Some(c) =
                re!(r#"^(?:scope\s+["']([^"']+)["']|namespace\s+:([A-Za-z_][A-Za-z0-9_]*))\s+do\b"#)
                    .captures(line)
            {
                let name = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str());
                let next = if c.get(2).is_some() {
                    join(namespace, name)
                } else {
                    namespace.clone()
                };
                scopes.push((
                    join(prefix, name),
                    next,
                    if c.get(2).is_some() {
                        "_namespace"
                    } else {
                        "_scope"
                    },
                ));
                continue;
            }
            if let Some(c) = re!(r"^resources\s+:([A-Za-z_][A-Za-z0-9_]*)\b(.*)$").captures(line) {
                let name = &c[1];
                resources(
                    &mut routes,
                    prefix,
                    &join(namespace, name),
                    name,
                    &c[2],
                    suffix,
                );
                if line.ends_with(" do") {
                    let singular =
                        if let Some(s) = name.strip_suffix("ies").filter(|s| !s.is_empty()) {
                            format!("{s}y")
                        } else {
                            name.strip_suffix('s').unwrap_or(name).into()
                        };
                    scopes.push((
                        join(prefix, &format!("{name}/:{singular}_id")),
                        namespace.clone(),
                        "_nested_resources",
                    ));
                }
                continue;
            }
            for c in re!(r#"(?i)\b(?:get|post|put|patch|delete|match)\s+["']([^"']+)["']\s*(?:,\s*to:|=>)\s*["']([A-Za-z0-9_/]+)#([A-Za-z_][A-Za-z0-9_]*)["']"#).captures_iter(line) {
                let kind=if c[0].contains("=>"){"rails_route_hash_rocket"}else{"rails_route_to"};
                routes.register(join(prefix,&c[1]),&join(namespace,&c[2]),&c[3],&format!("{kind}{suffix}"));
            }
        }
    }
    ordered(routes.rows)
}

fn spring(src: &str, offsets: &[usize], s: &Symbol) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    if offsets.is_empty() || s.start_line == 0 {
        return paths;
    }
    let line =
        |idx: usize| src[offsets[idx]..offsets.get(idx + 1).copied().unwrap_or(src.len())].trim();
    let idx = (s.start_line - 1).min(offsets.len() - 1);
    let mut scan = |start: usize, end: usize| {
        if !re!(r"(?i)@(?:Request|Get|Post|Put|Delete|Patch)Mapping").is_match(line(start)) {
            return;
        }
        let mut depth = 0i64;
        for i in start..end {
            let item = line(i);
            if item.is_empty() {
                continue;
            }
            if i > start && item.starts_with('@') && depth <= 0 {
                break;
            }
            for c in re!(r#"["'](/[A-Za-z0-9_\-/{}\[\]:.]*)["']"#).captures_iter(item) {
                paths.insert(normalize(&c[1]));
            }
            depth += item.matches('(').count() as i64 - item.matches(')').count() as i64;
            if i > start && depth <= 0 || i == start && !item.contains('(') {
                break;
            }
        }
    };
    let end = (idx + 9).min(offsets.len());
    for i in idx..end {
        let item = line(i);
        if item.is_empty() && i > idx {
            continue;
        }
        if !item.starts_with('@') {
            break;
        }
        scan(i, end);
    }
    for i in (idx.saturating_sub(8)..idx).rev() {
        let item = line(i);
        if item.is_empty() || item.starts_with(['"', '\'', '{', '}']) || item == ")" {
            continue;
        }
        if !item.starts_with('@') {
            break;
        }
        scan(i, idx);
    }
    paths
}

fn symfony(src: &str, offsets: &[usize], s: &Symbol) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    annotation_lines(src, offsets, s, '#', |line| {
        for c in re!(
            r#"(?i)#\[\s*(?:[A-Za-z_\\][A-Za-z0-9_\\]*\\)?Route\s*\(\s*(?:"([^"]*)"|'([^']*)')"#
        )
        .captures_iter(line)
        {
            let path = c
                .get(1)
                .or_else(|| c.get(2))
                .map_or("", |m| m.as_str())
                .trim();
            if !path.is_empty() {
                paths.insert(join("", path));
            }
        }
    });
    paths
}

pub(super) fn annotations(
    src: &str,
    from: &Symbol,
    symbols: &[Symbol],
    offsets: &[usize],
) -> Option<BTreeSet<String>> {
    let extract = match extension(&from.file_path) {
        "java" | "kt" | "kts" | "scala" | "sc" => spring,
        "php" => symfony,
        _ => return None,
    };
    if is_type(from) {
        return Some(BTreeSet::new());
    }
    if !matches!(from.kind.as_str(), "function" | "method") {
        return None;
    }
    let paths = extract(src, offsets, from);
    if paths.is_empty() {
        return None;
    }
    if !from.container_id.is_empty() {
        if let Some(owner) = symbols
            .iter()
            .find(|s| s.id == from.container_id && is_type(s))
        {
            let prefixes = extract(src, offsets, owner);
            if !prefixes.is_empty() {
                return Some(
                    prefixes
                        .iter()
                        .flat_map(|p| paths.iter().map(move |v| join(p, v)))
                        .collect(),
                );
            }
        }
    }
    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn file(path: &str, lang: &str, content: &str) -> File {
        let mut f = File {
            path: path.into(),
            language: lang.into(),
            content: content.into(),
            ..Default::default()
        };
        f.symbols = crate::symbols::records("local/unit", &f, crate::parse(&f).entities);
        f
    }

    #[test]
    fn resources_filter_actions_and_compose_nested_paths() {
        let inv = Inventory {
            files: vec![
                file(
                    "config/routes.rb",
                    "Ruby",
                    "resources :categories do\n resources :posts, except: %i[destroy]\nend\n",
                ),
                file(
                    "posts_controller.rb",
                    "Ruby",
                    "class PostsController\n def show\n end\n def destroy\n end\nend\n",
                ),
            ],
            ..Default::default()
        };
        let rows = rails(&inv);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].to_id,
            "external:route:/categories/:category_id/posts/:id"
        );
    }

    #[test]
    fn class_and_method_annotations_compose() {
        for (path,lang,source,want) in [
            ("Task.cs","C#","[RouteAttribute(\"api/[controller]\")]\nclass TaskController {\n[HttpGetter(\"bad\")]\n[HttpGetAttribute(\"{id}\")]\npublic void read() {}\n}",vec!["/api/task/{id}"]),
            ("Task.cs","C#","[Route(\"api/[controller]\")]\nclass TaskController {\n[HttpGet]\n[Route(\"{id}\")]\npublic void read() {}\n}",vec!["/api/task/{id}"]),
            ("Task.cs","C#","[Route(\"api/[controller]\")]\nclass TaskController {\n[HttpGet]\n[HttpPost(\"{id}\")]\npublic void read() {}\n}",vec!["/api/task","/api/task/{id}"]),
            ("Task.cs","C#","[Route(\"api/[controller]\")]\nclass TaskController {\n[HttpGet]\npublic void read() {}\n}",vec!["/api/task"]),
            ("Task.cs","C#","[Route(\"api/[controller]\")]\nclass TaskController {\n[HttpGet(\"{id}\")]\npublic void read() {}\n}",vec!["/api/task/{id}"]),
            ("Task.java","Java","@RequestMapping(\"/api\")\nclass TaskController {\n@GetMapping({\n\"/v1\",\n\"/v2\"\n})\nvoid read() {}\n}",vec!["/api/v1","/api/v2"]),
            ("Task.php","PHP","<?php\n#[Route('/api')]\nclass TaskController {\n#[Route('/read')]\npublic function read() {}\n}",vec!["/api/read"]),
        ] {
            let f=file(path,lang,source);
            let mut offsets=vec![0];
            offsets.extend(source.match_indices('\n').map(|(i,_)|i+1));
            let method=f.symbols.iter().find(|s|s.name=="read").unwrap();
            let extract=if lang=="C#" {csharp::annotations} else {annotations};
            let routes=extract(source,method,&f.symbols,&offsets).unwrap();
            assert_eq!(routes.iter().map(String::as_str).collect::<Vec<_>>(),want,"{path}");
        }
    }
}
