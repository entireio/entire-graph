//! Resolve route files as a graph before emitting any registrations.
//! Roots have no incoming loader. Even a failed, ambiguous mount must
//! prevent its candidates from being silently treated as roots.
use super::*;
use crate::syntax::{
    laravel::{Facts, Group, Loader},
    namespaces,
};
use std::path::{Component, Path};

fn relative(dir: &Path, suffix: &str) -> Option<String> {
    let mut path = dir.to_owned();
    for c in Path::new(suffix.trim_start_matches('/')).components() {
        match c {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir if path.pop() => {}
            _ => return None,
        }
    }
    Some(path.to_str()?.replace('\\', "/"))
}

struct Files<'a> {
    sources: HashMap<&'a str, &'a File>,
    roots: HashSet<&'a Path>,
}

impl<'a> Files<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let sources = inv
            .files
            .iter()
            .filter(|f| f.path.ends_with(".php"))
            .map(|f| (f.path.as_str(), f))
            .collect();
        let roots = inv
            .files
            .iter()
            .map(|f| &f.path)
            .chain(inv.manifests.keys())
            .map(Path::new)
            .filter(|p| p.ends_with("artisan") || p.ends_with("composer.json"))
            .filter_map(Path::parent)
            .collect();
        Self { sources, roots }
    }

    fn target(
        &self,
        source: &str,
        loader: &Loader,
        included: &mut HashSet<&'a str>,
    ) -> Option<&'a str> {
        let dir = Path::new(source).parent()?;
        let suffix = match loader {
            Loader::Relative(path) => return self.exact(relative(dir, path)?),
            Loader::Base(path) => {
                if let Some(root) = dir.ancestors().find(|p| self.roots.contains(p)) {
                    return self.exact(relative(root, path)?);
                }
                path
            }
            Loader::Literal(path) | Loader::Unknown(Some(path)) => path,
            Loader::Unknown(None) => return None,
        };
        let suffix = suffix.trim_start_matches('/');
        if suffix.is_empty() {
            return None;
        }
        let mut matches = self
            .sources
            .keys()
            .copied()
            .filter(|path| Path::new(path).ends_with(suffix));
        let first = matches.next()?;
        let second = matches.next();
        if second.is_none() && matches!(loader, Loader::Literal(_)) {
            return Some(first);
        }
        included.insert(first);
        included.extend(second);
        included.extend(matches);
        None
    }

    fn exact(&self, path: String) -> Option<&'a str> {
        self.sources
            .get_key_value(path.as_str())
            .map(|(&key, _)| key)
    }
}

fn missing(path: &str) -> Diagnostic {
    Diagnostic {
        code: "E_LARAVEL_ROUTE_NOT_DERIVED".into(),
        severity: "warning".into(),
        file_path: path.into(),
        language: "PHP".into(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness:
            "Laravel routes not derived for an unresolved group or included file".into(),
        detail: "Route loader, mount or group attributes could not be resolved statically".into(),
    }
}

impl Group {
    fn inherit(&self, parent: &Group) -> Group {
        let prefix = if parent.prefix.is_empty() {
            self.prefix.clone()
        } else {
            join(&parent.prefix, &self.prefix)
        };
        Group {
            prefix,
            controller: self
                .controller
                .clone()
                .or_else(|| parent.controller.clone()),
        }
    }
}

fn handlers(inv: &Inventory) -> HashMap<String, Option<&Symbol>> {
    let mut methods = HashMap::new();
    for method in inv
        .files
        .iter()
        .filter(|f| f.language == "PHP")
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == "method" && !s.container_id.is_empty())
    {
        methods
            .entry(method.qualified_name.to_ascii_lowercase())
            .and_modify(|v| *v = None)
            .or_insert(Some(method));
    }
    methods
}

fn emit(
    facts: &Facts,
    source: &str,
    inherited: &Group,
    methods: &HashMap<String, Option<&Symbol>>,
    rows: &mut Vec<Relation>,
) {
    for route in &facts.routes {
        let group = route.group.inherit(inherited);
        let Some(owner) = route.controller.as_ref().or(group.controller.as_ref()) else {
            continue;
        };
        let owner = owner.trim_start_matches('\\').replace('\\', ".");
        let key = format!("{owner}.{}", route.action).to_ascii_lowercase();
        let Some(Some(handler)) = methods.get(&key) else {
            continue;
        };
        let path = join(&group.prefix, &route.path);
        let short = owner.rsplit('.').next().unwrap_or(&owner);
        let detail = format!("{path} -> {short}.{}", route.action);
        let mut kind = route.kind.to_owned();
        if !group.prefix.is_empty() && group.controller.is_none() {
            kind.push_str("_prefix_group");
        }
        let mut evidence = vec![Evidence::new(&kind, source, 0, 0, &detail)];
        if !route.verbs.is_empty() {
            evidence.push(Evidence::new(
                "laravel_http_methods",
                source,
                0,
                0,
                &route.verbs,
            ));
        }
        rows.push(Relation {
            from_id: handler.id.clone(),
            to_id: format!("external:route:{path}"),
            kind: "HANDLES_ROUTE".into(),
            confidence: 0.82,
            reason: "Laravel route declaration resolved to controller method".into(),
            relation_scope: "external".into(),
            resolution: "exact".into(),
            target_kind: "route".into(),
            evidence,
            ..Default::default()
        });
    }
}

pub(crate) fn laravel(inv: &Inventory, failures: &mut Vec<Diagnostic>) -> Vec<Relation> {
    if !inv.files.iter().any(|f| f.language == "PHP") {
        return Vec::new();
    }
    let files = Files::new(inv);
    let mut declarations = std::collections::BTreeMap::new();
    let mut links = HashMap::<_, Vec<_>>::new();
    let mut included = HashSet::new();
    let mut unresolved = BTreeSet::new();
    for (&path, file) in &files.sources {
        if file.skip || file.language != "PHP" {
            continue;
        }
        let Some(sites) = namespaces::sites(file) else {
            unresolved.insert(path);
            continue;
        };
        let Some(facts) = sites.laravel.as_deref() else {
            continue;
        };
        declarations.insert(path, facts);
        if facts.unresolved {
            unresolved.insert(path);
        }
        for (group, loader) in &facts.includes {
            if let Some(target) = files.target(path, loader, &mut included) {
                included.insert(target);
                let f = files.sources[target];
                if f.skip || f.language != "PHP" || !f.failures.is_empty() {
                    unresolved.insert(target);
                } else {
                    links.entry(path).or_default().push((target, group));
                }
            } else {
                unresolved.insert(path);
            }
        }
    }
    if declarations.is_empty() && unresolved.is_empty() {
        return vec![];
    }
    let methods = handlers(inv);
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = declarations
        .keys()
        .copied()
        .filter(|p| !included.contains(p))
        .map(|p| (p, Group::default(), Vec::new()))
        .collect::<Vec<_>>();
    while let Some((path, group, mut ancestors)) = pending.pop() {
        if ancestors.contains(&path) {
            unresolved.insert(path);
            continue;
        }
        if !seen.insert((path, group.clone())) {
            continue;
        }
        if let Some(facts) = declarations.get(path) {
            emit(facts, path, &group, &methods, &mut rows);
        }
        if let Some(children) = links.get(path) {
            ancestors.push(path);
            for (target, child) in children {
                pending.push((*target, child.inherit(&group), ancestors.clone()));
            }
        }
    }
    let reached = seen.iter().map(|(p, _)| *p).collect::<HashSet<_>>();
    unresolved.extend(included.into_iter().filter(|p| !reached.contains(p)));
    failures.extend(unresolved.into_iter().map(missing));
    ordered(rows)
}

#[cfg(test)]
mod tests {
    use super::super::tests::file;
    use super::*;
    fn php_routes(files: &[(&str, &str)]) -> Inventory {
        let mut inv = Inventory::default();
        for &(path, src) in files {
            inv.files.push(file(path, "PHP", &format!("<?php\n{src}")));
        }
        inv.files.push(file(
            "C.php",
            "PHP",
            r#"<?php
class C {
    function index() {}
    function create() {}
    function store() {}
    function show() {}
    function edit() {}
    function update() {}
    function destroy() {}
    function __invoke() {}
}"#,
        ));
        inv
    }

    fn assert_routes(inv: &Inventory, expected: &[&str]) {
        let mut failures = Vec::new();
        let rows = laravel(inv, &mut failures);
        assert!(failures.is_empty(), "{failures:?}");
        let mut actual: Vec<_> = rows.iter().map(|r| r.evidence[0].detail.as_str()).collect();
        actual.sort();
        let mut expected = expected.to_vec();
        expected.sort();
        assert_eq!(actual, expected);
    }

    #[test]
    fn laravel_group_scope_and_comments() {
        let inv = php_routes(&[(
            "routes/web.php",
            r#"
Route::middleware('auth')->prefix('o')->name('o.')->group(function () use ($x): void {
    Route::group(['prefix' => 'in'], function () {
        Route::get('i', [C::class, 'index']);
    });
    other(function () {});
    Route::post('after', 'C@store')->name('after')->middleware('auth');
});
Route::name('v.')->prefix('v')->middleware('api')->controller(C::class)->group(function () {
    Route::prefix('nested')->group(function () { Route::get('view', 'show'); });
    Route::get('list', 'index');
});
Route::get('outside', [C::class, 'index']);
Route::get('no-owner', 'show');
// Route::get('comment', [C::class, 'show']);
/* Route::get('block', 'C@store'); */
$s = "Route::get('string', 'C@store');";
Other::get('other', [C::class, 'index']);
"#,
        )]);
        assert_routes(
            &inv,
            &[
                "/o/in/i -> C.index",
                "/o/after -> C.store",
                "/v/nested/view -> C.show",
                "/v/list -> C.index",
                "/outside -> C.index",
            ],
        );
    }

    #[test]
    fn laravel_resource_actions_match_and_invokable() {
        let inv = php_routes(&[(
            "web.php",
            r#"
Route::resource("photos", C::class);
Route::apiResource("articles", C::class);
Route::prefix('api')->group(function () {
    Route::resource('categories', C::class)->only(['show','index']);
    Route::apiResource('tasks', C::class)->except(['store','destroy','update','show']);
});
Route::match(['get','post'], 'search', [C::class, 'index']);
Route::get('run', C::class);
class PartialController { function store() {} }
Route::resource('partial', PartialController::class);
Route::get('missing', PartialController::class);
Route::match([], 'empty', [C::class, 'index']);
Route::resource('empty', C::class)->only([]);
"#,
        )]);
        assert_routes(
            &inv,
            &[
                "/photos -> C.index",
                "/photos/create -> C.create",
                "/photos -> C.store",
                "/photos/{photo} -> C.show",
                "/photos/{photo}/edit -> C.edit",
                "/photos/{photo} -> C.update",
                "/photos/{photo} -> C.destroy",
                "/articles -> C.index",
                "/articles -> C.store",
                "/articles/{article} -> C.show",
                "/articles/{article} -> C.update",
                "/articles/{article} -> C.destroy",
                "/api/categories -> C.index",
                "/api/categories/{category} -> C.show",
                "/api/tasks -> C.index",
                "/search -> C.index",
                "/run -> C.__invoke",
                "/partial -> PartialController.store",
            ],
        );
    }

    #[test]
    fn laravel_resource_and_match_verbs() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::resource('photos', C::class);
Route::match(['get', 'post'], 'search', C::class);
",
        )]);
        let rows = laravel(&inv, &mut Vec::new());
        let verbs = rows
            .iter()
            .map(|r| (r.evidence[0].detail.as_str(), r.evidence[1].detail.as_str()))
            .collect::<BTreeSet<_>>();
        assert_eq!(
            verbs,
            BTreeSet::from([
                ("/photos -> C.index", "GET"),
                ("/photos -> C.store", "POST"),
                ("/photos/create -> C.create", "GET"),
                ("/photos/{photo} -> C.show", "GET"),
                ("/photos/{photo}/edit -> C.edit", "GET"),
                ("/photos/{photo} -> C.update", "PUT|PATCH"),
                ("/photos/{photo} -> C.destroy", "DELETE"),
                ("/search -> C.__invoke", "GET|POST")
            ])
        );
    }

    #[test]
    fn laravel_qualified_handlers() {
        let inv = php_routes(&[
            (
                "a.php",
                r"namespace One\Http; class Page { function show() {} }",
            ),
            ("b.php", r"namespace Two; class Page { function show() {} }"),
            (
                "web.php",
                r"
use One\Http\Page as First;
use Two\Page;
Route::get('a', [First::class, 'show']);
Route::get('b', [Page::class, 'show']);
Route::get('c', [\One\Http\Page::class, 'show']);
Route::get('d', 'Two\Page@show');
Route::get('absent', [\Missing\Page::class, 'show']);
Route::get('ambiguous', 'Page@show');",
            ),
        ]);
        let rows = laravel(&inv, &mut Vec::new());
        let ids: Vec<_> = rows
            .iter()
            .map(|r| (r.to_id.as_str(), r.from_id.rsplit(':').next().unwrap()))
            .collect();
        assert_eq!(
            ids,
            [
                ("external:route:/a", "One.Http.Page.show"),
                ("external:route:/b", "Two.Page.show"),
                ("external:route:/c", "One.Http.Page.show"),
                ("external:route:/d", "Two.Page.show")
            ]
        );
    }

    #[test]
    fn laravel_included_files_inherit_unique_mounts() {
        let mut inv = php_routes(&[
            (
                "app/routes/shared.php",
                r"Route::get('users', [C::class,'index']);
Route::prefix('more')->group(__DIR__ . '/extra.php');",
            ),
            ("app/routes/extra.php", r"Route::post('users', 'C@store');"),
            (
                "app/routes/web.php",
                r#"
Route::prefix("admin")->group(base_path("routes/shared.php"));
Route::prefix('admin')->group(__DIR__ . "/shared.php");
Route::prefix("member")->group("shared.php");
Route::prefix("staff")->controller(C::class)->group("routes/staff.php");
Route::get('root', 'C@show');"#,
            ),
            ("app/routes/staff.php", "Route::get('all', 'index');"),
        ]);
        for path in ["composer.json", "app/artisan"] {
            inv.files.push(File {
                path: path.into(),
                ..Default::default()
            });
        }
        assert_routes(
            &inv,
            &[
                "/admin/users -> C.index",
                "/member/users -> C.index",
                "/admin/more/users -> C.store",
                "/member/more/users -> C.store",
                "/staff/all -> C.index",
                "/root -> C.show",
            ],
        );
    }

    #[test]
    fn laravel_controller_prefix_and_method() {
        let inv=Inventory{files:vec![
            file("routes/web.php","PHP","<?php\nRoute::controller(TaskController::class)->prefix('api')->group(function () {\n Route::get('/tasks','index');\n});\n"),
            file("TaskController.php","PHP","<?php\nclass TaskController { public function index() {} }"),
        ],..Default::default()};
        let rows = laravel(&inv, &mut Vec::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/api/tasks");
        assert_eq!(rows[0].evidence[0].kind, "laravel_route_controller_group");
        assert_eq!(rows[0].evidence[0].file_path, "routes/web.php");
        assert_eq!(
            rows[0].evidence[0].detail,
            "/api/tasks -> TaskController.index"
        );
    }

    #[test]
    fn laravel_does_not_guess_unresolved_or_recursive_mounts() {
        let inv = php_routes(&[
            (
                "web.php",
                r#"
Route::prefix('a')->group('dup.php');
Route::prefix('b')->group(base_path('missing-root.php'));
Route::prefix('c')->group($dir . '/dynamic.php');
Route::prefix($unknown)->group(__DIR__ . '/unknown.php');
Route::prefix('d')->group('missing.php');
Route::prefix('custom')->group(resolve_path('opaque.php'));
Route::prefix($unknown)->group(function () { Route::get('skipped', 'C@index'); });
Route::get('ok', 'C@index');
"#,
            ),
            ("a/dup.php", "Route::get('first', 'C@index');"),
            ("b/dup.php", "Route::get('second', 'C@index');"),
            ("missing-root.php", "Route::get('bad', 'C@index');"),
            ("opaque.php", "Route::get('bad', 'C@index');"),
            ("dynamic.php", "Route::get('bad', 'C@index');"),
            ("unknown.php", "Route::get('bad', 'C@index');"),
            (
                "loop.php",
                "Route::prefix('loop')->group('loop.php'); Route::get('bad', 'C@index');",
            ),
            ("standalone.php", "Route::get('alone', 'C@index');"),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(
            rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>(),
            ["external:route:/alone", "external:route:/ok"]
        );
        assert_eq!(
            failures
                .iter()
                .map(|f| f.file_path.as_str())
                .collect::<Vec<_>>(),
            [
                "a/dup.php",
                "b/dup.php",
                "dynamic.php",
                "loop.php",
                "missing-root.php",
                "opaque.php",
                "unknown.php",
                "web.php"
            ]
        );
        assert!(failures
            .iter()
            .all(|f| f.code == "E_LARAVEL_ROUTE_NOT_DERIVED"));
    }
}
