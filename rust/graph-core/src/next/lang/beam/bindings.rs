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
        let (Some(module), Some(name)) = (c.get(1), c.get(2)) else {
            continue;
        };
        if !ignored(module.start()) {
            remote.insert(name.start());
            sites.insert((module.as_str().into(), name.as_str().into()));
        }
    }
    for c in re!(r"\?MODULE\s*:\s*([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        sites.insert((String::new(), c[1].into()));
    }
    for c in re!(r"\b([a-z][A-Za-z0-9_@]*)\s*\(").captures_iter(&code) {
        let Some(c_match1) = c.get(1) else {
            continue;
        };
        let start = c_match1.start();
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
                let base = to.file_path.rsplit('/').next().unwrap_or_default();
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
