use super::*;

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn java_chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut seen = HashSet::new();
        for c in re!(r"\bnew\s+([A-Z]\w*(?:\s*\.\s*[A-Z]\w*)*)\s*\(").captures_iter(block) {
            let Some(constructor) = c.get(0) else {
                continue;
            };
            let Some(mut pos) = after_args(block, constructor.end() - 1) else {
                continue;
            };
            let mut methods = Vec::new();
            while let Some(segment) =
                re!(r"^\s*\.\s*([A-Za-z_$][\w$]*)\s*\(").captures(&block[pos..])
            {
                let (Some(full), Some(method)) = (segment.get(0), segment.get(1)) else {
                    break;
                };
                let Some(next) = after_args(block, pos + full.end() - 1) else {
                    break;
                };
                methods.push(method.as_str());
                pos = next;
            }
            if methods.is_empty() {
                continue;
            }
            let reference: String = c[1].split_whitespace().collect();
            let detail = format!("new {reference}().{}", methods.join("()."));
            if !seen.insert(detail.clone()) {
                continue;
            }
            let Some(owner) = self.nearest(idx, from, &reference, None) else {
                continue;
            };
            let mut members = Vec::new();
            for name in methods {
                let Some((method, _)) = idx.lookup(&owner.id, name) else {
                    // Only the immediate receiver is certain if a later
                    // member does not exist on the constructed type.
                    members.truncate(1);
                    break;
                };
                members.push(method);
            }
            for to in members.into_iter().filter(|s| s.id != from.id) {
                let mut r = resolved_call(
                    from,
                    to,
                    0.78,
                    "method call resolved via fluent constructor chain type",
                    scope(from, to),
                    "type_inferred",
                );
                evidence(&mut r, from, "call_site", &detail);
                emit(r);
            }
        }
    }
}
