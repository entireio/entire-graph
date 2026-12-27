//! Package-level fact collection and lexical scoping for Go route resolution.
use super::*;

/// Collected facts across all files of one Go package.
pub(super) struct PackageFacts<'a> {
    /// Non-type symbols indexed for handler lookup.
    pub funcs_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    pub methods_by_type: HashMap<(&'a str, &'a str), Vec<(usize, &'a Symbol)>>,
    pub methods_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    pub other_by_name: HashMap<&'a str, Vec<(usize, &'a Symbol)>>,
    /// Package-level struct type names (excluded from the local-type router param heuristic).
    pub local_structs: HashSet<&'a str>,
    /// Package-level interfaces whose methods do not resemble routers (e.g. HTTP client interfaces).
    pub non_router_interfaces: HashSet<&'a str>,
    /// Package-level string constants and unwritten string vars.
    pub pkg_consts: HashMap<String, String>,
    /// All package-level const names (including non-string consts and dupes).
    pub pkg_const_names: HashSet<String>,
    /// Package-level struct field routers: field_name -> framework.
    pub router_fields: HashMap<String, &'static str>,
    /// Struct field names excluded due to non-root type, group assignment, conflict, or taint.
    pub excluded_fields: HashSet<String>,
    /// Per-(struct_type, field_name) root framework (when unambiguous).
    pub typed_fields: HashMap<(String, String), &'static str>,
    /// Package-level router vars: var_name -> RouterState (or None if unknown/reassigned/tainted).
    pub pkg_routers: HashMap<String, Option<RouterState>>,
    /// Package-level `http.Client` vars.
    pub pkg_clients: HashSet<String>,
    /// Package-level non-router var types (struct name).
    pub pkg_var_types: HashMap<String, String>,
    /// Package-level vars typed from another package (e.g. `var h *api.Handlers`).
    pub pkg_external_typed_vars: HashSet<String>,
    /// Function/method return struct type names (e.g. `NewServer -> Server`).
    pub fn_return_types: HashMap<FnKey, String>,
    /// Package-level `http.StripPrefix` helper functions mapped to their `http.Handler` parameter indices.
    pub strip_helpers: HashMap<FnKey, Vec<usize>>,
    /// Function parameter names holding `*http.ServeMux` or mountable root routers.
    pub served: HashSet<BindingKey>,
    pub hidden: HashSet<BindingKey>,
    pub mounts: HashMap<BindingKey, (BindingKey, String)>,
    /// Package-level router vars directly served (e.g. `http.ListenAndServe(..., r)`).
    pub served_pkg_routers: HashSet<String>,
    pub hidden_pkg_routers: HashSet<String>,
    /// Returned-router factories: FnKey -> FactorySummary.
    pub factories: HashMap<FnKey, FactorySummary>,
    /// Pending cross-file factory mount sites recorded during Pass 3 and expanded in Pass 4.
    pub factory_mounts: Vec<PendingFactoryMount>,
}

#[derive(Default)]
pub(super) struct Scope<'a> {
    pub consts: HashMap<&'a str, Option<String>>,
    pub locals: HashSet<&'a str>,
    pub routers: HashMap<&'a str, LocalRouter>,
    pub var_types: HashMap<&'a str, String>,
    pub external_typed_vars: HashSet<&'a str>,
    pub clients: HashSet<&'a str>,
    pub factory_locals: HashMap<&'a str, (FnKey, usize)>,
    /// Local parameters, variables, and range/type-switch bindings that shadow package names.
    pub param_or_var_names: HashSet<&'a str>,
}

pub(super) struct ScopeStack<'a> {
    pub scopes: Vec<Scope<'a>>,
    pub method_receiver: Option<(&'a str, &'a str)>,
}

impl<'a> ScopeStack<'a> {
    pub fn new() -> Self {
        Self {
            scopes: vec![Scope::default()],
            method_receiver: None,
        }
    }
    pub fn push(&mut self) {
        self.scopes.push(Scope::default());
    }
    pub fn pop(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }
    pub fn cur(&mut self) -> &mut Scope<'a> {
        let len = self.scopes.len();
        &mut self.scopes[len - 1]
    }
    pub fn lookup_const(&self, name: &str, pkg_consts: &HashMap<String, String>) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(val) = s.consts.get(name) {
                return val.clone();
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        pkg_consts.get(name).cloned()
    }
    pub fn lookup_router(&self, name: &str, pkg: &PackageFacts<'a>) -> LocalRouter {
        for s in self.scopes.iter().rev() {
            if let Some(r) = s.routers.get(name) {
                return r.clone();
            }
            if s.clients.contains(name) {
                return LocalRouter::NotRouter;
            }
            if s.locals.contains(name) {
                return LocalRouter::Unknown;
            }
        }
        if pkg.pkg_clients.contains(name) {
            return LocalRouter::NotRouter;
        }
        if let Some(maybe_r) = pkg.pkg_routers.get(name) {
            return match maybe_r {
                Some(r) if !pkg.hidden_pkg_routers.contains(name) => {
                    let mut r = r.clone();
                    if pkg.served_pkg_routers.contains(name) {
                        r.unplaced = false;
                    }
                    LocalRouter::Known(r)
                }
                _ => LocalRouter::Unknown,
            };
        }
        LocalRouter::Unknown
    }
    pub fn lookup_type(&self, name: &str, pkg: &PackageFacts<'a>) -> Option<String> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.var_types.get(name) {
                return Some(t.clone());
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        pkg.pkg_var_types.get(name).cloned()
    }
    pub fn is_external_typed(&self, name: &str, pkg: &PackageFacts<'a>) -> bool {
        for s in self.scopes.iter().rev() {
            if s.external_typed_vars.contains(name) {
                return true;
            }
            if s.locals.contains(name) {
                return false;
            }
        }
        pkg.pkg_external_typed_vars.contains(name)
    }
    pub fn lookup_factory(&self, name: &str) -> Option<(FnKey, usize)> {
        for s in self.scopes.iter().rev() {
            if let Some(f) = s.factory_locals.get(name) {
                return Some(f.clone());
            }
            if s.locals.contains(name) {
                return None;
            }
        }
        None
    }
    pub fn is_declared(&self, name: &str, pkg: &PackageFacts<'a>) -> bool {
        self.scopes
            .iter()
            .rev()
            .any(|s| s.locals.contains(name) || s.routers.contains_key(name))
            || pkg.pkg_routers.contains_key(name)
            || pkg.pkg_var_types.contains_key(name)
            || pkg.pkg_external_typed_vars.contains(name)
    }
    pub fn is_local_value(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .rev()
            .any(|s| s.param_or_var_names.contains(name))
    }
    pub fn is_local_binding(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.locals.contains(name))
    }
    pub fn is_client(&self, name: &str, pkg: &PackageFacts<'a>) -> bool {
        for s in self.scopes.iter().rev() {
            if s.clients.contains(name) {
                return true;
            }
            if let Some(LocalRouter::NotRouter) = s.routers.get(name) {
                return true;
            }
            if s.locals.contains(name) {
                return false;
            }
        }
        pkg.pkg_clients.contains(name)
    }
    /// Invalidate an outer binding on `=` reassignment so exiting an inner block
    /// never resurrects a stale router or factory alias.
    pub fn has_outer_binding(&self, name: &str) -> bool {
        let len = self.scopes.len();
        if len <= 1 || self.scopes[len - 1].locals.contains(name) {
            return false;
        }
        (0..len - 1).rev().any(|idx| {
            let s = &self.scopes[idx];
            s.routers.contains_key(name)
                || s.factory_locals.contains_key(name)
                || s.locals.contains(name)
        })
    }

    pub fn invalidate_outer(&mut self, name: &'a str) -> bool {
        let len = self.scopes.len();
        if len <= 1 || self.scopes[len - 1].locals.contains(name) {
            return false;
        }
        for idx in (0..len - 1).rev() {
            let s = &mut self.scopes[idx];
            if s.routers.contains_key(name)
                || s.factory_locals.contains_key(name)
                || s.locals.contains(name)
            {
                s.routers.insert(name, LocalRouter::Unknown);
                s.factory_locals.remove(name);
                return true;
            }
        }
        false
    }
    /// Remove `name` from the innermost scope that declares it if it is a
    /// factory alias (leaving shadowed outer bindings and non-aliases intact).
    pub fn invalidate_factory_alias(&mut self, name: &str) {
        for s in self.scopes.iter_mut().rev() {
            if s.locals.contains(name) || s.factory_locals.contains_key(name) {
                s.factory_locals.remove(name);
                return;
            }
        }
    }
    /// Return true if the innermost lexical binding for `name` is the enclosing
    /// factory's returned router (not a shadowed local or handler parameter).
    pub fn targets_factory_router(&self, name: &str) -> bool {
        for s in self.scopes.iter().rev() {
            if s.locals.contains(name)
                || s.routers.contains_key(name)
                || s.param_or_var_names.contains(name)
                || s.clients.contains(name)
                || s.factory_locals.contains_key(name)
            {
                return matches!(
                    s.routers.get(name),
                    Some(LocalRouter::Known(st)) if st.factory.is_some()
                );
            }
        }
        false
    }
}

impl<'a> PackageFacts<'a> {
    /// Walk mounts from `binding` to its root router variable, returning
    /// `(composed_prefix, root_var_name)` if unhidden and acyclic.
    pub fn mounted_path(&self, mut binding: BindingKey) -> Option<(String, String)> {
        let mut path = String::new();
        let mut seen = HashSet::new();
        while let Some((parent, prefix)) = self.mounts.get(&binding) {
            if !seen.insert(binding.clone())
                || self.hidden.contains(&binding)
                || prefix.len() + path.len() > MAX_PATH_LEN
            {
                return None;
            }
            path = crate::edges::routes::join(prefix, &path);
            binding = parent.clone();
        }
        (!self.hidden.contains(&binding)).then_some((path, binding.1))
    }

    pub fn resolve_handler(
        &self,
        file_idx: usize,
        imports: &HashSet<&str>,
        scopes: &ScopeStack<'a>,
        h: &str,
    ) -> Option<&'a Symbol> {
        let h = h.trim();
        if h.is_empty() {
            return None;
        }
        if let Some((recv, member)) = h.split_once('.') {
            if let Some((recv_ident, recv_ty)) = scopes.method_receiver {
                if recv == recv_ident {
                    // Confirm the innermost binding for `recv` still refers to the
                    // enclosing method receiver (not a shadowed local variable).
                    if scopes.lookup_type(recv, self).as_deref() != Some(recv_ty) {
                        return None;
                    }
                    if let Some(cands) = self.methods_by_type.get(&(recv_ty, member)) {
                        if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                            return Some(*s);
                        }
                        if cands.len() == 1 {
                            return Some(cands[0].1);
                        }
                    }
                    return None;
                }
            }
            // Never resolve a selector on an imported package alias (unless
            // shadowed by a local binding) or externally typed variable.
            if imports.contains(recv) && !scopes.is_local_binding(recv) {
                return None;
            }
            if scopes.is_external_typed(recv, self) {
                return None;
            }
            // Plain parameter/local selectors fall through to the same-file
            // uniqueness check so ambiguous methods across structs remain
            // skipped and unknown receivers never bind across files.
            if let Some(cands) = self.methods_by_name.get(member) {
                let same: Vec<_> = cands.iter().filter(|(i, _)| *i == file_idx).collect();
                if same.len() == 1 {
                    return Some(same[0].1);
                }
            }
            // Qualified method expression on a known local struct (e.g. `Server.ready`).
            if self.local_structs.contains(recv) {
                if let Some(cands) = self.other_by_name.get(h) {
                    if cands.len() == 1 {
                        return Some(cands[0].1);
                    }
                }
            }
            return None;
        }
        // Bare identifier: a local variable or parameter shadows package functions.
        if scopes.is_local_value(h) {
            return None;
        }
        if let Some(cands) = self.funcs_by_name.get(h) {
            if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                return Some(*s);
            }
            if cands.len() == 1 {
                return Some(cands[0].1);
            }
        }
        if let Some(cands) = self.other_by_name.get(h) {
            if let Some((_, s)) = cands.iter().find(|(i, _)| *i == file_idx) {
                return Some(*s);
            }
            if cands.len() == 1 {
                return Some(cands[0].1);
            }
        }
        None
    }

    pub fn resolve_handler_idx(
        &self,
        parsed: &[ParsedFile<'a>],
        file_idx: usize,
        imports: &HashSet<&str>,
        scopes: &ScopeStack<'a>,
        h: &str,
    ) -> Option<(usize, usize)> {
        let sym = self.resolve_handler(file_idx, imports, scopes, h)?;
        for (pidx, pf) in parsed.iter().enumerate() {
            if let Some(sidx) = pf.file.symbols.iter().position(|s| s.id == sym.id) {
                return Some((pidx, sidx));
            }
        }
        None
    }

    pub fn resolve_factory_key(
        &self,
        callee: Node,
        src: &str,
        scopes: &ScopeStack<'a>,
    ) -> Option<FnKey> {
        match callee.ty() {
            b"identifier" => {
                let name = node_text(src, callee);
                if scopes.is_local_value(name) {
                    return None;
                }
                let key = FnKey::func(name);
                self.factories.contains_key(&key).then_some(key)
            }
            b"selector_expression" => {
                let (operand, method) = split_selector(callee, src)?;
                let recv_type = match operand.ty() {
                    b"composite_literal" => {
                        let t = node_text(src, operand.field(b"type")?);
                        type_base_name(t)?.to_owned()
                    }
                    b"identifier" => scopes.lookup_type(node_text(src, operand), self)?,
                    _ => return None,
                };
                let key = FnKey::method(&recv_type, method);
                self.factories.contains_key(&key).then_some(key)
            }
            _ => None,
        }
    }
}

pub(super) fn collect_imports<'a>(root: Node, src: &'a str) -> HashSet<&'a str> {
    let mut imports = HashSet::new();
    for child in root.children() {
        if child.ty() != b"import_declaration" {
            continue;
        }
        let mut stack = vec![child];
        while let Some(n) = stack.pop() {
            if n.ty() == b"import_spec" {
                if let Some(alias) = n.field(b"name") {
                    let a = node_text(src, alias);
                    if a != "_" && a != "." {
                        imports.insert(a);
                    }
                } else if let Some(path) = n.field(b"path") {
                    if let Some(unquoted) = node_text(src, path)
                        .trim()
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                    {
                        if let Some(last) = unquoted.rsplit('/').next() {
                            let alias = if last.starts_with('v')
                                && last.len() > 1
                                && last[1..].bytes().all(|b| b.is_ascii_digit())
                            {
                                unquoted.rsplit('/').nth(1).unwrap_or(last)
                            } else {
                                last
                            };
                            imports.insert(alias);
                        }
                    }
                }
            } else {
                stack.extend(n.children());
            }
        }
    }
    imports
}

/// Return the parameter indices of a Go function/method whose type is `http.Handler`.
fn handler_param_indices(decl: Node, src: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(params) = decl.field(b"parameters") else {
        return out;
    };
    let mut slot = 0;
    for p in params
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"parameter_declaration")
    {
        let (names, ty) = param_names_and_type(p, src);
        if ty.is_some_and(|t| t.trim() == "http.Handler") {
            for i in 0..names.len().max(1) {
                out.push(slot + i);
            }
        }
        slot += names.len().max(1);
    }
    out
}

fn fact_is_shadowed(scopes: &[HashSet<&str>], name: &str) -> bool {
    scopes.iter().rev().any(|s| s.contains(name))
}

fn fact_lookup_const(
    scopes: &[HashSet<&str>],
    consts: &[HashMap<&str, Option<String>>],
    pkg_consts: &HashMap<String, String>,
    name: &str,
) -> Option<String> {
    for idx in (0..scopes.len()).rev() {
        if let Some(val) = consts[idx].get(name) {
            return val.clone();
        }
        if scopes[idx].contains(name) {
            return None;
        }
    }
    pkg_consts.get(name).cloned()
}

fn is_safe_pkg_router_call(fun_text: &str) -> bool {
    if matches!(
        fun_text,
        "http.ListenAndServe"
            | "http.ListenAndServeTLS"
            | "http.Serve"
            | "httptest.NewServer"
            | "httptest.NewTLSServer"
            | "httptest.NewUnstartedServer"
    ) {
        return true;
    }
    if let Some((_, m)) = fun_text.rsplit_once('.') {
        if matches!(m, "Run" | "Start" | "Listen" | "ServeHTTP") {
            return true;
        }
    }
    false
}

/// Resolve a package-level router variable initializer AST node against `pkg_routers`
/// and `pkg_consts`, handling constructors and `.Group(...)` chains.
fn eval_pkg_router_node(
    node: Node,
    src: &str,
    facts: &PackageFacts<'_>,
    depth: usize,
) -> Option<(RouterState, Option<String>)> {
    if depth > MAX_MOUNT_DEPTH {
        return None;
    }
    let cur = unwrap_parens(node);
    if let Some(fw) = constructor_framework_node(cur, src) {
        return Some((
            RouterState {
                framework: fw.to_owned(),
                prefix: Some(String::new()),
                is_http: fw == "http",
                unplaced: false,
                factory: None,
            },
            None,
        ));
    }
    let (recv_node, arg_node) = is_group_call_node(cur, src)?;
    let recv_cur = unwrap_parens(recv_node);
    let (parent_state, parent_name) = if recv_cur.ty() == b"identifier" {
        let rname = node_text(src, recv_cur);
        if facts.hidden_pkg_routers.contains(rname) {
            return None;
        }
        (
            facts.pkg_routers.get(rname)?.clone()?,
            Some(rname.to_owned()),
        )
    } else {
        eval_pkg_router_node(recv_cur, src, facts, depth + 1)?
    };
    let pp = parent_state.prefix.as_deref()?;
    let gp = eval_go_string_node(arg_node, src, &|id| facts.pkg_consts.get(id).cloned(), 0)?;
    if !gp.starts_with('/') || pp.len() + gp.len() > MAX_PATH_LEN {
        return None;
    }
    Some((
        RouterState {
            framework: parent_state.framework,
            prefix: Some(crate::edges::routes::join(pp, &gp)),
            is_http: parent_state.is_http,
            unplaced: parent_state.unplaced,
            factory: None,
        },
        parent_name,
    ))
}

/// Collect package-level declarations, field router rules, package router vars,
/// placements, strip helpers, and returned-router factory stubs across all
/// non-malformed files in the package.
pub(super) fn build_package_facts<'a>(parsed: &[ParsedFile<'a>]) -> PackageFacts<'a> {
    let mut facts = PackageFacts {
        funcs_by_name: HashMap::new(),
        methods_by_type: HashMap::new(),
        methods_by_name: HashMap::new(),
        other_by_name: HashMap::new(),
        local_structs: HashSet::new(),
        non_router_interfaces: HashSet::new(),
        pkg_consts: HashMap::new(),
        pkg_const_names: HashSet::new(),
        router_fields: HashMap::new(),
        excluded_fields: HashSet::new(),
        typed_fields: HashMap::new(),
        pkg_routers: HashMap::new(),
        pkg_clients: HashSet::new(),
        pkg_var_types: HashMap::new(),
        pkg_external_typed_vars: HashSet::new(),
        fn_return_types: HashMap::new(),
        strip_helpers: HashMap::new(),
        served: HashSet::new(),
        hidden: HashSet::new(),
        mounts: HashMap::new(),
        served_pkg_routers: HashSet::new(),
        hidden_pkg_routers: HashSet::new(),
        factories: HashMap::new(),
        factory_mounts: Vec::new(),
    };

    // 1. Index handler symbols across all files in the package (including malformed
    //    files' extracted symbols so a valid sibling file can still target them).
    for (idx, pf) in parsed.iter().enumerate() {
        for s in &pf.file.symbols {
            if matches!(
                s.kind.as_str(),
                "type" | "interface" | "struct" | "class" | "field"
            ) {
                continue;
            }
            if s.kind == "function" {
                facts
                    .funcs_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
            } else if s.kind == "method" {
                facts
                    .methods_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
                if let Some((ty, m)) = s.qualified_name.split_once('.') {
                    facts
                        .methods_by_type
                        .entry((ty, m))
                        .or_default()
                        .push((idx, s));
                }
            } else {
                facts
                    .other_by_name
                    .entry(&s.name)
                    .or_default()
                    .push((idx, s));
            }
            if !s.qualified_name.is_empty() {
                facts
                    .other_by_name
                    .entry(&s.qualified_name)
                    .or_default()
                    .push((idx, s));
            }
        }
    }

    // 2. Collect top-level declarations from all non-malformed files.
    let mut const_raw: Vec<(usize, String, Node)> = Vec::new();
    let mut const_seen: HashMap<String, usize> = HashMap::new();
    let mut var_str_raw: Vec<(usize, String, Node)> = Vec::new();
    let mut var_str_seen: HashMap<String, usize> = HashMap::new();
    let mut var_names: HashSet<String> = HashSet::new();
    let mut pkg_router_raw: Vec<(usize, String, Node)> = Vec::new();
    let mut pkg_router_seen: HashMap<String, usize> = HashMap::new();
    let mut zero_value_http_muxes: HashSet<String> = HashSet::new();
    let mut var_written: HashSet<String> = HashSet::new();
    let mut var_assigned: HashSet<String> = HashSet::new();
    let mut field_candidates: Vec<(Option<String>, String, Option<&'static str>)> = Vec::new();
    let mut fn_return_router: HashMap<FnKey, usize> = HashMap::new();

    for (idx, pf) in parsed.iter().enumerate() {
        if pf.malformed {
            continue;
        }
        let src = pf.src;
        for decl in pf.root.children() {
            match decl.ty() {
                b"type_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"type_spec" {
                            continue;
                        }
                        if let Some(name) = spec.field(b"name").map(|n| node_text(src, n)) {
                            if let Some(ty) = spec.field(b"type") {
                                if ty.ty() == b"interface_type"
                                    && interface_looks_non_router(ty, src)
                                {
                                    facts.non_router_interfaces.insert(name);
                                } else if ty.ty() == b"struct_type" {
                                    facts.local_structs.insert(name);
                                    if let Some(flist) = ty
                                        .children()
                                        .into_iter()
                                        .find(|c| c.ty() == b"field_declaration_list")
                                    {
                                        for fd in flist.children() {
                                            if fd.ty() != b"field_declaration" {
                                                continue;
                                            }
                                            let Some(ftype) = fd.field(b"type") else {
                                                continue;
                                            };
                                            let fw = root_framework_for_type(node_text(src, ftype));
                                            for child in fd.children() {
                                                if child.ty() == b"field_identifier"
                                                    && child.start() < ftype.start()
                                                {
                                                    let fname = node_text(src, child).to_owned();
                                                    field_candidates.push((
                                                        Some(name.to_owned()),
                                                        fname,
                                                        fw,
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                b"const_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"const_spec" {
                            continue;
                        }
                        let (names, values) = spec_names_and_values(spec, src);
                        for (i, name) in names.into_iter().enumerate() {
                            facts.pkg_const_names.insert(name.to_owned());
                            *const_seen.entry(name.to_owned()).or_insert(0) += 1;
                            if let Some(&val) = values.get(i) {
                                const_raw.push((idx, name.to_owned(), val));
                            }
                        }
                    }
                }
                b"var_declaration" => {
                    for spec in decl.children() {
                        if spec.ty() != b"var_spec" {
                            continue;
                        }
                        let (names, values) = spec_names_and_values(spec, src);
                        let declared_type = spec.field(b"type").map(|t| node_text(src, t).trim());
                        for (i, name) in names.into_iter().enumerate() {
                            var_names.insert(name.to_owned());
                            if let Some(t) = declared_type {
                                if t.trim_start_matches('*').trim() == "http.Client" {
                                    facts.pkg_clients.insert(name.to_owned());
                                } else if root_framework_for_type(t).is_some() {
                                    if values.get(i).is_none() {
                                        *pkg_router_seen.entry(name.to_owned()).or_insert(0) += 1;
                                        facts.pkg_routers.insert(name.to_owned(), None);
                                        if t == "http.ServeMux" {
                                            zero_value_http_muxes.insert(name.to_owned());
                                        }
                                    }
                                } else if let Some(base) = type_base_name(t) {
                                    facts.pkg_var_types.insert(name.to_owned(), base.to_owned());
                                } else if t.contains('.') && !is_known_group_type(t) {
                                    facts.pkg_external_typed_vars.insert(name.to_owned());
                                }
                            }
                            if let Some(&val) = values.get(i) {
                                let rhs = node_text(src, val).trim();
                                let rhs_clean = rhs.trim_start_matches('(');
                                let rhs_no_amp = rhs_clean
                                    .strip_prefix('&')
                                    .map(str::trim)
                                    .unwrap_or(rhs_clean);
                                if rhs_no_amp.starts_with("http.Client{") {
                                    facts.pkg_clients.insert(name.to_owned());
                                } else if constructor_framework_node(val, src).is_some()
                                    || is_group_call_node(val, src).is_some()
                                    || rhs.contains(".PathPrefix(")
                                {
                                    *pkg_router_seen.entry(name.to_owned()).or_insert(0) += 1;
                                    pkg_router_raw.push((idx, name.to_owned(), val));
                                } else {
                                    let lit = if val.ty() == b"unary_expression" {
                                        val.field(b"operand")
                                    } else {
                                        Some(val)
                                    };
                                    if let Some(lit) =
                                        lit.filter(|l| l.ty() == b"composite_literal")
                                    {
                                        if let Some(t) = lit.field(b"type") {
                                            let tname = node_text(src, t).trim();
                                            if let Some(base) = type_base_name(tname) {
                                                facts
                                                    .pkg_var_types
                                                    .insert(name.to_owned(), base.to_owned());
                                            } else if tname.contains('.') && tname != "http.Client"
                                            {
                                                facts
                                                    .pkg_external_typed_vars
                                                    .insert(name.to_owned());
                                            }
                                        }
                                    } else if val.ty() == b"call_expression" {
                                        if let Some(fun) = val.field(b"function") {
                                            if let Some((op, _)) = split_selector(fun, src) {
                                                if pf.imports.contains(node_text(src, op)) {
                                                    facts
                                                        .pkg_external_typed_vars
                                                        .insert(name.to_owned());
                                                }
                                            }
                                        }
                                    }
                                }
                                *var_str_seen.entry(name.to_owned()).or_insert(0) += 1;
                                var_str_raw.push((idx, name.to_owned(), val));
                            }
                        }
                    }
                }
                b"function_declaration" | b"method_declaration" => {
                    if let Some((recv_ty, name)) = fn_key(decl, src) {
                        let key = if recv_ty.is_empty() {
                            FnKey::func(name)
                        } else {
                            FnKey::method(recv_ty, name)
                        };
                        if let Some(result) = decl.field(b"result") {
                            let rt = node_text(src, result).trim();
                            if let Some(base) = type_base_name(rt) {
                                facts.fn_return_types.insert(key.clone(), base.to_owned());
                            }
                            if matches!(root_framework_for_type(rt), Some("chi" | "fiber"))
                                || matches!(rt, "chi.Router" | "fiber.Router" | "http.Handler")
                            {
                                fn_return_router.insert(key.clone(), idx);
                            }
                        }
                        if let Some(body) = decl.field(b"body") {
                            if body_contains_strip_prefix(body, src) {
                                let handler_indices = handler_param_indices(decl, src);
                                if !handler_indices.is_empty() {
                                    facts.strip_helpers.insert(key, handler_indices);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // 3. Resolve package-level string constants (fixed point, reject duplicates/cycles).
    let const_dupes: HashSet<String> = const_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for _ in 0..16 {
        let mut changed = false;
        for (pidx, name, val_node) in &const_raw {
            if const_dupes.contains(name) || facts.pkg_consts.contains_key(name) {
                continue;
            }
            if let Some(val) = eval_go_string_node(
                *val_node,
                parsed[*pidx].src,
                &|id| facts.pkg_consts.get(id).cloned(),
                0,
            ) {
                facts.pkg_consts.insert(name.clone(), val);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // 4. Populate `pkg_var_types` from `var s = NewServer()` after `fn_return_types` is known.
    for (pidx, name, val_node) in &var_str_raw {
        if val_node.ty() == b"call_expression" {
            if let Some(fun) = val_node.field(b"function") {
                let cname = node_text(parsed[*pidx].src, fun).trim();
                if let Some(ty) = facts.fn_return_types.get(&FnKey::func(cname)) {
                    facts.pkg_var_types.insert(name.clone(), ty.clone());
                }
            }
        }
    }

    // Track transitive strip helpers (a function returning strip1(h)).
    for _ in 0..8 {
        let mut changed = false;
        for pf in parsed {
            if pf.malformed {
                continue;
            }
            let src = pf.src;
            for decl in pf.root.children() {
                if !matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
                    continue;
                }
                let Some((recv_ty, name)) = fn_key(decl, src) else {
                    continue;
                };
                let key = if recv_ty.is_empty() {
                    FnKey::func(name)
                } else {
                    FnKey::method(recv_ty, name)
                };
                if facts.strip_helpers.contains_key(&key) {
                    continue;
                }
                let Some(body) = decl.field(b"body") else {
                    continue;
                };
                let mut stack = vec![body];
                while let Some(n) = stack.pop() {
                    if n.ty() == b"call_expression" {
                        if let Some(fun) = n.field(b"function") {
                            let cname = node_text(src, fun).trim();
                            if facts.strip_helpers.contains_key(&FnKey::func(cname)) {
                                let handler_indices = handler_param_indices(decl, src);
                                if !handler_indices.is_empty() {
                                    facts.strip_helpers.insert(key.clone(), handler_indices);
                                    changed = true;
                                }
                                break;
                            }
                        }
                    }
                    stack.extend(n.children());
                }
            }
        }
        if !changed {
            break;
        }
    }

    let mut parameters: HashMap<(FnKey, usize), String> = HashMap::new();
    let mut forwarded: HashMap<BindingKey, Vec<BindingKey>> = HashMap::new();
    let mut param_sources: HashMap<BindingKey, BindingKey> = HashMap::new();
    struct PendingMountPrefix {
        pidx: usize,
        fkey: FnKey,
        parent: String,
        target_name: String,
        arg_node: Node,
        shadowed: HashSet<String>,
        local_consts: HashMap<String, Option<String>>,
    }
    let mut pending_mounts: Vec<PendingMountPrefix> = Vec::new();
    let pkg_router_names: HashSet<String> = pkg_router_raw
        .iter()
        .map(|(_, n, _)| n.clone())
        .chain(facts.pkg_routers.keys().cloned())
        .collect();

    // Collect all function router parameter signatures before scanning bodies
    // so forward calls (e.g. `serve` calling a later-declared `register(mux)`)
    // always see the callee's parameter bindings.
    for pf in parsed {
        if pf.malformed {
            continue;
        }
        let src = pf.src;
        for decl in pf.root.children() {
            if decl.ty() != b"function_declaration" {
                continue;
            }
            let Some((recv_ty, fname)) = fn_key(decl, src) else {
                continue;
            };
            let fkey = if recv_ty.is_empty() {
                FnKey::func(fname)
            } else {
                FnKey::method(recv_ty, fname)
            };
            if let Some(params) = decl.field(b"parameters") {
                let mut slot = 0;
                for p in params
                    .children()
                    .into_iter()
                    .filter(|n| n.ty() == b"parameter_declaration")
                {
                    let (names, ty) = param_names_and_type(p, src);
                    if let Some(t) = ty {
                        if t.trim_start_matches('*').trim() == "http.ServeMux"
                            || t.trim_start_matches('*').trim() == "fiber.App"
                            || t.trim_start_matches('*').trim() == "chi.Mux"
                        {
                            for (i, pname) in names.iter().enumerate() {
                                parameters.insert((fkey.clone(), slot + i), (*pname).to_owned());
                            }
                        }
                    }
                    slot += names.len().max(1);
                }
            }
        }
    }

    for (pidx, pf) in parsed.iter().enumerate() {
        if pf.malformed {
            continue;
        }
        let src = pf.src;
        // Collect both function/method declarations and top-level var initializer
        // closures so writes/escapes inside `var _ = func() { ... }()` are seen.
        let mut bodies: Vec<(FnKey, Option<&str>, Option<Node>, Option<Node>, Node, bool)> =
            Vec::new();
        for decl in pf.root.children() {
            if matches!(decl.ty(), b"function_declaration" | b"method_declaration") {
                let Some((recv_ty, fname)) = fn_key(decl, src) else {
                    continue;
                };
                let fkey = if recv_ty.is_empty() && fname == "init" {
                    init_decl_fn_key(pidx, decl.start())
                } else if recv_ty.is_empty() {
                    FnKey::func(fname)
                } else {
                    FnKey::method(recv_ty, fname)
                };
                let Some(body) = decl.field(b"body") else {
                    continue;
                };
                let rname = method_receiver_info(decl, src).0;
                bodies.push((
                    fkey,
                    rname,
                    decl.field(b"parameters"),
                    decl.field(b"result"),
                    body,
                    false,
                ));
            } else if decl.ty() == b"var_declaration" {
                let mut scan = vec![decl];
                while let Some(cur) = scan.pop() {
                    if cur.ty() == b"func_literal" {
                        bodies.push((
                            var_init_fn_key(pidx, cur.start()),
                            None,
                            cur.field(b"parameters"),
                            cur.field(b"result"),
                            cur,
                            false,
                        ));
                    } else if cur.ty() == b"var_spec" {
                        for val in spec_names_and_values(cur, src).1 {
                            if val.ty() == b"func_literal" {
                                bodies.push((
                                    var_init_fn_key(pidx, val.start()),
                                    None,
                                    val.field(b"parameters"),
                                    val.field(b"result"),
                                    val,
                                    false,
                                ));
                            } else {
                                bodies.push((
                                    var_init_fn_key(pidx, val.start()),
                                    None,
                                    None,
                                    None,
                                    val,
                                    true,
                                ));
                                scan.push(val);
                            }
                        }
                    } else {
                        scan.extend(cur.children());
                    }
                }
            }
        }
        for (fkey, rname, params_opt, result_opt, body, skip_func_literals) in bodies {
            let mut fact_scopes: Vec<HashSet<&str>> = vec![HashSet::new()];
            let mut fact_consts: Vec<HashMap<&str, Option<String>>> = vec![HashMap::new()];
            let mut strip_mw_scopes: Vec<HashSet<&str>> = vec![HashSet::new()];
            if let Some(rname) = rname {
                fact_scopes[0].insert(rname);
            }
            for list in [params_opt, result_opt].into_iter().flatten() {
                for p in list.children().into_iter().filter(|n| {
                    matches!(
                        n.ty(),
                        b"parameter_declaration" | b"variadic_parameter_declaration"
                    )
                }) {
                    for pname in param_names_and_type(p, src).0 {
                        fact_scopes[0].insert(pname);
                    }
                }
            }
            enum FactStep {
                Enter(Node),
                AfterDecl(Node),
                ExitScope,
            }
            let mut stack = vec![FactStep::Enter(body)];
            while let Some(step) = stack.pop() {
                match step {
                    FactStep::ExitScope => {
                        if fact_scopes.len() > 1 {
                            fact_scopes.pop();
                            fact_consts.pop();
                            strip_mw_scopes.pop();
                        }
                    }
                    FactStep::AfterDecl(n) => {
                        if n.ty() == b"const_spec" {
                            let (names, values) = spec_names_and_values(n, src);
                            // Evaluate all RHS expressions against the pre-declaration scope
                            // before installing any of the spec's newly declared names.
                            let evaluated: Vec<(&str, Option<String>)> = names
                                .into_iter()
                                .enumerate()
                                .map(|(i, name)| {
                                    let val = values.get(i).and_then(|v| {
                                        eval_go_string_node(
                                            *v,
                                            src,
                                            &|id| {
                                                fact_lookup_const(
                                                    &fact_scopes,
                                                    &fact_consts,
                                                    &facts.pkg_consts,
                                                    id,
                                                )
                                            },
                                            0,
                                        )
                                    });
                                    (name, val)
                                })
                                .collect();
                            for (name, val) in evaluated {
                                if let Some(cur) = fact_scopes.last_mut() {
                                    cur.insert(name);
                                }
                                if let Some(cur_c) = fact_consts.last_mut() {
                                    cur_c.insert(name, val);
                                }
                            }
                            continue;
                        }
                        let (idents, is_new) = decl_binding_idents(n, src);
                        let rhs_nodes = match n.ty() {
                            b"short_var_declaration" => n
                                .field(b"right")
                                .map(expr_list_children)
                                .unwrap_or_default(),
                            b"var_spec" => spec_names_and_values(n, src).1,
                            _ => Vec::new(),
                        };
                        for (i, name) in idents.into_iter().enumerate() {
                            if is_new {
                                if let Some(cur) = fact_scopes.last_mut() {
                                    cur.insert(name);
                                }
                                if let Some(cur_c) = fact_consts.last_mut() {
                                    cur_c.remove(name);
                                }
                                if matches!(n.ty(), b"short_var_declaration" | b"var_spec") {
                                    if let Some(cur_mw) = strip_mw_scopes.last_mut() {
                                        if rhs_nodes.get(i).is_some_and(|r| {
                                            r.ty() == b"func_literal"
                                                && body_contains_strip_prefix(*r, src)
                                        }) {
                                            cur_mw.insert(name);
                                        } else {
                                            cur_mw.remove(name);
                                        }
                                    }
                                }
                            } else if !fact_is_shadowed(&fact_scopes, name)
                                && var_names.contains(name)
                            {
                                var_written.insert(name.to_owned());
                                var_assigned.insert(name.to_owned());
                            }
                        }
                    }
                    FactStep::Enter(n) => {
                        if skip_func_literals && n.ty() == b"func_literal" {
                            continue;
                        }
                        if is_scope_node(n.ty()) {
                            fact_scopes.push(HashSet::new());
                            fact_consts.push(HashMap::new());
                            strip_mw_scopes.push(HashSet::new());
                            stack.push(FactStep::ExitScope);
                        }
                        if n.ty() == b"type_switch_statement" {
                            if let Some(alias) = n.field(b"alias") {
                                for lhs in expr_list_children(alias) {
                                    if lhs.ty() == b"identifier" {
                                        let name = node_text(src, lhs);
                                        if let Some(cur) = fact_scopes.last_mut() {
                                            cur.insert(name);
                                        }
                                        if let Some(cur_c) = fact_consts.last_mut() {
                                            cur_c.remove(name);
                                        }
                                    }
                                }
                            }
                        }
                        if n.ty() == b"func_literal" {
                            for list in [n.field(b"parameters"), n.field(b"result")]
                                .into_iter()
                                .flatten()
                            {
                                for p in list.children().into_iter().filter(|c| {
                                    matches!(
                                        c.ty(),
                                        b"parameter_declaration"
                                            | b"variadic_parameter_declaration"
                                    )
                                }) {
                                    for pname in param_names_and_type(p, src).0 {
                                        if let Some(cur) = fact_scopes.last_mut() {
                                            cur.insert(pname);
                                        }
                                        if let Some(cur_c) = fact_consts.last_mut() {
                                            cur_c.remove(pname);
                                        }
                                    }
                                }
                            }
                        }
                        match n.ty() {
                            b"assignment_statement" => {
                                if let Some(left) = n.field(b"left") {
                                    let rhs_nodes = n
                                        .field(b"right")
                                        .map(expr_list_children)
                                        .unwrap_or_default();
                                    for (i, lhs) in expr_list_children(left).into_iter().enumerate()
                                    {
                                        if lhs.ty() == b"identifier" {
                                            let id = node_text(src, lhs);
                                            if !fact_is_shadowed(&fact_scopes, id)
                                                && var_names.contains(id)
                                            {
                                                var_written.insert(id.to_owned());
                                                var_assigned.insert(id.to_owned());
                                            }
                                            let is_strip = rhs_nodes.get(i).is_some_and(|r| {
                                                r.ty() == b"func_literal"
                                                    && body_contains_strip_prefix(*r, src)
                                            });
                                            for scope_mw in strip_mw_scopes.iter_mut().rev() {
                                                if scope_mw.contains(id) {
                                                    if !is_strip {
                                                        scope_mw.remove(id);
                                                    }
                                                    break;
                                                }
                                            }
                                            if is_strip {
                                                if let Some(cur_mw) = strip_mw_scopes.last_mut() {
                                                    cur_mw.insert(id);
                                                }
                                            }
                                        } else if lhs.ty() == b"selector_expression" {
                                            if let Some(field) = lhs.field(b"field") {
                                                let fname = node_text(src, field).to_owned();
                                                if let Some(rhs) = rhs_nodes.get(i) {
                                                    let rhs_text = node_text(src, *rhs).trim();
                                                    if let Some(fw) =
                                                        constructor_framework_node(*rhs, src)
                                                    {
                                                        field_candidates.push((
                                                            None,
                                                            fname,
                                                            Some(fw),
                                                        ));
                                                    } else if is_group_call_node(*rhs, src)
                                                        .is_some()
                                                        || rhs_text.contains(".Subrouter(")
                                                        || rhs_text.contains(".PathPrefix(")
                                                        || rhs_text.contains(".Route(")
                                                    {
                                                        facts.excluded_fields.insert(fname);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            b"inc_dec_statement" => {
                                for child in n.children() {
                                    if child.ty() == b"identifier" {
                                        let id = node_text(src, child);
                                        if !fact_is_shadowed(&fact_scopes, id)
                                            && var_names.contains(id)
                                        {
                                            var_written.insert(id.to_owned());
                                            var_assigned.insert(id.to_owned());
                                        }
                                    }
                                }
                            }
                            b"unary_expression" => {
                                if let Some(id) = unwrap_addr_ident(n, src) {
                                    if !fact_is_shadowed(&fact_scopes, id) && var_names.contains(id)
                                    {
                                        var_written.insert(id.to_owned());
                                    }
                                }
                            }
                            b"composite_literal" => {
                                // Direct `http.Server{Handler: mux}` serves `mux` directly.
                                if let Some(ty) = n.field(b"type") {
                                    if node_text(src, ty).trim() == "http.Server" {
                                        if let Some(body) = n.field(b"body") {
                                            for elem in body.children() {
                                                if elem.ty() != b"keyed_element" {
                                                    continue;
                                                }
                                                let mut parts = elem
                                                    .children()
                                                    .into_iter()
                                                    .filter(|c| c.ty() == b"literal_element");
                                                let (Some(k), Some(v)) =
                                                    (parts.next(), parts.next())
                                                else {
                                                    continue;
                                                };
                                                if node_text(src, k).trim() != "Handler" {
                                                    continue;
                                                }
                                                if let Some(val_node) =
                                                    v.children().into_iter().next()
                                                {
                                                    if let Some(ttext) =
                                                        unwrap_addr_ident(val_node, src)
                                                    {
                                                        facts.served.insert((
                                                            fkey.clone(),
                                                            ttext.to_owned(),
                                                        ));
                                                        if !fact_is_shadowed(&fact_scopes, ttext)
                                                            && var_names.contains(ttext)
                                                        {
                                                            facts
                                                                .served_pkg_routers
                                                                .insert(ttext.to_owned());
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            b"call_expression" => {
                                if let Some(fun) = n.field(b"function") {
                                    let fun_text = node_text(src, fun).trim();
                                    let args = call_args(n);
                                    if fun_text == "http.StripPrefix" {
                                        if let Some(&target) = args.last() {
                                            mark_hidden_target_scoped(
                                                target,
                                                src,
                                                &fkey,
                                                &mut facts,
                                                &fact_scopes,
                                            );
                                        }
                                    } else if let Some(handler_indices) =
                                        facts.strip_helpers.get(&FnKey::func(fun_text)).cloned()
                                    {
                                        for hidx in handler_indices {
                                            if let Some(&target) = args.get(hidx) {
                                                mark_hidden_target_scoped(
                                                    target,
                                                    src,
                                                    &fkey,
                                                    &mut facts,
                                                    &fact_scopes,
                                                );
                                            }
                                        }
                                    } else if matches!(
                                        fun_text,
                                        "http.ListenAndServe"
                                            | "http.ListenAndServeTLS"
                                            | "http.Serve"
                                            | "httptest.NewServer"
                                            | "httptest.NewTLSServer"
                                            | "httptest.NewUnstartedServer"
                                    ) {
                                        if let Some(&target) = args.last() {
                                            if let Some(ttext) = unwrap_addr_ident(target, src) {
                                                facts
                                                    .served
                                                    .insert((fkey.clone(), ttext.to_owned()));
                                                if !fact_is_shadowed(&fact_scopes, ttext)
                                                    && var_names.contains(ttext)
                                                {
                                                    facts
                                                        .served_pkg_routers
                                                        .insert(ttext.to_owned());
                                                }
                                            }
                                        }
                                    } else if let Some(parent) = fun_text.strip_suffix(".Use") {
                                        let is_strip_mw = args.iter().any(|a| {
                                            (a.ty() == b"func_literal"
                                                && body_contains_strip_prefix(*a, src))
                                                || (a.ty() == b"identifier" && {
                                                    let aname = node_text(src, *a);
                                                    facts
                                                        .strip_helpers
                                                        .contains_key(&FnKey::func(aname))
                                                        || fact_is_shadowed(&strip_mw_scopes, aname)
                                                })
                                        });
                                        if is_strip_mw {
                                            if let Some((_, field)) = parent.rsplit_once('.') {
                                                facts.excluded_fields.insert(field.to_owned());
                                            } else if is_bare_ident(parent) {
                                                facts
                                                    .hidden
                                                    .insert((fkey.clone(), parent.to_owned()));
                                                if !fact_is_shadowed(&fact_scopes, parent)
                                                    && var_names.contains(parent)
                                                {
                                                    facts
                                                        .hidden_pkg_routers
                                                        .insert(parent.to_owned());
                                                }
                                            }
                                        }
                                    } else if let Some(parent) =
                                        fun_text.strip_suffix(".Mount").filter(|_| args.len() == 2)
                                    {
                                        let target = args[1];
                                        if target.ty() == b"identifier" {
                                            let tname = node_text(src, target);
                                            let key = (fkey.clone(), tname.to_owned());
                                            if !fact_is_shadowed(&fact_scopes, tname)
                                                && pkg_router_names.contains(tname)
                                            {
                                                facts.hidden_pkg_routers.insert(tname.to_owned());
                                            }
                                            if let Some(prefix) = eval_go_string_node(
                                                args[0],
                                                src,
                                                &|id| {
                                                    fact_lookup_const(
                                                        &fact_scopes,
                                                        &fact_consts,
                                                        &facts.pkg_consts,
                                                        id,
                                                    )
                                                },
                                                0,
                                            )
                                            .filter(|p| p.starts_with('/'))
                                            {
                                                let mount =
                                                    ((fkey.clone(), parent.to_owned()), prefix);
                                                if facts
                                                    .mounts
                                                    .insert(key.clone(), mount.clone())
                                                    .is_some_and(|prev| prev != mount)
                                                {
                                                    facts.hidden.insert(key);
                                                }
                                            } else {
                                                // Defer resolution until never-written package string vars
                                                // are finalized in step 5, preserving lexical shadowing.
                                                let mut shadowed = HashSet::new();
                                                let mut local_consts = HashMap::new();
                                                let mut id_stack = vec![args[0]];
                                                while let Some(id_node) = id_stack.pop() {
                                                    if id_node.ty() == b"identifier" {
                                                        let id = node_text(src, id_node);
                                                        for sidx in (0..fact_scopes.len()).rev() {
                                                            if let Some(val) =
                                                                fact_consts[sidx].get(id)
                                                            {
                                                                local_consts.insert(
                                                                    id.to_owned(),
                                                                    val.clone(),
                                                                );
                                                                break;
                                                            }
                                                            if fact_scopes[sidx].contains(id) {
                                                                shadowed.insert(id.to_owned());
                                                                break;
                                                            }
                                                        }
                                                    } else {
                                                        id_stack.extend(id_node.children());
                                                    }
                                                }
                                                pending_mounts.push(PendingMountPrefix {
                                                    pidx,
                                                    fkey: fkey.clone(),
                                                    parent: parent.to_owned(),
                                                    target_name: tname.to_owned(),
                                                    arg_node: args[0],
                                                    shadowed,
                                                    local_consts,
                                                });
                                            }
                                        } else if target.ty() == b"selector_expression" {
                                            if let Some(field) = target.field(b"field") {
                                                facts
                                                    .excluded_fields
                                                    .insert(node_text(src, field).to_owned());
                                            }
                                        } else {
                                            hide_wrapped_target(
                                                target,
                                                src,
                                                &fkey,
                                                &mut facts.hidden,
                                            );
                                            hide_wrapped_pkg_routers(
                                                target,
                                                src,
                                                &pkg_router_names,
                                                &fact_scopes,
                                                &mut facts.hidden_pkg_routers,
                                            );
                                        }
                                    } else if let Some((_, m)) = fun_text.rsplit_once('.') {
                                        if matches!(m, "Run" | "Start" | "Listen") {
                                            if let Some(recv) =
                                                fun_text.rsplit_once('.').map(|(r, _)| r)
                                            {
                                                if is_bare_ident(recv) {
                                                    facts
                                                        .served
                                                        .insert((fkey.clone(), recv.to_owned()));
                                                    if !fact_is_shadowed(&fact_scopes, recv)
                                                        && var_names.contains(recv)
                                                    {
                                                        facts
                                                            .served_pkg_routers
                                                            .insert(recv.to_owned());
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if !is_safe_pkg_router_call(fun_text)
                                        && fun_text.strip_suffix(".Use").is_none()
                                        && fun_text.strip_suffix(".Group").is_none()
                                    {
                                        for arg in &args {
                                            if let Some(aname) = unwrap_addr_ident(*arg, src) {
                                                if !fact_is_shadowed(&fact_scopes, aname)
                                                    && pkg_router_names.contains(aname)
                                                {
                                                    facts
                                                        .hidden_pkg_routers
                                                        .insert(aname.to_owned());
                                                }
                                            }
                                        }
                                    }
                                    if !parameters.is_empty() {
                                        let callee_key = FnKey::func(fun_text);
                                        for (i, arg) in args.into_iter().enumerate() {
                                            let Some(param) =
                                                parameters.get(&(callee_key.clone(), i))
                                            else {
                                                continue;
                                            };
                                            let dest = (callee_key.clone(), param.clone());
                                            let atext = node_text(src, arg).trim();
                                            if arg.ty() != b"identifier" {
                                                facts.hidden.insert(dest);
                                            } else {
                                                let from = (fkey.clone(), atext.to_owned());
                                                if param_sources
                                                    .insert(dest.clone(), from.clone())
                                                    .is_some_and(|prev| prev != from)
                                                {
                                                    facts.hidden.insert(dest.clone());
                                                }
                                                forwarded.entry(from).or_default().push(dest);
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        if is_decl_node(n.ty()) {
                            stack.push(FactStep::AfterDecl(n));
                        }
                        for child in n.children().into_iter().rev() {
                            stack.push(FactStep::Enter(child));
                        }
                    }
                }
            }
        }
    }

    // 5. Finalize unwritten package string vars into `pkg_consts` (only if not shadowed by const).
    let var_dupes: HashSet<String> = var_str_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for _ in 0..16 {
        let mut changed = false;
        for (pidx, name, val_node) in &var_str_raw {
            if facts.pkg_const_names.contains(name)
                || var_dupes.contains(name)
                || var_written.contains(name)
                || facts.pkg_consts.contains_key(name)
            {
                continue;
            }
            if let Some(val) = eval_go_string_node(
                *val_node,
                parsed[*pidx].src,
                &|id| facts.pkg_consts.get(id).cloned(),
                0,
            ) {
                facts.pkg_consts.insert(name.clone(), val);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Resolve deferred mounts now that never-written package string vars are finalized.
    for pm in pending_mounts {
        let key = (pm.fkey.clone(), pm.target_name);
        let prefix = eval_go_string_node(
            pm.arg_node,
            parsed[pm.pidx].src,
            &|id| {
                if let Some(val) = pm.local_consts.get(id) {
                    return val.clone();
                }
                if pm.shadowed.contains(id) {
                    return None;
                }
                facts.pkg_consts.get(id).cloned()
            },
            0,
        )
        .filter(|p| p.starts_with('/'));
        if let Some(prefix) = prefix {
            let mount = ((pm.fkey, pm.parent), prefix);
            if facts
                .mounts
                .insert(key.clone(), mount.clone())
                .is_some_and(|prev| prev != mount)
            {
                facts.hidden.insert(key);
            }
        } else {
            facts.hidden.insert(key);
        }
    }

    // 6. Finalize struct field routers (preserving Go's collision/exclusion rule).
    for (struct_ty, fname, fw) in field_candidates {
        match fw {
            None => {
                facts.excluded_fields.insert(fname);
            }
            Some(framework) => {
                if let Some(st) = struct_ty {
                    facts.typed_fields.insert((st, fname.clone()), framework);
                }
                if let Some(&prev) = facts.router_fields.get(&fname) {
                    if prev != framework {
                        facts.excluded_fields.insert(fname);
                    }
                } else {
                    facts.router_fields.insert(fname, framework);
                }
            }
        }
    }
    for bad in &facts.excluded_fields {
        facts.router_fields.remove(bad);
    }

    // 7. Resolve package-level router vars (fixed point for `var api = r.Group(apiV1)`).
    let router_dupes: HashSet<String> = pkg_router_seen
        .into_iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| k)
        .collect();
    for name in &router_dupes {
        facts.pkg_routers.insert(name.clone(), None);
    }
    for name in zero_value_http_muxes {
        if !router_dupes.contains(&name)
            && !var_assigned.contains(&name)
            && !facts.hidden_pkg_routers.contains(&name)
        {
            facts.pkg_routers.insert(
                name.clone(),
                Some(RouterState {
                    framework: "http".into(),
                    prefix: Some(String::new()),
                    is_http: true,
                    unplaced: !facts.served_pkg_routers.contains(&name),
                    factory: None,
                }),
            );
        }
    }
    let mut pkg_router_parents: Vec<(String, String)> = Vec::new();
    for _ in 0..16 {
        let mut changed = false;
        for (pidx, name, val_node) in &pkg_router_raw {
            if router_dupes.contains(name)
                || var_written.contains(name)
                || facts.hidden_pkg_routers.contains(name)
                || facts.pkg_routers.contains_key(name)
            {
                if !facts.pkg_routers.contains_key(name)
                    && (router_dupes.contains(name)
                        || var_written.contains(name)
                        || facts.hidden_pkg_routers.contains(name))
                {
                    facts.pkg_routers.insert(name.clone(), None);
                }
                continue;
            }
            if let Some((st, parent)) =
                eval_pkg_router_node(*val_node, parsed[*pidx].src, &facts, 0)
            {
                facts.pkg_routers.insert(name.clone(), Some(st));
                if let Some(p) = parent {
                    pkg_router_parents.push((name.clone(), p));
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Propagate `hidden_pkg_routers` from parent router to derived package groups.
    for _ in 0..16 {
        let mut changed = false;
        for (child, parent) in &pkg_router_parents {
            if facts.hidden_pkg_routers.contains(parent)
                && facts.hidden_pkg_routers.insert(child.clone())
            {
                facts.pkg_routers.insert(child.clone(), None);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (_, name, _) in &pkg_router_raw {
        facts.pkg_routers.entry(name.clone()).or_insert(None);
    }

    // 8. Propagate `served` and `hidden` across forwarded parameters.
    for ((fkey, _), param) in &parameters {
        let dest = (fkey.clone(), param.clone());
        if !param_sources.contains_key(&dest) {
            facts.served.insert(dest);
        }
    }
    for set in [&mut facts.served, &mut facts.hidden] {
        let mut todo: Vec<BindingKey> = set.iter().cloned().collect();
        while let Some(from) = todo.pop() {
            if let Some(next) = forwarded.get(&from) {
                for b in next {
                    if set.insert(b.clone()) {
                        todo.push(b.clone());
                    }
                }
            }
        }
    }

    // Pre-register every function/method returning a router as a candidate factory
    // so Pass 3 can recognize `sub := newSub()` even before `newSub`'s file is walked.
    for (key, file_idx) in fn_return_router {
        facts.factories.insert(
            key,
            FactorySummary {
                file_idx,
                routes: Vec::new(),
                child_mounts: Vec::new(),
                tainted: false,
            },
        );
    }

    facts
}

/// Return the bare identifier name for `ident` or `&ident` (skipping parens).
pub(super) fn unwrap_addr_ident<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    let cur = unwrap_parens(node);
    if cur.ty() == b"identifier" {
        return Some(node_text(src, cur));
    }
    if cur.ty() == b"unary_expression" {
        let operand = unwrap_parens(cur.field(b"operand")?);
        let op = src.get(cur.start()..cur.field(b"operand")?.start())?.trim();
        if op == "&" && operand.ty() == b"identifier" {
            return Some(node_text(src, operand));
        }
    }
    None
}

fn mark_hidden_target_scoped(
    target: Node,
    src: &str,
    fkey: &FnKey,
    facts: &mut PackageFacts<'_>,
    fact_scopes: &[HashSet<&str>],
) {
    if let Some(name) = unwrap_addr_ident(target, src) {
        facts.hidden.insert((fkey.clone(), name.to_owned()));
        if !fact_is_shadowed(fact_scopes, name) {
            facts.hidden_pkg_routers.insert(name.to_owned());
        }
        return;
    }
    match target.ty() {
        b"selector_expression" => {
            if let Some(field) = target.field(b"field") {
                facts
                    .excluded_fields
                    .insert(node_text(src, field).to_owned());
            }
        }
        _ => {
            hide_wrapped_target(target, src, fkey, &mut facts.hidden);
        }
    }
}

fn hide_wrapped_pkg_routers(
    target: Node,
    src: &str,
    pkg_router_names: &HashSet<String>,
    fact_scopes: &[HashSet<&str>],
    hidden_pkg_routers: &mut HashSet<String>,
) {
    let mut stack = vec![target];
    while let Some(n) = stack.pop() {
        if n.ty() == b"identifier" {
            let name = node_text(src, n);
            if !fact_is_shadowed(fact_scopes, name) && pkg_router_names.contains(name) {
                hidden_pkg_routers.insert(name.to_owned());
            }
        }
        stack.extend(n.children());
    }
}

fn hide_wrapped_target(target: Node, src: &str, fkey: &FnKey, hidden: &mut HashSet<BindingKey>) {
    let mut stack = vec![(target, target.end())];
    let mut locals: Vec<(&str, usize)> = Vec::new();
    while let Some((n, mut end)) = stack.pop() {
        if matches!(n.ty(), b"func_literal" | b"block") {
            end = n.end();
        }
        if matches!(n.ty(), b"parameter_declaration" | b"short_var_declaration") {
            if let Some(binding) = n.field(b"name").or_else(|| n.field(b"left")) {
                locals.push((node_text(src, binding), end));
            }
        } else if n.ty() == b"identifier" {
            let key = node_text(src, n);
            if !locals
                .iter()
                .any(|&(local, until)| local == key && n.start() < until)
            {
                hidden.insert((fkey.clone(), key.to_owned()));
            }
        }
        stack.extend(n.children().into_iter().rev().map(|child| (child, end)));
    }
}
