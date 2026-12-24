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
        let owners: HashMap<_, _> = f
            .symbols
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
            .map(|s| (s.source_start_byte, &s.id))
            .collect();
        crate::syntax::go_values::scan(src, |site| {
            let (from, to) = if let Some(receiver) = site.receiver {
                let Some(&id) = owners.get(&receiver.offset) else {
                    return;
                };
                let Some(mut owner) = self
                    .value_target(&f.path, &f.path, receiver.typ)
                    .filter(|s| is_type(s))
                else {
                    return;
                };
                if let Some(field) = receiver.field {
                    let Some(member) = self
                        .fields
                        .get(owner.id.as_str())
                        .and_then(|m| m.get(field))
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
                    self.named(receiver.method)
                        .iter()
                        .copied()
                        .filter(|s| s.kind == "method" && s.container_id == owner.id),
                ) else {
                    return;
                };
                (id, to)
            } else {
                let Some(to) = self.value_target(&f.path, &f.path, site.text) else {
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
                    evidence, &f.path, site.start, site.end, site.text,
                )],
                provenance: "EXTRACTED".into(),
                ..Default::default()
            };
            if let Some(sites) = sites {
                // Both method values and initializer names borrow the
                // parser's original source slice. Only the member is a use.
                let token = site.text.rsplit('.').next().unwrap_or("").trim();
                let pos = token.as_ptr() as usize - src.as_ptr() as usize;
                if token == to.name {
                    sites.token(&edge, token, pos);
                } else {
                    sites.omit(&edge, 1);
                }
            }
            emit(edge);
        });
    }
}
