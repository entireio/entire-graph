//! OCaml distinguishes the head of an application from a callable argument.
//! A local let binding shadows candidates introduced by an open declaration.
use super::*;
use std::collections::BTreeMap;

pub(super) fn opened(source: &str) -> Vec<&str> {
    re!(r"(?m)^\s*open!?\s+([A-Z][\w']*)")
        .captures_iter(source)
        .map(|c| c.get(1).unwrap().as_str())
        .collect()
}
fn keyword(word: &str) -> bool {
    matches!(
        word,
        "and"
            | "as"
            | "assert"
            | "begin"
            | "class"
            | "constraint"
            | "do"
            | "done"
            | "downto"
            | "else"
            | "end"
            | "exception"
            | "external"
            | "false"
            | "for"
            | "fun"
            | "function"
            | "functor"
            | "if"
            | "in"
            | "include"
            | "inherit"
            | "initializer"
            | "lazy"
            | "let"
            | "match"
            | "method"
            | "module"
            | "mutable"
            | "new"
            | "nonrec"
            | "object"
            | "of"
            | "open"
            | "or"
            | "private"
            | "rec"
            | "sig"
            | "struct"
            | "then"
            | "to"
            | "true"
            | "try"
            | "type"
            | "val"
            | "virtual"
            | "when"
            | "while"
            | "with"
    )
}

fn reference_target(symbol: &Symbol) -> bool {
    let sig = symbol.signature.trim();
    if sig.is_empty() || sig.contains(" = fun ") || sig.contains(" -> ") {
        return true;
    }
    for prefix in ["let rec ", "let ", "and "] {
        let Some(after) = sig
            .strip_prefix(prefix)
            .and_then(|s| s.trim().strip_prefix(&symbol.name))
            .map(str::trim)
        else {
            continue;
        };
        if after.is_empty() || after.starts_with('=') {
            return false;
        }
        return !after.starts_with(':') || after.contains("->") || after.contains("= fun");
    }
    false
}

/// Applications outside every binding, such as `let () = main ()`, are calls
/// from the file. `top` is the source with every declaration blanked.
pub(super) fn scan_top(
    file: &File,
    top: &str,
    global: &ByName,
    opens: &[&str],
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    // Comments and strings are blanked first, keeping their line breaks, so
    // each line can be read on its own.
    let code =
        re!(r#"(?s)\(\*.*?\*\)|"(?:\\.|[^"\\])*""#).replace_all(top, |c: &regex::Captures| {
            let breaks = "\n".repeat(c[0].matches('\n').count());
            if c[0].starts_with('"') {
                format!("\"\"{breaks}")
            } else {
                format!(" {breaks}")
            }
        });
    // Each line is a caller that sees only the bindings declared up to it,
    // so a later `let helper` does not shadow an opened module's `helper`.
    let mut seen = std::collections::HashSet::new();
    for (index, line) in code.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let from = Symbol {
            id: file.id.clone(),
            kind: "function".into(),
            file_path: file.path.as_str().into(),
            end_line: index + 1,
            ..Default::default()
        };
        scan(&from, line, global, opens, full, &mut |mut r| {
            if !seen.insert((r.kind.clone(), r.to_id.clone())) {
                return;
            }
            r.confidence = r.confidence.min(0.8);
            r.reason = "top-level call expression resolved to symbol".into();
            for e in &mut r.evidence {
                if e.kind == "call_site" {
                    *e = Evidence::new("top_level_call_site", &file.path, 0, 0, &e.detail);
                }
            }
            emit(r)
        });
    }
}

pub(super) fn scan(
    from: &Symbol,
    block: &str,
    global: &ByName,
    opens: &[&str],
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    if !matches!(from.kind.as_str(), "function" | "method") || from.file_path.ends_with(".mli") {
        return;
    }
    let code =
        re!(r#"(?s)\(\*.*?\*\)|"(?:\\.|[^"\\])*""#).replace_all(block, |c: &regex::Captures| {
            if c[0].starts_with('"') {
                "\"\""
            } else {
                " "
            }
        });
    let mut sites = BTreeMap::new();
    let mut previous = 0;
    let mut binder = false;
    for cap in re!(r"\b((?:[A-Z][\w']*\.)*)([a-z_][\w']*)").captures_iter(&code) {
        let m = cap.get(0).unwrap();
        let gap = &code[previous..m.start()];
        previous = m.end();
        if gap.contains('=') || gap.contains("->") {
            binder = false
        }
        let path = cap.get(1).unwrap().as_str().trim_end_matches('.');
        let name = cap.get(2).unwrap().as_str();
        if matches!(
            name,
            "let" | "and" | "fun" | "function" | "method" | "external" | "val"
        ) {
            binder = true
        }
        if binder || keyword(name) || !global.contains_key(name) {
            continue;
        }
        let before = &code[..m.start()];
        if before.ends_with(['.', '~', '?', '\x60', '#', '\'', '%']) {
            continue;
        }
        let left = before.trim_end();
        let right = code[m.end()..].trim_start();
        let prev = left
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap();
        let next = right
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap();
        let arg = right.starts_with("@@")
            || right.starts_with(|c: char| "([{~?\"\x60'".contains(c))
            || !next.is_empty() && !keyword(next);
        let expr = left.ends_with(|c: char| c.is_alphanumeric() || "_')]}".contains(c));
        let applied = left.ends_with("|>")
            || (arg && (!path.is_empty() || (!expr || keyword(prev)) && !left.ends_with(':')));
        let reference = path.is_empty()
            && expr
            && (arg || right.is_empty() || right.starts_with([';', ')', ']', '}', ',', '|']));
        if applied || reference {
            sites
                .entry((path, name))
                .and_modify(|r: &mut bool| *r &= !applied)
                .or_insert(!applied);
        }
    }
    for ((path, name), reference) in sites {
        let eligible = global[name].iter().filter(|s| {
            s.language == "OCaml"
                && (!full || !reference || reference_target(s))
                && s.id != from.id
                && matches!(s.kind.as_str(), "function" | "method")
        });
        let mut targets = vec![];
        for to in eligible {
            let root = stem(&to.file_path).rsplit('/').next().unwrap();
            let matches = |module: &str| module.eq_ignore_ascii_case(root);
            let target = if !path.is_empty() {
                if !matches(path.split('.').next().unwrap()) {
                    continue;
                }
                (
                    0.90,
                    "qualified application resolved to the module named by the qualifier",
                    "module",
                    "exact",
                )
            } else if to.file_path == from.file_path
                && to.kind == "function"
                && to.start_line <= from.end_line
            {
                (
                    0.92,
                    "bare application resolved to same-file let binding",
                    "file",
                    "exact",
                )
            } else if opens.iter().any(|m| matches(m)) {
                (
                    0.84,
                    "bare application resolved through open module",
                    "module",
                    "import_resolved",
                )
            } else {
                continue;
            };
            targets.push((*to, target));
        }
        let local = targets.iter().any(|(_, t)| t.2 == "file");
        let implementation = targets.iter().any(|(s, _)| s.file_path.ends_with(".ml"));
        for (to, (confidence, reason, scope, resolution)) in targets {
            if local && scope != "file" || implementation && to.file_path.ends_with(".mli") {
                continue;
            }
            let reason = if reference {
                "callable value reference resolved to OCaml symbol"
            } else {
                reason
            };
            let mut r = resolved_call(from, to, confidence, reason, scope, resolution);
            let detail = if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            };
            r.evidence
                .push(Evidence::symbol("call_site", from, &detail));
            emit(r);
        }
    }
}
