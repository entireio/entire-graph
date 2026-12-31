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
    last_slot: usize,
    // Exactly one return of a newly constructed local router is supported.
    returned: Option<OriginId>,
    seen_return: bool,
}

// Different calls of the same factory can install different middleware.
// Use the same package-wide site as argument forwarding, including for
// a result saved to a variable and mounted later.
#[derive(Clone, Copy)]
pub(super) struct FactoryCall<'a> {
    key: FnKey<'a>,
    site: usize,
}

struct Mount<'a> {
    file: usize,
    receiver: OriginId,
    prefix: String,
    callee: FactoryCall<'a>,
    alias: Option<OriginId>,
}

type Slot<'a> = (FnKey<'a>, usize);

#[derive(Default)]
pub(super) struct Factories<'a> {
    functions: HashMap<FnKey<'a>, Option<Function<'a>>>,
    has_router_result: bool,
    aliases: HashMap<OriginId, FactoryCall<'a>>,
    mounts: Vec<Mount<'a>>,
    middleware: HashSet<Slot<'a>>,
    forwarded: HashMap<Slot<'a>, Vec<Slot<'a>>>,
    uncertain: Vec<(FactoryCall<'a>, usize)>,
}

impl<'a> Resolver<'a> {
    pub(super) fn declare_result(&mut self, key: FnKey<'a>, decl: Node, arity: usize) {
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
            last_slot: arity.saturating_sub(1),
            returned: None,
            seen_return: false,
        };
        self.mounted.has_router_result |= framework.is_some();
        self.mounted
            .functions
            .entry(key)
            .and_modify(|v| *v = None)
            .or_insert(Some(result));
    }

    fn local_function(&self, expr: Node) -> Option<(FnKey<'a>, Function<'a>)> {
        let target = self.callable(expr)?;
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

    fn function_result(&self, call: Node) -> Option<(FactoryCall<'a>, Function<'a>)> {
        let call = unparen(call);
        if call.ty() != b"call_expression" {
            return None;
        }
        let (key, function) = self.local_function(call.field(b"function")?)?;
        Some((
            FactoryCall {
                key,
                site: self.base + call.end(),
            },
            function,
        ))
    }

    // The declaration and the call can be walked in either order. Keep
    // uncertain arguments until we know which parameters reach Use or With.
    pub(super) fn factory_arguments(&mut self, key: FnKey<'a>, site: usize, args: &[Node]) -> bool {
        if args.is_empty() || !self.mounted.has_router_result {
            return true;
        }
        let factory = self
            .mounted
            .functions
            .get(&key)
            .copied()
            .flatten()
            .filter(|f| f.framework.is_some());
        for (slot, &arg) in args.iter().enumerate() {
            let arg = unparen(arg);
            // A factory may install its input through a helper. Follow
            // formal-to-formal copies back from Use after all bodies ran.
            if arg.ty() == b"identifier" {
                let source = self
                    .lookup_id(self.text(arg))
                    .and_then(|id| self.owner.zip(self.bindings[id].factory_slot));
                if let Some(source) = source {
                    self.mounted
                        .forwarded
                        .entry((key, slot))
                        .or_default()
                        .push(source);
                }
            }
            let Some(f) = factory else { continue };
            if !charge(&mut self.budget, 1) {
                return false;
            }
            if arg.ty() == b"func_literal" || self.local_function(arg).is_some() {
                match self.eval_may_strip(arg) {
                    Some(false) => continue,
                    Some(true) => {}
                    None => return false,
                }
            }
            // Extra actuals belong to the final, variadic parameter.
            self.mounted
                .uncertain
                .push((FactoryCall { key, site }, slot.min(f.last_slot)));
        }
        true
    }

    pub(super) fn observe_factory_input(&mut self, bid: BindingId) {
        if let (Some(key), Some(slot)) = (self.owner, self.bindings[bid].factory_slot) {
            self.mounted.middleware.insert((key, slot));
        }
    }

    pub(super) fn remember_result(&mut self, expr: Node, b: &mut Binding<'a>) {
        let Some((call, result)) = self.function_result(expr) else {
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
            self.mounted.aliases.insert(id, call);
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
    ) -> Option<FactoryCall<'a>> {
        if let Some(id) = alias {
            return self.mounted.aliases.get(&id).copied();
        }
        self.function_result(target).map(|(call, _)| call)
    }

    pub(super) fn record_mount(
        &mut self,
        receiver: OriginId,
        prefix: String,
        callee: FactoryCall<'a>,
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
    pub(super) fn propagate_middleware(&mut self, budget: &mut usize) -> bool {
        self.mounts.is_empty()
            || self.uncertain.is_empty()
            || spread(&mut self.middleware, &self.forwarded, budget)
    }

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
        let blocked: HashSet<_> = self
            .uncertain
            .iter()
            .filter_map(|(call, slot)| {
                self.middleware
                    .contains(&(call.key, *slot))
                    .then_some(call.site)
            })
            .collect();
        let mut starts = Vec::new();
        for mount in &self.mounts {
            if blocked.contains(&mount.callee.site) {
                continue;
            }
            let Some(Some(f)) = self.functions.get(&mount.callee.key) else {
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
