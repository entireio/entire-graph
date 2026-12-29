use super::*;
pub(super) fn mask(block: &str) -> String {
    let no_text = re!(r#"(?s)""".*?(?:"""|$)"#)
        .replace_all(block, |c: &regex::Captures| " ".repeat(c[0].len()));
    resolver::masked(&no_text)
}
pub(super) fn variables(from: &Symbol, block: &str, idx: &Index<'_>, vars: &mut Variables) {
    for c in re!(r"\b\w+\s+(\w+)\s*:\s*(?:(?:inout|any|some)\s+)?([A-Z][\w.]*)")
        .captures_iter(&from.signature)
    {
        vars.methods
            .entry(c[1].to_owned())
            .or_insert((c[2].to_owned(), Source::Parameter));
    }
    let mut annotations = variables::Annotations::default();
    for c in
        re!(r"\b(?:var|let)\s+(\w+)\s*(?::\s*([A-Z][\w.]*)|=\s*([A-Z]\w*(?:\.[A-Z]\w*)+)\s*\()")
            .captures_iter(block)
    {
        annotations.record(&c[1], c.get(2).or_else(|| c.get(3)).unwrap().as_str());
    }
    for (name, ty) in annotations.finish() {
        vars.methods.entry(name).or_insert((ty, Source::Local));
    }
    if let Some(cases) = idx.swift_cases.get(from.file_path.as_str()) {
        for c in re!(r"\bcase\s+(?:(?:var|let)\s+)?\.(\w+)\s*\(\s*(?:(?:var|let)\s+)?(\w+)\s*\)")
            .captures_iter(block)
        {
            if let Some(ty) = cases.get(&c[1]) {
                vars.methods
                    .entry(c[2].to_owned())
                    .or_insert((ty.clone(), Source::Local));
            }
        }
    }
}

pub(in crate::edges::full_calls) fn swift_annotations(
    file: &File,
) -> (HashMap<String, String>, HashMap<String, String>) {
    let text = mask(&String::from_utf8_lossy(&file.content));
    let mut props = HashMap::new();
    let mut cases = HashMap::new();
    for c in re!(r"(?m)^[ \t]*(?:(?:public|private|fileprivate|internal|open|package|static|class|final|lazy|weak|unowned|override|required|nonisolated|indirect)(?:\(\w+\))?\s+)+(?:let|var)\s+(\w+)\s*(?::\s*((?:\(\s*)?(?:(?:any|some)\s+)?[A-Za-z_][\w.]*(?:\s*\))?[?!]?)|=\s*([A-Z]\w*)\s*[<(])").captures_iter(&text) {
        // Go checks the terminal segment of the complete annotation. An
        // existential such as (any Delegate)? falls through to label matching.
        let raw = c.get(2).or_else(|| c.get(3)).unwrap().as_str();
        let ty = raw.trim_end_matches(['?', '!']).rsplit('.').next().unwrap();
        if crate::unicode::capitalised(ty) {
            props.insert(c[1].to_owned(), ty.to_owned());
        }
    }
    for c in re!(r"(?m)^[ \t]*(?:(?:public|private|fileprivate|internal|package|indirect)\s+)*case\s+(\w+)\s*\(\s*(?:\w+\s*:\s*)?([A-Z][\w.]*)\s*\)").captures_iter(&text){
        cases.insert(c[1].to_owned(),c[2].to_owned());
    }
    (props, cases)
}

fn swift_owner(s: &Symbol) -> Option<&str> {
    s.qualified_name
        .strip_suffix(&s.name)
        .and_then(|v| v.strip_suffix('.'))
}
fn member_of(s: &Symbol, ty: &str) -> bool {
    swift_owner(s).is_some_and(|parent| {
        // An annotation inside Outer can spell Outer.Group.Item as
        // Group.Item or Item. Match whole segments and let only()
        // reject competing owners rather than picking a namesake.
        parent == ty
            || parent.strip_suffix(ty).is_some_and(|p| p.ends_with('.'))
            || parent == ty.rsplit('.').next().unwrap()
    })
}
fn only<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    match (items.next(), items.next()) {
        (Some(t), None) => Some(t),
        _ => None,
    }
}

impl Index<'_> {
    fn swift_field(
        &self,
        types: &type_imports::Index<'_>,
        ty: Option<&str>,
        name: &str,
    ) -> Option<&str> {
        let fields = self.swift_fields.get(name)?.iter().copied();
        let field = if let Some(ty) = ty {
            // A SwiftPM target is in the indexed type path but not in
            // the field's qualified name. Prefer the complete path when
            // two targets declare the same Outer.Inner.
            let module = fields
                .clone()
                .filter(|s| types.type_path(&s.container_id) == Some(ty));
            let exact = fields.clone().filter(|s| swift_owner(s) == Some(ty));
            if module.clone().next().is_some() {
                only(module)
            } else if exact.clone().next().is_some() {
                only(exact)
            } else {
                only(fields.filter(|s| member_of(s, ty)))
            }
        } else {
            only(fields)
        }?;
        let raw = field
            .signature
            .strip_prefix(name)?
            .trim()
            .trim_end_matches(['?', '!']);
        (!raw.is_empty()).then_some(raw)
    }
}
impl Calls<'_> {
    // Resolve the receiver before choosing a property. Inside Outer, a
    // sibling Other.Inner must not compete with Outer.Inner for Inner.x.
    fn swift_scoped_type<'s>(&'s self, from: &Symbol, ty: &'s str) -> &'s str {
        let leaf = ty.rsplit('.').next().unwrap_or(ty);
        self.named(leaf)
            .filter(|s| s.language == "Swift" && is_type(s))
            .filter(|s| {
                let name = s.qualified_name.as_str();
                // Outside a SwiftPM layout there is no module in the
                // index. Strip one module segment only for a known type.
                name == ty
                    || name.strip_suffix(ty).is_some_and(|prefix| {
                        prefix.ends_with('.') && from.qualified_name.starts_with(prefix)
                    })
                    || (self.type_imports.type_path(&s.id) == Some(name)
                        && ty.split_once('.').is_some_and(|(_, rest)| rest == name))
            })
            .map(|s| s.qualified_name.as_str())
            .max_by_key(|name| name.len())
            .unwrap_or(ty)
    }

    pub(super) fn swift_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &Variables,
        calls: &mut [Site<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        let types: HashMap<&str, &str> = vars
            .methods
            .iter()
            .map(|(n, (ty, _))| (n.as_str(), self.swift_scoped_type(from, ty)))
            .collect();
        let mut tails = HashSet::new();
        for c in re!(r"\b([a-z_]\w*)[!?]?\s*\.\s*([a-z_]\w*)[!?]?\s*\.\s*([A-Za-z_]\w*)\s*[({]")
            .captures_iter(block)
        {
            let prop = c.get(2).unwrap().as_str();
            let method = c.get(3).unwrap().as_str();
            tails.insert((prop, method));
            if block[..c.get(1).unwrap().start()]
                .trim_end()
                .ends_with(['.', '$', ')', ']', '!', '?'])
                || matches!(&c[1], "self" | "super")
                || calls
                    .iter()
                    .any(|a| a.resolved && a.receiver == prop && a.method == method)
            {
                continue;
            }
            let base = types.get(&c[1]).copied();
            let Some(ty) = idx.swift_field(self.type_imports, base, prop) else {
                continue;
            };
            let Some(to) = self
                .nearest(idx, from, ty, Some(method))
                .and_then(|s| idx.lookup(&s.id, method))
                .map(|p| p.0)
                .or_else(|| {
                    only(
                        self.named(method)
                            .filter(|s| s.kind == "method" && member_of(s, ty)),
                    )
                })
            else {
                continue;
            };
            if to.id == from.id {
                continue;
            }
            let (score, why, resolution) = if base.is_some() {
                (
                    0.75,
                    "method call resolved via typed property of chained receiver",
                    "type_inferred",
                )
            } else {
                (
                    0.68,
                    "chained receiver typed via workspace-unique Swift property",
                    "name_only",
                )
            };
            let mut r = resolved_call(from, to, score, why, scope(from, to), resolution);
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}.{prop}.{method}", &c[1]),
            );
            emit(r);
        }
        let mut nested = HashMap::new();
        for c in re!(r"\b(?:var|let)\s+(\w+)\s*=\s*(\w+)((?:[!?]?\.\w+)+)").captures_iter(block) {
            let rest = block[c.get(0).unwrap().end()..]
                .split('\n')
                .next()
                .unwrap()
                .trim_start_matches(['!', '?'])
                .trim();
            if !rest.is_empty() && !rest.starts_with(['{', ',']) && !rest.starts_with("else") {
                continue;
            }
            let Some(mut ty) = types.get(&c[2]).copied() else {
                continue;
            };
            for hop in c[3]
                .split('.')
                .skip(1)
                .map(|h| h.trim_end_matches(['?', '!']))
            {
                if matches!(hop, "first" | "last")
                    && ty.starts_with('[')
                    && ty.ends_with(']')
                    && !ty.contains(':')
                {
                    ty = &ty[1..ty.len() - 1];
                } else {
                    ty = idx
                        .swift_field(self.type_imports, Some(ty), hop)
                        .unwrap_or_default()
                }
            }
            if ty.contains('.') && ty.split('.').all(crate::unicode::capitalised) {
                nested.insert(c.get(1).unwrap().as_str(), ty);
            }
        }
        for call in calls.iter_mut().filter(|c| !c.resolved) {
            if let Some(ty) = nested.get(call.receiver) {
                if let Some(to) = only(
                    self.named(call.method)
                        .filter(|s| s.kind == "method" && member_of(s, ty) && s.id != from.id),
                ) {
                    emit(call.call(
                        from,
                        to,
                        0.75,
                        "method call resolved via nested-type property-chain local receiver",
                        "type_inferred",
                    ));
                    call.resolved = true;
                }
            }
        }
        for c in re!(r"\b(\w+)\s*[!?]?\.\s*(\w+)\s*\(").captures_iter(block) {
            let receiver = c.get(1).unwrap().as_str();
            let method = c.get(2).unwrap().as_str();
            if block[..c.get(1).unwrap().start()].trim_end().ends_with('.')
                || tails.contains(&(receiver, method))
                || calls
                    .iter()
                    .any(|a| a.receiver == receiver && a.method == method && a.resolved)
            {
                continue;
            }
            let open = c.get(0).unwrap().end() - 1;
            let Some(end) = idioms::after_args(block, open) else {
                continue;
            };
            let labels: HashSet<_> = re!(r"(?:^|,)\s*(\w+)\s*:")
                .captures_iter(&block[open + 1..end - 1])
                .map(|m| m.get(1).unwrap().as_str())
                .collect();
            if labels.is_empty() {
                continue;
            }
            let candidates = self.named(method).filter(|s| {
                s.kind == "method"
                    && s.language == "Swift"
                    // A protocol requirement is not a second implementation.
                    && !s.bodyless
                    && re!(r"[(,]\s*(\w+)(?:\s+\w+)?\s*:")
                        .captures_iter(&s.signature)
                        .any(|l| labels.contains(&l[1]))
            });
            if let Some(to) = only(candidates).filter(|s| s.id != from.id) {
                emit(
                    Site {
                        receiver,
                        method,
                        arg_open: Some(open),
                        resolved: true,
                    }
                    .call(
                        from,
                        to,
                        0.66,
                        "Swift receiver call matched unique argument-label signature",
                        "signature",
                    ),
                );
            }
        }
    }
}
