use super::*;

struct Variables<'a> {
    local: HashMap<&'a str, &'a str>,
    params: HashMap<&'a str, &'a str>,
    results: HashMap<&'a str, &'a str>,
    factory: HashMap<&'a str, &'a str>,
    qualified: HashMap<&'a str, (&'a str, &'a str)>,
}

impl Variables<'_> {
    fn declared(&self, receiver: &str) -> Option<(&str, f64)> {
        if let Some(name) = self.local.get(receiver) {
            return Some((name, 0.85));
        }
        self.params.get(receiver).map(|name| (*name, 0.83))
    }
}
pub(super) struct Hit<'a> {
    pub(super) to: &'a Symbol,
    pub(super) confidence: f64,
    pub(super) reason: &'static str,
    pub(super) resolution: &'static str,
    pub(super) detail: String,
}
impl Hit<'_> {
    fn relation(&self, from: &Symbol) -> Relation {
        let mut r = resolved_call(
            from,
            self.to,
            self.confidence,
            self.reason,
            scope(from, self.to),
            self.resolution,
        );
        r.evidence
            .push(Evidence::symbol("call_site", from, &self.detail));
        r
    }
}
impl<'a> Index<'a> {
    fn first_return(&self, from: &Symbol, callee: &str, method_only: bool) -> Option<&'a str> {
        let mut best = 3;
        let mut result = None;
        for to in self.named(callee) {
            if to.kind != "method" && (method_only || to.kind != "function") {
                continue;
            }
            let tier = if to.file_path == from.file_path {
                0
            } else if directory(&to.file_path) == directory(&from.file_path) {
                1
            } else {
                2
            };
            if tier > best {
                continue;
            }
            let Some((_, name)) = signatures::results(&to.signature)
                .next()
                .filter(|(_, name)| !name.is_empty())
            else {
                continue;
            };
            if tier < best {
                best = tier;
                result = Some(name);
            } else if result != Some(name) {
                result = None;
            }
        }
        result
    }
    fn variables<'b>(&'b self, from: &'b Symbol, masked: &'b str) -> Variables<'b> {
        let mut v = Variables {
            local: HashMap::new(),
            params: HashMap::new(),
            results: HashMap::new(),
            factory: HashMap::new(),
            qualified: HashMap::new(),
        };
        let signature = from.signature.as_str();
        if let Some(raw) = signature
            .split_once('(')
            .and_then(|(_, s)| s.rsplit_once(')').map(|(x, _)| x))
        {
            // The generic parameter heuristic treats '<' as the start of
            // generic arguments, including the receive operator in Go.
            let raw = raw.split_once('<').map_or(raw, |(prefix, _)| prefix);
            for part in raw.split(',').map(str::trim) {
                if let Some((_, [ty, name])) = re!(r"^([A-Z]\w*)\s+([A-Za-z_]\w*)\b")
                    .captures(part)
                    .map(|c| c.extract())
                {
                    v.params.insert(name, ty);
                } else if let Some((_, [name, ty])) = re!(r"^([A-Za-z_]\w*)\s+[*&]?\s*([A-Z]\w*)\b")
                    .captures(part)
                    .map(|c| c.extract())
                {
                    v.params.insert(name, ty);
                }
            }
        }
        for cap in re!(r"([A-Za-z_$][\w$]*)\s*:?=\s*&?([A-Z]\w*)\s*[({]").captures_iter(masked) {
            let (_, [name, ty]) = cap.extract();
            v.local.entry(name).or_insert(ty);
        }
        for (name, ty) in signatures::results(signature) {
            if !name.is_empty() && !ty.is_empty() && name != "_" {
                v.results.insert(name, ty);
            }
        }
        let factory = re!(
            r"([A-Za-z_$][\w$]*)\s*(?::(?u:[^=\n]+))?\s*(?::=|=)\s*(?:await\s+)?([a-z_]\w*)\s*\("
        );
        for cap in factory.captures_iter(masked) {
            let (_, [name, callee]) = cap.extract();
            if callee != "new" {
                if let Some(&ty) = self.returns(callee, &from.file_path, false).first() {
                    v.factory.insert(name, ty);
                }
            }
        }
        let multiple = re!(
            r"(?m)(?:^|;)[ \t\r]*(?:(?:if|for)\s+)?([A-Za-z_]\w*)(?:\s*,\s*[A-Za-z_]\w*)+\s*:?=\s*((?:[A-Za-z_]\w*\s*\.\s*)*)([A-Za-z_]\w*)\s*\("
        );
        for cap in multiple.captures_iter(masked) {
            let (_, [name, qualifier, callee]) = cap.extract();
            if name != "_" && !v.factory.contains_key(name) {
                if let Some(ty) = self.first_return(from, callee, !qualifier.is_empty()) {
                    v.factory.insert(name, ty);
                }
            }
        }
        let imports = &self.imports[from.file_path.as_str()];
        // The syntax plan owns typed parameters. Retain the legacy
        // qualified tier for declarations recovered without a plan.
        if self.dispatch.plans.contains_key(&from.id) {
            return v;
        }
        for text in [signature, masked] {
            for cap in
                re!(r"\b([A-Za-z_]\w*)\s+[*&\[\]]*([a-z]\w*)\.([A-Z]\w*)").captures_iter(text)
            {
                let (_, [name, alias, ty]) = cap.extract();
                if let Some(path) = imports.get(alias) {
                    if self.internal(path) {
                        if !matches!(name, "this" | "self" | "func") {
                            v.qualified.entry(name).or_insert((alias, ty));
                        }
                    }
                }
            }
        }
        v
    }

    fn inferred(
        &self,
        from: &Symbol,
        v: &Variables,
        receiver: &str,
        method: &str,
    ) -> Option<Hit<'a>> {
        let file = &from.file_path;
        let (owner, confidence, reason): (&str, _, _) = if matches!(receiver, "self" | "this") {
            (
                &from.container_id,
                0.9,
                "method call on this/self resolved to the enclosing type",
            )
        } else if let Some((ty, confidence)) = v
            .declared(receiver)
            .or_else(|| v.results.get(receiver).map(|name| (*name, 0.85)))
            .or_else(|| v.factory.get(receiver).map(|name| (*name, 0.77)))
        {
            let (confidence, reason) = if v.factory.contains_key(receiver) {
                (
                    0.77,
                    "method call resolved via assigned returned receiver type",
                )
            } else if confidence == 0.83 {
                (0.83, "method call resolved via typed parameter receiver")
            } else {
                (0.85, "method call resolved via inferred receiver type")
            };
            (&self.nearest(file, ty, method)?.id, confidence, reason)
        } else if let Some(ty) = self.nearest(file, receiver, method) {
            (
                &ty.id,
                0.82,
                "static method call resolved to the named type",
            )
        } else if let Some((alias, name)) = v.qualified.get(receiver) {
            (
                &self.qualified(file, alias, name)?.id,
                0.8,
                "method call resolved via package-qualified receiver type",
            )
        } else if let Some((alias, name)) = self
            .pkg_vars
            .get(directory(file))
            .and_then(|m| m.get(receiver))
        {
            (
                &self.qualified(file, alias, name)?.id,
                0.78,
                "method call on package var resolved via qualified imported type",
            )
        } else if !from.container_id.is_empty()
            && from
                .container_id
                .rsplit([':', '.'])
                .next()?
                .eq_ignore_ascii_case(receiver)
        {
            (
                &from.container_id,
                0.62,
                "method call receiver named after the enclosing type",
            )
        } else {
            return None;
        };
        let to = self.method(owner, method)?;
        (to.id != from.id).then(|| Hit {
            to,
            confidence,
            reason,
            resolution: "type_inferred",
            detail: format!("{receiver}.{method}"),
        })
    }

    pub(in crate::edges) fn receivers(
        &self,
        f: &File,
        from: &Symbol,
        block: &str,
        offset: usize,
        bindings: &imports::Bindings,
        emit: &mut dyn FnMut(Relation),
        sites: Option<&scip::Sites<'_>>,
    ) {
        if is_type(from) || !block.contains('.') {
            return;
        }
        let masked = resolver::masked(block);
        let mut seen = HashSet::new();
        // The native scan coalesces pairs. For a qualified call keep each
        // token only when the AST confirms an unshadowed qualifier in this
        // owner. Typed receivers have distinct positions on the dispatch plan.
        let mut qualified = sites.map(|_| HashMap::<_, Vec<usize>>::new());
        let calls: Vec<_> =
            re!(r"([A-Za-z_$][\w$]*)\s*(?:->|\.)\s*([A-Za-z_]\w*)\s*(?:<(?u:[^>\n;{}()]*)>)?\(")
                .captures_iter(&masked)
                .filter_map(|cap| {
                    let (_, [receiver, method]) = cap.extract();
                    let pair = (receiver.trim_start_matches('$'), method);
                    if let (Some(qualified), Some(token)) = (&mut qualified, cap.get(2)) {
                        let at = offset + token.start();
                        if (from.source_start_byte..from.source_end_byte).contains(&at)
                            && f.call_exclusions
                                .validation()
                                .and_then(|facts| facts.go.as_ref())
                                .is_some_and(|facts| {
                                    facts.qualifiers.binary_search(&(at as u32)).is_ok()
                                })
                        {
                            qualified.entry(pair).or_default().push(at);
                        }
                    }
                    seen.insert(pair).then_some(pair)
                })
                .collect();
        let vars = self.variables(from, &masked);
        let plan = self.dispatch.plans.get(&from.id);
        let mut positions = sites.map(|_| Vec::new());
        let mut hits = self.dispatch_hits(from, positions.as_mut());
        let flat: Vec<_> = calls
            .iter()
            .copied()
            .filter(|(recv, method)| {
                plan.is_none_or(|p| p.flat.contains(&format!("{recv}.{method}")))
            })
            .collect();
        for &(recv, method) in &flat {
            let detail = format!("{recv}.{method}");
            let candidates =
                self.named(method).iter().copied().filter(|s| {
                    s.kind == "method" && s.id != from.id && s.qualified_name == detail
                });
            if let Some(to) = unique(candidates.clone().filter(|s| s.file_path == from.file_path)) {
                hits.push(Hit {
                    to,
                    confidence: 0.82,
                    reason: "receiver call resolved to same-file qualified method symbol",
                    resolution: "exact",
                    detail,
                });
            } else if let Some(to) = unique(candidates) {
                hits.push(Hit {
                    to,
                    confidence: 0.66,
                    reason: "receiver call matched globally unique qualified method symbol",
                    resolution: "name_only",
                    detail,
                });
            } else {
                continue;
            }
        }
        for &(recv, method) in &flat {
            if let Some(hit) = self.inferred(from, &vars, recv, method) {
                hits.push(hit);
            }
        }
        // A ranged element shadows any package qualifier. Keep a local
        // receiver inference for it only when its owner is in scope.
        if let Some(plan) = plan {
            for (site, method, detail, _) in &plan.sites {
                if !site.ranged_result() {
                    continue;
                }
                let Some((recv, _)) = detail.split_once('.') else {
                    continue;
                };
                if let Some(hit) = self.inferred(from, &vars, recv, method) {
                    if self.same_package(&from.file_path, &hit.to.file_path)
                        || bindings
                            .values()
                            .any(|b| b.matches(&from.file_path, &hit.to.file_path))
                    {
                        hits.push(hit);
                    }
                }
            }
        }
        if plan.is_none() {
            self.chains(from, &masked, &mut hits);
        }
        let record_qualified = |edge: &Relation, recv: &str, method: &str| {
            if let (Some(sites), Some(offsets)) = (
                sites,
                qualified.as_ref().and_then(|q| q.get(&(recv, method))),
            ) {
                sites.record_offsets(edge, method, 0, offsets.iter().copied());
            }
        };
        let record = |i: usize, hit: &Hit, edge: &Relation| {
            let Some(positions) = &positions else { return };
            if let Some(pos) = positions.get(i) {
                if let (Some(sites), Some(pos)) = (sites, pos) {
                    sites.token(edge, &hit.to.name, pos.get() as usize);
                }
            } else if let Some((recv, method)) = hit.detail.split_once('.') {
                record_qualified(edge, recv, method);
            }
        };
        let mut targets = HashSet::new();
        for (i, hit) in hits.iter().enumerate() {
            targets.insert(&hit.to.id);
            let edge = hit.relation(from);
            record(i, hit, &edge);
            emit(edge);
        }
        for (i, hit) in hits
            .iter()
            .enumerate()
            .filter(|(_, h)| signatures::requirement(h.to))
        {
            for to in self.implementations(hit.to) {
                if to.id != from.id {
                    let first = targets.insert(&to.id);
                    if !first && sites.is_none() {
                        continue;
                    }
                    let mut r = resolved_call(
                        from,
                        to,
                        hit.confidence.min(0.7),
                        "interface method call carried to the implementing method",
                        scope(from, to),
                        "type_inferred",
                    );
                    record(i, hit, &r);
                    if first {
                        r.evidence
                            .push(Evidence::symbol("call_site", from, &hit.detail));
                        emit(r);
                    }
                }
            }
        }
        let mut imported = HashSet::new();
        for (recv, method) in flat {
            let Some(binding) = bindings.get(recv) else {
                continue;
            };
            let mut found = false;
            for to in
                self.named(method).iter().copied().filter(|to| {
                    to.id != from.id && binding.matches(&from.file_path, &to.file_path)
                })
            {
                found = true;
                let first = imported.insert(to.id.clone());
                if !first && sites.is_none() {
                    continue;
                }
                let mut r = resolved_call(
                    from,
                    to,
                    0.84,
                    "receiver call resolved through imported module path",
                    "module",
                    "import_resolved",
                );
                record_qualified(&r, recv, method);
                if !first {
                    continue;
                }
                r.evidence.push(Evidence::symbol(
                    "call_site",
                    from,
                    &format!("{recv}.{method}"),
                ));
                emit(r);
            }
            if !found {
                for module in &binding.raw {
                    if module.starts_with('.') {
                        continue;
                    }
                    let id = format!(
                        "external:symbol:{}.{}",
                        module.trim_end_matches('/'),
                        method
                    );
                    let first = imported.insert(id.clone());
                    if !first && sites.is_none() {
                        continue;
                    }
                    let edge = external_call(from, id, &format!("{recv}.{method}"));
                    record_qualified(&edge, recv, method);
                    if first {
                        emit(edge);
                    }
                }
            }
        }
        self.fields(
            from,
            &masked,
            &vars,
            emit,
            offset,
            sites.zip(f.call_exclusions.validation().and_then(|c| c.go.as_deref())),
        );
    }

    fn fields(
        &self,
        from: &Symbol,
        masked: &str,
        vars: &Variables,
        emit: &mut dyn FnMut(Relation),
        offset: usize,
        positions: Option<(&scip::Sites<'_>, &crate::syntax::go_dispatch::sites::Facts)>,
    ) {
        if !matches!(from.kind.as_str(), "function" | "method") {
            return;
        }
        let receiver = re!(r"^func\s*\(\s*([A-Za-z_]\w*)\s+\*?[A-Za-z_]")
            .captures(&from.signature)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        let mut seen = HashSet::new();
        for cap in
            re!(r"(&?)\s*([A-Za-z_$][\w$]*)\s*(?:->|\.)\s*([A-Za-z_]\w*)").captures_iter(masked)
        {
            let (_, [amp, recv, name]) = cap.extract();
            let Some(matched) = cap.get(0) else { continue };
            let after = masked[matched.end()..].trim_start_matches([' ', '\t']);
            if after.starts_with('(') {
                continue;
            }
            let (owner, confidence): (&str, _) = if !from.container_id.is_empty()
                && (receiver == Some(recv) || matches!(recv, "this" | "self"))
            {
                (&from.container_id, 0.9)
            } else if let Some((ty, confidence)) = vars.declared(recv) {
                let Some(s) = self.nearest(&from.file_path, ty, "") else {
                    continue;
                };
                (&s.id, confidence)
            } else {
                continue;
            };
            let Some(field) = self.fields.get(owner).and_then(|m| m.get(name)) else {
                continue;
            };
            let kind = if amp == "&" {
                "ACCESSES"
            } else if !after.starts_with("==")
                && [
                    "=", "+=", "-=", "*=", "/=", "%=", "|=", "&=", "^=", "<<=", ">>=", "++", "--",
                ]
                .iter()
                .any(|op| after.starts_with(op))
            {
                "WRITES_FIELD"
            } else {
                "READS_FIELD"
            };
            let first = seen.insert((kind, &field.id));
            if field.id == from.id || !first && positions.is_none() {
                continue;
            }
            let mut r = resolved_call(
                from,
                field,
                confidence,
                "field access resolved via inferred receiver type",
                scope(from, field),
                "type_inferred",
            );
            r.kind = kind.into();
            if let (Some((sites, facts)), Some(token)) = (positions, cap.get(3)) {
                let at = offset + token.start();
                if (from.source_start_byte..from.source_end_byte).contains(&at)
                    && facts.fields.get(&(at as u32)).is_some_and(|(ty, role)| {
                        *role == kind
                            && self
                                .lookup(&from.file_path, ty.trim_start_matches('*'), false)
                                .is_some_and(|s| s.id == owner)
                    })
                {
                    sites.token(&r, name, at);
                }
            }
            if !first {
                continue;
            }
            r.evidence.push(Evidence::symbol(
                "field_access",
                from,
                &format!("{recv}.{name}"),
            ));
            emit(r);
        }
    }
}
