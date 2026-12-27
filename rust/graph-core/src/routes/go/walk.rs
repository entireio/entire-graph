//! Iterative lexically-scoped walker (Pass 3) and cross-file factory
//! expansion (Pass 4) for Go HTTP route resolution.
use super::facts::{
    build_package_facts, collect_imports, unwrap_addr_ident, PackageFacts, ScopeStack,
};
use super::*;

fn charge_budget(
    budget: &mut usize,
    steps: usize,
    file_path: &str,
    src_len: usize,
    reg: &mut Registered,
) -> bool {
    let Some(left) = budget.checked_sub(steps) else {
        reg.masks.insert(file_path.to_owned(), vec![(0, src_len)]);
        reg.failures.push(Diagnostic {
            code: "E_GO_ROUTE_BUDGET_EXCEEDED".into(),
            severity: "warning".into(),
            file_path: file_path.to_owned(),
            effect_on_semantic_completeness: "Go route analysis exceeded its work budget; HANDLES_ROUTE relations and literal fallback omitted for this file".into(),
            effect_scope: "file".into(),
            detail: "Scoped Go receiver and middleware resolution exhausted its bounded step budget".into(),
            ..Default::default()
        });
        return false;
    };
    *budget = left;
    true
}

fn call_edge(
    from_id: &str,
    to: &Symbol,
    reg_file: &str,
    reg_line: usize,
    reg_end_line: usize,
    handler_expr: &str,
) -> Relation {
    let same = reg_file == to.file_path;
    Relation {
        from_id: from_id.to_owned(),
        to_id: to.id.clone(),
        kind: "CALLS".into(),
        confidence: 0.86,
        reason: CALL_REASON.into(),
        relation_scope: if same { "file" } else { "module" }.into(),
        resolution: if same { "exact" } else { "package" }.into(),
        target_kind: "symbol".into(),
        evidence: vec![Evidence::new(
            "go_route_handler_call",
            reg_file,
            reg_line,
            reg_end_line,
            handler_expr,
        )],
        ..Default::default()
    }
}

fn enclosing_symbol<'a>(file: &'a File, line: usize) -> Option<&'a Symbol> {
    file.symbols
        .iter()
        .filter(|s| {
            matches!(s.kind.as_str(), "function" | "method" | "variable")
                && s.start_line <= line
                && s.end_line >= line
        })
        .min_by_key(|s| s.end_line - s.start_line)
}

/// Detect local router variables returned from a function:
/// returns `(direct_names, wrapped_names)` where `wrapped_names` are returned
/// via a wrapper call like `return wrap(r)`.
fn returned_router_names<'a>(body: Node, src: &'a str) -> (HashSet<&'a str>, HashSet<&'a str>) {
    let mut direct = HashSet::new();
    let mut wrapped = HashSet::new();
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.ty() == b"func_literal" {
            continue;
        }
        if n.ty() == b"return_statement" {
            for child in n.children() {
                let items = if child.ty() == b"expression_list" {
                    expr_list_children(child)
                } else {
                    vec![child]
                };
                for item in items {
                    if item.ty() == b"identifier" {
                        direct.insert(node_text(src, item));
                    } else if item.ty() == b"call_expression" {
                        if let Some(args) = item.field(b"arguments") {
                            let mut astack = vec![args];
                            while let Some(a) = astack.pop() {
                                if a.ty() == b"identifier" {
                                    wrapped.insert(node_text(src, a));
                                } else {
                                    astack.extend(a.children());
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }
        stack.extend(n.children());
    }
    (direct, wrapped)
}

enum WalkStep {
    Enter(Node, usize),
    EnterVarInitClosure(Node, usize, FnKey),
    AfterDecl(Node),
    ExitScope,
    ExitClosure,
}

fn resolve_receiver_node<'a>(
    node: Node,
    src: &str,
    scopes: &ScopeStack<'a>,
    facts: &PackageFacts<'a>,
    depth: usize,
) -> Option<RouterState> {
    if depth > MAX_MOUNT_DEPTH {
        return None;
    }
    let cur = unwrap_parens(node);
    if cur.ty() == b"identifier" {
        let name = node_text(src, cur);
        if name == "http" {
            return Some(RouterState {
                framework: "http".into(),
                prefix: Some(String::new()),
                is_http: true,
                unplaced: false,
                factory: None,
            });
        }
        return match scopes.lookup_router(name, facts) {
            LocalRouter::Known(state) if state.prefix.is_some() => Some(state),
            _ => None,
        };
    }
    if let Some((recv_node, arg_node)) = is_group_call_node(cur, src) {
        let parent_state = resolve_receiver_node(recv_node, src, scopes, facts, depth + 1)?;
        let parent_prefix = parent_state.prefix.as_deref()?;
        let gp = eval_go_string_node(
            arg_node,
            src,
            &|id| scopes.lookup_const(id, &facts.pkg_consts),
            0,
        )?;
        if !gp.starts_with('/') || parent_prefix.len() + gp.len() > MAX_PATH_LEN {
            return None;
        }
        return Some(RouterState {
            framework: parent_state.framework,
            prefix: Some(crate::edges::routes::join(parent_prefix, &gp)),
            is_http: parent_state.is_http,
            unplaced: parent_state.unplaced,
            factory: parent_state.factory,
        });
    }
    if cur.ty() == b"selector_expression" {
        let field_name = node_text(src, cur.field(b"field")?);
        let mut root_node = cur.field(b"operand")?;
        let mut hops = 0usize;
        while root_node.ty() == b"selector_expression" && hops < MAX_MOUNT_DEPTH {
            root_node = root_node.field(b"operand")?;
            hops += 1;
        }
        if root_node.ty() != b"identifier" {
            return None;
        }
        let root_ident = node_text(src, root_node);
        if !scopes.is_declared(root_ident, facts) {
            return None;
        }
        if facts.excluded_fields.contains(field_name) {
            return None;
        }
        let fw = if let Some(ty) = scopes.lookup_type(root_ident, facts) {
            facts
                .typed_fields
                .get(&(ty, field_name.to_owned()))
                .copied()
                .or_else(|| facts.router_fields.get(field_name).copied())?
        } else {
            facts.router_fields.get(field_name).copied()?
        };
        return Some(RouterState {
            framework: fw.to_owned(),
            prefix: Some(String::new()),
            is_http: fw == "http",
            unplaced: true,
            factory: None,
        });
    }
    None
}

/// Resolve all files of a single Go package.
pub(crate) fn resolve_package(files: &[&File], reg: &mut Registered) -> PackageOutput {
    resolve_package_with_budget(files, reg, None)
}

pub(super) fn resolve_package_with_budget(
    files: &[&File],
    reg: &mut Registered,
    budget_override: Option<usize>,
) -> PackageOutput {
    let mut output = PackageOutput {
        per_file: (0..files.len()).map(|_| FileOutput::default()).collect(),
    };
    if !package_has_route_hint(files) {
        return output;
    }

    let mut parser = Parser::new(unsafe { tree_sitter_go() });
    let mut trees = Vec::with_capacity(files.len());
    let mut utf8_srcs: Vec<Option<&str>> = Vec::with_capacity(files.len());
    for f in files {
        let Ok(src) = std::str::from_utf8(&f.content) else {
            trees.push(None);
            utf8_srcs.push(None);
            continue;
        };
        let Some(mut tree) = parser.parse(&f.content) else {
            trees.push(None);
            utf8_srcs.push(Some(src));
            continue;
        };
        if unsafe { ts_tree_root_node(tree.0) }.has_error() {
            if let Some(retry) = crate::syntax::go_gap::retry_new_expression(&f.content) {
                tree = retry;
            }
        }
        trees.push(Some(tree));
        utf8_srcs.push(Some(src));
    }

    let mut parsed: Vec<ParsedFile<'_>> = Vec::with_capacity(files.len());
    let mut parsed_to_file: Vec<usize> = Vec::with_capacity(files.len());
    for (idx, ((f, tree_opt), src_opt)) in files
        .iter()
        .zip(trees.iter())
        .zip(utf8_srcs.into_iter())
        .enumerate()
    {
        if let (Some(tree), Some(src)) = (tree_opt, src_opt) {
            let root = unsafe { ts_tree_root_node(tree.0) };
            let malformed = root.has_error();
            let imports = collect_imports(root, src);
            parsed.push(ParsedFile {
                file: f,
                src,
                root,
                malformed,
                imports,
            });
            parsed_to_file.push(idx);
        }
    }

    if parsed.is_empty() {
        return output;
    }

    let mut facts = build_package_facts(&parsed);

    // Pass 3: Iterative, lexically-scoped walk of each file in the package,
    // with an independent step budget per file.
    for (pidx, pf) in parsed.iter().enumerate() {
        let orig_idx = parsed_to_file[pidx];
        let src = pf.src;
        let f = pf.file;
        let out = &mut output.per_file[orig_idx];
        let mut budget = budget_override.unwrap_or((1usize << 21) + 64 * src.len());
        let mut failed = false;
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut candidates: Vec<(bool, usize, usize, Relation)> = Vec::new();
        let mut scopes = ScopeStack::new();
        let mut current_fn = FnKey::func("");
        let mut current_decl: Option<Node> = None;
        let mut current_fn_sym_id = String::new();
        let mut returned_names: HashSet<&str> = HashSet::new();
        let mut wrapped_returned_names: HashSet<&str> = HashSet::new();
        let mut pending_closures: HashMap<usize, RouterState> = HashMap::new();
        let mut in_factory = false;
        let mut closure_depth = 0usize;
        let mut fn_body_depth = 0usize;
        let mut skip_body_scopes: HashSet<usize> = HashSet::new();
        let mut stack = vec![WalkStep::Enter(pf.root, 0usize)];

        while let Some(step) = stack.pop() {
            match step {
                WalkStep::ExitScope => {
                    scopes.pop();
                }
                WalkStep::ExitClosure => {
                    closure_depth = closure_depth.saturating_sub(1);
                }
                WalkStep::EnterVarInitClosure(closure, depth, key) => {
                    current_fn = key;
                    current_decl = Some(closure);
                    current_fn_sym_id.clear();
                    in_factory = false;
                    returned_names.clear();
                    wrapped_returned_names.clear();
                    scopes.method_receiver = None;
                    stack.push(WalkStep::Enter(closure, depth));
                }
                WalkStep::AfterDecl(decl) => match decl.ty() {
                    b"short_var_declaration" | b"assignment_statement" => {
                        let is_short = decl.ty() == b"short_var_declaration";
                        if let (Some(left), Some(right)) =
                            (decl.field(b"left"), decl.field(b"right"))
                        {
                            let lhs_nodes = expr_list_children(left);
                            let rhs_nodes = expr_list_children(right);
                            // Phase 1: evaluate all RHS expressions and outer checks
                            // against the pre-declaration scope so multi-bindings like
                            // `r, old := r.Group("/v2"), r` see the original `r`.
                            let mut pending = Vec::new();
                            for (i, lhs) in lhs_nodes.into_iter().enumerate() {
                                if lhs.ty() != b"identifier" {
                                    continue;
                                }
                                let name = node_text(src, lhs);
                                let taints_factory = !is_short
                                    && in_factory
                                    && returned_names.contains(name)
                                    && scopes.targets_factory_router(name);
                                let targets_outer = !is_short && scopes.has_outer_binding(name);
                                let binding = (!targets_outer).then(|| {
                                    eval_local_rhs(
                                        name,
                                        rhs_nodes.get(i).copied(),
                                        None,
                                        decl.end(),
                                        current_decl,
                                        src,
                                        pidx,
                                        &pf.imports,
                                        &current_fn,
                                        in_factory && closure_depth == 0,
                                        scopes.scopes.len() <= fn_body_depth,
                                        &returned_names,
                                        &wrapped_returned_names,
                                        &scopes,
                                        &mut facts,
                                    )
                                });
                                pending.push((name, taints_factory, targets_outer, binding));
                            }
                            // Phase 2: apply factory taints, outer invalidations, and installs.
                            for (name, taints_factory, targets_outer, binding) in pending {
                                if taints_factory {
                                    if let Some(summary) = facts.factories.get_mut(&current_fn) {
                                        summary.tainted = true;
                                        summary.routes.clear();
                                        summary.child_mounts.clear();
                                    }
                                }
                                if targets_outer {
                                    scopes.invalidate_outer(name);
                                } else if let Some(b) = binding {
                                    install_local_binding(&mut scopes, b);
                                }
                            }
                        }
                    }
                    b"var_spec" => {
                        let (names, values) = spec_names_and_values(decl, src);
                        let declared_ty = decl.field(b"type").map(|t| node_text(src, t).trim());
                        let pending: Vec<EvaluatedLocalBinding<'_>> = names
                            .into_iter()
                            .enumerate()
                            .map(|(i, name)| {
                                eval_local_rhs(
                                    name,
                                    values.get(i).copied(),
                                    declared_ty,
                                    decl.end(),
                                    current_decl,
                                    src,
                                    pidx,
                                    &pf.imports,
                                    &current_fn,
                                    in_factory && closure_depth == 0,
                                    scopes.scopes.len() <= fn_body_depth,
                                    &returned_names,
                                    &wrapped_returned_names,
                                    &scopes,
                                    &mut facts,
                                )
                            })
                            .collect();
                        for b in pending {
                            install_local_binding(&mut scopes, b);
                        }
                    }
                    b"const_spec" => {
                        let (names, values) = spec_names_and_values(decl, src);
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
                                        &|id| scopes.lookup_const(id, &facts.pkg_consts),
                                        0,
                                    )
                                });
                                (name, val)
                            })
                            .collect();
                        let cur = scopes.cur();
                        for (name, val) in evaluated {
                            cur.locals.insert(name);
                            cur.consts.insert(name, val);
                        }
                    }
                    b"range_clause" | b"receive_statement" => {
                        let (idents, is_new) = decl_binding_idents(decl, src);
                        for name in idents {
                            if is_new || !scopes.invalidate_outer(name) {
                                let cur = scopes.cur();
                                cur.locals.insert(name);
                                cur.param_or_var_names.insert(name);
                                cur.consts.remove(name);
                                if !is_new {
                                    cur.routers.insert(name, LocalRouter::Unknown);
                                }
                            }
                        }
                    }
                    _ => {}
                },
                WalkStep::Enter(n, depth) => {
                    if !charge_budget(
                        &mut budget,
                        if n.ty() == b"call_expression" {
                            2 * depth + 1
                        } else {
                            1
                        },
                        &f.path,
                        src.len(),
                        reg,
                    ) {
                        out.named.clear();
                        out.inline.clear();
                        out.calls.clear();
                        candidates.clear();
                        for summary in facts.factories.values_mut() {
                            if summary.file_idx == pidx {
                                summary.tainted = true;
                                summary.routes.clear();
                                summary.child_mounts.clear();
                            }
                        }
                        facts
                            .factory_mounts
                            .retain(|m| m.caller_file_idx != orig_idx);
                        failed = true;
                        break;
                    }
                    if n.ty() == b"comment" {
                        spans.push((n.start(), n.end()));
                        continue;
                    }

                    // Skip top-level declarations already indexed in `facts`.
                    let at_top_level = scopes.scopes.len() == 1;
                    if at_top_level {
                        if matches!(
                            n.ty(),
                            b"const_declaration" | b"type_declaration" | b"import_declaration"
                        ) {
                            continue;
                        }
                        if n.ty() == b"var_declaration" {
                            // Do not bind top-level var names into file scope (they live in `facts`),
                            // and walk each initializer expression under a neutral function key.
                            let mut scan = vec![n];
                            let mut inits = Vec::new();
                            while let Some(cur) = scan.pop() {
                                if cur.ty() == b"var_spec" {
                                    inits.extend(spec_names_and_values(cur, src).1);
                                } else if cur.ty() != b"func_literal" {
                                    for child in cur.children().into_iter().rev() {
                                        scan.push(child);
                                    }
                                }
                            }
                            for val in inits.into_iter().rev() {
                                let key = var_init_fn_key(pidx, val.start());
                                stack.push(WalkStep::EnterVarInitClosure(val, depth, key));
                            }
                            continue;
                        }
                    }

                    let enters_scope = is_scope_node(n.ty())
                        && !(n.ty() == b"block" && skip_body_scopes.remove(&n.start()));
                    let next_depth = if enters_scope { depth + 1 } else { depth };
                    if enters_scope {
                        scopes.push();
                        stack.push(WalkStep::ExitScope);
                    }
                    if n.ty() == b"type_switch_statement" {
                        if let Some(alias) = n.field(b"alias") {
                            for lhs in expr_list_children(alias) {
                                if lhs.ty() == b"identifier" {
                                    let name = node_text(src, lhs);
                                    let cur = scopes.cur();
                                    cur.locals.insert(name);
                                    cur.param_or_var_names.insert(name);
                                    cur.consts.remove(name);
                                    cur.routers.insert(name, LocalRouter::Unknown);
                                }
                            }
                        }
                    }

                    if matches!(n.ty(), b"function_declaration" | b"method_declaration") {
                        current_decl = Some(n);
                        scopes.method_receiver = None;
                        if let Some(body) = n.field(b"body") {
                            skip_body_scopes.insert(body.start());
                        }
                        if let Some((recv_ty, fname)) = fn_key(n, src) {
                            current_fn = if recv_ty.is_empty() && fname == "init" {
                                init_decl_fn_key(pidx, n.start())
                            } else if recv_ty.is_empty() {
                                FnKey::func(fname)
                            } else {
                                FnKey::method(recv_ty, fname)
                            };
                            let decl_line = unsafe { ts_node_start_point(n).row } as usize + 1;
                            current_fn_sym_id = f
                                .symbols
                                .iter()
                                .filter(|s| {
                                    s.name == fname
                                        && s.start_line <= decl_line
                                        && s.end_line >= decl_line
                                        && matches!(s.kind.as_str(), "function" | "method")
                                })
                                .min_by_key(|s| s.end_line - s.start_line)
                                .map(|s| s.id.clone())
                                .unwrap_or_default();
                            in_factory = facts.factories.contains_key(&current_fn);
                            fn_body_depth = scopes.scopes.len();
                            let (direct, wrapped) = n
                                .field(b"body")
                                .map(|b| returned_router_names(b, src))
                                .unwrap_or_default();
                            returned_names = direct;
                            wrapped_returned_names = wrapped;
                            if n.ty() == b"method_declaration" {
                                if let (Some(rname), Some(rty)) = method_receiver_info(n, src) {
                                    let cur = scopes.cur();
                                    cur.locals.insert(rname);
                                    cur.param_or_var_names.insert(rname);
                                    cur.consts.remove(rname);
                                    cur.var_types.insert(rname, rty.to_owned());
                                    scopes.method_receiver = Some((rname, rty));
                                }
                            }
                            bind_fn_signature_params(n, src, &current_fn, &mut scopes, &facts);
                        }
                    } else if n.ty() == b"func_literal" {
                        closure_depth += 1;
                        stack.push(WalkStep::ExitClosure);
                        if at_top_level {
                            current_fn = var_init_fn_key(pidx, n.start());
                            current_decl = Some(n);
                        }
                        if let Some(body) = n.field(b"body") {
                            skip_body_scopes.insert(body.start());
                        }
                        if let Some(bound) = pending_closures.remove(&n.start()) {
                            if let Some(param) = n.field(b"parameters").and_then(|p| {
                                p.children()
                                    .into_iter()
                                    .find(|c| c.ty() == b"parameter_declaration")
                            }) {
                                if let Some(pname) =
                                    param_names_and_type(param, src).0.first().copied()
                                {
                                    let cur = scopes.cur();
                                    cur.locals.insert(pname);
                                    cur.param_or_var_names.insert(pname);
                                    cur.consts.remove(pname);
                                    cur.routers.insert(pname, LocalRouter::Known(bound));
                                }
                            }
                        }
                        bind_fn_signature_params(n, src, &current_fn, &mut scopes, &facts);
                    }

                    if n.ty() == b"unary_expression" {
                        if let Some(id) = unwrap_addr_ident(n, src) {
                            scopes.invalidate_factory_alias(id);
                        }
                    }

                    if is_decl_node(n.ty()) || n.ty() == b"assignment_statement" {
                        stack.push(WalkStep::AfterDecl(n));
                    }

                    let children = n.children();
                    for child in children.into_iter().rev() {
                        stack.push(WalkStep::Enter(child, next_depth));
                    }

                    if n.ty() == b"call_expression" {
                        let (Some(fun), args) = (n.field(b"function"), call_args(n)) else {
                            continue;
                        };
                        let name = node_text(src, fun).trim();
                        let (recv, method) = call_target(fun, src);
                        let recv_node = fun.field(b"operand");
                        let Some(&first) = args.first() else { continue };

                        if matches!(
                            method,
                            "Group" | "Route" | "Mount" | "PathPrefix" | "StripPrefix"
                        ) {
                            if first.ty() != b"func_literal" {
                                spans.push((first.start(), first.end()));
                            }
                            if matches!(method, "Route" | "Group") {
                                if let Some(closure) =
                                    args.last().filter(|a| a.ty() == b"func_literal")
                                {
                                    if let Some(parent) = recv_node.and_then(|rn| {
                                        resolve_receiver_node(rn, src, &scopes, &facts, 0)
                                    }) {
                                        let prefix = if first.ty() == b"func_literal" {
                                            parent.prefix.clone()
                                        } else {
                                            match (
                                                parent.prefix.as_deref(),
                                                eval_go_string_node(
                                                    first,
                                                    src,
                                                    &|id| {
                                                        scopes.lookup_const(id, &facts.pkg_consts)
                                                    },
                                                    0,
                                                ),
                                            ) {
                                                (Some(pp), Some(gp))
                                                    if gp.starts_with('/')
                                                        && pp.len() + gp.len() <= MAX_PATH_LEN =>
                                                {
                                                    Some(crate::edges::routes::join(pp, &gp))
                                                }
                                                _ => None,
                                            }
                                        };
                                        if let Some(prefix) = prefix {
                                            pending_closures.insert(
                                                closure.start(),
                                                RouterState {
                                                    framework: parent.framework,
                                                    prefix: Some(prefix),
                                                    is_http: parent.is_http,
                                                    unplaced: parent.unplaced,
                                                    factory: parent.factory,
                                                },
                                            );
                                        }
                                    }
                                }
                            } else if method == "Mount" && args.len() == 2 {
                                if let Some(mp) = eval_go_string_node(
                                    first,
                                    src,
                                    &|id| scopes.lookup_const(id, &facts.pkg_consts),
                                    0,
                                )
                                .filter(|p| p.starts_with('/'))
                                {
                                    let target = args[1];
                                    let maybe_factory: Option<(FnKey, usize)> = match target.ty() {
                                        b"call_expression" => target
                                            .field(b"function")
                                            .and_then(|c| {
                                                facts.resolve_factory_key(c, src, &scopes)
                                            })
                                            .map(|k| (k.clone(), facts.factories[&k].file_idx)),
                                        b"identifier" => {
                                            let vname = node_text(src, target);
                                            let bkey = (current_fn.clone(), vname.to_owned());
                                            if facts.hidden.contains(&bkey) {
                                                None
                                            } else {
                                                scopes.lookup_factory(vname)
                                            }
                                        }
                                        _ => None,
                                    };
                                    if let Some((factory_key, factory_pidx)) = maybe_factory {
                                        let recv_state = recv_node.and_then(|rn| {
                                            resolve_receiver_node(rn, src, &scopes, &facts, 0)
                                        });
                                        if in_factory {
                                            if let Some(st) =
                                                recv_state.filter(|st| st.factory.is_some())
                                            {
                                                let full_mp = st.prefix.as_deref().map_or_else(
                                                    || mp.clone(),
                                                    |p| crate::edges::routes::join(p, &mp),
                                                );
                                                if full_mp.len() <= MAX_PATH_LEN {
                                                    if let Some(summary) =
                                                        facts.factories.get_mut(&current_fn)
                                                    {
                                                        summary.child_mounts.push(
                                                            FactoryChildMount {
                                                                mount_prefix: full_mp,
                                                                child_key: factory_key,
                                                            },
                                                        );
                                                    }
                                                }
                                            }
                                        } else if factory_pidx != pidx {
                                            // Only expand cross-file returned routers so same-file
                                            // returned routers remain omitted.
                                            if let Some(parent) = recv_state {
                                                if let Some(pp) = parent.prefix {
                                                    facts.factory_mounts.push(
                                                        PendingFactoryMount {
                                                            caller_file_idx: orig_idx,
                                                            mount_prefix: mp,
                                                            parent_prefix: pp,
                                                            parent_unplaced: parent.unplaced,
                                                            factory_key,
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            continue;
                        }

                        if scopes.is_client(recv, &facts)
                            || recv == "fiber"
                            || recv == "http.DefaultClient"
                            || recv.is_empty() && name.ends_with("Request")
                            || matches!(
                                name,
                                "http.Get"
                                    | "http.Post"
                                    | "http.Head"
                                    | "http.PostForm"
                                    | "http.NewRequest"
                                    | "http.NewRequestWithContext"
                                    | "httptest.NewRequest"
                                    | "httptest.NewRequestWithContext"
                            )
                        {
                            for arg in &args {
                                if matches!(
                                    arg.ty(),
                                    b"interpreted_string_literal" | b"raw_string_literal"
                                ) {
                                    spans.push((arg.start(), arg.end()));
                                }
                            }
                            continue;
                        }

                        let (index, order) = match method {
                            "HandleFunc" => (0, 0),
                            "MethodFunc" => (1, 0),
                            "Handle" => (0, 1),
                            "Method" => (1, 1),
                            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
                            | "CONNECT" | "TRACE" | "Get" | "Post" | "Put" | "Patch" | "Delete"
                            | "Head" | "Options" | "Connect" | "Trace" | "Any" | "All" => (0, 2),
                            _ => continue,
                        };
                        if args.len() < index + 2 {
                            continue;
                        }
                        let arg = args[index];
                        spans.push((arg.start(), arg.end()));
                        if method == "Handle" && !node_text(src, first).starts_with("\"/") {
                            spans.push((args[1].start(), args[1].end()));
                        }

                        let Some(recv_state) = recv_node
                            .and_then(|rn| resolve_receiver_node(rn, src, &scopes, &facts, 0))
                        else {
                            continue;
                        };
                        let Some(prefix) = recv_state.prefix.as_deref() else {
                            continue;
                        };
                        let Some(raw_path) = eval_go_string_node(
                            arg,
                            src,
                            &|id| scopes.lookup_const(id, &facts.pkg_consts),
                            0,
                        ) else {
                            continue;
                        };
                        let http = recv_state.is_http;
                        let verb = if http {
                            raw_path
                                .split_once([' ', '\t'])
                                .filter(|(m, _)| {
                                    !m.is_empty() && m.bytes().all(|c| c.is_ascii_uppercase())
                                })
                                .map(|(m, _)| m)
                        } else {
                            None
                        };
                        let composed;
                        let path = if http {
                            let Some(p) = mux_path(&raw_path) else {
                                continue;
                            };
                            p
                        } else {
                            if !raw_path.starts_with('/') {
                                continue;
                            }
                            if prefix.len() + raw_path.len() > MAX_PATH_LEN {
                                continue;
                            }
                            composed = crate::edges::routes::join(prefix, &raw_path);
                            &composed
                        };
                        if !path.starts_with('/') || http && order == 2 || pf.malformed && !http {
                            continue;
                        }

                        let mut h = if index == 0 && args.len() == 2 {
                            node_text(src, args[1]).trim()
                        } else {
                            ""
                        };
                        if method == "Handle" {
                            h = h
                                .strip_prefix("http.HandlerFunc(")
                                .or_else(|| h.strip_prefix("HandlerFunc("))
                                .and_then(|h| h.strip_suffix(')'))
                                .unwrap_or("")
                                .trim();
                        }
                        let is_name = re!(r"^[A-Za-z_][\w]*(?:\.[A-Za-z_][\w]*)?$").is_match(h);
                        let line = unsafe { ts_node_start_point(n).row } as usize + 1;
                        let end_line = (unsafe { ts_node_end_point(n).row } as usize + 1).max(line);
                        let chained = recv.contains(".Group(");
                        let ev_kind = match order {
                            0 => "go_http_handle_func",
                            1 => "go_http_handler_func",
                            _ if chained => "go_router_group_method",
                            _ => "go_router_method",
                        };

                        if let Some((ref fkey, _)) = recv_state.factory {
                            if !pf.malformed {
                                let resolved_handler = facts.resolve_handler_idx(
                                    &parsed,
                                    pidx,
                                    &pf.imports,
                                    &scopes,
                                    h,
                                );
                                if let Some(summary) = facts.factories.get_mut(fkey) {
                                    summary.routes.push(FactoryRoute {
                                        rel_path: path.to_owned(),
                                        verb: verb.map(str::to_owned),
                                        handler_expr: h.to_owned(),
                                        resolved_handler,
                                        evidence_kind: ev_kind,
                                        reg_line: line,
                                        reg_end_line: end_line,
                                        reg_fn_id: current_fn_sym_id.clone(),
                                        reg_file_idx: orig_idx,
                                    });
                                }
                            }
                            continue;
                        }

                        let unplaced = recv_state.unplaced;
                        let detail =
                            verb.map_or_else(|| path.to_string(), |v| format!("{v} {path}"));
                        if let Some(target_sym) =
                            facts.resolve_handler(pidx, &pf.imports, &scopes, h)
                        {
                            let mut r = edge(target_sym, path, NAMED, unplaced);
                            r.evidence[0] =
                                Evidence::symbol(ev_kind, target_sym, &format!("{detail} -> {h}"));
                            out.named.push(r);
                            if !current_fn_sym_id.is_empty() && current_fn_sym_id != target_sym.id {
                                out.calls.push(call_edge(
                                    &current_fn_sym_id,
                                    target_sym,
                                    &f.path,
                                    line,
                                    end_line,
                                    h,
                                ));
                            }
                            continue;
                        }
                        if pf.malformed {
                            continue;
                        }
                        if let Some(enclosing) = enclosing_symbol(f, line) {
                            let mut r = edge(enclosing, path, INLINE, unplaced);
                            r.evidence[0].detail = detail;
                            candidates.push((is_name, order, n.start(), r));
                        }
                    }
                }
            }
        }

        if pf.malformed && file_has_route_hint(src) {
            reg.failures.push(Diagnostic {
                code: "E_PARSE_ERROR".into(),
                severity: "warning".into(),
                file_path: f.path.clone(),
                effect_on_semantic_completeness: "Go route binding parse failed; only conservative named-handler token recovery retained and generic route-literal fallback omitted".into(),
                effect_scope: "file".into(),
                detail: "Go parser rejected the source, including package-clause recovery".into(),
                ..Default::default()
            });
            reg.masks.insert(f.path.clone(), vec![(0, src.len())]);
            failed = true;
        } else if !failed && !spans.is_empty() {
            reg.masks.insert(f.path.clone(), spans);
        }
        if !failed {
            candidates.sort_by_key(|x| (x.0, x.1, x.2));
            out.inline.extend(candidates.into_iter().map(|x| x.3));
        }
    }

    // Pass 4: Expand cross-file mounted returned-router factories (package-wide
    // bounded iterative worklist and emitted-edge budget).
    let mounts = std::mem::take(&mut facts.factory_mounts);
    let mut factory_budget_reported: HashSet<String> = HashSet::new();
    let mut total_expansions = 0usize;
    let mut total_emitted = 0usize;
    for mount in mounts {
        let mut work = vec![(mount.mount_prefix, mount.factory_key, 0usize)];
        let mut visited: HashSet<(String, FnKey)> = HashSet::new();
        let mut expansion_exceeded = false;
        let mut edge_exceeded = false;
        let mut mount_emitted = 0usize;
        let mut mount_named = Vec::new();
        let mut mount_inline = Vec::new();
        let mut mount_calls: Vec<(usize, Relation)> = Vec::new();
        while let Some((prefix, fkey, depth)) = work.pop() {
            if depth > MAX_MOUNT_DEPTH || !visited.insert((prefix.clone(), fkey.clone())) {
                continue;
            }
            total_expansions += 1;
            if total_expansions > MAX_FACTORY_EXPANSIONS {
                expansion_exceeded = true;
                break;
            }
            let Some(summary) = facts.factories.get(&fkey) else {
                continue;
            };
            if summary.tainted {
                continue;
            }
            let fpidx = summary.file_idx;
            let f_pf = &parsed[fpidx];
            let f_file = f_pf.file;
            let routes_snapshot = summary.routes.clone();
            let children_snapshot = summary.child_mounts.clone();
            let composed_prefix = crate::edges::routes::join(&mount.parent_prefix, &prefix);

            for child in children_snapshot {
                let next_prefix = crate::edges::routes::join(&prefix, &child.mount_prefix);
                if next_prefix.len() <= MAX_PATH_LEN {
                    work.push((next_prefix, child.child_key, depth + 1));
                }
            }

            for fr in routes_snapshot {
                if composed_prefix.len() + fr.rel_path.len() > MAX_PATH_LEN {
                    continue;
                }
                let full_path = crate::edges::routes::join(&composed_prefix, &fr.rel_path);
                let detail = fr
                    .verb
                    .as_deref()
                    .map_or_else(|| full_path.clone(), |v| format!("{v} {full_path}"));
                if let Some((hpidx, hsidx)) = fr.resolved_handler {
                    let target_sym = &parsed[hpidx].file.symbols[hsidx];
                    let add_edges =
                        1 + usize::from(!fr.reg_fn_id.is_empty() && fr.reg_fn_id != target_sym.id);
                    if total_emitted + mount_emitted + add_edges > MAX_FACTORY_EDGES {
                        edge_exceeded = true;
                        break;
                    }
                    mount_emitted += add_edges;
                    let mut r = edge(target_sym, &full_path, NAMED, mount.parent_unplaced);
                    r.evidence[0] = Evidence::symbol(
                        fr.evidence_kind,
                        target_sym,
                        &format!("{detail} -> {}", fr.handler_expr),
                    );
                    mount_named.push(r);
                    if !fr.reg_fn_id.is_empty() && fr.reg_fn_id != target_sym.id {
                        mount_calls.push((
                            fr.reg_file_idx,
                            call_edge(
                                &fr.reg_fn_id,
                                target_sym,
                                &f_file.path,
                                fr.reg_line,
                                fr.reg_end_line,
                                &fr.handler_expr,
                            ),
                        ));
                    }
                } else if let Some(enclosing) = enclosing_symbol(f_file, fr.reg_line) {
                    if total_emitted + mount_emitted + 1 > MAX_FACTORY_EDGES {
                        edge_exceeded = true;
                        break;
                    }
                    mount_emitted += 1;
                    let mut r = edge(enclosing, &full_path, INLINE, mount.parent_unplaced);
                    r.evidence[0].detail = detail;
                    mount_inline.push(r);
                }
            }
            if edge_exceeded {
                break;
            }
        }
        if expansion_exceeded || edge_exceeded {
            let caller_path = &files[mount.caller_file_idx].path;
            if factory_budget_reported.insert(caller_path.clone()) {
                reg.failures.push(Diagnostic {
                    code: "E_GO_ROUTE_BUDGET_EXCEEDED".into(),
                    severity: "warning".into(),
                    file_path: caller_path.clone(),
                    effect_on_semantic_completeness: "Go factory route expansion exceeded the package work budget; expanded routes omitted for this mount".into(),
                    effect_scope: "file".into(),
                    detail: "Cross-file returned-router factory expansion exceeded the package-wide worklist or emitted-edge limit".into(),
                    ..Default::default()
                });
            }
            if expansion_exceeded {
                break;
            }
            continue;
        }
        total_emitted += mount_emitted;
        output.per_file[mount.caller_file_idx]
            .named
            .extend(mount_named);
        output.per_file[mount.caller_file_idx]
            .inline
            .extend(mount_inline);
        for (file_idx, rel) in mount_calls {
            output.per_file[file_idx].calls.push(rel);
        }
    }

    output
}

struct EvaluatedLocalBinding<'a> {
    name: &'a str,
    new_client: bool,
    new_var_type: Option<String>,
    new_external_typed: bool,
    new_factory_local: Option<(FnKey, usize)>,
    new_router: Option<LocalRouter>,
}

/// Evaluate a local variable or `var_spec` RHS against the pre-declaration scope
/// (single source of truth for `:=`, `=`, and local `var`).
#[allow(clippy::too_many_arguments)]
fn eval_local_rhs<'a>(
    name: &'a str,
    rhs_node: Option<Node>,
    declared_ty: Option<&'a str>,
    decl_end: usize,
    current_decl: Option<Node>,
    src: &'a str,
    pidx: usize,
    imports: &HashSet<&'a str>,
    current_fn: &FnKey,
    in_factory: bool,
    at_fn_body_scope: bool,
    returned_names: &HashSet<&'a str>,
    wrapped_returned_names: &HashSet<&'a str>,
    scopes: &ScopeStack<'a>,
    facts: &mut PackageFacts<'a>,
) -> EvaluatedLocalBinding<'a> {
    // Evaluate RHS against the pre-declaration scope so self-shadowing
    // declarations like `r := r.Group("/api")` still resolve the outer `r`.
    let mut new_client = false;
    let mut new_var_type: Option<String> = None;
    let mut new_external_typed = false;
    let mut new_factory_local: Option<(FnKey, usize)> = None;
    if let Some(t) = declared_ty {
        if t.trim_start_matches('*').trim() == "http.Client" {
            new_client = true;
        } else if let Some(base) = type_base_name(t) {
            new_var_type = Some(base.to_owned());
        } else if t.contains('.') && root_framework_for_type(t).is_none() && !is_known_group_type(t)
        {
            new_external_typed = true;
        }
    }
    let new_router = if new_client && rhs_node.is_none() {
        None
    } else if let Some(rhs_node) = rhs_node {
        let rhs = node_text(src, rhs_node).trim();
        if let Some(fw) = constructor_framework_node(rhs_node, src) {
            let bkey = (current_fn.clone(), name.to_owned());
            let is_wrapped = wrapped_returned_names.contains(name) && at_fn_body_scope;
            let is_returned = returned_names.contains(name) && at_fn_body_scope;
            if is_wrapped {
                if in_factory {
                    if let Some(summary) = facts.factories.get_mut(current_fn) {
                        summary.tainted = true;
                    }
                }
                Some(if facts.hidden.contains(&bkey) {
                    LocalRouter::Unknown
                } else if fw == "http" {
                    LocalRouter::Known(RouterState {
                        framework: "http".into(),
                        prefix: Some(String::new()),
                        is_http: true,
                        unplaced: true,
                        factory: None,
                    })
                } else if is_mountable_framework(fw) {
                    LocalRouter::Unknown
                } else {
                    LocalRouter::Known(RouterState {
                        framework: fw.to_owned(),
                        prefix: Some(String::new()),
                        is_http: false,
                        unplaced: false,
                        factory: None,
                    })
                })
            } else if is_returned && facts.hidden.contains(&bkey) {
                if in_factory {
                    if let Some(summary) = facts.factories.get_mut(current_fn) {
                        summary.tainted = true;
                    }
                }
                Some(LocalRouter::Unknown)
            } else {
                let mount_info = if is_returned && is_mountable_framework(fw) {
                    None
                } else {
                    facts.mounted_path(bkey.clone())
                };
                Some(if let Some((prefix, root_name)) = mount_info {
                    if in_factory
                        && root_name != name
                        && returned_names.contains(root_name.as_str())
                    {
                        let root_tainted = wrapped_returned_names.contains(root_name.as_str())
                            || facts.hidden.contains(&(current_fn.clone(), root_name))
                            || facts.factories.get(current_fn).is_some_and(|s| s.tainted);
                        if root_tainted {
                            LocalRouter::Unknown
                        } else {
                            LocalRouter::Known(RouterState {
                                framework: fw.to_owned(),
                                prefix: Some(prefix),
                                is_http: fw == "http",
                                unplaced: false,
                                factory: Some((current_fn.clone(), pidx)),
                            })
                        }
                    } else if in_factory
                        && !is_returned
                        && root_name == name
                        && returned_names.contains(name)
                        && is_mountable_framework(fw)
                    {
                        LocalRouter::Unknown
                    } else {
                        let unplaced = if fw == "http" {
                            !facts.served.contains(&bkey)
                                && !is_returned
                                && current_decl
                                    .is_some_and(|decl| decl_mux_escapes(decl, src, name, decl_end))
                        } else {
                            false
                        };
                        LocalRouter::Known(RouterState {
                            framework: fw.to_owned(),
                            prefix: if is_returned && !in_factory && is_mountable_framework(fw) {
                                None
                            } else {
                                Some(prefix)
                            },
                            is_http: fw == "http",
                            unplaced,
                            factory: None,
                        })
                    }
                } else if is_returned && in_factory {
                    if fw == "http" {
                        if let Some(summary) = facts.factories.get_mut(current_fn) {
                            summary.tainted = true;
                            summary.routes.clear();
                            summary.child_mounts.clear();
                        }
                        LocalRouter::Unknown
                    } else {
                        LocalRouter::Known(RouterState {
                            framework: fw.to_owned(),
                            prefix: Some(String::new()),
                            is_http: false,
                            unplaced: false,
                            factory: Some((current_fn.clone(), pidx)),
                        })
                    }
                } else {
                    LocalRouter::Unknown
                })
            }
        } else if let Some((recv_node, arg_node)) = is_group_call_node(rhs_node, src) {
            let parent = resolve_receiver_node(recv_node, src, scopes, facts, 0);
            let gp = eval_go_string_node(
                arg_node,
                src,
                &|id| scopes.lookup_const(id, &facts.pkg_consts),
                0,
            );
            Some(match (parent, gp) {
                (Some(p), Some(g))
                    if g.starts_with('/')
                        && p.prefix
                            .as_deref()
                            .is_some_and(|pp| pp.len() + g.len() <= MAX_PATH_LEN) =>
                {
                    let pp = p.prefix.as_deref().unwrap_or("");
                    LocalRouter::Known(RouterState {
                        framework: p.framework,
                        prefix: Some(crate::edges::routes::join(pp, &g)),
                        is_http: p.is_http,
                        unplaced: p.unplaced,
                        factory: p.factory,
                    })
                }
                _ => LocalRouter::Unknown,
            })
        } else if rhs.contains(".Subrouter(") && rhs.contains(".PathPrefix(") {
            Some(LocalRouter::Unknown)
        } else if rhs_node.ty() == b"call_expression" {
            if let Some(callee) = rhs_node.field(b"function") {
                if let Some(fkey) = facts.resolve_factory_key(callee, src, scopes) {
                    let fidx = facts.factories[&fkey].file_idx;
                    new_factory_local = Some((fkey, fidx));
                }
                if let Some((op, _)) = split_selector(callee, src) {
                    if imports.contains(node_text(src, op)) {
                        new_external_typed = true;
                    }
                }
                let cname = node_text(src, callee).trim();
                if !scopes.is_local_value(cname) {
                    if let Some(ty) = facts.fn_return_types.get(&FnKey::func(cname)) {
                        new_var_type = Some(ty.clone());
                    }
                }
            }
            Some(LocalRouter::Unknown)
        } else if rhs_node.ty() == b"unary_expression" || rhs_node.ty() == b"composite_literal" {
            let lit = if rhs_node.ty() == b"unary_expression" {
                rhs_node.field(b"operand")
            } else {
                Some(rhs_node)
            };
            if let Some(lit) = lit.filter(|l| l.ty() == b"composite_literal") {
                if let Some(ty) = lit.field(b"type") {
                    let tname = node_text(src, ty).trim();
                    if tname == "http.Client" {
                        new_client = true;
                    } else if let Some(base) = type_base_name(tname) {
                        new_var_type = Some(base.to_owned());
                    } else if tname.contains('.') {
                        new_external_typed = true;
                    }
                }
            }
            Some(LocalRouter::NotRouter)
        } else if rhs_node.ty() == b"identifier" {
            let rname = node_text(src, rhs_node);
            let bkey = (current_fn.clone(), name.to_owned());
            let alias_touched = facts.hidden.contains(&bkey)
                || facts.mounts.contains_key(&bkey)
                || (at_fn_body_scope
                    && (returned_names.contains(name) || wrapped_returned_names.contains(name)));
            if alias_touched {
                Some(LocalRouter::Unknown)
            } else {
                if let Some(fl) = scopes.lookup_factory(rname) {
                    new_factory_local = Some(fl);
                }
                Some(scopes.lookup_router(rname, facts))
            }
        } else if rhs_node.ty() == b"selector_expression" {
            Some(
                resolve_receiver_node(rhs_node, src, scopes, facts, 0)
                    .map_or(LocalRouter::Unknown, LocalRouter::Known),
            )
        } else {
            Some(LocalRouter::Unknown)
        }
    } else if let Some(t) = declared_ty {
        (t == "http.ServeMux").then(|| {
            let bkey = (current_fn.clone(), name.to_owned());
            if let Some((prefix, _)) = facts.mounted_path(bkey.clone()) {
                LocalRouter::Known(RouterState {
                    framework: "http".into(),
                    prefix: Some(prefix),
                    is_http: true,
                    unplaced: !facts.served.contains(&bkey),
                    factory: None,
                })
            } else {
                LocalRouter::Unknown
            }
        })
    } else {
        Some(LocalRouter::Unknown)
    };

    EvaluatedLocalBinding {
        name,
        new_client,
        new_var_type,
        new_external_typed,
        new_factory_local,
        new_router,
    }
}

fn install_local_binding<'a>(scopes: &mut ScopeStack<'a>, b: EvaluatedLocalBinding<'a>) {
    let cur = scopes.cur();
    cur.locals.insert(b.name);
    cur.param_or_var_names.insert(b.name);
    cur.consts.remove(b.name);
    cur.routers.remove(b.name);
    cur.clients.remove(b.name);
    cur.external_typed_vars.remove(b.name);
    cur.factory_locals.remove(b.name);
    cur.var_types.remove(b.name);
    if b.new_client {
        cur.clients.insert(b.name);
    }
    if let Some(ty) = b.new_var_type {
        cur.var_types.insert(b.name, ty);
    }
    if b.new_external_typed {
        cur.external_typed_vars.insert(b.name);
    }
    if let Some(fl) = b.new_factory_local {
        cur.factory_locals.insert(b.name, fl);
    }
    if let Some(state) = b.new_router {
        cur.routers.insert(b.name, state);
    }
}

/// Bind parameters and named results directly for an executable function
/// declaration, method declaration, or `func_literal` — never for nested type
/// signatures such as `cb func(endpoint string)`.
fn bind_fn_signature_params<'a>(
    n: Node,
    src: &'a str,
    current_fn: &FnKey,
    scopes: &mut ScopeStack<'a>,
    facts: &PackageFacts<'a>,
) {
    if let Some(params) = n.field(b"parameters") {
        for p in params.children() {
            match p.ty() {
                b"parameter_declaration" => {
                    let (names, ty_opt) = param_names_and_type(p, src);
                    if let Some(raw_ty) = ty_opt {
                        for pname in names {
                            if scopes.cur().routers.contains_key(pname) {
                                continue;
                            }
                            let cur = scopes.cur();
                            cur.locals.insert(pname);
                            cur.param_or_var_names.insert(pname);
                            cur.consts.remove(pname);
                            if is_known_non_router_type(raw_ty) {
                                cur.clients.insert(pname);
                                cur.routers.insert(pname, LocalRouter::NotRouter);
                            } else if is_known_group_type(raw_ty) {
                                cur.routers.insert(pname, LocalRouter::Unknown);
                            } else if let Some(fw) = root_framework_for_type(raw_ty) {
                                let bkey = (current_fn.clone(), pname.to_owned());
                                if facts.hidden.contains(&bkey) {
                                    cur.routers.insert(pname, LocalRouter::Unknown);
                                } else {
                                    let unplaced = matches!(fw, "chi" | "fiber")
                                        || (fw == "http" && !facts.served.contains(&bkey));
                                    cur.routers.insert(
                                        pname,
                                        LocalRouter::Known(RouterState {
                                            framework: fw.to_owned(),
                                            prefix: Some(String::new()),
                                            is_http: fw == "http",
                                            unplaced,
                                            factory: None,
                                        }),
                                    );
                                }
                            } else if let Some(base) = type_base_name(raw_ty) {
                                cur.var_types.insert(pname, base.to_owned());
                                if !facts.local_structs.contains(base)
                                    && !facts.non_router_interfaces.contains(base)
                                {
                                    cur.routers.insert(
                                        pname,
                                        LocalRouter::Known(RouterState {
                                            framework: String::new(),
                                            prefix: Some(String::new()),
                                            is_http: false,
                                            unplaced: false,
                                            factory: None,
                                        }),
                                    );
                                } else {
                                    cur.routers.insert(pname, LocalRouter::Unknown);
                                }
                            } else if raw_ty.contains('.') || raw_ty.contains("Group") {
                                if raw_ty.contains('.') && !raw_ty.contains("Group") {
                                    cur.external_typed_vars.insert(pname);
                                }
                                cur.routers.insert(pname, LocalRouter::Unknown);
                            }
                        }
                    }
                }
                b"variadic_parameter_declaration" => {
                    for pname in param_names_and_type(p, src).0 {
                        if scopes.cur().routers.contains_key(pname) {
                            continue;
                        }
                        let cur = scopes.cur();
                        cur.locals.insert(pname);
                        cur.param_or_var_names.insert(pname);
                        cur.consts.remove(pname);
                        cur.routers.insert(pname, LocalRouter::Unknown);
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(result) = n.field(b"result") {
        for p in result
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"parameter_declaration")
        {
            for pname in param_names_and_type(p, src).0 {
                if scopes.cur().routers.contains_key(pname) {
                    continue;
                }
                let cur = scopes.cur();
                cur.locals.insert(pname);
                cur.param_or_var_names.insert(pname);
                cur.consts.remove(pname);
                cur.routers.insert(pname, LocalRouter::Unknown);
            }
        }
    }
}

/// Check if a local `http.ServeMux` escapes its enclosing declaration (outside selector calls).
fn decl_mux_escapes(decl: Node, src: &str, name: &str, decl_end: usize) -> bool {
    let mut stack = vec![decl];
    while let Some(node) = stack.pop() {
        if node.end() <= decl_end {
            continue;
        }
        if node.ty() == b"identifier" && node_text(src, node) == name {
            return true;
        }
        if node.ty() == b"selector_expression"
            && node
                .field(b"operand")
                .is_some_and(|op| node_text(src, op) == name)
        {
            continue;
        }
        stack.extend(node.children());
    }
    false
}
