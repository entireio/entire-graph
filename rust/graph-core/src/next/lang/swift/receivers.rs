use super::*;
#[path = "static_self.rs"]
mod static_self;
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

fn member_of(s: &Symbol, ty: &str) -> bool {
    s.qualified_name
        .strip_suffix(&s.name)
        .and_then(|v| v.strip_suffix('.'))
        .is_some_and(|parent| parent == ty || parent == ty.rsplit('.').next().unwrap())
}
fn only<'a>(mut items: impl Iterator<Item = &'a Symbol>) -> Option<&'a Symbol> {
    match (items.next(), items.next()) {
        (Some(t), None) => Some(t),
        _ => None,
    }
}

impl Index<'_> {
    fn swift_field(&self, ty: Option<&str>, name: &str) -> Option<&str> {
        let field = only(
            self.swift_fields
                .get(name)?
                .iter()
                .copied()
                .filter(|s| ty.is_none_or(|t| member_of(s, t))),
        )?;
        let raw = field
            .signature
            .strip_prefix(name)?
            .trim()
            .trim_end_matches(['?', '!']);
        (!raw.is_empty()).then_some(raw)
    }
}
impl Calls<'_> {
    pub(super) fn swift_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        vars: &Variables,
        calls: &mut [Site<'_>],
        emit: &mut dyn FnMut(Relation),
    ) {
        if crate::next::selected("Swift") {
            self.swift_static_self(from, block, calls, emit);
        }
        let types: HashMap<&str, &str> = vars
            .methods
            .iter()
            .map(|(n, (ty, _))| (n.as_str(), ty.as_str()))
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
            let Some(ty) = idx.swift_field(base, prop) else {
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
                    ty = idx.swift_field(Some(ty), hop).unwrap_or_default()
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

impl<'a> Calls<'a> {
    pub(super) fn swift_static_overload(
        &self,
        from: &Symbol,
        call: &Site<'_>,
        block: &str,
        current: &Symbol,
    ) -> Option<&'a Symbol> {
        let (owner, _) = current.qualified_name.rsplit_once('.')?;
        if current.container_id.is_empty()
            || is_static(current)
            || owner != call.receiver
            || owner.contains('.')
            || !crate::unicode::capitalised(owner)
            || !unshadowed_type(owner, &from.signature, block)
        {
            return None;
        }
        let methods = self
            .named(call.method)
            .filter(|m| m.container_id == current.container_id);
        let target = bind::swift_labels(call.method, block, call.arg_open?, true, methods)?;
        if target.file_path != self.source.path
            && target
                .signature
                .split_whitespace()
                .any(|w| matches!(w, "fileprivate" | "private"))
        {
            return None;
        }
        Some(target)
    }
}

// A capitalized value binding can have the same spelling as a type. Even
// without an inferred variable type, require every occurrence in the body
// to be a qualifier and reject potential parameter shadows in the signature.
fn unshadowed_type(owner: &str, signature: &str, block: &str) -> bool {
    !signature.contains(owner)
        && block.match_indices(owner).all(|(at, _)| {
            block[at + owner.len()..].trim_start().starts_with('.')
                && !block[..at].trim_end().ends_with('.')
        })
}

#[test]
fn swift_capitalized_value_hides_the_type_receiver() {
    assert!(!unshadowed_type(
        "Cache",
        "func f(_ Cache: Other)",
        "Cache.open(path)"
    ));
    assert!(!unshadowed_type(
        "Cache",
        "func f()",
        "let Cache = source; Cache.open(path)"
    ));
    assert!(!unshadowed_type(
        "Cache",
        "func f()",
        "source.Cache.open(path)"
    ));
    assert!(unshadowed_type(
        "Cache",
        "func f()",
        "Cache.make(); Cache.open(path)"
    ));
}
