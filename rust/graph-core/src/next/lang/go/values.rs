use super::*;

impl<'a> Index<'a> {
    fn value_target(&self, file: &str, origin: &str, qualified: &str) -> Option<&'a Symbol> {
        let qualified = qualified.strip_prefix('*').unwrap_or(qualified);
        let (alias, name) = qualified
            .split_once('.')
            .map_or((None, qualified), |(a, n)| (Some(a), n));
        unique(self.named(name).iter().copied().filter(|s| {
            if s.local || !(s.kind == "function" || is_type(s)) {
                return false;
            }
            let dir = directory(&s.file_path);
            match alias {
                Some(a) => {
                    origin == file
                        && self
                            .imports
                            .get(file)
                            .and_then(|m| m.get(a))
                            .is_some_and(|path| self.packages.get(dir) == Some(path))
                }
                None => directory(origin) == dir,
            }
        }))
    }
    pub(in crate::edges) fn values(
        &self,
        f: &File,
        src: &str,
        emit: &mut dyn FnMut(Relation),
        sites: Option<&scip::Sites<'_>>,
    ) {
        self.function_values(f, emit, sites);
        let owners: HashMap<_, _> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .map(|s| (s.source_start_byte, &s.id))
            .collect();
        let mut resolve = |site: &crate::syntax::go_values::Site, end: Option<usize>| {
            let (from, to) = if let Some(receiver) = &site.receiver {
                let Some(&id) = owners.get(&receiver.offset) else {
                    return;
                };
                let Some(mut owner) = self
                    .value_target(&f.path, &f.path, &receiver.typ)
                    .filter(|s| is_type(s))
                else {
                    return;
                };
                if let Some(field) = &receiver.field {
                    let Some(member) = self
                        .fields
                        .get(owner.id.as_str())
                        .and_then(|m| m.get(field.as_str()))
                    else {
                        return;
                    };
                    let Some(typ) = member.signature.split_whitespace().nth(1) else {
                        return;
                    };
                    let Some(target) = self
                        .value_target(&f.path, &member.file_path, typ)
                        .filter(|s| is_type(s))
                    else {
                        return;
                    };
                    owner = target;
                }
                let Some(to) = unique(
                    self.named(&receiver.method)
                        .iter()
                        .copied()
                        .filter(|s| s.kind == "method" && s.container_id == owner.id),
                ) else {
                    return;
                };
                (id, to)
            } else {
                let Some(to) = self.value_target(&f.path, &f.path, &site.text) else {
                    return;
                };
                (&f.id, to)
            };
            let (kind, evidence, reason) = match to.kind.as_str() {
                "method" => (
                    "X-ENTIRE:REFERENCES",
                    "go_value_reference",
                    "Go method value passed as an argument",
                ),
                "function" => (
                    "X-ENTIRE:REFERENCES",
                    "go_value_reference",
                    "Go package initializer references a function value",
                ),
                _ => (
                    "USES_TYPE",
                    "go_initializer_type",
                    "Go package initializer references a type",
                ),
            };
            let same = f.path == to.file_path;
            let edge = Relation {
                record_type: "relation",
                from_id: from.clone(),
                to_id: to.id.clone(),
                kind: kind.into(),
                confidence: 0.9,
                reason: reason.into(),
                relation_scope: if same { "file" } else { "module" }.into(),
                resolution: if to.kind == "method" {
                    "type_inferred"
                } else if same {
                    "exact"
                } else {
                    "package"
                }
                .into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new(
                    evidence, &f.path, site.start, site.end, &site.text,
                )],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            };
            if let Some((sites, end)) = sites.zip(end) {
                // The AST node ends at the member or initializer name,
                // including when a comment separates the selector.
                if site.text.ends_with(&to.name) {
                    sites.token(&edge, &to.name, end - to.name.len());
                } else {
                    sites.omit(&edge, 1);
                }
            }
            emit(edge);
        };
        // An in-process projection also has verified source positions.
        // Cache frames deliberately omit them. Never mix inferred and
        // verified offsets when a consumer asks for call sites.
        if let Some(values) = f
            .facts
            .as_ref()
            .and_then(|facts| facts.values.get())
            .filter(|values| {
                sites.is_some()
                    && crate::next::selected("Go")
                    && values.iter().all(|site| site.byte_end.is_some())
            })
        {
            for site in values {
                resolve(site, site.byte_end.map(|n| n.get() as usize));
            }
        } else if let Some(facts) = f.facts.as_ref().filter(|_| sites.is_none()) {
            let values =
                crate::model::file_facts(&facts.values, || crate::syntax::go_values::collect(src));
            values.iter().for_each(|site| resolve(site, None));
        } else {
            let _ = crate::syntax::go_values::scan(src, |site, end| resolve(&site, Some(end)));
        }
    }

    // Resolve against the current inventory, including package clauses and
    // imports. Cached file facts contain only the unshadowed spellings.
    fn function_values(
        &self,
        f: &File,
        emit: &mut dyn FnMut(Relation),
        sites: Option<&scip::Sites<'_>>,
    ) {
        for from in &f.symbols {
            let Some(values) = self.dispatch.function_values.get(&from.id) else {
                continue;
            };
            let mut edges = std::collections::BTreeMap::new();
            for value in values {
                let name = &value.target;
                let Some(to) = unique(self.named(&name.name).iter().copied().filter(|s| {
                    s.kind == "function"
                        && !s.local
                        && self.visible_name(&f.path, &s.file_path, name)
                })) else {
                    continue;
                };
                let edge = edges.entry(&to.id).or_insert_with(|| {
                    let (confidence, scope, resolution) = if f.path == to.file_path {
                        (0.9, "file", "exact")
                    } else if self.same_package(&f.path, &to.file_path) {
                        (0.8, "module", "package")
                    } else {
                        (0.84, "module", "import_resolved")
                    };
                    Relation {
                        record_type: "relation",
                        from_id: from.id.clone(),
                        to_id: to.id.clone(),
                        kind: "X-ENTIRE:REFERENCES".into(),
                        confidence,
                        reason: "Go function used as a value".into(),
                        relation_scope: scope.into(),
                        resolution: resolution.into(),
                        target_kind: "symbol".into(),
                        provenance: "EXTRACTED".into(),
                        ..Default::default()
                    }
                });
                append_evidence(
                    edge,
                    Evidence::new(
                        "go_value_reference",
                        &f.path,
                        value.line,
                        value.line,
                        &name.name,
                    ),
                );
                if let Some(sites) = sites {
                    sites.token(edge, &name.name, value.token.start);
                }
            }
            for edge in edges.into_values() {
                emit(edge);
            }
        }
    }
}
