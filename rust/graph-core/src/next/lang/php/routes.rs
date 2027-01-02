//! Resolve route files as a graph before emitting any registrations.
//! Roots have no incoming loader. Even a failed, ambiguous mount must
//! prevent its candidates from being silently treated as roots.
use super::*;
use crate::syntax::{
    laravel::{namespace, Controller, Facts, Group, Loader},
    namespaces,
};
use std::collections::{BTreeMap, VecDeque};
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
        detail: "Route loader or group could not be resolved within the traversal limits".into(),
    }
}

impl Group {
    fn inherit(&self, parent: &Group) -> Group {
        // A child can reset the namespace across a file boundary. Decide
        // that before trimming separators, and only trim on a group merge.
        let reset = self.namespace.starts_with('\\');
        let outer = if reset || self.dynamic_namespace {
            ""
        } else {
            &parent.namespace
        };
        let merged = self.namespace_merged || (parent.grouped && !self.namespace.is_empty());
        let mut group = Group {
            prefix: parent.prefix.clone(),
            grouped: parent.grouped || self.grouped,
            namespace: if merged {
                namespace(outer.trim_matches('\\'), self.namespace.trim_matches('\\'))
            } else {
                namespace(outer, &self.namespace)
            },
            namespace_merged: false,
            dynamic_namespace: self.dynamic_namespace || (parent.dynamic_namespace && !reset),
            unresolved: self.unresolved || parent.unresolved,
            controller: self
                .controller
                .clone()
                .or_else(|| parent.controller.clone()),
        };
        if parent.prefix.is_empty() {
            group.prefix = self.prefix.clone();
        } else {
            group.add_prefix(&self.prefix);
        }
        group
    }
}

#[derive(Default)]
struct Handlers<'a> {
    methods: HashMap<String, Option<&'a Symbol>>,
    // A short name is usable only if exactly one class owns it, even if
    // only one of two competing classes declares the requested action.
    classes: HashMap<String, Vec<String>>,
}

impl<'a> Handlers<'a> {
    fn new(inv: &'a Inventory) -> Self {
        let mut index = Self::default();
        for symbol in inv
            .files
            .iter()
            .filter(|f| f.language == "PHP")
            .flat_map(|f| &f.symbols)
        {
            if symbol.kind == "class" {
                index
                    .classes
                    .entry(symbol.name.to_ascii_lowercase())
                    .or_default()
                    .push(symbol.qualified_name.to_ascii_lowercase());
            } else if symbol.kind == "method" && !symbol.container_id.is_empty() {
                index
                    .methods
                    .entry(symbol.qualified_name.to_ascii_lowercase())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(symbol));
            }
        }
        index
    }

    fn legacy_class(&self, name: &str, group: &Group) -> Option<String> {
        // Compare once against the effective namespace. A dynamic provider
        // leaves only a known suffix.
        let prefix = &group.namespace;
        let qualified = if group.dynamic_namespace || !name.starts_with(prefix) {
            namespace(prefix, name)
        } else {
            name.to_owned()
        };
        let class = qualified
            .trim_start_matches('\\')
            .replace('\\', ".")
            .to_ascii_lowercase();
        if qualified.starts_with('\\') {
            return Some(class);
        }
        let short = class.rsplit('.').next()?;
        let candidates = self.classes.get(short)?;
        // An explicit namespace takes precedence. Otherwise a provider
        // may supply leading components, but never part of a component.
        if !group.dynamic_namespace && class.contains('.') && candidates.contains(&class) {
            return Some(class);
        }
        let mut matches = candidates.iter().filter(|full| {
            full.strip_suffix(&class)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))
        });
        let first = matches.next()?;
        matches.next().is_none().then(|| first.clone())
    }

    fn lookup(&self, owner: &Controller, group: &Group, action: &str) -> Option<&'a Symbol> {
        let class = match owner {
            Controller::Class(name) => name.trim_start_matches('\\').replace('\\', "."),
            Controller::Legacy(name) => self.legacy_class(name, group)?,
        };
        self.methods
            .get(&format!("{class}.{action}").to_ascii_lowercase())
            .copied()
            .flatten()
    }
}

// Endpoint and handler determine the relation, but each source can
// register additional HTTP methods for the same pair.
type Registrations<'a> = BTreeMap<(String, &'a str), Registration<'a>>;

struct Registration<'a> {
    declaration: Evidence,
    methods: BTreeSet<(&'a str, &'a str)>,
}

impl Registration<'_> {
    fn into_relation(self, endpoint: String, handler_id: &str) -> Relation {
        let mut evidence = vec![self.declaration];
        evidence.extend(
            self.methods
                .into_iter()
                .map(|(source, verbs)| Evidence::new("laravel_http_methods", source, 0, 0, verbs)),
        );
        Relation {
            from_id: handler_id.to_owned(),
            to_id: endpoint,
            kind: "HANDLES_ROUTE".into(),
            confidence: 0.82,
            reason: "Laravel route declaration resolved to controller method".into(),
            relation_scope: "external".into(),
            resolution: "exact".into(),
            target_kind: "route".into(),
            evidence,
            ..Default::default()
        }
    }
}

fn emit<'a>(
    facts: &'a Facts,
    source: &'a str,
    inherited: &Group,
    methods: &Handlers<'a>,
    rows: &mut Registrations<'a>,
    unresolved: &mut BTreeSet<&'a str>,
) {
    for route in &facts.routes {
        let group = route.group.inherit(inherited);
        if group.unresolved {
            unresolved.insert(source);
            continue;
        }
        let Some(owner) = route.controller.as_ref().or(group.controller.as_ref()) else {
            continue;
        };
        let Some(handler) = methods.lookup(owner, &group, &route.action) else {
            continue;
        };
        let path = join(&group.prefix, &route.path);
        let key = (format!("external:route:{path}"), handler.id.as_str());
        let registration = rows.entry(key).or_insert_with(|| {
            let short = handler
                .qualified_name
                .rsplit('.')
                .nth(1)
                .unwrap_or_default();
            let detail = format!("{path} -> {short}.{}", route.action);
            let mut kind = route.kind.to_owned();
            if !group.prefix.is_empty() && group.controller.is_none() {
                kind.push_str("_prefix_group");
            }
            Registration {
                declaration: Evidence::new(&kind, source, 0, 0, &detail),
                methods: BTreeSet::new(),
            }
        });
        if !route.verbs.is_empty() {
            registration.methods.insert((source, route.verbs.as_str()));
        }
    }
}

pub(crate) fn laravel(inv: &Inventory, failures: &mut Vec<Diagnostic>) -> Vec<Relation> {
    if !inv.files.iter().any(|f| f.language == "PHP") {
        return Vec::new();
    }
    let files = Files::new(inv);
    let mut declarations = BTreeMap::new();
    let mut links = HashMap::<_, Vec<_>>::new();
    let mut included = HashSet::new();
    let mut unresolved = BTreeSet::new();
    for (&path, file) in &files.sources {
        if file.skip || file.language != "PHP" {
            continue;
        }
        // A timeout on unrelated PHP already has its own parse diagnostic.
        let Some(facts) = namespaces::sites(file).and_then(|s| s.laravel.as_deref()) else {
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
                if group.unresolved
                    || f.skip
                    || f.language != "PHP"
                    || !f.failures.is_empty()
                    || namespaces::sites(f).is_none()
                {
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
    let methods = Handlers::new(inv);
    let mut rows = Registrations::new();
    // Cycles are not the only hazard. Two prefixes per link in an
    // acyclic chain double the number of distinct mounts at each hop.
    // Reserve mounts before enqueueing so pending work is bounded too.
    const MAX_MOUNTS_PER_FILE: usize = 256;
    const MAX_DEPTH: usize = 64;
    let mut seen = HashMap::<&str, HashSet<Group>>::new();
    // Breadth-first order gives each deduplicated mount its shortest depth.
    let mut pending = declarations
        .keys()
        .copied()
        .filter(|p| !included.contains(p))
        .map(|p| (p, Group::default(), Vec::new()))
        .collect::<VecDeque<_>>();
    while let Some((path, group, mut ancestors)) = pending.pop_front() {
        if let Some(facts) = declarations.get(path) {
            emit(facts, path, &group, &methods, &mut rows, &mut unresolved);
        }
        if let Some(children) = links.get(path) {
            ancestors.push(path);
            for (target, child) in children {
                if ancestors.len() > MAX_DEPTH || ancestors.contains(target) {
                    unresolved.insert(*target);
                    continue;
                }
                let mount = child.inherit(&group);
                if mount.unresolved {
                    unresolved.insert(*target);
                    continue;
                }
                let mounts = seen.entry(*target).or_default();
                if mounts.contains(&mount) {
                    continue;
                }
                if mounts.len() >= MAX_MOUNTS_PER_FILE {
                    unresolved.insert(*target);
                    continue;
                }
                mounts.insert(mount.clone());
                pending.push_back((*target, mount, ancestors.clone()));
            }
        }
    }
    unresolved.extend(included.into_iter().filter(|p| !seen.contains_key(p)));
    failures.extend(unresolved.into_iter().map(missing));
    rows.into_iter()
        .map(|((endpoint, handler), registration)| registration.into_relation(endpoint, handler))
        .collect()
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
    fn laravel_parenthesized_receivers_keep_the_fluent_chain() {
        let inv = php_routes(&[(
            "web.php",
            r"
(Route::get('x', [C::class, 'show']))->middleware('auth');
Route::get('plain', [C::class, 'index'])->middleware('auth');
((Route::prefix('api'))->name('api.'))->group(function () {
    ((/* handler */ Route::get('nested', 'C@show')))->name('nested')->middleware('auth');
});
(Other::get('other', [C::class, 'index']))->name('other');
($flag ? Route::get('maybe', 'C@index') : $other)->middleware('auth');",
        )]);
        assert_routes(
            &inv,
            &["/x -> C.show", "/plain -> C.index", "/api/nested -> C.show"],
        );
    }

    #[test]
    fn laravel_merged_namespace_resets_before_matching_legacy_handlers() {
        let inv = php_routes(&[
            ("app.php", r"namespace App; class C { function show() {} }"),
            (
                "web.php",
                r"
Route::middleware('web')->group(function () {
    Route::namespace('\App')->group(function () {
        Route::get('x', 'App\C@show');
    });
});
Route::namespace('Outer')->group(function () {
    Route::group(['namespace'=>'\App'], function () {
        Route::get('reset', 'C@show');
        Route::get('absolute', '\App\C@show');
    });
});
Route::namespace('\App')->group(function () {
    Route::get('unmerged', 'App\C@show');
    Route::get('relative', 'C@show');
});",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(
            rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>(),
            [
                "external:route:/absolute",
                "external:route:/relative",
                "external:route:/reset",
                "external:route:/x",
            ]
        );
        assert!(rows.iter().all(|r| r.from_id.ends_with(":App.C.show")));
    }

    #[test]
    fn laravel_merged_namespace_and_parenthesized_mount_preserve_method_sources() {
        let inv = php_routes(&[
            ("app.php", r"namespace App; class C { function show() {} }"),
            (
                "doubled.php",
                r"namespace App\App; class C { function show() {} }",
            ),
            (
                "outer.php",
                r"namespace Outer\App; class C { function show() {} }",
            ),
            (
                "web.php",
                r"
Route::namespace('Outer')->prefix('v')->group('one.php');
Route::namespace($provider)->group(function () {
    Route::namespace('\App')->prefix('v')->group(function () {
        Route::match(['patch'], 'item', 'App\C@show');
    });
});
(Route::middleware('web'))->prefix('v')->group('two.php');",
            ),
            (
                "one.php",
                r"Route::namespace('\App')->group(function () {
    Route::match(['get'], 'item', 'App\C@show');
});",
            ),
            (
                "two.php",
                r"Route::group(['namespace'=>'\App'], function () {
    ((Route::match(['post'], 'item', 'App\C@show')))->name('item');
});",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/v/item");
        assert!(rows[0].from_id.ends_with(":App.C.show"));
        let methods: Vec<_> = rows[0]
            .evidence
            .iter()
            .filter(|e| e.kind == "laravel_http_methods")
            .map(|e| (e.file_path.as_str(), e.detail.as_str()))
            .collect();
        assert_eq!(
            methods,
            [
                ("one.php", "GET"),
                ("two.php", "POST"),
                ("web.php", "PATCH")
            ]
        );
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
    fn laravel_match_merges_distinct_method_evidence_per_handler_and_path() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::match(['get'], 'search', [C::class, 'index']);
Route::match(['post'], 'search', [C::class, 'index']);
Route::match(['GET'], 'search', [C::class, 'index']);
Route::match(['patch'], 'search', [C::class, 'store']);
Route::match(['put'], 'other', [C::class, 'index']);",
        )]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        let actual: Vec<_> = rows
            .iter()
            .map(|row| {
                let methods: Vec<_> = row
                    .evidence
                    .iter()
                    .filter(|e| e.kind == "laravel_http_methods")
                    .map(|e| e.detail.as_str())
                    .collect();
                (row.evidence[0].detail.as_str(), methods)
            })
            .collect();
        assert_eq!(
            actual,
            [
                ("/other -> C.index", vec!["PUT"]),
                ("/search -> C.index", vec!["GET", "POST"]),
                ("/search -> C.store", vec!["PATCH"]),
            ]
        );
    }

    #[test]
    fn laravel_match_evidence_survives_an_earlier_plain_route() {
        let inv = php_routes(&[
            ("a.php", "Route::get('lookup', [C::class, 'show']);"),
            (
                "b.php",
                "Route::match(['post', 'put'], 'lookup', [C::class, 'show']);",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].evidence[0].detail, "/lookup -> C.show");
        let methods: Vec<_> = rows[0]
            .evidence
            .iter()
            .filter(|e| e.kind == "laravel_http_methods")
            .map(|e| (e.file_path.as_str(), e.detail.as_str()))
            .collect();
        assert_eq!(methods, [("b.php", "POST|PUT")]);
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
Route::prefix('private')->group("{$dir}/hidden.php");
Route::group(base_path("$dir/nested/base.php"));
Route::group(__DIR__ . "/$dir/extra.php");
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
            (
                "routes/hidden.php",
                "Route::get('hidden', [C::class, 'index']);",
            ),
            ("nested/base.php", "Route::get('bad-base', 'C@index');"),
            ("routes/extra.php", "Route::get('bad-extra', 'C@index');"),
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
                "nested/base.php",
                "opaque.php",
                "routes/extra.php",
                "routes/hidden.php",
                "unknown.php",
                "web.php"
            ]
        );
        assert!(failures
            .iter()
            .all(|f| f.code == "E_LARAVEL_ROUTE_NOT_DERIVED"));
    }

    #[test]
    fn laravel_legacy_strings_and_modifiers() {
        let inv = php_routes(&[
            (
                "app.php",
                r"namespace App\Http\Controllers;
class TaskController { function index() {} }
class Page { function show() {} }",
            ),
            (
                "admin.php",
                r"namespace Admin; class Page { function show() {} }",
            ),
            (
                "web.php",
                r"
Route::domain('x')->as('app.')->scopeBindings()->prefix('v')->group(function () {
    Route::get('tasks','TaskController@index');
    Route::controller('TaskController')->group(function () { Route::get('group','index'); });
    Route::get('ambiguous','Page@show');
    Route::get('missing',[TaskController::class, 'index']);
    Route::get('absent','Wrong\TaskController@index');
});
Route::namespace('Admin')->group(function () {
    Route::get('admin', 'Page@show');
    Route::get('array', [C::class,'show']);
});
Route::group(['namespace'=>'App\Http\Controllers'], function () {
    Route::get('page','Page@show');
});
Route::domain('api')->withoutScopedBindings()->prefix('files')->group('child.php');",
            ),
            (
                "child.php",
                "Route::get('included','TaskController@index');",
            ),
        ]);
        assert_routes(
            &inv,
            &[
                "/v/tasks -> TaskController.index",
                "/v/group -> TaskController.index",
                "/admin -> Page.show",
                "/array -> C.show",
                "/page -> Page.show",
                "/files/included -> TaskController.index",
            ],
        );
        let rows = laravel(&inv, &mut Vec::new());
        assert!(rows
            .iter()
            .any(|r| r.to_id.ends_with("/admin") && r.from_id.ends_with(":Admin.Page.show")));
    }

    #[test]
    fn laravel_nested_resources() {
        let inv = php_routes(&[(
            "web.php",
            r"
Route::prefix('api')->group(function () {
    Route::resource('photos.comments', C::class)->only(['index','edit','show']);
    Route::apiResource('statuses.boxes', C::class)->only(['show']);
    Route::resource('news', C::class)->only(['show']);
});",
        )]);
        assert_routes(
            &inv,
            &[
                "/api/photos/{photo}/comments -> C.index",
                "/api/photos/{photo}/comments/{comment} -> C.show",
                "/api/photos/{photo}/comments/{comment}/edit -> C.edit",
                "/api/statuses/{status}/boxes/{box} -> C.show",
                "/api/news/{news} -> C.show",
            ],
        );
    }

    #[test]
    fn laravel_dynamic_mount_keeps_loader_location() {
        let inv = php_routes(&[
            (
                "a/web.php",
                "Route::prefix($x)->group(__DIR__ . '/shared.php');",
            ),
            ("a/shared.php", "Route::get('hidden','C@index');"),
            ("b/shared.php", "Route::get('visible','C@index');"),
            ("direct.php", "Route::prefix($x)->get('bad','C@index');"),
            (
                "resource.php",
                "Route::controller($x)->resource('photos', C::class);",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(
            rows.iter().map(|r| r.to_id.as_str()).collect::<Vec<_>>(),
            ["external:route:/visible"]
        );
        assert_eq!(
            failures
                .iter()
                .map(|f| f.file_path.as_str())
                .collect::<Vec<_>>(),
            ["a/shared.php", "a/web.php", "direct.php", "resource.php"]
        );
    }

    #[test]
    fn laravel_timeout_only_affects_known_route_targets() {
        let inv = php_routes(&[
            ("ordinary.php", ""),
            ("child.php", ""),
            ("web.php", "Route::group('child.php');"),
        ]);
        for file in &inv.files[..2] {
            file.namespace_sites
                .set(Err(Box::new(Diagnostic {
                    code: "E_PARSE_TIMEOUT".into(),
                    ..Default::default()
                })))
                .unwrap();
        }
        let mut failures = Vec::new();
        assert!(laravel(&inv, &mut failures).is_empty());
        assert_eq!(
            failures
                .iter()
                .map(|f| f.file_path.as_str())
                .collect::<Vec<_>>(),
            ["child.php"]
        );
    }

    #[test]
    fn laravel_include_depth_limit() {
        let mut inv = php_routes(&[("65.php", "Route::get('too-deep','C@index');")]);
        for i in 0..65 {
            let next = i + 1;
            let source = format!(
                "<?php Route::group(__DIR__ . '/{next}.php');
                Route::get('ok-{i}','C@index');"
            );
            inv.files.push(file(&format!("{i}.php"), "PHP", &source));
        }
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(rows.len(), 65);
        assert!(rows.iter().any(|r| r.to_id.ends_with("/ok-64")));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].file_path, "65.php");
    }

    #[test]
    fn laravel_branching_mounts_are_bounded() {
        let mut inv = php_routes(&[
            ("9.php", "Route::get('leaf','C@index');"),
            ("plain.php", "Route::get('plain','C@show');"),
        ]);
        for i in 0..9 {
            let next = i + 1;
            let source = format!(
                "<?php Route::prefix('a')->group(__DIR__ . '/{next}.php');
                Route::prefix('b')->group(__DIR__ . '/{next}.php');"
            );
            inv.files.push(file(&format!("{i}.php"), "PHP", &source));
        }
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(rows.len(), 257);
        assert!(rows.iter().any(|r| r.to_id.ends_with("/plain")));
        assert!(failures.iter().any(|f| f.file_path == "9.php"));
    }

    #[test]
    fn laravel_resource_parameters() {
        let inv = php_routes(&[(
            "web.php",
            r"
Route::resource('photos', C::class)->parameters(['photos'=>'image'])->only(['show']);
Route::apiResource('photos.comments', C::class)->parameters(['photos'=>'image', 'comments'=>'reply'])->only(['index','show']);
Route::resource('posts', C::class)->parameter('posts','entry')->only(['edit']);
Route::resource('photos', C::class)->only(['edit']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/photos/{image} -> C.show",
                "/photos/{image}/comments -> C.index",
                "/photos/{image}/comments/{reply} -> C.show",
                "/posts/{entry}/edit -> C.edit",
                "/photos/{photo}/edit -> C.edit",
            ],
        );
        let inv = php_routes(&[(
            "bad.php",
            "Route::resource('photos', C::class)->parameters($map);",
        )]);
        let mut failures = Vec::new();
        assert!(laravel(&inv, &mut failures).is_empty());
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].file_path, "bad.php");
    }

    #[test]
    fn laravel_short_mount_wins() {
        let mut inv = php_routes(&[
            ("z.php", "Route::group('1.php');"),
            ("a.php", "Route::group('64.php');"),
            ("64.php", "Route::group('leaf.php');"),
            ("leaf.php", "Route::get('leaf','C@index');"),
        ]);
        for i in 1..64 {
            let src = format!("<?php Route::group('{}.php');", i + 1);
            inv.files.push(file(&format!("{i}.php"), "PHP", &src));
        }
        assert_routes(&inv, &["/leaf -> C.index"]);
    }

    #[test]
    fn laravel_nested_prefix_leaves_sibling_routes_unchanged() {
        let inv = php_routes(&[(
            "web.php",
            r"
Route::prefix('shared')->group(function () {
    Route::get('a','C@index');
    Route::prefix('inner')->get('b','C@index');
    Route::get('c','C@index');
});",
        )]);
        assert_routes(
            &inv,
            &[
                "/shared/a -> C.index",
                "/shared/inner/b -> C.index",
                "/shared/c -> C.index",
            ],
        );
    }

    #[test]
    fn laravel_dynamic_namespace_mount() {
        let mut inv = php_routes(&[
            (
                "Provider.php",
                r"Route::middleware('web')->namespace($this->namespace)->group(base_path('routes/web.php'));
            Route::group(['prefix'=>'api','namespace'=>$ns],function(){ Route::get('users','UserController@index'); });",
            ),
            (
                "routes/web.php",
                r"Route::get('users','UserController@index');
            Route::get('literal',[C::class,'index']);
            Route::get('ambiguous','Page@index');",
            ),
            (
                "User.php",
                r"namespace App\Http\Controllers; class UserController {function index(){}} class Page {function index(){}}",
            ),
            (
                "Other.php",
                r"namespace Other; class Page {function index(){}}",
            ),
        ]);
        inv.manifests.insert("artisan".into(), Default::default());
        assert_routes(
            &inv,
            &[
                "/users -> UserController.index",
                "/literal -> C.index",
                "/api/users -> UserController.index",
            ],
        );
    }

    #[test]
    fn laravel_legacy_namespace_preserves_qualified_handlers() {
        let inv = php_routes(&[
            ("app.php", r"namespace App; class C { function show() {} }"),
            (
                "other.php",
                r"namespace Other; class C { function show() {} }",
            ),
            (
                "tools.php",
                r"namespace AppTools; class C { function show() {} }",
            ),
            (
                "routes.php",
                r"
Route::namespace('App')->group(function () {
    Route::get('x', 'App\C@show');
    Route::get('tools', 'AppTools\C@show');
    Route::get('relative', 'C@show');
    Route::get('absolute', '\Other\C@show');
    Route::get('missing', 'App\Missing@show');
    Route::get('constant', [C::class, 'show']);
});",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        let actual: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.to_id.as_str(),
                    row.from_id.rsplit(':').next().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            actual,
            [
                ("external:route:/absolute", "Other.C.show"),
                ("external:route:/constant", "C.show"),
                ("external:route:/relative", "App.C.show"),
                ("external:route:/tools", "AppTools.C.show"),
                ("external:route:/x", "App.C.show"),
            ]
        );
    }

    #[test]
    fn laravel_legacy_namespace_distinguishes_nested_groups_from_controller_strings() {
        let inv = php_routes(&[
            (
                "page.php",
                r"namespace App; class Page { function show() {} }",
            ),
            (
                "nested.php",
                r"namespace App\App; class Page { function show() {} }",
            ),
            (
                "routes.php",
                r"
Route::namespace('App')->group(function () {
    Route::get('qualified', 'App\Page@show');
    Route::namespace('App')->group(function () {
        Route::get('nested', 'Page@show');
    });
});",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].to_id, "external:route:/nested");
        assert!(rows[0].from_id.ends_with(":App.App.Page.show"));
        assert_eq!(rows[1].to_id, "external:route:/qualified");
        assert!(rows[1].from_id.ends_with(":App.Page.show"));
    }

    #[test]
    fn laravel_relative_legacy_namespace() {
        let inv = php_routes(&[
            (
                "A.php",
                r"namespace App\Http\Controllers\Admin; class UserController {function index(){}} class Page {function index(){}}",
            ),
            (
                "B.php",
                r"namespace Other\Admin; class Page {function show(){}}",
            ),
            (
                "C2.php",
                r"namespace Other\NotAdmin; class UserController {function index(){}}",
            ),
            (
                "web.php",
                r"
Route::get('direct','Admin\UserController@index');
Route::namespace('Admin')->group(fn() => Route::get('arrow','UserController@index'));
Route::group(['namespace'=>'Admin'],function(){Route::get('array','UserController@index');});
Route::get('ambiguous','Admin\Page@index');
Route::get('absolute','\Admin\UserController@index');
Route::get('constant',[Admin\UserController::class,'index']);",
            ),
        ]);
        assert_routes(
            &inv,
            &[
                "/direct -> UserController.index",
                "/arrow -> UserController.index",
                "/array -> UserController.index",
            ],
        );
    }

    #[test]
    fn laravel_empty_prefix_segments_preserve_the_parent_path() {
        let inv = php_routes(&[(
            "web.php",
            r"
Route::prefix('a')->group(function () {
    Route::prefix('/')->group(function () {
        Route::prefix('b')->get('x', 'C@index');
    });
    Route::group(['prefix' => ''], function () {
        Route::prefix('/c/')->get('y', 'C@show');
    });
    Route::prefix('d')->get('z', 'C@index');
});",
        )]);
        assert_routes(
            &inv,
            &["/a/b/x -> C.index", "/a/c/y -> C.show", "/a/d/z -> C.index"],
        );
    }

    #[test]
    fn laravel_prefix_limit_preserves_valid_siblings() {
        let prefix = "a".repeat(4096);
        let source = format!(
            r"
Route::prefix('{prefix}')->group(function () {{
    Route::prefix('')->get('ok','C@index');
    Route::prefix('b')->group(function () {{ Route::get('overflow','C@index'); }});
    Route::controller(C::class)->get('sibling','show');
}});
Route::get('root','C@index');"
        );
        let inv = php_routes(&[("web.php", &source)]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].file_path, "web.php");
        assert_eq!(failures[0].code, "E_LARAVEL_ROUTE_NOT_DERIVED");
        assert_eq!(rows.len(), 3);
        for path in [
            format!("/{prefix}/ok"),
            format!("/{prefix}/sibling"),
            "/root".into(),
        ] {
            assert!(rows
                .iter()
                .any(|r| r.to_id == format!("external:route:{path}")));
        }
    }

    #[test]
    fn laravel_prefix_limit_excludes_oversized_mounts_and_routes() {
        let prefix = "a".repeat(4097);
        let web = format!(
            r"
Route::prefix('{prefix}')->group(function () {{
    Route::controller(C::class)->get('hidden','index');
    Route::prefix('x')->group('blocked.php');
}});
Route::prefix('api')->group('child.php');"
        );
        let child = format!(
            r"
Route::prefix('{}')->get('hidden','C@index');
Route::prefix('{}')->group('grandchild.php');
Route::get('ok','C@index');",
            &prefix[..4093],
            &prefix[..4093]
        );
        let inv = php_routes(&[
            ("web.php", &web),
            ("blocked.php", "Route::get('blocked','C@index');"),
            ("child.php", &child),
            ("grandchild.php", "Route::get('deep','C@index');"),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/api/ok");
        assert_eq!(
            failures
                .iter()
                .map(|f| f.file_path.as_str())
                .collect::<Vec<_>>(),
            ["blocked.php", "child.php", "grandchild.php", "web.php"]
        );
        assert!(failures
            .iter()
            .all(|f| f.code == "E_LARAVEL_ROUTE_NOT_DERIVED" && f.effect_scope == "file"));
    }

    #[test]
    fn laravel_namespace_relative_class_bypasses_imports() {
        let inv = php_routes(&[
            ("app.php", r"namespace App; class C {function show(){}}"),
            ("other.php", r"namespace Other; class C {function show(){}}"),
            (
                "routes.php",
                r"namespace App;
use Other\C;
\Route::get('relative', [namespace\C::class, 'show']);
\Route::get('alias', [C::class, 'show']);
\Route::get('absent', [namespace\Missing::class, 'show']);",
            ),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert!(failures.is_empty());
        assert_eq!(rows.len(), 2);
        for (path, action) in [("relative", ":App.C.show"), ("alias", ":Other.C.show")] {
            assert!(rows.iter().any(
                |r| r.to_id == format!("external:route:/{path}") && r.from_id.ends_with(action)
            ));
        }
    }

    #[test]
    fn laravel_resource_movies_and_regular_plurals() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::resource('movies', C::class)->only(['show']);
Route::apiResource('categories.movies', C::class)->only(['show']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/movies/{movie} -> C.show",
                "/categories/{category}/movies/{movie} -> C.show",
            ],
        );
    }

    #[test]
    fn laravel_resource_ie_stems_and_y_plurals() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::resource('cookies', C::class)->only(['show']);
Route::resource('pies', C::class)->only(['show']);
Route::apiResource('zombies', C::class)->only(['show']);
Route::resource('copies', C::class)->only(['show']);
Route::resource('entries.apple-pies', C::class)->only(['edit']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/cookies/{cookie} -> C.show",
                "/pies/{pie} -> C.show",
                "/zombies/{zombie} -> C.show",
                "/copies/{copy} -> C.show",
                "/entries/{entry}/apple-pies/{apple_pie}/edit -> C.edit",
            ],
        );
    }

    #[test]
    fn laravel_shallow_members_keep_collection_and_group_prefixes() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::resource('photos.comments', C::class)->shallow()->only(['show']);
Route::prefix('v1')->group(function () {
    Route::resource('admin/accounts.photos.reviews', C::class)
        ->parameter('reviews', 'note')->shallow();
});
Route::resource('users.posts', C::class)->only(['show']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/comments/{comment} -> C.show",
                "/v1/admin/accounts/{account}/photos/{photo}/reviews -> C.index",
                "/v1/admin/accounts/{account}/photos/{photo}/reviews/create -> C.create",
                "/v1/admin/accounts/{account}/photos/{photo}/reviews -> C.store",
                "/v1/admin/reviews/{note} -> C.show",
                "/v1/admin/reviews/{note}/edit -> C.edit",
                "/v1/admin/reviews/{note} -> C.update",
                "/v1/admin/reviews/{note} -> C.destroy",
                "/users/{user}/posts/{post} -> C.show",
            ],
        );
    }

    #[test]
    fn laravel_shallow_options_and_overrides() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::apiResource('users.notes', C::class, ['shallow'=>true])->only(['index','show','edit']);
Route::resource('users', C::class, ['shallow'=>true])->only(['show']);
Route::resource('posts.tags', C::class, ['shallow'=>true])->shallow(false)->only(['edit']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/users/{user}/notes -> C.index",
                "/notes/{note} -> C.show",
                "/users/{user} -> C.show",
                "/posts/{post}/tags/{tag}/edit -> C.edit",
            ],
        );
    }

    #[test]
    fn laravel_resource_options_filter_before_expansion() {
        let inv = php_routes(&[(
            "routes.php",
            r"
Route::resource('photos', C::class, ['only'=>['index']]);
Route::apiResource('posts', C::class, ['except'=>['store','update','destroy'], 'parameters'=>['posts'=>'entry']]);
Route::resource('users', C::class, ['only'=>['show','edit']])->except(['edit']);",
        )]);
        assert_routes(
            &inv,
            &[
                "/photos -> C.index",
                "/posts -> C.index",
                "/posts/{entry} -> C.show",
                "/users/{user} -> C.show",
            ],
        );
    }

    #[test]
    fn laravel_unsupported_resource_options_exclude_only_their_routes() {
        let inv = php_routes(&[
            (
                "dynamic.php",
                "Route::resource('photos', C::class, $options);",
            ),
            (
                "unknown.php",
                "Route::resource('users', C::class, ['unknown'=>true]);",
            ),
            (
                "shallow.php",
                "Route::resource('users.posts', C::class)->shallow($flag);",
            ),
            ("control.php", "Route::get('visible','C@index');"),
        ]);
        let mut failures = Vec::new();
        let rows = laravel(&inv, &mut failures);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_id, "external:route:/visible");
        assert_eq!(
            failures
                .iter()
                .map(|f| f.file_path.as_str())
                .collect::<Vec<_>>(),
            ["dynamic.php", "shallow.php", "unknown.php"]
        );
    }
}
