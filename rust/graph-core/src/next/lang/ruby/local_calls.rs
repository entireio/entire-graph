use super::*;

impl Calls<'_> {
    pub(in crate::edges::full_calls::receivers) fn ruby_calls(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        emit: &mut dyn FnMut(Relation),
    ) {
        self.ruby_class_calls(idx, from, emit);
        let mut locals = HashSet::new();
        for re in [
            re!(r"\b([a-z_]\w*)\s*(?:\|\||&&|<<|[+\-*/%])?=(?:[^=~>]|$)"),
            re!(r"=>\s*([a-z_]\w*)"),
        ] {
            locals.extend(
                re.captures_iter(block)
                    .filter_map(|c| c.get(1).map(|m| m.as_str())),
            );
        }
        let params = from
            .signature
            .split_once('(')
            .map(|(_, tail)| tail.split(')').next().unwrap_or_default())
            .or_else(|| {
                re!(r"^def\s+\S+\s+(.*)$")
                    .captures(from.signature.trim())
                    .and_then(|c| c.get(1).map(|m| m.as_str()))
            });
        for args in re!(r"(?:\bdo|\{)\s*\|([^|\n]*)\|")
            .captures_iter(block)
            .filter_map(|c| c.get(1).map(|m| m.as_str()))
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
            if before.ends_with(['@','$'])||before.trim_end().ends_with(['.',':'])||before.trim_end_matches([' ','\t']).rsplit(|c:char|!(c.is_lowercase()||crate::unicode::caseless(c))&&c!='_').next()==Some("def")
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
