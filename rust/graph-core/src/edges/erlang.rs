//! Module-qualified calls resolve by source filename or the -module attribute.
//! Arity siblings share a short name and all remain eligible.
use super::*;
use std::collections::BTreeSet;

fn sites(block: &str) -> BTreeSet<(String, String)> {
    let code = re!(r#"(?s)\$\\?.|%[^\r\n]*|"(?:\\.|[^"\\])*(?:"|$)|'(?:\\.|[^'\\])*(?:'|$)"#)
        .replace_all(block, |c: &regex::Captures| {
            c[0].bytes()
                .map(|b| if b == b'\n' { '\n' } else { ' ' })
                .collect::<String>()
        });
    let mut sites = BTreeSet::new();
    let mut remote = HashSet::new();
    let ignored = |i| code[..i].ends_with([':', '?', '#', '.', '\'']);
    for c in re!(r"\b([a-z][A-Za-z0-9_@]*)\s*:\s*([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        if !ignored(c.get(1).unwrap().start()) {
            remote.insert(c.get(2).unwrap().start());
            sites.insert((c[1].into(), c[2].into()));
        }
    }
    for c in re!(r"\?MODULE\s*:\s*([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        sites.insert((String::new(), c[1].into()));
    }
    for c in re!(r"\b([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        let start = c.get(1).unwrap().start();
        if start == 0
            || code[..start].ends_with(['\n', '\r'])
            || ignored(start)
            || remote.contains(&start)
            || matches!(
                &c[1],
                "fun"
                    | "case"
                    | "if"
                    | "receive"
                    | "after"
                    | "begin"
                    | "end"
                    | "try"
                    | "catch"
                    | "when"
                    | "of"
                    | "andalso"
                    | "orelse"
                    | "not"
                    | "and"
                    | "or"
                    | "xor"
                    | "band"
                    | "bor"
                    | "bxor"
                    | "bnot"
                    | "bsl"
                    | "bsr"
                    | "div"
                    | "rem"
            )
        {
            continue;
        }
        sites.insert((String::new(), c[1].into()));
    }
    sites
}
pub(super) fn scan(
    from: &Symbol,
    block: &str,
    global: &ByName,
    modules: &HashSet<(&str, &str)>,
    emit: &mut dyn FnMut(Relation),
) {
    if from.kind != "function" {
        return;
    }
    for (module, name) in sites(block) {
        for to in global.get(name.as_str()).into_iter().flatten() {
            if to.id == from.id || to.language != "Erlang" || to.kind != "function" {
                continue;
            }
            let (confidence, reason, scope) = if module.is_empty() {
                if to.file_path != from.file_path {
                    continue;
                }
                (0.92, "local call resolved to same-module function", "file")
            } else {
                let base = to.file_path.rsplit('/').next().unwrap();
                if base.strip_suffix(".erl") != Some(&module)
                    && !modules.contains(&(to.file_path.as_str(), module.as_str()))
                {
                    continue;
                }
                (
                    0.9,
                    "remote call resolved to the module named by the qualifier",
                    "module",
                )
            };
            let mut r = resolved_call(from, to, confidence, reason, scope, "exact");
            let detail = if module.is_empty() {
                name.to_owned()
            } else {
                format!("{module}:{name}")
            };
            r.evidence
                .push(Evidence::symbol("call_site", from, &detail));
            emit(r);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn strip_non_calls() {
        let sites=super::sites("f(X) -> ?MODULE:g(X), other : h(X), ?macro(X), $%, local(X), \"hidden(X)\". % missing()\n");
        assert_eq!(
            sites.into_iter().collect::<Vec<_>>(),
            [
                ("".into(), "g".into()),
                ("".into(), "local".into()),
                ("other".into(), "h".into())
            ]
        );
    }
}
