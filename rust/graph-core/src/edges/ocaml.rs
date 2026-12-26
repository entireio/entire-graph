//! OCaml distinguishes the head of an application from a callable argument.
//! A local let binding shadows candidates introduced by an open declaration.
use super::*;
use std::collections::BTreeMap;

pub(super) struct Scope<'a> {
    source: &'a str,
    opens: Vec<&'a str>,
    methods: BTreeMap<usize, usize>,
}

pub(super) fn scope<'a>(source: &'a str, symbols: &[Symbol]) -> Scope<'a> {
    Scope {
        source,
        opens: re!(r"(?m)^\s*open!?\s+([A-Z][\w']*)")
            .captures_iter(source)
            .map(|c| c.get(1).unwrap().as_str())
            .collect(),
        methods: symbols
            .iter()
            .filter(|s| s.kind == "method")
            .map(|s| (s.source_start_byte, s.source_end_byte))
            .collect(),
    }
}

impl Scope<'_> {
    // A method is scanned separately, even when it shares its owner's line.
    fn own_body<'a>(&self, from: &Symbol, block: &'a str) -> std::borrow::Cow<'a, str> {
        let start = from.source_start_byte;
        let mut body = std::borrow::Cow::Borrowed(block);
        for (&a, &b) in self.methods.range(start..start + block.len()) {
            if a > start && b > a && b <= start + block.len() {
                body.to_mut()
                    .replace_range(a - start..b - start, &" ".repeat(b - a));
            }
        }
        body
    }

    fn visible_at(&self, binding: &Symbol, at: usize) -> bool {
        if binding.source_end_byte <= at {
            return binding.kind == "function";
        }
        // Only a recursive declaration is visible inside its initializer.
        // A module let is indexed as a method, but still binds its own name.
        binding.source_start_byte <= at
            && matches!(binding.kind.as_str(), "function" | "method")
            && self
                .source
                .get(binding.source_start_byte..binding.source_end_byte)
                .is_some_and(|s| re!(r"(?s)^\s*let\b(?:\s|\(\*.*?\*\))*rec\b").is_match(s))
    }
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

/// The code an OCaml file runs at its top level, such as the body of
/// `let () = main ()`, item by item from the syntax tree whatever lines it
/// spans. A file whose tree has an error gives none.
pub(super) fn top_level_items(file: &File, source: &str) -> Vec<std::ops::Range<usize>> {
    if file.path.ends_with(".mli") {
        return Vec::new();
    }
    crate::syntax::ocaml_top_level(source.as_bytes()).unwrap_or_default()
}

/// Applications in one top-level item are calls from the file. The item
/// sees only the bindings declared before it, so a later `let helper` does
/// not shadow an opened module's `helper`.
pub(super) fn scan_item(
    file: &File,
    source: &str,
    item: std::ops::Range<usize>,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    let Some(code) = source.get(item.clone()) else {
        return;
    };
    let from = Symbol {
        id: file.id.clone(),
        kind: "function".into(),
        file_path: file.path.as_str().into(),
        end_line: 1 + source[..item.start].matches('\n').count(),
        // The item sees the bindings that end before it starts.
        source_start_byte: item.start,
        source_end_byte: item.end,
        ..Default::default()
    };
    scan(&from, code, global, scope, full, &mut |mut r| {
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

pub(super) fn scan(
    from: &Symbol,
    block: &str,
    global: &ByName,
    scope: &Scope<'_>,
    full: bool,
    emit: &mut dyn FnMut(Relation),
) {
    if !matches!(from.kind.as_str(), "function" | "method") || from.file_path.ends_with(".mli") {
        return;
    }
    let body = scope.own_body(from, block);
    let code =
        re!(r#"(?s)\(\*.*?\*\)|"(?:\\.|[^"\\])*""#).replace_all(&body, |c: &regex::Captures| {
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
        // Non-recursive right-hand sides see the previous binding. Pick
        // the nearest declaration before applying the callable-value test:
        // a nearer value must not expose an older function.
        let candidates = &global[name];
        let visible = candidates
            .iter()
            .filter(|s| {
                path.is_empty()
                    && s.file_path == from.file_path
                    && scope.visible_at(s, from.source_start_byte)
            })
            .max_by_key(|s| s.source_start_byte);
        let eligible = visible
            .map_or(candidates.as_slice(), std::slice::from_ref)
            .iter()
            .filter(|s| {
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
            } else if visible.is_some() {
                (
                    0.92,
                    "bare application resolved to same-file let binding",
                    "file",
                    "exact",
                )
            } else if scope.opens.iter().any(|m| matches(m)) {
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
        let implementation = targets.iter().any(|(s, _)| s.file_path.ends_with(".ml"));
        for (to, (confidence, reason, scope, resolution)) in targets {
            if implementation && to.file_path.ends_with(".mli") {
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
