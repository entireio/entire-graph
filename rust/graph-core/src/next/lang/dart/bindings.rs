//! A sibling import in Dart need not bind a local name. When multiple
//! packages define the same class, select only a unique directory match.
use super::*;
/// Only a local declaration or an actual import can shadow dart:core.
/// Directory proximity cannot establish a binding for these names.
pub(super) fn predeclared(name: &str) -> bool {
    crate::next::use_family("Dart")
        && matches!(
            name,
            "print" | "Error" | "Map" | "Object" | "RegExp" | "Set" | "String"
        )
}

pub(super) fn sibling<'a>(
    path: &str,
    candidates: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    let dir = directory(path);
    let mut matches = candidates
        .filter(|s| (s.kind == "function" || is_type(s)) && directory(&s.file_path) == dir);
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

/// Pair each Dart local function's name with the callable that declares
/// it, the innermost one whose body holds it. Inside a method the local
/// function's container is the class, yet the method declares it: its
/// header is no call in the method's scan.
pub(super) fn local_declarers(f: &File) -> impl Iterator<Item = (&str, &str)> {
    let locals = f.symbols.iter().filter(|s| s.local && s.language == "Dart");
    locals.filter_map(|local| {
        let owner = f
            .symbols
            .iter()
            .filter(|s| {
                matches!(s.kind.as_str(), "function" | "method")
                    && s.id != local.id
                    && s.source_start_byte <= local.source_start_byte
                    && local.source_end_byte <= s.source_end_byte
            })
            .max_by_key(|s| s.source_start_byte)?;
        Some((owner.id.as_str(), local.name.as_str()))
    })
}

/// Call sites of each Dart local function of one file, keyed by its name
/// and declaration start: every same-named call inside the function's
/// scope, with the indexes of the functions and methods that enclose it.
pub(super) type LocalSites = HashMap<String, HashMap<usize, Vec<(usize, Vec<usize>)>>>;

/// Collect the call sites of a file's Dart local functions once, so a
/// visibility check reads its few sites instead of every call and symbol.
fn local_sites(f: &File) -> LocalSites {
    let mut out = LocalSites::new();
    let Some(sites) = f.module_sites.as_deref() else {
        return out;
    };
    let callables: Vec<usize> = (f.symbols.iter().enumerate())
        .filter(|(_, s)| matches!(s.kind.as_str(), "function" | "method"))
        .map(|(i, _)| i)
        .collect();
    let mut calls: HashMap<&str, Vec<usize>> = HashMap::new();
    for call in &sites.calls {
        if sites.locals.contains_key(&call.name) {
            calls.entry(&call.name).or_default().push(call.span.start);
        }
    }
    for (name, locals) in &sites.locals {
        let Some(starts) = calls.get(name.as_str()) else {
            continue;
        };
        for local in locals {
            let Some(pos) = local.function else {
                continue;
            };
            let entry = out.entry(name.clone()).or_default().entry(pos).or_default();
            for &at in starts.iter().filter(|at| local.scope.contains(at)) {
                let enclosing = callables
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let s = &f.symbols[i];
                        s.source_start_byte <= at && at < s.source_end_byte
                    })
                    .collect();
                entry.push((at, enclosing));
            }
        }
    }
    out
}

impl Calls<'_> {
    /// Report whether a name-resolved call or flow in `from` may bind the
    /// local function `to`. A Dart local is visible only inside its
    /// declaring block after its declaration: `from` must own a call site
    /// of it within that scope, as the module pass records them, and so
    /// share its file.
    pub(super) fn local_reachable(&self, from: &Symbol, to: &Symbol) -> bool {
        if to.language != "Dart" {
            return js_calls::reachable(from, to);
        }
        let f = self.source;
        if from.file_path != to.file_path || to.file_path != f.path {
            return false;
        }
        let sites = self.dart_locals.get_or_init(|| local_sites(f));
        let Some(sites) = (sites.get(to.name.as_str())).and_then(|m| m.get(&to.source_start_byte))
        else {
            return false;
        };
        // `from` owns a site it holds unless a function or method nested
        // in it holds the site too.
        sites.iter().any(|(at, enclosing)| {
            from.source_start_byte <= *at
                && *at < from.source_end_byte
                && !enclosing.iter().any(|&i| {
                    let s = &f.symbols[i];
                    s.id != from.id
                        && from.source_start_byte <= s.source_start_byte
                        && s.source_end_byte <= from.source_end_byte
                })
        })
    }
}
