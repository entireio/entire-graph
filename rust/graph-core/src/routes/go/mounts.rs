//! Delay factory mounts until the lexical walk and middleware propagation
//! have both finished. A mount joins two origins, never two names alone.
use super::*;

const MAX_FACTORY_EXPANSIONS: usize = 1024;
pub(super) const MAX_FACTORY_EDGES: usize = 8192;

pub(super) struct Location {
    pub prefix: String,
    pub placed: bool,
    // A route under a returned router has no standalone path. Only callers
    // that mount this particular origin can supply its outer prefix.
    pub factory: Option<OriginId>,
}

impl Location {
    pub(super) fn root(placed: bool) -> Self {
        Self {
            prefix: String::new(),
            placed,
            factory: None,
        }
    }

    fn append(&mut self, seg: &str) -> Option<()> {
        if self.prefix.len().saturating_add(seg.len()) > MAX_PREFIX_BYTES {
            return None;
        }
        self.prefix = crate::edges::routes::join(&self.prefix, seg);
        Some(())
    }
}

// Follow the ordinary local mount chain before considering a factory.
// This also preserves prefixes from Route callbacks and nested local mounts.
pub(super) fn locate(origins: &[Origin], id: OriginId, depth: usize) -> Option<Location> {
    let o = &origins[id];
    if o.opaque
        || o.field_group.is_some_and(|field| origins[field].opaque)
        || o.mounts > 1
        || (o.served && o.mounts > 0)
        || depth > MAX_MOUNT_DEPTH
    {
        return None;
    }
    let mut placed = !o.unplaced || (o.served && o.framework == "http");
    if o.mountable && (o.escaped || o.returned) && !o.served {
        // A ServeMux handed to a wrapper still owns its registrations.
        // Its external prefix is unresolved, just as for a local mux.
        if (o.package_var && o.framework != "http") || o.mounts > 0 {
            return None;
        }
        if matches!(o.framework, "chi" | "fiber") {
            if !o.returned || o.escaped {
                return None;
            }
            return Some(Location {
                factory: Some(id),
                ..Location::root(placed)
            });
        }
        if o.returned && o.framework != "http" {
            return None;
        }
        placed = false;
    }
    let mut location = Location::root(placed);
    if o.mounts > 0 {
        if let Some(parent) = o.mount_parent {
            location = locate(origins, parent, depth + 1)?;
            location.placed &= placed;
        }
        location.append(&o.mount_prefix)?;
    }
    Some(location)
}

#[derive(Clone, Copy)]
struct Function<'a> {
    file: usize,
    local_type: &'a str,
    framework: Option<&'static str>,
    // Exactly one return of a newly constructed local router is supported.
    returned: Option<OriginId>,
    seen_return: bool,
}

struct Mount<'a> {
    file: usize,
    receiver: OriginId,
    prefix: String,
    callee: FnKey<'a>,
    alias: Option<OriginId>,
}

#[derive(Default)]
pub(super) struct Factories<'a> {
    functions: HashMap<FnKey<'a>, Option<Function<'a>>>,
    aliases: HashMap<OriginId, FnKey<'a>>,
    mounts: Vec<Mount<'a>>,
}

impl<'a> Resolver<'a> {
    pub(super) fn declare_result(&mut self, key: FnKey<'a>, decl: Node) {
        let Some(mut ty) = decl.field(b"result") else {
            return;
        };
        if ty.ty() == b"parameter_list" {
            let params = parameters(ty, self.src);
            if params.len() != 1 {
                return;
            }
            ty = params[0].ty;
        }
        let base = unstar(ty);
        let fw = base
            .field(b"package")
            .map(|pkg| framework_of(self.text(pkg), self.imports));
        let framework = match (fw, base.field(b"name").map(|n| self.text(n))) {
            (Some("chi"), Some("Mux" | "Router")) => Some("chi"),
            (Some("fiber"), Some("App" | "Router")) => Some("fiber"),
            (Some("http"), Some("Handler")) => Some("http"),
            _ => None,
        };
        let result = Function {
            file: self.file,
            local_type: bare_type_name(ty, self.src),
            framework,
            returned: None,
            seen_return: false,
        };
        self.mounted
            .functions
            .entry(key)
            .and_modify(|v| *v = None)
            .or_insert(Some(result));
    }

    fn function_result(&self, call: Node) -> Option<(FnKey<'a>, Function<'a>)> {
        let call = unparen(call);
        if call.ty() != b"call_expression" {
            return None;
        }
        let target = self.callable(call.field(b"function")?)?;
        if target.receiver == Receiver::Package
            || (target.receiver != Receiver::Free && target.key.0.is_empty())
        {
            return None;
        }
        Some((
            target.key,
            self.mounted.functions.get(&target.key).copied().flatten()?,
        ))
    }

    pub(super) fn remember_result(&mut self, expr: Node, b: &mut Binding<'a>) {
        let Some((key, result)) = self.function_result(expr) else {
            return;
        };
        if !result.local_type.is_empty() {
            b.type_name = result.local_type;
            // Resolving a client method must mask the generic literal scan
            // too, even if a package router has the same variable name.
            b.mask_non_router |= !self.embedded_routers.contains_key(result.local_type);
        }
        if let Some(fw) = result.framework {
            // Copies share this instance's escape and middleware state. The
            // result alone does not prove a router or an absolute path.
            let id = self.new_origin(fw, true, true);
            b.origin = Some(id);
            self.mounted.aliases.insert(id, key);
        }
    }

    pub(super) fn note_router_return(&mut self, items: &[Node]) {
        if self.fn_depth != 1 {
            return;
        }
        let Some(key) = self.owner else {
            return;
        };
        let mut root = None;
        if let [item] = items {
            let item = unparen(*item);
            if item.ty() == b"identifier" {
                if let Some(id) = self.lookup_id(self.text(item)) {
                    let b = &self.bindings[id];
                    root = b.origin.filter(|&id| {
                        b.kind == BindingKind::Known
                            && b.prefix.is_empty()
                            && self.origins[id].constructed
                            && matches!(b.framework, "chi" | "fiber")
                    });
                }
            } else if item.ty() == b"call_expression" {
                // Returning a wrapper also escapes a router passed through
                // a known parameter, even when the callee could be resolved.
                for arg in call_args(item) {
                    if let Some(id) = self.direct_origin(arg) {
                        if matches!(self.origins[id].framework, "chi" | "fiber") {
                            self.origins[id].escaped = true;
                        }
                    }
                }
            }
        }
        if let Some(Some(f)) = self.mounted.functions.get_mut(&key) {
            f.returned = if f.seen_return { None } else { root };
            f.seen_return = true;
        }
    }

    pub(super) fn factory_target(
        &self,
        target: Node,
        alias: Option<OriginId>,
    ) -> Option<FnKey<'a>> {
        if let Some(id) = alias {
            return self.mounted.aliases.get(&id).copied();
        }
        self.function_result(target).map(|(key, _)| key)
    }

    pub(super) fn record_mount(
        &mut self,
        receiver: OriginId,
        prefix: String,
        callee: FnKey<'a>,
        alias: Option<OriginId>,
    ) {
        if matches!(self.origins[receiver].framework, "chi" | "fiber") {
            self.mounted.mounts.push(Mount {
                file: self.file,
                receiver,
                prefix,
                callee,
                alias,
            });
        }
    }
}

type Prefixes = HashMap<OriginId, Vec<(String, bool)>>;

struct Link {
    child: OriginId,
    prefix: String,
    placed: bool,
}

#[derive(Default)]
struct Plan {
    nested: HashMap<OriginId, Vec<Link>>,
    counts: HashMap<OriginId, usize>,
    expansions: usize,
    edges: usize,
    prefixes: Prefixes,
}

impl Plan {
    // Commit a whole mount or none of it. The work bound includes branches
    // that emit nothing. A rejected large mount cannot consume the edge
    // allowance of a smaller sibling.
    fn expand(&mut self, link: &Link) -> Option<()> {
        let mut stack = vec![(link.child, link.prefix.clone(), link.placed, 1)];
        let mut added = Vec::new();
        let mut edges = self.edges;
        while let Some((id, path, placed, depth)) = stack.pop() {
            self.expansions += 1;
            edges += self.counts.get(&id).copied().unwrap_or(0);
            if self.expansions > MAX_FACTORY_EXPANSIONS
                || edges > MAX_FACTORY_EDGES
                || depth > MAX_MOUNT_DEPTH
            {
                return None;
            }
            if let Some(children) = self.nested.get(&id) {
                if children.len() + stack.len() > MAX_FACTORY_EXPANSIONS - self.expansions {
                    return None;
                }
                for child in children {
                    if path.len() + child.prefix.len() <= MAX_PREFIX_BYTES {
                        stack.push((
                            child.child,
                            crate::edges::routes::join(&path, &child.prefix),
                            placed && child.placed,
                            depth + 1,
                        ));
                    }
                }
            }
            added.push((id, path, placed));
        }
        self.edges = edges;
        for (id, path, placed) in added {
            self.prefixes.entry(id).or_default().push((path, placed));
        }
        Some(())
    }
}

impl Factories<'_> {
    pub(super) fn is_alias(&self, id: OriginId) -> bool {
        self.aliases.contains_key(&id)
    }

    pub(super) fn prefixes(
        &self,
        origins: &[Origin],
        candidates: &[Candidate],
        files: &[Source],
        out: &mut [GoRoutes],
    ) -> Prefixes {
        if self.mounts.is_empty() {
            return HashMap::new();
        }
        let mut plan = Plan::default();
        for c in candidates {
            if let Some(root) = c
                .binding
                .origin
                .and_then(|id| locate(origins, id, 0)?.factory)
            {
                *plan.counts.entry(root).or_default() += 1;
            }
        }
        let mut starts = Vec::new();
        for mount in &self.mounts {
            let Some(Some(f)) = self.functions.get(&mount.callee) else {
                continue;
            };
            let Some(child) = f.returned else { continue };
            if mount
                .alias
                .is_some_and(|id| origins[id].opaque || origins[id].escaped || origins[id].returned)
                || origins[child].framework != origins[mount.receiver].framework
                || !locate(origins, child, 0).is_some_and(|p| p.factory == Some(child))
            {
                continue;
            }
            let Some(mut parent) = locate(origins, mount.receiver, 0) else {
                continue;
            };
            if parent.append(&mount.prefix).is_none() {
                continue;
            }
            let link = Link {
                child,
                prefix: parent.prefix,
                placed: parent.placed,
            };
            if let Some(id) = parent.factory {
                plan.nested.entry(id).or_default().push(link);
            } else if f.file != mount.file {
                // Keep the single-file contract. A cross-file mount can
                // itself contain local and cross-file child mounts.
                starts.push((mount.file, link));
            }
        }
        let mut failed = HashSet::new();
        for (index, link) in starts {
            if plan.expand(&link).is_none() && failed.insert(index) {
                let unit = &files[index];
                fail(
                    &mut out[unit.slot],
                    unit.file,
                    "E_GO_ROUTE_BUDGET_EXCEEDED",
                    "Go router factory mount exceeded the expansion, depth or route limit",
                );
            }
        }
        plan.prefixes
    }
}

pub(super) fn paths(location: Location, paths: &Prefixes, suffix: &str) -> Vec<(String, bool)> {
    let Some(id) = location.factory else {
        return vec![(suffix.to_owned(), !location.placed)];
    };
    paths
        .get(&id)
        .into_iter()
        .flatten()
        .filter_map(|(base, placed)| {
            (base.len() + suffix.len() <= MAX_PREFIX_BYTES).then(|| {
                (
                    crate::edges::routes::join(base, suffix),
                    !location.placed || !placed,
                )
            })
        })
        .collect()
}
