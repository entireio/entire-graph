use super::*;

/// Return the first byte after the balanced argument list in masked source.
pub(super) fn after_args(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, b) in s.bytes().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

impl Calls<'_> {
    pub(super) fn java_chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut seen = HashSet::new();
        for c in re!(r"\bnew\s+([A-Z]\w*(?:\s*\.\s*[A-Z]\w*)*)\s*\(").captures_iter(block) {
            let Some(mut pos) = after_args(block, c.get(0).unwrap().end() - 1) else {
                continue;
            };
            let mut methods = Vec::new();
            while let Some(segment) =
                re!(r"^\s*\.\s*([A-Za-z_$][\w$]*)\s*\(").captures(&block[pos..])
            {
                let Some(next) = after_args(block, pos + segment.get(0).unwrap().end() - 1) else {
                    break;
                };
                methods.push(segment.get(1).unwrap().as_str());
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
            let mut parts = reference.rsplit('.');
            let name = parts.next().unwrap();
            let targets = self.named(name).filter(|s| is_type(s) && s.name == name);
            let owner = if let Some(outer) = parts.next() {
                let files: HashSet<_> = self
                    .named(outer)
                    .filter(|s| is_type(s) && s.name == outer)
                    .map(|s| &s.file_path)
                    .collect();
                let mut candidates = targets.filter(|s| files.contains(&s.file_path));
                match (candidates.next(), candidates.next()) {
                    (Some(o), None) => Some(o),
                    _ => None,
                }
            } else {
                targets.min_by_key(|s| s.file_path != from.file_path)
            };
            let Some(owner) = owner else { continue };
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

    pub(super) fn ruby_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        let mut locals = HashSet::new();
        for re in [
            re!(r"\b([a-z_]\w*)\s*(?:\|\||&&|<<|[+\-*/%])?=(?:[^=~>]|$)"),
            re!(r"=>\s*([a-z_]\w*)"),
        ] {
            locals.extend(re.captures_iter(block).map(|c| c.get(1).unwrap().as_str()));
        }
        let params = from
            .signature
            .split_once('(')
            .map(|(_, tail)| tail.split(')').next().unwrap())
            .or_else(|| {
                re!(r"^def\s+\S+\s+(.*)$")
                    .captures(from.signature.trim())
                    .map(|c| c.get(1).unwrap().as_str())
            });
        for args in re!(r"(?:\bdo|\{)\s*\|([^|\n]*)\|")
            .captures_iter(block)
            .map(|c| c.get(1).unwrap().as_str())
            .chain(params)
        {
            for arg in args.split(',') {
                if let Some(name) =
                    re!(r"^[a-z_]\w*").find(arg.trim().trim_start_matches(['*', '&']))
                {
                    locals.insert(name.as_str());
                }
            }
        }
        let mut seen = HashSet::new();
        for m in re!(r"\b[a-z_]\w*[!?]?").find_iter(block) {
            let mut name = m.as_str();
            if name.ends_with('!') && block[m.end()..].starts_with('=') {
                name = &name[..name.len() - 1]
            }
            if from.name == name || locals.contains(name) || seen.contains(name) {
                continue;
            }
            let Some((to, inherited)) = idx.lookup(&from.container_id, name) else {
                continue;
            };
            let before = &block[..m.start()];
            let after = block[m.start() + name.len()..].trim_start_matches([' ', '\t']);
            if before.ends_with(['@','$'])||before.trim_end().ends_with(['.',':'])||before.trim_end_matches([' ','\t']).rsplit(|c:char|!c.is_ascii_lowercase()&&c!='_').next()==Some("def")
                ||after.starts_with(':')&&!after.starts_with("::")||after.starts_with('=')&&!after.starts_with("==")
                ||re!(r"^(?:alias|and|begin|break|case|class|def|defined\?|do|else|elsif|end|ensure|false|for|if|in|module|next|nil|not|or|redo|rescue|retry|return|self|super|then|true|undef|unless|until|when|while|yield|require|require_relative|raise|new|lambda|proc|loop|puts|print|attr_accessor|attr_reader|attr_writer|include|extend|private|public|protected|module_function)$").is_match(name){continue}
            seen.insert(name);
            let reason = if inherited {
                "receiver-less Ruby call resolved to a method of the enclosing class (inherited from a base type)"
            } else {
                "receiver-less Ruby call resolved to a method of the enclosing class"
            };
            let mut r = resolved_call(
                from,
                to,
                if inherited { 0.8 } else { 0.85 },
                reason,
                scope(from, to),
                "type_inferred",
            );
            evidence(&mut r, from, "call_site", name);
            emit(r);
        }
        for c in re!(r"\b([A-Z]\w*)\s*\.\s*new\b(?:\s*\([^)]*\))?\s*\.\s*([a-z_]\w*[!?]?)")
            .captures_iter(block)
        {
            let Some(ty) = self.named(&c[1]).find(|s| is_type(s)) else {
                continue;
            };
            let Some(to) = idx
                .methods
                .get(ty.id.as_str())
                .and_then(|m| m.get(&c[2]))
                .filter(|s| s.id != from.id)
            else {
                continue;
            };
            let mut r = resolved_call(
                from,
                to,
                0.8,
                "method call resolved via chained constructor type",
                scope(from, to),
                "type_inferred",
            );
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}.new().{}", &c[1], &c[2]),
            );
            emit(r);
        }
    }
}
