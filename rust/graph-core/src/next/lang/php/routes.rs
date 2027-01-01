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
