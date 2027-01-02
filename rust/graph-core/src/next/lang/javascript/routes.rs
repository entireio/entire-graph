//! JavaScript registrations have two emission points. Named handlers on app,
//! server and fastify precede literal inference. Router and plugin mounts
//! follow it. A mounted route must never suppress an earlier literal.
use super::*;

pub(crate) fn http_verb(name: &str) -> bool {
    matches!(
        name,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
    )
}

fn axios_instance(source: &str, name: &str) -> bool {
    let declaration = re!(r"(?m)^\s*(?:const|let|var)\s+([\w$]+)\s*=\s*axios\.create\s*\(");
    declaration
        .captures_iter(source)
        .any(|instance| &instance[1] == name)
}

// Inspect the resolved export. Server and client helpers can share a module.
pub(crate) fn client_wrapper(name: &str, source: &str) -> bool {
    let wrapper = re!(
        r"(?m)^\s*export\s+(?:(?:async\s+)?function\s+|(?:const|let|var)\s+)(get|post|put|patch|delete|head|options)\s*(?:=\s*(?:async\s+)?)?(?:<[^>\n]+>\s*)?(?:\([^)]*\)|[\w$]+)\s*(?::\s*[^={;\n]+)?\s*(?:=>\s*)?(?:\{\s*return\s+)?(?:await\s+)?([\w$]+)(?:\.(\w+))?\s*(?:<[^>\n]+>\s*)?\("
    );
    // An example in a comment or string is neither a client wrapper
    // nor evidence that its receiver is an Axios instance.
    let code = resolver::masked(source);
    let found = wrapper.captures_iter(&code).any(|m| {
        let method = m.get(3).map_or("", |v| v.as_str());
        let receiver = &m[2];
        &m[1] == name
            && ((receiver == "fetch" && method.is_empty())
                || receiver == "axios"
                || (method == name && axios_instance(&code, receiver)))
    });
    found
}

// Mask only the imported client call. A router registration on the
// same line must still reach the literal fallback.
pub(crate) fn mask_clients(
    block: &str,
    imports: &imports::Bindings,
    from: &Symbol,
) -> Option<String> {
    if imports.is_empty() {
        return None;
    }
    let mut masked: Option<Vec<u8>> = None;
    let mut params = None;
    for c in re!(r"\b(get|post|put|patch|delete|head|options)\s*\(").captures_iter(block) {
        let Some(binding) = imports.get(&c[1]) else {
            continue;
        };
        let Some(m) = c.get(0) else {
            continue;
        };
        if block[..m.start()].trim_end().ends_with('.')
            || !binding.js_client
            || params
                .get_or_insert_with(|| crate::edges::flows::params(from))
                .contains(&c[1])
        {
            continue;
        }
        if let Some(end) = delimiter(&block[m.end()..], ')') {
            let bytes = masked.get_or_insert_with(|| block.as_bytes().to_owned());
            for b in &mut bytes[m.start()..=m.end() + end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
    }
    masked.and_then(|s| String::from_utf8(s).ok())
}

struct Route<'a> {
    receiver: &'a str,
    path: String,
    handler: &'a str,
}
struct Mount<'a> {
    receiver: &'a str,
    prefix: String,
    target: &'a str,
}

fn path(expr: &str, values: &Values) -> Option<String> {
    expression(expr, values)
        .filter(|s| s.starts_with('/'))
        .map(|s| normalize(&s))
}

fn prefix(options: &str) -> Option<&str> {
    re!(r"(?i)\bprefix\s*:\s*([^,\n}]+)")
        .captures(options)?
        .get(1)
        .map(|m| m.as_str())
}

fn routes<'a>(block: &'a str, values: &Values) -> Vec<Route<'a>> {
    let mut prefixes = HashMap::new();
    for c in re!(r"(?is)\b(?:const|let|var)?\s*([A-Za-z_$][\w$]*)\s*=\s*new\s+(?:[A-Za-z_$][\w$]*\.)?(?:Router|KoaRouter)\s*\(\s*\{([^}]*)\}\s*\)").captures_iter(block) {
        let options = c[2].trim();
        if let Some(value) = prefix(options)
            .or_else(|| re!(r"(?:^|,)\s*prefix\s*(?:,|$)").is_match(options).then_some("prefix"))
            .and_then(|expr| path(expr, values)) {
            let Some(name) = c.get(1) else { continue; };
            prefixes.insert(name.as_str(), value);
        }
    }
    re!(r"(?i)\b([A-Za-z_$][\w$]*)\.(?:get|post|put|patch|delete|head|options)\s*\(\s*([^,\n)]+)(?:\s*,\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?))?")
        .captures_iter(block).filter_map(|c| {
            let receiver = c.get(1)?.as_str();
            let mut route = path(&c[2], values)?;
            if let Some(base) = prefixes.get(receiver) {
                route = join(base, &route);
            }
            Some(Route { receiver, path: route, handler: c.get(3).map_or("", |m| m.as_str()) })
        }).collect()
}

fn mounts<'a>(block: &'a str, values: &Values) -> Vec<Mount<'a>> {
    let mut out = Vec::new();
    for pattern in [
        re!(
            r"\b([A-Za-z_$][\w$]*)\.(?:use|route)\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)"
        ),
        re!(
            r"\b([A-Za-z_$][\w$]*)\.use\s*\(\s*mount\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\.routes\s*\(\s*\)\s*\)\s*\)"
        ),
    ] {
        for c in pattern.captures_iter(block) {
            if let Some(prefix) = path(&c[2], values) {
                let (Some(receiver), Some(target)) = (c.get(1), c.get(3)) else {
                    continue;
                };
                out.push(Mount {
                    receiver: receiver.as_str(),
                    prefix,
                    target: target.as_str(),
                });
            }
        }
    }
    for c in re!(r"\b([A-Za-z_$][\w$]*)\.use\s*\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\.routes\s*\(\s*\)\s*\)").captures_iter(block) {
        let Some(receiver) = c.get(1) else { continue; };
        let Some(target) = c.get(2) else { continue; };
        out.push(Mount {receiver: receiver.as_str(), prefix: "/".into(), target: target.as_str()});
    }
    out
}

fn plugins<'a>(block: &'a str, values: &Values) -> Vec<Mount<'a>> {
    re!(r"(?is)\b[A-Za-z_$][\w$]*\.register\s*\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\s*,\s*\{([^}]*)\}")
        .captures_iter(block).filter_map(|c| {
            Some(Mount { receiver: "", prefix: path(prefix(&c[2])?, values)?, target: c.get(1)?.as_str() })
        }).collect()
}

fn may_mount(block: &str) -> bool {
    block.contains(".use") || block.contains(".route")
}
pub(super) fn composed<'a>(
    block: &str,
    values: impl FnOnce() -> &'a Values,
    seen: &mut BTreeSet<String>,
) {
    if !may_mount(block) {
        return;
    }
    let values = values();
    let mounts = mounts(block, values);
    if mounts.is_empty() {
        return;
    }
    let routes = routes(block, values);
    if routes.is_empty() {
        return;
    }
    let mut prefixes = HashMap::<&str, String>::new();
    for _ in 0..=mounts.len() {
        let mut changed = false;
        for mount in &mounts {
            let base = prefixes.get(mount.receiver).map_or("", String::as_str);
            let path = join(base, &mount.prefix);
            if prefixes
                .get(mount.target)
                .is_some_and(|p| p.len() >= path.len())
            {
                continue;
            }
            prefixes.insert(mount.target, path);
            changed = true;
        }
        if !changed {
            break;
        }
    }
    for route in routes {
        if let Some(prefix) = prefixes.get(route.receiver) {
            seen.insert(join(prefix, &route.path));
        }
    }
}

fn filenames(f: &File) -> bool {
    matches!(
        extension(&f.path).to_ascii_lowercase().as_str(),
        "js" | "ts" | "jsx" | "tsx"
    )
}

#[derive(Default)]
struct Handlers<'a>(HashMap<&'a str, &'a Symbol>);

impl<'a> Handlers<'a> {
    fn new(f: &'a File) -> Self {
        let mut handlers = Self::default();
        for s in f.symbols.iter().filter(|s| !is_type(s)) {
            for name in [&s.name, &s.qualified_name] {
                if !name.is_empty() {
                    handlers.0.entry(name).or_insert(s);
                }
            }
        }
        handlers
    }
    fn resolve(&self, name: &str) -> Option<&'a Symbol> {
        if let Some(&symbol) = self.0.get(name) {
            return Some(symbol);
        }
        let (_, member) = name.split_once('.')?;
        let mut candidates = self.0.iter().filter_map(|(&name, &s)| {
            (name == member || name.rsplit_once('.').is_some_and(|(_, v)| v == member)).then_some(s)
        });
        let first = candidates.next()?;
        candidates.all(|s| s.id == first.id).then_some(first)
    }
}

const DIRECT: &str = "JavaScript route registration resolved to local handler";
const LOCAL: &str = "JavaScript router route resolved through local router mount";
const IMPORTED: &str = "JavaScript router route resolved through local imported router mount";
const PLUGIN: &str = "Fastify plugin route resolved through local imported register prefix";
fn edge(s: &Symbol, path: &str, reason: &str, detail: &str) -> Relation {
    let kind = match reason {
        DIRECT => "js_direct_route",
        PLUGIN => "fastify_plugin_register",
        _ => "js_router_mount",
    };
    Relation {
        from_id: s.id.clone(),
        to_id: format!("external:route:{path}"),
        kind: "HANDLES_ROUTE".into(),
        confidence: 0.82,
        reason: reason.into(),
        relation_scope: "external".into(),
        resolution: if matches!(reason, IMPORTED | PLUGIN) {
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
pub(crate) fn direct(inv: &Inventory) -> Vec<Relation> {
    let mut rows = Vec::new();
    for f in inv.files.iter().filter(|f| filenames(f)) {
        let src = String::from_utf8_lossy(&f.content);
        if !re!(r"(?i)\b(?:app|server|fastify)\.(?:get|post|put|patch|delete|head|options)\s*\(")
            .is_match(&src)
        {
            continue;
        }
        let handlers = Handlers::new(f);
        for route in routes(&src, &constants(&src)) {
            if matches!(
                route.receiver.to_ascii_lowercase().as_str(),
                "app" | "server" | "fastify"
            ) {
                if let Some(s) = handlers.resolve(route.handler) {
                    let detail = format!("{}.{} -> {}", route.receiver, route.path, route.handler);
                    rows.push(edge(s, &route.path, DIRECT, &detail));
                }
            }
        }
    }
    ordered(rows)
}

struct Binding {
    local: String,
    imported: String,
    module: String,
    namespace: bool,
}

fn bindings(source: &str, values: &Values) -> Vec<Binding> {
    let mut bindings = Vec::new();
    for (pattern, named, namespace, dynamic) in [
        (
            re!(r#"(?m)^\s*import\s+(?:type\s+)?\{([^}]+)\}\s+from\s+['"]([^'"]+)['"]"#),
            true,
            false,
            false,
        ),
        (
            re!(r#"(?m)^\s*import\s+(?:type\s+)?([A-Za-z_$][\w$]*)\s+from\s+['"]([^'"]+)['"]"#),
            false,
            false,
            false,
        ),
        (
            re!(r#"(?m)^\s*import\s+\*\s+as\s+([A-Za-z_$][\w$]*)\s+from\s+['"]([^'"]+)['"]"#),
            false,
            true,
            false,
        ),
        (
            re!(r"\b(?:const|let|var)\s+\{([^}]+)\}\s*=\s*require\s*\(\s*([^\n)]+)\s*\)"),
            true,
            false,
            true,
        ),
        (
            re!(
                r"\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(?:await\s+)?(?:require|import)\s*\(\s*([^\n)]+)\s*\)"
            ),
            false,
            false,
            true,
        ),
    ] {
        for c in pattern.captures_iter(source) {
            let module = if dynamic {
                let Some(module) = expression(&c[2], values) else {
                    continue;
                };
                module
            } else {
                c[2].to_string()
            };
            for item in c[1].split(',') {
                let (imported, local) = if named {
                    imports::names(item)
                } else if dynamic || namespace {
                    ("", item)
                } else {
                    ("default", item)
                };
                if !local.is_empty() && !module.is_empty() {
                    bindings.push(Binding {
                        local: local.into(),
                        imported: imported.into(),
                        module: module.clone(),
                        namespace,
                    });
                }
            }
        }
    }
    bindings
}

fn default_export(source: &str) -> Option<&str> {
    if let Some(c) = re!(r"(?m)^\s*export\s+default\s+([A-Za-z_$][\w$]*)\s*;?\s*$").captures(source)
    {
        return c.get(1).map(|m| m.as_str());
    }
    for c in re!(r"(?m)^\s*export\s*\{([^}]+)\}").captures_iter(source) {
        for item in c.get(1)?.as_str().split(',') {
            let (imported, local) = imports::names(item);
            if imported == "default" && !local.is_empty() {
                return Some(local);
            }
        }
    }
    for pattern in [
        re!(r"(?m)^\s*module\.exports\s*=\s*([A-Za-z_$][\w$]*)\s*;?\s*$"),
        re!(r"(?m)^\s*exports\.default\s*=\s*([A-Za-z_$][\w$]*)\s*;?\s*$"),
    ] {
        if let Some(c) = pattern.captures(source) {
            return c.get(1).map(|m| m.as_str());
        }
    }
    None
}

// Build the route table only for mounted files. Most JS files participate
// neither as routers nor as Fastify plugins.
struct Router<'a> {
    handlers: Handlers<'a>,
    default: Option<&'a str>,
    routes: Vec<Route<'a>>,
    plugins: HashMap<&'a str, Vec<Route<'a>>>,
}

impl<'a> Router<'a> {
    fn new(f: &'a File, source: &'a str) -> Self {
        let values = constants(source);
        let mut plugins = HashMap::<&str, Vec<Route>>::new();
        let lines = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect::<Vec<_>>();
        for s in f.symbols.iter().filter(|s| !is_type(s)) {
            let Some(&start) = lines.get(s.start_line.wrapping_sub(1)) else {
                continue;
            };
            let end = lines
                .get(s.end_line)
                .map_or(source.len(), |i| i.saturating_sub(1));
            if let Some(block) = source.get(start..end) {
                for route in routes(block, &values)
                    .into_iter()
                    .filter(|r| !r.handler.is_empty())
                {
                    plugins.entry(&s.name).or_default().push(route);
                }
            }
        }
        Self {
            handlers: Handlers::new(f),
            default: default_export(source),
            routes: routes(source, &values),
            plugins,
        }
    }
    fn collect(&self, receiver: &str, prefix: &str, reason: &str, out: &mut Vec<Relation>) {
        let plugin = reason == PLUGIN;
        let candidates = if plugin {
            let Some(routes) = self.plugins.get(receiver) else {
                return;
            };
            routes
        } else {
            &self.routes
        };
        for route in candidates {
            if !plugin && route.receiver != receiver {
                continue;
            }
            if let Some(handler) = self.handlers.resolve(route.handler) {
                let detail = format!("{prefix} + {receiver}.{}", route.path);
                out.push(edge(handler, &join(prefix, &route.path), reason, &detail));
            }
        }
    }
}

pub(crate) fn mounted(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut rows = Vec::new();
    let mut known = structure::Index::default();
    let mut sources = HashMap::new();
    for (idx, f) in inv.files.iter().enumerate().filter(|(_, f)| filenames(f)) {
        known.push_file(&f.path, idx);
        sources.insert(idx, String::from_utf8_lossy(&f.content));
    }
    let mut routers = HashMap::new();
    for (idx, f) in inv.files.iter().enumerate() {
        let Some(src) = sources.get(&idx) else {
            continue;
        };
        if !may_mount(src) && !re!(r"(?i)\.register\s*\(").is_match(src) {
            continue;
        }
        let values = constants(src);
        let mounts = mounts(src, &values);
        let plugins = plugins(src, &values);
        if mounts.is_empty() && plugins.is_empty() {
            continue;
        }
        let bindings = bindings(src, &values);
        for mount in mounts.into_iter().chain(plugins) {
            let (local, member) = mount.target.split_once('.').unwrap_or((mount.target, ""));
            let plugin = mount.receiver.is_empty();
            if !plugin {
                let router = routers.entry(idx).or_insert_with(|| Router::new(f, src));
                router.collect(
                    if member.is_empty() { local } else { member },
                    &mount.prefix,
                    LOCAL,
                    &mut rows,
                );
            }
            for b in bindings.iter().filter(|b| b.local == local) {
                let Some(i) = known.import(&f.path, &b.module).filter(|i| *i != idx) else {
                    continue;
                };
                let router = routers
                    .entry(i)
                    .or_insert_with(|| Router::new(&inv.files[i], &sources[&i]));
                let mut receiver = if b.namespace {
                    member
                } else {
                    b.imported.as_str()
                };
                if matches!(receiver, "" | "default") {
                    receiver = router.default.unwrap_or(receiver);
                }
                if receiver.is_empty() {
                    receiver = local;
                }
                router.collect(
                    receiver,
                    &mount.prefix,
                    if plugin { PLUGIN } else { IMPORTED },
                    &mut rows,
                );
            }
        }
    }
    for row in ordered(rows) {
        emit(row);
    }
}

fn decorators(src: &str, offsets: &[usize], s: &Symbol, controller: bool) -> BTreeSet<String> {
    let mut routes = BTreeSet::new();
    annotation_lines(src, offsets, s, '@', |line| {
        for c in re!(r"(?i)@(?:[A-Za-z_$][\w$]*\.)?(Controller|Get|Post|Put|Patch|Delete|Head|Options|All)\s*(?:\((.*)\))?").captures_iter(line) {
            if controller != c[1].eq_ignore_ascii_case("controller") {continue;}
            let args = c.get(2).map_or("",|m|m.as_str().trim());
            let literal = re!(r#"^\s*(?:"([^"]*)"|'([^']*)'|\x60([^\x60]*)\x60)"#).captures(args)
                .or_else(|| re!(r#"(?i)\bpath\s*:\s*(?:"([^"]*)"|'([^']*)'|\x60([^\x60]*)\x60)"#).captures(args));
            let path = literal.as_ref().and_then(|c|c.iter().skip(1).flatten().next()).map_or("",|m|m.as_str().trim());
            if !controller || !path.is_empty() {routes.insert(join("",path));}
        }
    });
    routes
}

pub(super) fn nest(
    src: &str,
    s: &Symbol,
    symbols: &[Symbol],
    offsets: &[usize],
) -> Option<BTreeSet<String>> {
    if is_type(s) {
        return (!decorators(src, offsets, s, true).is_empty()).then(BTreeSet::new);
    }
    if !matches!(s.kind.as_str(), "function" | "method") {
        return None;
    }
    let paths = decorators(src, offsets, s, false);
    if paths.is_empty() {
        return None;
    }
    if !s.container_id.is_empty() {
        if let Some(owner) = symbols
            .iter()
            .find(|c| c.id == s.container_id && is_type(c))
        {
            let prefixes = decorators(src, offsets, owner, true);
            if !prefixes.is_empty() {
                return Some(
                    prefixes
                        .iter()
                        .flat_map(|prefix| paths.iter().map(move |route| join(prefix, route)))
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
    fn fixture(files: &[(&str, &str)]) -> Inventory {
        let mut inv = Inventory {
            key: "local/unit".into(),
            ..Default::default()
        };
        for &(name, source) in files {
            let mut f = File {
                path: name.into(),
                language: if name.ends_with(".ts") {
                    "TypeScript"
                } else {
                    "JavaScript"
                }
                .into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            f.symbols = crate::symbols::records(&inv.key, &f, crate::parse(&f).entities);
            inv.files.push(f);
        }
        inv
    }

    #[test]
    fn direct_registration_and_shadowed_literals() {
        let inv = fixture(&[(
            "server.js",
            r#"const express = require("express");
const app = express();
function home(req, res) { res.send("ok"); }
function install() { app.get("/hello", home); }
"#,
        )]);
        let mut rows = Vec::new();
        let mut emit = |r| rows.push(r);
        let reg = crate::syntax::registrations::resolve(&inv, &mut emit);
        crate::edges::resolve_masked(&inv, &mut emit, &reg.masks, &reg.handled);
        rows.retain(|r| r.kind == "HANDLES_ROUTE");
        assert!(reg.handled.contains("/hello"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reason, DIRECT);
        assert_eq!(rows[0].confidence, 0.82);
        assert_eq!(rows[0].resolution, "exact");
        assert!(rows[0].from_id.ends_with(":function:home"));
        assert_eq!(rows[0].to_id, "external:route:/hello");
        assert_eq!(rows[0].evidence[0].kind, "js_direct_route");
        assert_eq!(rows[0].evidence[0].detail, "app./hello -> home");
    }

    #[test]
    fn mounted_local_import_alias_default_namespace_and_plugin() {
        let inv=fixture(&[
            ("server.ts",r#"
import { users as userRoutes } from './users';
import * as services from './users';
import plugin from './plugin';
const admin = require('./admin');
const base = '/v1';
const version = path.join(base, 'api');
app.use(version, userRoutes);
app.use('/admin', admin);
app.use('/ns',services.users);
app.register(plugin, { prefix: '/books' });
function list() {}
router.get('/all', list);
app.use('/local',router);
"#),
            ("users.ts","export const users = Router();\nfunction load() {}\nusers.get('/[id]',load);\n"),
            ("admin.js","const auth = Router();\nmodule.exports = auth;\nfunction login() {}\nauth.post('/login', login);\n"),
            ("plugin.ts","function find() {}\nfunction books(server){\nserver.get('/list',find);\n}\nexport default books;\n"),
        ]);
        let mut rows = Vec::new();
        mounted(&inv, &mut |r| rows.push(r));
        assert_eq!(
            rows.iter()
                .map(|r| (r.to_id.as_str(), r.reason.as_str()))
                .collect::<Vec<_>>(),
            [
                ("external:route:/admin/login", IMPORTED),
                ("external:route:/books/list", PLUGIN),
                ("external:route:/local/all", LOCAL),
                ("external:route:/ns/{id}", IMPORTED),
                ("external:route:/v1/api/{id}", IMPORTED),
            ]
        );
        assert_eq!(rows[2].resolution, "exact");
        assert_eq!(rows[3].resolution, "import_resolved");
    }

    #[test]
    fn constructor_prefix_and_nested_composition() {
        let block = "const prefix = ['/v2','staff'].join('/');\nconst api = new Router({prefix});\nroot.use('/root', v1);\nv1.use('/more', api);\napi.get('/list', list);";
        let values = constants(block);
        let mut seen = BTreeSet::new();
        composed(block, || &values, &mut seen);
        assert_eq!(seen, BTreeSet::from(["/root/more/v2/staff/list".into()]));
    }

    #[test]
    fn nest_method_prefix_and_controller_suppression() {
        let src = "@Controller({path:'users'})\nclass Users {\n@Get(':id')\nfind() {}\n}\n";
        let offsets = std::iter::once(0)
            .chain(src.match_indices('\n').map(|(i, _)| i + 1))
            .collect::<Vec<_>>();
        let owner = Symbol {
            kind: "class".into(),
            id: "controller".into(),
            start_line: 2,
            ..Default::default()
        };
        let method = Symbol {
            kind: "method".into(),
            container_id: owner.id.as_str().into(),
            start_line: 4,
            ..Default::default()
        };
        assert_eq!(nest(src, &owner, &[], &offsets), Some(BTreeSet::new()));
        assert_eq!(
            nest(src, &method, &[owner], &offsets),
            Some(BTreeSet::from(["/users/:id".into()]))
        );
    }
}
