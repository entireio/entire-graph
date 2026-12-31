//! Django urlpatterns and Python route registrations precede the per-symbol
//! scan. Router and blueprint mounts are emitted after it.
use super::*;

const DJANGO: &str = "Django URL pattern resolved to local handler";
const DIRECT: &str = "Python direct route registration resolved to local handler";
const MOUNT: &str = "Python router route resolved through local include_router mount";

fn edge(s: &Symbol, path: &str, reason: &str, kind: &str, detail: &str) -> Relation {
    Relation {
        from_id: s.id.clone(),
        to_id: format!("external:route:{path}"),
        kind: "HANDLES_ROUTE".into(),
        confidence: if reason == DJANGO { 0.84 } else { 0.82 },
        reason: reason.into(),
        relation_scope: "external".into(),
        resolution: if reason == MOUNT {
            "import_resolved"
        } else {
            "exact"
        }
        .into(),
        target_kind: "route".into(),
        evidence: vec![Evidence::symbol(kind, s, detail)],
        ..Default::default()
    }
}
fn source(f: &File) -> Option<&str> {
    extension(&f.path)
        .eq_ignore_ascii_case("py")
        .then(|| std::str::from_utf8(&f.content).ok())
        .flatten()
}

fn find<'a>(f: &'a File, name: &str, class: bool) -> Option<&'a Symbol> {
    let mut syms = f.symbols.iter().filter(|s| is_type(s) == class);
    if let Some(s) = syms
        .clone()
        .find(|s| s.name == name || s.qualified_name == name)
    {
        return Some(s);
    }
    let (_, member) = name.split_once('.')?;
    let mut candidates = syms.by_ref().filter(|s| s.name == member);
    candidates.next().filter(|_| candidates.next().is_none())
}
fn view(handler: &str) -> (&str, bool) {
    handler
        .split_once(".as_view")
        .filter(|(_, call)| call.trim().starts_with('('))
        .map_or((handler, false), |(name, _)| (name, true))
}

pub(crate) fn direct(inv: &Inventory) -> Vec<Relation> {
    let mut rows = Vec::new();
    for f in &inv.files {
        let Some(src) = source(f) else {
            continue;
        };
        if !src.contains(".add_api_route") && !src.contains(".add_url_rule") {
            continue;
        }
        let values = constants(src);
        for (i,pattern) in [
            re!(
                r"\b[A-Za-z_]\w*\.add_api_route\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)"
            ),
            re!(
                r"\b[A-Za-z_]\w*\.add_url_rule\s*\(\s*([^,\n]+)[^\n)]*\bview_func\s*=\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?\.as_view\s*\([^)\n]*\)|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)"
            ),
            re!(
                r"\b[A-Za-z_]\w*\.add_url_rule\s*\(\s*([^,\n]+)\s*,\s*[^,\n)]+\s*,\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?\.as_view\s*\([^)\n]*\)|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)"
            ),
        ].into_iter().enumerate() {
            for c in pattern.captures_iter(src) {
                let Some(route) = expression(&c[1], &values).filter(|s| s.starts_with('/')) else {
                    continue;
                };
                let (name, class) = view(&c[2]);
                if let Some(handler) =
                    find(f, name, false).or_else(|| if class { find(f, name, true) } else { None })
                {
                    let kind=if i==0{"python_add_api_route"}else{"python_flask_add_url_rule"};
                    let route=normalize(&route);
                    rows.push(edge(handler, &route, DIRECT,kind,&format!("{route} -> {name}")));
                }
            }
        }
    }
    ordered(rows)
}

struct Binding<'a> {
    module: &'a str,
    imported: &'a str,
    local: &'a str,
}
fn bindings(source: &str) -> Vec<Binding<'_>> {
    let mut bindings = Vec::new();
    for c in re!(r"(?m)^\s*(?:from\s+([A-Za-z0-9_.]+)\s+)?import\s+(?:\(([^)]*)\)|([^\n#;]+))")
        .captures_iter(source)
    {
        let from = c.get(1).map(|m| m.as_str());
        let Some(list) = c.get(2).or_else(|| c.get(3)) else {
            continue;
        };
        for item in list.as_str().split(',') {
            let item = item.trim().trim_start_matches('\\').trim();
            let (name, alias) = imports::names(item);
            if name.is_empty() || name == "*" {
                continue;
            }
            if let Some(module) = from {
                bindings.push(Binding {
                    module,
                    imported: name,
                    local: alias,
                });
            } else {
                let local = if alias == name {
                    name.split('.').next().unwrap()
                } else {
                    alias
                };
                bindings.push(Binding {
                    module: name,
                    imported: "",
                    local,
                });
            }
        }
    }
    bindings
}

fn django_path(value: &str, regex: bool) -> String {
    if regex {
        let value = value.strip_prefix('^').unwrap_or(value);
        let value = value.strip_suffix('$').unwrap_or(value);
        return format!("/{}", value.trim_matches('/'));
    }
    normalize(&format!("/{}", value.trim_matches('/')))
}

fn paths(inv: &Inventory) -> structure::Index {
    let mut index = structure::Index::default();
    for (i, f) in inv
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| source(f).is_some())
    {
        index.push_file(&f.path, i);
    }
    index
}

pub(crate) fn django(inv: &Inventory) -> Vec<Relation> {
    let mut rows = Vec::new();
    let local = paths(inv);
    let mut modules = HashMap::<String, Option<usize>>::new();
    for (i, f) in inv
        .files
        .iter()
        .enumerate()
        .filter(|(_, f)| source(f).is_some())
    {
        let stem = stem(&f.path);
        let module = stem
            .strip_suffix("/__init__")
            .unwrap_or(stem)
            .replace('/', ".");
        for start in std::iter::once(0).chain(module.match_indices('.').map(|(i, _)| i + 1)) {
            if start > 0 && !module[start..].contains('.') {
                continue;
            }
            modules
                .entry(module[start..].into())
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
    }
    let mut prefixes = HashMap::<usize, Vec<String>>::new();
    for f in &inv.files {
        let Some(src) = source(f).filter(|s| s.contains("include")) else {
            continue;
        };
        let binds = bindings(src);
        let resolve = |module: &str| {
            local
                .import(&f.path, module)
                .or_else(|| modules.get(module.trim_matches('.')).copied().flatten())
        };
        for c in re!(r#"\bpath\s*\(\s*[rRuUbB]*["']([^"']*)["']\s*,\s*include\s*\(\s*(?:[rRuUbB]*["']([^"']+)["']|([A-Za-z_]\w*)(?:\.urlpatterns)?\s*[),])"#).captures_iter(src) {
            let target = if let Some(module)=c.get(2){resolve(module.as_str())} else {
                binds.iter().filter(|b|b.local==&c[3]).find_map(|b|{
                    if b.imported.is_empty() {return resolve(b.module);}
                    if b.module.starts_with('.') {
                        if b.module.trim_matches('.').is_empty() {return resolve(&format!("{}{}",b.module,b.imported));}
                        return resolve(b.module);
                    }
                    resolve(&format!("{}.{}",b.module.trim_end_matches('.'),b.imported))
                })
            };
            if let Some(i)=target {prefixes.entry(i).or_default().push(django_path(&c[1],false));}
        }
    }
    for (i, f) in inv.files.iter().enumerate() {
        let Some(src) = source(f).filter(|s| s.contains("path")) else {
            continue;
        };
        let binds = bindings(src);
        for c in re!(r#"\b(re_path|path)\s*\(\s*[rRuUbB]*["']([^"']*)["']\s*,\s*([A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?\.as_view\s*\([^)\n]*\)|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)"#).captures_iter(src) {
            let (handler,class)=view(&c[3]);
            let found=if let Some((alias,member))=handler.split_once('.') {
                binds.iter().filter(|b|b.local==alias).find_map(|b| {
                    let spec=if b.module.trim_matches('.').is_empty(){format!("{}{}",b.module,b.imported)} else {b.module.into()};
                    let target=local.import(&f.path,&spec)?;
                    find(&inv.files[target],member,class)
                })
            } else {find(f,handler,class)};
            let Some(s)=found else {continue;};
            let route=django_path(&c[2], &c[1]=="re_path");
            if let Some(mounts)=prefixes.get(&i) {
                for prefix in mounts {rows.push(edge(s,&join(prefix,&route),DJANGO,"django_include",&format!("{prefix} + {route} -> {handler}")));}
            } else {rows.push(edge(s,&route,DJANGO,if &c[1]=="re_path"{"django_re_path"}else{"django_path"},&format!("{route} -> {handler}")));}
        }
    }
    ordered(rows)
}

pub(super) fn decorators<'a>(src: &'a str, offsets: &[usize], s: &Symbol) -> Vec<&'a str> {
    let mut out = Vec::new();
    let Some(start) = s
        .relation_start()
        .checked_sub(1)
        .filter(|i| *i < offsets.len())
    else {
        return out;
    };
    for i in (start.saturating_sub(8)..=start).rev() {
        let line = src[offsets[i]..offsets.get(i + 1).copied().unwrap_or(src.len())].trim();
        // Another definition above has the decorators above it.
        let own = i == start && (line.starts_with("def ") || line.starts_with("async def "));
        if line.is_empty() || own {
            continue;
        }
        if !line.starts_with('@') {
            break;
        }
        out.push(line);
    }
    out
}

pub(crate) fn mounted(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut rows = Vec::new();
    let known = paths(inv);
    for (i, f) in inv.files.iter().enumerate() {
        let Some(src) = source(f)
            .filter(|s| s.contains(".include_router") || s.contains(".register_blueprint"))
        else {
            continue;
        };
        let binds = bindings(src);
        for line in src.lines() {
            for (mount, option, default) in [
                (
                    re!(r"\.include_router\s*\(\s*([A-Za-z_]\w*)"),
                    re!(r#"\bprefix\s*=\s*["'](/[^"']*)["']"#),
                    "",
                ),
                (
                    re!(r"\.register_blueprint\s*\(\s*([A-Za-z_]\w*)"),
                    re!(r#"\burl_prefix\s*=\s*["'](/[^"']*)["']"#),
                    "/",
                ),
            ] {
                let Some(c) = mount.captures(line) else {
                    continue;
                };
                let target = &c[1];
                let prefix = option
                    .captures(line)
                    .and_then(|c| c.get(1))
                    .map_or(default, |m| m.as_str());
                if prefix.is_empty() {
                    continue;
                }
                let mut seen = HashSet::new();
                let candidates = binds.iter().filter(|b| b.local == target).filter_map(|b| {
                    let idx = known.import(&f.path, b.module)?;
                    Some((
                        idx,
                        if b.imported.is_empty() {
                            target
                        } else {
                            b.imported
                        },
                    ))
                });
                for (idx, receiver) in std::iter::once((i, target)).chain(candidates) {
                    if !seen.insert(idx) {
                        continue;
                    }
                    let file = &inv.files[idx];
                    let Some(text) = source(file) else {
                        continue;
                    };
                    let offsets = std::iter::once(0)
                        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                        .collect::<Vec<_>>();
                    for s in file.symbols.iter().filter(|s| !is_type(s)) {
                        for line in decorators(text, &offsets, s) {
                            if let Some(c)=re!(r#"^@([A-Za-z_]\w*)\.(?:get|post|put|patch|delete|head|options|route)\s*\(\s*["'](/[^"']*)["']"#).captures(line) {
                                if &c[1]==receiver {let route=normalize(&c[2]); rows.push(edge(s,&join(prefix,&route),MOUNT,"python_router_mount",&format!("{prefix} + {receiver}.{route}")));}
                            }
                        }
                    }
                }
            }
        }
    }
    for row in ordered(rows) {
        emit(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(files: &[(&str, &str)]) -> Inventory {
        let mut inv = Inventory {
            key: "local/unit".into(),
            ..Default::default()
        };
        for &(name, source) in files {
            let mut f = File {
                path: name.into(),
                language: "Python".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
            inv.files.push(f);
        }
        inv
    }
    #[test]
    fn django_included_views_emit_only_composed_paths() {
        let inv=fixture(&[
            ("project/urls.py","from users import urls as patterns\nurlpatterns = [path('api/',include(patterns))]\n"),
            ("users/urls.py","from . import views\nurlpatterns = [path('users/<int:id>/', views.UserView.as_view())]\n"),
            ("users/views.py","class UserView:\n    pass\n")
        ]);
        let routes = django(&inv);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].to_id, "external:route:/api/users/{id}");
        assert!(routes[0].from_id.ends_with(":class:UserView"));
        assert_eq!(routes[0].confidence, 0.84);
        assert_eq!(routes[0].evidence[0].kind, "django_include");
    }
    #[test]
    fn direct_handlers_and_blueprint_aliases() {
        let inv=fixture(&[
            ("app.py","from .routes import bp as routes\napp.register_blueprint(routes,url_prefix='/v1')\ndef home():\n    pass\napp.add_url_rule('/home',view_func=home)\napp.add_api_route('/api', home)\n"),
            ("routes.py","@bp.route('/<id>')\ndef user():\n    pass\n"),
        ]);
        let routes = direct(&inv);
        assert_eq!(
            routes.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>(),
            ["external:route:/api", "external:route:/home"]
        );
        let mut rows = Vec::new();
        mounted(&inv, &mut |r| rows.push(r));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/v1/{id}");
        assert_eq!(rows[0].resolution, "import_resolved");
        assert_eq!(rows[0].evidence[0].kind, "python_router_mount");
    }
}
