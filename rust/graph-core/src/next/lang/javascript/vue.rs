// Vue component options, instance events and string references to Vuex.
// The ordinary JS passes handle all other calls in the script view.
use super::*;

#[path = "templates.rs"]
pub(super) mod templates;

type Bindings = HashMap<String, (&'static str, String)>;
type Methods<'a> = HashMap<&'a str, HashMap<&'a str, &'a Symbol>>;
struct Parent<'a> {
    target: &'a Symbol,
    name: String,
    extends: bool,
    resolution: &'static str,
}
#[derive(Default)]
pub(super) struct Vue<'a> {
    globals: templates::Registry<'a>,
    pub(super) scripts: HashMap<&'a str, crate::syntax::js_scopes::VueScript>,
    parents: HashMap<&'a str, Vec<Parent<'a>>>,
    owners: HashMap<&'a str, Vec<&'a Symbol>>,
    external: HashMap<&'a str, Vec<&'a Symbol>>,
    factories: ByName<'a>,
    declarations: HashMap<(&'a str, usize), &'a Symbol>,
    store: bool,
    members: HashMap<(&'static str, String), Option<&'a Symbol>>,
    scopes: HashMap<&'a str, String>,
}
fn source(f: &File) -> &str {
    std::str::from_utf8(&f.content).unwrap_or("")
}
fn component(f: &File) -> Option<&Symbol> {
    f.symbols.iter().find(|s| s.kind == "component")
}
fn target<'a>(
    inv: &'a Inventory,
    modules: &modules::Modules,
    from: &File,
    spec: &str,
) -> Option<(&'a File, &'static str)> {
    if let Some((i, ..)) = modules.resolve(&from.path, spec) {
        return Some((&inv.files[i], "import_resolved"));
    }
    let suffix = ["~@/", "@/", "~/"]
        .iter()
        .find_map(|pre| spec.strip_prefix(pre))?;
    if suffix.is_empty() {
        return None;
    }
    let mut matches = inv.files.iter().filter(|f| {
        let path = if extension(suffix).is_empty() {
            if !js(&f.language) {
                return false;
            }
            let base = stem(&f.path);
            base.strip_suffix("/index").unwrap_or(base)
        } else {
            &f.path
        };
        path == suffix || path.strip_suffix(suffix).is_some_and(|p| p.ends_with('/'))
    });
    let f = matches.next()?;
    matches.next().is_none().then_some((f, "pattern"))
}
fn fields(mut body: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if body.is_empty() {
            return None;
        }
        let end = routes::delimiter(body, ',').unwrap_or(body.len());
        let field = body[..end].trim();
        body = body.get(end + 1..).unwrap_or("");
        Some(field)
    })
}
fn qualify(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.into()
    } else {
        format!("{namespace}/{name}")
    }
}
fn namespaced(code: &str) -> bool {
    re!(r"\bnamespaced\s*:\s*true\b").is_match(code)
}
impl<'a> Vue<'a> {
    pub fn new(inv: &'a Inventory, modules: &modules::Modules<'a>) -> Self {
        let mut v = Self::default();
        for f in inv.files.iter().filter(|f| !f.skip && js(&f.language)) {
            if f.symbols
                .iter()
                .any(|s| matches!(s.vue.as_deref(), Some(VueDeclaration::Factory { .. })))
            {
                for s in &f.symbols {
                    if matches!(s.vue.as_deref(), Some(VueDeclaration::Factory { .. })) {
                        v.factories.entry(&s.name).or_default().push(s);
                    }
                    v.declarations
                        .entry((f.path.as_str(), s.source_start_byte))
                        .or_insert(s);
                }
            }
        }
        if !inv.files.iter().any(|f| f.language == "Vue") {
            return v;
        }
        for f in &inv.files {
            if f.skip || !js(&f.language) {
                continue;
            }
            v.register(inv, modules, f);
            if f.language == "Vue" {
                let Some(owner) = component(f) else { continue };
                let file = if source(f).trim().is_empty() {
                    f.script_sources
                        .iter()
                        .find_map(|spec| {
                            modules.resolve(&f.path, spec).map(|(i, ..)| &inv.files[i])
                        })
                        .unwrap_or(f)
                } else {
                    f
                };
                if file.vue_setup.is_some()
                    || source(file).contains("setup")
                    || source(file).contains("components")
                    || source(file).contains("value")
                        && f.vue_template.windows(3).any(|w| w == b"ref")
                {
                    v.scripts.entry(&file.path).or_default();
                }
                if file.language == "JavaScript" || file.language == "TypeScript" {
                    for s in &file.symbols {
                        if matches!(
                            s.vue.as_deref(),
                            Some(
                                VueDeclaration::Method { .. }
                                    | VueDeclaration::Option
                                    | VueDeclaration::Computed
                            )
                        ) {
                            v.external.entry(&owner.id).or_default().push(s);
                            v.owners.entry(&s.id).or_default().push(owner);
                        }
                    }
                }
                let code = resolver::masked(source(file));
                if !code.contains("mixins") && !code.contains("extends") {
                    continue;
                }
                let bindings = imports::scan(file, source(file), modules, &mut |_| {});
                let mut add = |name: &str, extends| {
                    let local = file.symbols.iter().find(|s| {
                        s.name == name
                            && !matches!(s.kind.as_str(), "component" | "document" | "element")
                    });
                    let parent = local.map(|s| (s, "exact")).or_else(|| {
                        bindings.get(name)?.raw.iter().find_map(|spec| {
                            let (dest, resolution) = target(inv, modules, file, spec)?;
                            let symbol = if dest.language == "Vue" {
                                component(dest)
                            } else {
                                dest.symbols
                                    .iter()
                                    .find(|s| s.name == name && s.container_id.is_empty())
                            }?;
                            Some((symbol, resolution))
                        })
                    });
                    if let Some((target, resolution)) = parent {
                        v.parents.entry(&owner.id).or_default().push(Parent {
                            target,
                            name: name.into(),
                            extends,
                            resolution,
                        });
                    }
                };
                if let Some(c) =
                    re!(r"(?:^|[\s,{])extends\s*:\s*([A-Za-z_$][\w$]*)").captures(&code)
                {
                    add(&c[1], true)
                }
                if let Some(c) = re!(r"(?:^|[\s,{])mixins\s*:\s*\[([^\]]*)\]").captures(&code) {
                    for m in re!(r"[A-Za-z_$][\w$]*").find_iter(&c[1]) {
                        add(m.as_str(), false)
                    }
                }
            } else if inv.full && source(f).contains("Store") {
                let code = resolver::masked(source(f));
                if !re!(r"\bVuex\s*\.\s*Store\s*\(").is_match(&code)
                    && !(re!(r"\bcreateStore\s*\(").is_match(&code)
                        && re!(r#"(?:\bfrom\s*|\brequire\s*\(\s*)['"]vuex['"]"#)
                            .is_match(source(f)))
                {
                    continue;
                }
                v.store = true;
                let bindings = imports::scan(f, source(f), modules, &mut |_| {});
                for (key, local) in v.index(f, &code, "") {
                    let Some(dest) = bindings
                        .get(local)
                        .and_then(|b| b.raw.iter().find_map(|spec| target(inv, modules, f, spec)))
                    else {
                        continue;
                    };
                    let body = resolver::masked(source(dest.0));
                    let ns = if namespaced(&body) {
                        v.scopes.insert(&dest.0.path, key.to_owned());
                        key
                    } else {
                        ""
                    };
                    v.index(dest.0, &body, ns);
                }
            }
        }
        v
    }
    fn index<'b>(&mut self, file: &'a File, code: &'b str, ns: &str) -> Vec<(&'b str, &'b str)> {
        let mut inline = HashMap::new();
        let mut imported = vec![];
        if let Some(m) = re!(r"\bmodules\s*:\s*\{").find(code) {
            let body = &code[m.end()..];
            if let Some(end) = routes::delimiter(body, '}') {
                for field in fields(&body[..end]) {
                    let (key, value) = field
                        .split_once(':')
                        .map_or((field, field), |(k, v)| (k.trim(), v.trim()));
                    if value.starts_with('{') && namespaced(value) {
                        inline.insert(value.as_ptr() as usize - code.as_ptr() as usize, key);
                    } else if re!(r"^[A-Za-z_$][\w$]*$").is_match(value) {
                        imported.push((key, value))
                    }
                }
            }
        }
        let mut objects = HashMap::new();
        for c in re!(r"(?:\b(?:const|let|var)\s+(actions|mutations|getters)\s*=\s*\{|(?:^|[\s,{])(actions|mutations|getters)\s*:\s*\{)").captures_iter(code){
            let Some(name) = c.get(1).or_else(|| c.get(2)).map(|v| v.as_str()) else { continue; };
            let Some(full) = c.get(0) else { continue; };
            objects.insert(full.end()-1,match name{"actions"=>"action","mutations"=>"mutation",_=>"getter"});
        }
        if objects.is_empty() {
            return imported;
        }
        let mut at: HashMap<usize, Vec<_>> = HashMap::new();
        for s in &file.symbols {
            if matches!(s.kind.as_str(), "method" | "function") {
                at.entry(s.source_start_byte).or_default().push(s);
            }
        }
        let mut stack = vec![];
        for (i, b) in code.bytes().enumerate() {
            if let Some(records) = at.remove(&i) {
                if let Some(&kind) = stack.last().and_then(|pos| objects.get(pos)) {
                    let scope = stack
                        .iter()
                        .rev()
                        .nth(1)
                        .and_then(|x| inline.get(x))
                        .map_or_else(|| ns.to_owned(), |key| qualify(ns, key));
                    for s in records {
                        if !scope.is_empty() {
                            self.scopes.insert(&s.id, scope.clone());
                        }
                        self.members
                            .entry((kind, qualify(&scope, &s.name)))
                            .and_modify(|old| {
                                if old.is_some_and(|other| other.id != s.id) {
                                    *old = None
                                }
                            })
                            .or_insert(Some(s));
                    }
                }
            }
            match b {
                b'{' => stack.push(i),
                b'}' => {
                    stack.pop();
                }
                _ => {}
            }
        }
        imported
    }
    pub fn script_members(&self, inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
        if self.external.is_empty() {
            return;
        }
        for owner in inv
            .files
            .iter()
            .filter(|f| f.language == "Vue")
            .filter_map(component)
        {
            for member in self.external.get(owner.id.as_str()).into_iter().flatten() {
                emit(script_relation(
                    owner,
                    member,
                    "CONTAINS",
                    "Vue script src supplies a component option",
                    "script_src",
                    &member.file_path,
                ));
            }
        }
    }
    pub fn store_imports(
        &self,
        f: &File,
        bindings: &imports::Bindings,
    ) -> crate::syntax::js_scopes::stores::Stores<'a> {
        let mut stores = crate::syntax::js_scopes::stores::Stores::default();
        if self.factories.is_empty() || !js(&f.language) {
            return stores;
        }
        for (name, binding) in bindings {
            let exported = binding.member.as_deref().unwrap_or(name);
            if exported == "storeToRefs" && binding.raw.iter().any(|m| m == "pinia") {
                stores.refs.insert(name.clone());
            }
            let Some(candidates) = self.factories.get(exported) else {
                continue;
            };
            let mut matching = candidates
                .iter()
                .filter(|s| binding.matches_call(&f.path, &s.file_path));
            if let (Some(to), None) = (matching.next(), matching.next()) {
                stores.factories.insert(name.clone(), *to);
            }
        }
        stores
    }
    pub fn store_uses(
        &self,
        f: &File,
        stores: &mut crate::syntax::js_scopes::stores::Stores<'a>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let file_symbol = Symbol {
            id: f.id.clone(),
            file_path: f.path.as_str().into(),
            ..Default::default()
        };
        let top = component(f).unwrap_or(&file_symbol);
        let mut seen = HashSet::new();
        for u in &stores.uses {
            let Some(to) = stores.target(u, &self.declarations) else {
                continue;
            };
            let from = f
                .symbols
                .iter()
                .filter(|s| {
                    matches!(s.kind.as_str(), "function" | "method")
                        && (s.source_start_byte..s.source_end_byte).contains(&u.pos)
                })
                .max_by_key(|s| s.source_start_byte)
                .unwrap_or(top);
            let kind = if u.call { "CALLS" } else { "ACCESSES" };
            if u.factory && u.member.is_empty() {
                // The generic top-level scan uses the file ID even in an SFC.
                let owner = if from.kind == "component" {
                    &f.id
                } else {
                    &from.id
                };
                stores
                    .handled
                    .entry(owner.clone())
                    .or_default()
                    .insert(u.root.clone());
            }
            if !seen.insert((&from.id, &to.id, kind)) {
                continue;
            }
            let (reason, evidence) = if u.factory && u.member.is_empty() {
                if from.kind == "component" {
                    (
                        "Vue setup calls an imported store factory",
                        "top_level_call_site",
                    )
                } else {
                    (
                        "Vue script calls an imported store factory",
                        "store_factory",
                    )
                }
            } else {
                (
                    "Vue binding resolves to a store or composable member",
                    "store_member",
                )
            };
            let detail = if u.member.is_empty() {
                u.root.clone()
            } else {
                format!("{}.{}", u.root, u.member)
            };
            emit(script_relation(from, to, kind, reason, evidence, &detail))
        }
    }

    pub fn owners(&self, s: &Symbol) -> &[&Symbol] {
        self.owners
            .get(s.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn merge(&self, methods: &mut Methods<'a>) {
        for (id, members) in &self.external {
            for s in members {
                methods.entry(id).or_default().insert(&s.name, s);
            }
        }
        // Visit parents before children. A later mixin wins over an earlier
        // one, and a component's own declaration always takes precedence.
        let mut ids: Vec<_> = self.parents.keys().copied().collect();
        ids.sort_unstable();
        let mut visited = HashSet::new();
        for root in ids {
            let mut stack = vec![(root, false)];
            while let Some((id, ready)) = stack.pop() {
                let Some(list) = self.parents.get(id) else {
                    continue;
                };
                if ready {
                    for parent in list.iter().rev() {
                        if let Some(inherited) = methods.get(parent.target.id.as_str()).cloned() {
                            let own = methods.entry(id).or_default();
                            for (name, s) in inherited {
                                own.entry(name).or_insert(s);
                            }
                        }
                    }
                } else if visited.insert(id) {
                    stack.push((id, true));
                    stack.extend(list.iter().rev().map(|p| (p.target.id.as_str(), false)));
                }
            }
        }
    }
    pub fn parents(&self, from: &Symbol, emit: &mut dyn FnMut(Relation)) {
        for p in self.parents.get(from.id.as_str()).into_iter().flatten() {
            let reason = if p.extends {
                "Vue component names the component in its extends option"
            } else {
                "Vue component lists the mixin in its mixins option"
            };
            let mut r = resolved_call(from, p.target, 0.85, reason, "module", p.resolution);
            r.evidence = vec![Evidence::new(
                "component_option",
                &from.file_path,
                0,
                0,
                &p.name,
            )];
            if p.extends {
                r.kind = "EXTENDS".into();
                emit(r.clone());
            }
            r.kind = "INHERITS".into();
            emit(r);
        }
    }
    pub fn base(&self, from: &Symbol) -> Option<&'a str> {
        self.parents
            .get(from.id.as_str())?
            .iter()
            .find(|p| p.extends)
            .map(|p| p.target.id.as_str())
    }
    pub fn bindings(&self, f: &File) -> Option<Bindings> {
        if !self.store || !js(&f.language) {
            return None;
        }
        let text = source(f);
        let mut bindings = Bindings::new();
        if text.contains("map") {
            let code = resolver::masked(text);
            for c in re!(r#"\bmap(Actions|Mutations|Getters)\s*\(\s*(?:['"]([^'"]+)['"]\s*,\s*)?(\[[^\]]*\]|\{[^}]*\})"#).captures_iter(text){
                let Some(full) = c.get(0) else { continue; };
                if code.as_bytes()[full.start()]!=b'm'{continue}
                let kind=match &c[1]{"Actions"=>"action","Mutations"=>"mutation",_=>"getter"};
                let ns=c.get(2).map_or("",|m|m.as_str());
                let mut add=|local:&str,key:&str|{bindings.insert(local.into(),(kind,qualify(ns,key)));};
                if c[3].starts_with('{'){
                    for e in re!(r#"([A-Za-z_$][\w$]*)\s*:\s*['"]([^'"]+)['"]"#).captures_iter(&c[3]){add(&e[1],&e[2])}
                }else{
                    for e in re!(r#"['"]([^'"]+)['"]"#).captures_iter(&c[3]){add(&e[1],&e[1])}
                }
            }
        }
        Some(bindings)
    }
    pub fn calls(
        &self,
        from: &Symbol,
        block: &str,
        bindings: &Bindings,
        emit: &mut dyn FnMut(Relation),
    ) {
        let ns = self
            .scopes
            .get(from.id.as_str())
            .or_else(|| self.scopes.get(from.file_path.as_str()))
            .map_or("", String::as_str);
        let code = resolver::masked(block);
        let mut seen = HashSet::new();
        let mut add = |kind: &'static str, key: &str, root: bool| {
            let name = qualify(if root { "" } else { ns }, key);
            let Some(Some(to)) = self.members.get(&(kind, name)) else {
                return;
            };
            if to.id == from.id || !seen.insert(&to.id) {
                return;
            }
            let mut r = resolved_call(
                from,
                to,
                0.7,
                "Vuex dispatch, commit, getter or map-helper string names the store member",
                if from.file_path == to.file_path {
                    "file"
                } else {
                    "module"
                },
                "pattern",
            );
            r.evidence = vec![Evidence::symbol("store_call_site", from, key)];
            emit(r);
        };
        for (kind, pattern) in [
            ("action", re!(r#"\bdispatch\s*\(\s*['"]([^'"]+)['"]"#)),
            ("mutation", re!(r#"\bcommit\s*\(\s*['"]([^'"]+)['"]"#)),
        ] {
            for c in pattern.captures_iter(block) {
                if literal(block, &code, &c) {
                    let Some(full) = c.get(0) else {
                        continue;
                    };
                    add(
                        kind,
                        &c[1],
                        !ns.is_empty() && root_option(&block[full.start()..]),
                    )
                }
            }
        }
        for pattern in [
            re!(r#"\bgetters\s*\[\s*['"]([^'"]+)['"]\s*\]"#),
            re!(r"\bgetters\s*\.\s*([A-Za-z_$][\w$]*)"),
        ] {
            for c in pattern.captures_iter(block) {
                let Some(full) = c.get(0) else {
                    continue;
                };
                if code.as_bytes()[full.start()] == b'g' {
                    add("getter", &c[1], false)
                }
            }
        }
        if !bindings.is_empty() {
            for pattern in [
                re!(r"\bthis\s*\.\s*([A-Za-z_$][\w$]*)"),
                re!(r#"\bthis\s*\[\s*['"]([^'"]+)['"]\s*\]"#),
            ] {
                for c in pattern.captures_iter(block) {
                    let Some(full) = c.get(0) else {
                        continue;
                    };
                    if code.as_bytes()[full.start()] == b't' {
                        if let Some((kind, name)) = bindings.get(&c[1]) {
                            add(kind, name, true)
                        }
                    }
                }
            }
        }
    }
}
fn root_option(call: &str) -> bool {
    let Some((_, args)) = call.split_once('(') else {
        return false;
    };
    let Some(end) = routes::delimiter(args, ')') else {
        return false;
    };
    let args: Vec<_> = fields(args[..end].trim().trim_end_matches(',')).collect();
    let [_, _, options] = args.as_slice() else {
        return false;
    };
    let Some(body) = options.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    fields(body)
        .find_map(|f| {
            let (k, v) = f.split_once(':')?;
            (k.trim().trim_matches(['"', 39 as char]) == "root").then_some(v.trim() == "true")
        })
        .unwrap_or(false)
}
fn literal(text: &str, code: &str, c: &regex::Captures) -> bool {
    let (Some(m), Some(arg)) = (c.get(0), c.get(1)) else {
        return false;
    };

    code.as_bytes()[m.start()..arg.start()].contains(&b'(')
        && text.as_bytes()[arg.start() - 1] == text.as_bytes()[arg.end()]
        && text[m.end()..].trim_start().starts_with([',', ')'])
}
pub fn channels(s: &Symbol, block: &str, emit: &mut dyn FnMut(Relation)) {
    let code = resolver::masked(block);
    let mut seen = HashSet::new();
    for (kind, pattern) in [
        (
            "EMITS",
            re!(r#"\.\s*\$?(?:emit|publish|broadcast)\s*\(\s*["']([^"']+)["']"#),
        ),
        (
            "EMITS",
            re!(r#"(?:^|[^\w$.])\$?emit\s*\(\s*["']([^"']+)["']"#),
        ),
        (
            "LISTENS_ON",
            re!(
                r#"\.\s*\$?(?:on|once|subscribe|addEventListener|addListener)\s*\(\s*["']([^"']+)["']"#
            ),
        ),
    ] {
        for c in pattern.captures_iter(block) {
            let Some(name) = c.get(1) else {
                continue;
            };
            if literal(block, &code, &c) && seen.insert((kind, name.as_str())) {
                channel(s, kind, &c[1], emit);
            }
        }
    }
}

fn channel(s: &Symbol, kind: &str, name: &str, emit: &mut dyn FnMut(Relation)) {
    let mut r = services::endpoint(
        s,
        kind,
        "channel",
        name,
        0.6,
        "event/channel name detected by emit/listen pattern",
        "channel_call_site",
    );
    r.warning_codes.push("WEAK_PATTERN".into());
    emit(r);
}
fn script_relation(
    from: &Symbol,
    to: &Symbol,
    kind: &str,
    reason: &str,
    evidence: &str,
    detail: &str,
) -> Relation {
    let (scope, resolution) = if from.file_path == to.file_path {
        ("file", "exact")
    } else {
        ("module", "import_resolved")
    };
    let mut r = resolved_call(from, to, 0.9, reason, scope, resolution);
    r.kind = kind.into();
    r.evidence = vec![Evidence::new(
        evidence,
        &from.file_path,
        from.start_line,
        from.end_line,
        detail,
    )];
    r
}

pub(super) fn option_relations(
    from: &Symbol,
    block: &str,
    methods: &Methods,
    emit: &mut dyn FnMut(Relation),
) {
    let Some(members) = methods.get(from.container_id.as_str()) else {
        return;
    };
    match from.vue.as_deref() {
        Some(VueDeclaration::Watch(handler)) => {
            if let Some(to) = members.get(handler.as_str()) {
                emit(script_relation(
                    from,
                    to,
                    "CALLS",
                    "Vue watcher names its handler",
                    "watch_handler",
                    handler,
                ))
            }
            return;
        }
        Some(VueDeclaration::Method { .. } | VueDeclaration::Option | VueDeclaration::Computed) => {
        }
        _ => return,
    }
    let code = resolver::masked(block);
    let mut seen = HashSet::new();
    for c in re!(r"\bthis\s*\.\s*([A-Za-z_$][\w$]*)").captures_iter(&code) {
        let Some(name) = c.get(1) else {
            continue;
        };
        let Some(to) = members.get(name.as_str()) else {
            continue;
        };
        if matches!(to.vue.as_deref(), Some(VueDeclaration::Computed))
            && to.id != from.id
            && !code[name.end()..].trim_start().starts_with('(')
            && seen.insert(name.as_str())
        {
            emit(script_relation(
                from,
                to,
                "ACCESSES",
                "Vue instance reads a computed property",
                "computed_property",
                name.as_str(),
            ))
        }
    }
}
#[path = "specs_edges.rs"]
mod specs_edges;
