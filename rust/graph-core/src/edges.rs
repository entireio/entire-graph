//! Fast-profile imports and call edges. File order, sorted call names within
//! each source block, and the final module-level block are part of the stream.
use crate::model::*;
use crate::syntax::js_scopes::specs;
use std::collections::{HashMap, HashSet};
#[path = "shared/relations.rs"]
pub(crate) mod resolver;
#[path = "shared/structure.rs"]
mod structure;

macro_rules! re {
    ($pattern:literal) => {{
        static RE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).unwrap());
        &*RE
    }};
}
mod call_forms;
mod dart;
mod erlang;
mod flows;
mod fsharp;
pub(crate) mod full_c;
mod full_calls;
mod full_go;
mod haskell;
mod julia;
mod ocaml;
pub(crate) mod services;
pub(crate) mod signature;
mod swift_exposure;
mod vue;

fn resolved_call(
    from: &Symbol,
    to: &Symbol,
    confidence: f64,
    reason: &str,
    scope: &str,
    resolution: &str,
) -> Relation {
    Relation {
        record_type: "relation",
        from_id: from.id.clone(),
        to_id: to.id.clone(),
        kind: "CALLS".into(),
        confidence,
        reason: reason.into(),
        relation_scope: scope.into(),
        resolution: resolution.into(),
        target_kind: "symbol".into(),
        provenance: "EXTRACTED".into(),
        ..Default::default()
    }
}
mod imports;
mod js_calls;
mod jsx;

fn append_evidence(edge: &mut Relation, item: Evidence) {
    if edge.evidence.len() == 8 {
        if edge.evidence_dropped == 0 {
            edge.warning_codes.push("EVIDENCE_TRUNCATED".into())
        }
        edge.evidence_dropped += 1;
    } else {
        edge.evidence.push(item);
    }
}
mod js_maps;
mod modules;
mod python;
mod python_modules;
pub(crate) mod routes;
mod ruby;
mod shell;

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}
fn extension(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .unwrap()
        .rsplit_once('.')
        .map_or("", |p| p.1)
}
fn stem(path: &str) -> &str {
    let ext = extension(path);
    if ext.is_empty() {
        path
    } else {
        &path[..path.len() - ext.len() - 1]
    }
}
// Match the host's jsImporterExtension, including uppercase extensions.
fn js_importer(path: &str) -> bool {
    let ext = extension(path);
    ["js", "jsx", "ts", "tsx", "vue"]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
}
fn js(language: &str) -> bool {
    matches!(language, "JavaScript" | "TypeScript" | "Vue")
}
fn scans(language: &str) -> bool {
    matches!(
        language,
        "Bash"
            | "C#"
            | "Clojure"
            | "ClojureScript"
            | "Dart"
            | "Elixir"
            | "Erlang"
            | "F#"
            | "Go"
            | "Groovy"
            | "Haskell"
            | "Java"
            | "JavaScript"
            | "Julia"
            | "Kotlin"
            | "Lua"
            | "Objective-C"
            | "OCaml"
            | "Perl"
            | "PHP"
            | "Python"
            | "R"
            | "Ruby"
            | "Rust"
            | "Scala"
            | "SQL"
            | "Swift"
            | "TypeScript"
            | "Vue"
            | "Zig"
            | "Zsh"
    )
}
fn is_type(s: &Symbol) -> bool {
    resolver::type_like(s.kind.as_bytes())
}

type ByName<'a> = HashMap<&'a str, Vec<&'a Symbol>>;
fn index<'a>(symbols: impl Iterator<Item = &'a Symbol>) -> ByName<'a> {
    let mut result = ByName::new();
    for s in symbols.filter(|s| matches!(s.kind.as_str(), "function" | "method") || is_type(s)) {
        result.entry(&s.name).or_default().push(s);
    }
    result
}

#[allow(dead_code)]
pub fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    resolve_masked(inv, emit, &HashMap::new(), &HashSet::new());
}

pub fn resolve_masked(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    masks: &HashMap<String, Vec<(usize, usize)>>,
    handled: &HashSet<String>,
) -> Vec<Diagnostic> {
    let modules = modules::Modules::new(inv);
    let mut vue = vue::Vue::new(inv, &modules);
    vue.script_members(inv, emit);
    let mut vue_scripts = std::mem::take(&mut vue.scripts);
    let go = inv.full.then(|| {
        let mut go = full_go::Index::new(inv);
        go.index_dispatch(inv, masks, emit);
        go
    });
    let c = inv.full.then(|| full_c::Index::new(inv));
    let mut failures = Vec::new();
    use crate::syntax::js_scopes::{Scan, ScopeRequest};
    let mut extra = inv
        .full
        .then(|| full_calls::Index::new(inv, &vue, &mut failures));
    let mut timed_out = HashSet::new();
    let prepare = |f: &File,
                   source: &str,
                   namespace: bool,
                   instances: bool,
                   failures: &mut Vec<Diagnostic>,
                   skip_scope: bool,
                   refs: Option<&mut crate::syntax::js_scopes::VueScript>,
                   output: &mut dyn FnMut(Relation)| {
        let bindings = imports::scan(f, source, &modules, output);
        let mut stores = vue.store_imports(f, &bindings);
        let mut tests = (inv.full
            && matches!(f.language.as_str(), "JavaScript" | "TypeScript")
            && specs::spec_path(&f.path))
        .then(|| {
            specs::Specs::new(bindings.iter().map(|(local, b)| {
                (
                    local.as_str(),
                    b.js_member.as_deref().unwrap_or(local),
                    b.raw.first().map_or("", String::as_str),
                )
            }))
        });
        let collisions = js_calls::collisions(f, &bindings);
        let aliases = inv.full
            && matches!(f.language.as_str(), "JavaScript" | "TypeScript")
            && source.contains("this")
            && (re!(r"\bconst\s+[\w$]+\s*(?::\s*[\w$]+\s*)?=\s*this\s*(?:[;,}/\n]|$)")
                .is_match(source)
                || source.contains("class") && source.contains("function"));
        let scan = if !skip_scope
            && (namespace
                || aliases
                || !collisions.is_empty()
                || !stores.factories.is_empty()
                || tests.is_some())
        {
            let track = (!stores.factories.is_empty()).then_some(&mut stores);
            Scan::new(
                f,
                ScopeRequest {
                    collisions: &collisions,
                    aliases,
                    receivers: instances
                        || (inv.full && f.language == "JavaScript" && !collisions.is_empty()),
                    instances,
                },
                inv.scope_timeout.as_ref(),
                failures,
                track,
                tests.as_mut(),
                refs,
            )
        } else {
            None
        };
        (bindings, stores, tests, scan)
    };
    let mut js_scans = js_calls::Scans::new();
    // Reopened namespaces, JSX and Vue need a workspace-wide index.
    // Buffer their imports to share one walk even on timeout.
    let mut prepared = HashMap::new();
    for f in &inv.files {
        if f.skip {
            continue;
        }
        let instances = inv.full && Scan::needs_instances(f);
        if !(Scan::needs_namespace(f)
            || Scan::is_jsx(f)
            || vue_scripts.contains_key(f.path.as_str()))
        {
            // Ordinary exporters need only cross-file facts now. Stream their
            // imports and build local scopes on demand at their own turn.
            if let Some(index) = extra.as_mut().filter(|_| instances) {
                if let Some(summary) =
                    Scan::export_summary(f, inv.scope_timeout.as_ref(), &mut failures)
                {
                    index.prepare_js_constructors(f, &modules, summary);
                } else {
                    timed_out.insert(f.path.as_str());
                }
            }
            continue;
        }
        let mut imports = Vec::new();
        let (bindings, stores, tests, scan) = prepare(
            f,
            &String::from_utf8_lossy(&f.content),
            true,
            instances,
            &mut failures,
            false,
            vue_scripts.get_mut(f.path.as_str()),
            &mut |r| imports.push(r),
        );
        if let Some(mut scan) = scan {
            if let Some(index) = extra.as_mut().filter(|_| instances) {
                index.prepare_js_constructors(f, &modules, std::mem::take(&mut scan.exports));
            }
            js_scans.insert(f.path.as_str(), scan);
        }
        prepared.insert(f.path.as_str(), (bindings, stores, tests, imports));
    }

    let mut python_scopes = HashMap::new();
    if let Some(index) = extra.as_mut() {
        for f in inv
            .files
            .iter()
            .filter(|f| !f.skip && f.language == "Python")
        {
            if let Some(scopes) = index.prepare_python(f) {
                python_scopes.insert(f.path.as_str(), scopes);
            }
        }
    }
    let fsharp = fsharp::Project::new(inv);
    let erlang_modules: HashSet<_> = inv
        .files
        .iter()
        .filter(|f| f.language == "Erlang")
        .flat_map(|f| f.symbols.iter())
        .filter(|s| s.kind == "module")
        .map(|s| (s.file_path.as_str(), s.name.as_str()))
        .collect();
    let global = index(
        inv.files
            .iter()
            .filter(|f| scans(&f.language) || inv.full && f.language == "C++")
            .flat_map(|f| f.symbols.iter()),
    );
    // Explicit imports and full-profile Clang interoperability can reach
    // declarations excluded from the fast call scan. Keep the index flat
    // to avoid a hash bucket and vector per C identifier. Imported receiver
    // selectors can also target macros, while bare calls cannot.
    let mut foreign: Vec<_> = inv
        .files
        .iter()
        .filter(|f| !(scans(&f.language) || inv.full && f.language == "C++"))
        .flat_map(|f| f.symbols.iter())
        .filter(|s| s.kind == "function" || is_type(s) || inv.full && s.kind == "macro")
        .collect();
    foreign.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut pending = flows::Pending::new(inv);
    for (index_file, f) in inv.files.iter().enumerate() {
        if index_file > 0 {
            pending.flush(index_file - 1, emit);
        }
        if f.skip {
            continue;
        }
        let source = String::from_utf8_lossy(&f.content);
        let (bindings, mut stores, tests) =
            if let Some((bindings, stores, tests, imports)) = prepared.remove(f.path.as_str()) {
                imports.into_iter().for_each(&mut *emit);
                (bindings, stores, tests)
            } else {
                let (bindings, stores, tests, scan) = prepare(
                    f,
                    &source,
                    false,
                    false,
                    &mut failures,
                    timed_out.contains(f.path.as_str()),
                    None,
                    emit,
                );
                if let Some(scan) = scan {
                    js_scans.insert(f.path.as_str(), scan);
                }
                (bindings, stores, tests)
            };
        let store = vue.bindings(f);
        if f.language == "F#" {
            fsharp.scan(f, &source, index_file, &mut pending, emit);
            continue;
        }
        let c = c
            .as_ref()
            .filter(|_| matches!(f.language.as_str(), "C" | "C++"));
        let go = go.as_ref().filter(|_| f.language == "Go");
        if let Some(index) = go {
            index.values(f, &source, emit);
        }
        if !scans(&f.language) && !inv.full {
            continue;
        }
        let file = index(f.symbols.iter());
        let children = f
            .symbols
            .iter()
            .map(|s| (s.container_id.as_str(), s.name.as_str()))
            .collect();
        if !stores.factories.is_empty() || tests.is_some() {
            vue.store_uses(f, &mut stores, emit);
            if let (Some(tests), Some(index)) = (tests, extra.as_ref()) {
                vue.spec_edges(
                    f,
                    &tests,
                    &bindings,
                    &modules,
                    &stores,
                    &index.methods,
                    emit,
                );
            }
        }
        let mut vue_renders = vue::templates::Renders::default();
        if f.language == "Vue" {
            vue_renders = vue.templates(inv, &modules, f, &bindings, &stores, &vue_scripts, emit);
        }
        let calls = Calls {
            stores: &stores,
            js: &js_scans,
            file,
            global: &global,
            foreign: &foreign,
            children,
            bindings: &bindings,
            source: f,
            py: (f.language == "Python"
                && (inv.full
                    || source.contains("import")
                    || f.symbols.iter().any(|s| s.kind == "method")))
            .then(|| {
                python_scopes.remove(f.path.as_str()).unwrap_or_else(|| {
                    crate::syntax::python_scopes::Scopes::new(&source, &f.symbols)
                })
            }),
        };
        let mut renders = js_scans
            .get(f.path.as_str())
            .map(|scan| jsx::Renders::new(f, &scan.renders, &global, &modules))
            .unwrap_or_default();
        // All call producers, including the full-profile receiver pass,
        // must see pending render sites before the stream drops duplicates.
        let downstream = &mut *emit;
        let emit = &mut |mut relation| {
            renders.merge(&mut relation);
            downstream(relation)
        };
        let offsets = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect::<Vec<usize>>();
        let haskell_imports = (f.language == "Haskell").then(|| haskell::Imports::new(&source));
        let opens = (f.language == "OCaml").then(|| ocaml::opened(&source));
        let mut top = source.as_bytes().to_vec();
        let route_source = masks.get(&f.path).map(|ranges| {
            let mut masked = top.clone();
            for &(a, b) in ranges {
                if let Some(span) = masked.get_mut(a..b) {
                    for c in span {
                        if *c != b'\n' {
                            *c = b' '
                        }
                    }
                }
            }
            String::from_utf8_lossy(&masked).into_owned()
        });
        let constants = std::cell::OnceCell::new();
        let component = f
            .symbols
            .iter()
            .find(|s| f.language == "Vue" && s.kind == "component");
        for from in &f.symbols {
            if f.language == "Vue"
                && matches!(from.kind.as_str(), "document" | "component" | "element")
            {
                continue;
            }
            let range = if (js(&f.language) || f.language == "Julia")
                && from.source_start_byte < from.source_end_byte
                && from.source_end_byte <= source.len()
            {
                from.source_start_byte..from.source_end_byte
            } else {
                let Some(&start) = offsets.get(from.relation_start().wrapping_sub(1)) else {
                    continue;
                };
                let end = offsets.get(from.end_line).map_or(source.len(), |i| i - 1);
                start..end
            };
            let Some(block) = source.get(range.clone()) else {
                continue;
            };
            for c in &mut top[range.clone()] {
                if *c != b'\n' {
                    *c = b' '
                }
            }
            if f.language == "Erlang" {
                erlang::scan(from, block, &global, &erlang_modules, emit);
            } else if let Some(imports) = &haskell_imports {
                imports.scan(from, block, &global, emit);
            } else if let Some(opens) = &opens {
                ocaml::scan(from, block, &global, opens, inv.full, emit);
            } else if !is_type(from) {
                if let Some(go) = go {
                    go.scan(f, Some(from), block, range.start, emit);
                } else if let Some(c) = c {
                    c.scan(f, Some(from), block, &calls.children, emit);
                } else if scans(&f.language) {
                    calls.scan_profile(extra.as_ref(), Some(from), block, range.start, emit);
                }
            }
            if inv.full {
                if !is_type(from) && from.kind != "module" {
                    flows::scan(
                        from,
                        block,
                        |name| calls.scoped_use(Some(from), name).is_some(),
                        |name, offsets| {
                            if let Some(go) = go {
                                go.targets(from, name)
                            } else if let Some(c) = c {
                                c.targets(from, name)
                            } else {
                                let sites =
                                    calls.scoped_use(Some(from), name).map(|s| s.at(offsets));
                                calls.targets_at(Some(from), name, true, sites.as_ref())
                            }
                        },
                        &mut |r| pending.add(index_file, from, r, emit),
                    );
                }
                let service_block =
                    if f.language == "Go" && from.source_end_byte > from.source_start_byte {
                        source
                            .get(from.source_start_byte..from.source_end_byte)
                            .unwrap_or(block)
                    } else {
                        block
                    };
                services::boundaries(from, service_block, emit);
            }
            if matches!(
                f.language.as_str(),
                "Go" | "JavaScript" | "TypeScript" | "C#" | "PHP" | "Ruby" | "Java" | "Python"
            ) {
                let masked = route_source
                    .as_ref()
                    .and_then(|s| s.get(range.clone()))
                    .unwrap_or(block);
                let filtered;
                let masked = if js(&f.language) {
                    filtered = routes::js::mask_clients(masked, &bindings, from);
                    filtered.as_deref().unwrap_or(masked)
                } else {
                    masked
                };
                routes::scan(
                    &source,
                    masked,
                    from,
                    &constants,
                    handled,
                    (&f.symbols, &offsets),
                    emit,
                );
            }
            if let Some(extra) = extra.as_ref() {
                if let Some(bindings) = &store {
                    if !is_type(from) && from.kind != "variable" {
                        vue.calls(from, block, bindings, emit);
                    }
                }
                if f.language == "Vue" || store.is_some() {
                    vue::channels(from, block, emit);
                }
                services::scan(
                    from,
                    block,
                    &source,
                    &offsets,
                    &constants,
                    store.is_some(),
                    emit,
                );
                if let Some(go) = go {
                    go.receivers(f, from, block, range.start, &bindings, emit);
                } else if f.language == "C++" || c.is_none() && scans(&f.language) {
                    let owners = vue.owners(from);
                    if owners.is_empty() {
                        if f.language == "Vue" {
                            vue::option_relations(from, block, &extra.methods, emit);
                        }
                        calls.receivers(extra, from, block, range.start, emit);
                    } else {
                        let mut seen = std::collections::HashSet::new();
                        let mut send = |r: Relation| {
                            if owners.len() == 1 || seen.insert((r.kind.clone(), r.to_id.clone())) {
                                emit(r)
                            }
                        };
                        for owner in owners {
                            let mut instance = from.clone();
                            instance.container_id = owner.id.as_str().into();
                            vue::option_relations(&instance, block, &extra.methods, &mut send);
                            calls.receivers(extra, &instance, block, range.start, &mut send);
                        }
                    }
                }
            }
        }
        if matches!(f.language.as_str(), "Erlang" | "Haskell" | "OCaml") {
            continue;
        }
        let mut top = String::from_utf8(top).unwrap();
        if js(&f.language) {
            let sig = re!(
                r"(?m)^[ \t\r]*(?:export\s+)?(?:(?:public|private|protected|readonly|static|abstract|override|declare|async)\s+)*[A-Za-z_$][A-Za-z0-9_$]*\s*(?:<[^>{}\n]*>)?\([^{};\n]*\)\s*:\s*[^{};\n]+;?\s*$"
            );
            top = sig.replace_all(&top, "").into_owned();
        } else if f.language == "Python" {
            // Ellipsis stubs have no symbol to mask their declaration line.
            let stub = re!(
                r"(?m)^[ \t\r]*(?:async[ \t]+)?def[ \t]+[A-Za-z_][A-Za-z0-9_]*[ \t]*\([^{}\n]*\)[ \t]*(?:->[^:\n]+)?:[ \t]*\.\.\.[ \t\r]*$"
            );
            top = stub.replace_all(&top, "").into_owned();
        }
        if let Some(go) = go {
            go.scan(f, None, &top, 0, emit);
        } else if let Some(c) = c {
            c.scan(f, None, &top, &calls.children, emit);
        } else if scans(&f.language) {
            if inv.full {
                if let Some(owner) = component {
                    vue::channels(owner, &top, emit);
                }
                if let Some(bindings) = &store {
                    let file_symbol = Symbol {
                        id: f.id.clone(),
                        file_path: f.path.as_str().into(),
                        ..Default::default()
                    };
                    vue.calls(component.unwrap_or(&file_symbol), &top, bindings, emit);
                }
            }
            calls.scan_profile(extra.as_ref(), None, &top, 0, &mut |mut r| {
                if let Some(owner) = component.filter(|_| r.from_id == f.id) {
                    r.from_id = owner.id.clone();
                    vue_renders.merge(&mut r);
                }
                emit(r)
            });
            // Finish top-level calls (including Vue renders) before class edges.
            vue_renders.flush(emit);
            if let Some(index) = &extra {
                index.inheritance(&calls, emit);
            }
        }
        if inv.full {
            if let Some(owner) = component {
                vue.parents(owner, emit);
            }
        }
        if inv.full && matches!(f.language.as_str(), "C#" | "Kotlin") {
            signature::extensions(f, &global, emit);
        }
        renders.flush(downstream);
        // Only reopened namespaces are consulted after a file's turn.
        if js(&f.language)
            && js_scans
                .get(f.path.as_str())
                .is_some_and(|scan| scan.namespace.is_empty())
        {
            js_scans.remove(f.path.as_str());
        }
    }
    if let Some(last) = inv.files.len().checked_sub(1) {
        pending.flush(last, emit);
    }
    if let Some(extra) = extra {
        extra.finish(emit);
    }
    if let Some(index) = go {
        failures.extend(index.failures());
    }
    failures
}

struct Calls<'a> {
    stores: &'a crate::syntax::js_scopes::stores::Stores<'a>,
    js: &'a js_calls::Scans<'a>,
    py: Option<crate::syntax::python_scopes::Scopes>,
    source: &'a File,
    file: ByName<'a>,
    children: HashSet<(&'a str, &'a str)>,
    global: &'a ByName<'a>,
    foreign: &'a [&'a Symbol],
    bindings: &'a imports::Bindings<'a>,
}

impl Calls<'_> {
    fn scan(&self, from: Option<&Symbol>, block: &str, emit: &mut dyn FnMut(Relation)) {
        let lang = self.source.language.as_str();
        let id = from.map_or(&self.source.id, |s| &s.id);
        let methods = matches!(
            lang,
            "Java"
                | "C#"
                | "C++"
                | "Dart"
                | "Elixir"
                | "Groovy"
                | "Kotlin"
                | "Scala"
                | "Ruby"
                | "Swift"
                | "Rust"
        );
        let eligible = |s: &&Symbol| {
            (methods || s.kind != "method")
                && &s.id != id
                && (!s.local || from.is_some_and(|p| js_calls::reachable(p, s)))
        };
        let python = (lang == "Python").then(|| python::mask(block));
        let template = (lang == "Rust")
            .then(|| modules::mask_codegen(block))
            .flatten();
        let block = python.as_deref().or(template.as_deref()).unwrap_or(block);
        let julia_mask = (lang == "Julia").then(|| julia::mask(block));
        let ruby = (lang == "Ruby").then(|| ruby::mask(block));
        let block = ruby.as_deref().unwrap_or(block);
        let mut names = if julia_mask.is_some() {
            std::collections::BTreeMap::new()
        } else {
            resolver::scan_names(block, js(lang), lang == "Dart", python.is_some())
        };
        call_forms::extend(lang, julia_mask.as_deref().unwrap_or(block), &mut names);
        if let Some(from) = from {
            self.restore_local_calls(from, &mut names);
        }
        if ruby.is_some() {
            ruby::suffixes(block, &mut names);
        }
        let julia_scope = julia_mask
            .as_deref()
            .filter(|_| !names.is_empty())
            .and_then(|masked| julia::Scope::new(from, block, masked, &self.source.symbols));
        let owner = from
            .filter(|_| {
                python.is_some() && names.keys().any(|name| self.bindings.contains_key(*name))
            })
            .and_then(|owner| python::owner_block(block, owner, &self.source.symbols));
        let owned_calls = owner
            .as_deref()
            .map(|s| resolver::scan_names(s, false, false, true));
        let rust;
        if lang == "Rust" && block.contains("::") {
            rust = resolver::masked(block);
            for cap in re!(r"\b([a-z_]\w*)\s*::\s*<[^()\n]+>\s*\(").captures_iter(&rust) {
                names.insert(cap.get(1).unwrap().as_str(), false);
            }
        }
        if from.is_some() && matches!(lang, "Bash" | "Zsh") {
            shell::scan(block, &mut names);
        }
        if let Some(extra) = self
            .js
            .get(self.source.path.as_str())
            .and_then(|scan| scan.calls.get(id))
        {
            for name in extra {
                names.insert(name.as_str(), false);
            }
        }
        for (name, callback_only) in names {
            if js(lang) && name.contains('.') {
                self.namespace_call(from, name, emit);
                continue;
            }
            if self.skip_name(from, name, block) {
                continue;
            }
            let mut add = |to: &Symbol, confidence: f64, reason: &str, resolution: &str| {
                if callback_only && is_type(to) {
                    return;
                }
                emit(Relation {
                    from_id: id.clone(),
                    to_id: to.id.clone(),
                    kind: if is_type(to) { "CONSTRUCTS" } else { "CALLS" }.into(),
                    confidence: if from.is_some() {
                        confidence
                    } else {
                        confidence.min(0.8)
                    },
                    reason: if from.is_some() {
                        reason
                    } else {
                        "top-level call expression resolved to symbol"
                    }
                    .into(),
                    relation_scope: if resolution == "exact" {
                        "file"
                    } else {
                        "module"
                    }
                    .into(),
                    resolution: resolution.into(),
                    target_kind: "symbol".into(),
                    ..Default::default()
                });
            };
            if let Some(scope) = &julia_scope {
                match scope.resolution(name, self.file.get(name).map_or(&[], Vec::as_slice)) {
                    julia::Resolution::Generic => {}
                    julia::Resolution::Blocked => continue,
                    julia::Resolution::Method(to) => {
                        add(to, 0.92, call_forms::local_reason(lang, to), "exact");
                        continue;
                    }
                }
            }
            let targets = self
                .py
                .as_ref()
                .filter(|_| self.bindings.contains_key(name))
                .map(|scopes| scopes.targets(from, name));
            // A shadowed Python binding must not fall through to an
            // unrelated same-file class. Calls made only in a nested
            // callable still follow the ordinary block-local name scan.
            if targets.is_some_and(|targets| targets.is_empty())
                && !owned_calls
                    .as_ref()
                    .is_some_and(|calls| !calls.contains_key(name))
            {
                continue;
            }
            let sites = self.scoped_use(from, name);
            if let Some(sites) = sites {
                for pos in &sites.locals {
                    if let Some(local) = self
                        .local_callable(name, *pos)
                        .filter(|s| from.is_none_or(|caller| caller.id != s.id))
                    {
                        add(local, 0.92, call_forms::local_reason(lang, local), "exact");
                    }
                }
                if !sites.imported {
                    continue;
                }
            }
            let mut local = self
                .file
                .get(name)
                .filter(|_| sites.is_none())
                .into_iter()
                .flatten()
                .copied()
                .filter(eligible);
            if let Some(to) = local.next() {
                // A captured or local parameter can hide a same-file class
                // even when the file has no corresponding import.
                if to.kind == "class"
                    && targets.is_none()
                    && self
                        .py
                        .as_ref()
                        .is_some_and(|scopes| !scopes.generic_allowed(from, name))
                {
                    continue;
                }
                if local.next().is_none() {
                    add(to, 0.92, call_forms::local_reason(lang, to), "exact")
                }
                continue;
            }
            if self.stores.pinia(name) {
                // The local binding shadows the import; no external fallback.
                continue;
            }
            let local_name = name;
            let member = self.bindings.get(name).and_then(|b| b.js_member.as_deref());
            let name = member.unwrap_or(name);
            let bound_targets = targets
                .into_iter()
                .flatten()
                .map(|(target, module)| (target.as_str(), Some(module)));
            for (name, module) in bound_targets.chain(targets.is_none().then_some((name, None))) {
                let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
                let candidates = all
                    .iter()
                    .copied()
                    .filter(eligible)
                    .filter(|s| s.language == lang || (js(lang) && js(&s.language)));
                if let Some(bound) = self.bindings.get(local_name) {
                    if owned_calls
                        .as_ref()
                        .is_some_and(|calls| !calls.contains_key(local_name))
                    {
                        continue;
                    }
                    let scoped;
                    let bound = if let Some(module) = module.filter(|_| bound.raw.len() > 1) {
                        scoped = imports::Binding::python(module, name);
                        &scoped
                    } else {
                        bound
                    };
                    let mut imported = candidates
                        .clone()
                        .filter(|s| bound.matches_call(&self.source.path, &s.file_path));
                    if let Some(to) = imported.next() {
                        let mut implementation = (!to.bodyless).then_some(to);
                        let mut single = true;
                        let mut overload =
                            !to.qualified_name.is_empty() && !to.file_path.is_empty();
                        for next in imported {
                            single = false;
                            overload &= to.file_path == next.file_path
                                && to.language == next.language
                                && to.qualified_name == next.qualified_name
                                && to.kind == next.kind;
                            if !next.bodyless && implementation.replace(next).is_some() {
                                overload = false
                            }
                        }
                        if let Some(target) = if single {
                            Some(to)
                        } else if overload {
                            implementation
                        } else {
                            None
                        } {
                            add(
                                target,
                                0.86,
                                "direct call expression resolved through import path",
                                "import_resolved",
                            );
                        }
                        continue;
                    }
                    if member.is_none() && js(lang) && !bound.missing_alias {
                        let mut exported = candidates.filter(|s| {
                            resolver::exported(s.signature.trim().as_bytes(), name.as_bytes())
                        });
                        if let (Some(s), None) = (exported.next(), exported.next()) {
                            add(
                                s,
                                0.64,
                                "JS/TS imported name matched unique exported workspace symbol",
                                "import_resolved",
                            );
                            continue;
                        }
                    }
                    let first = self.foreign.partition_point(|s| s.name.as_str() < name);
                    let mut foreign = all
                        .iter()
                        .chain(self.foreign[first..].iter().take_while(|s| s.name == name))
                        .copied()
                        .filter(eligible)
                        .filter(|s| bound.matches_call(&self.source.path, &s.file_path));
                    if let (Some(s), None) = (foreign.next(), foreign.next()) {
                        add(
                            s,
                            0.84,
                            "direct call expression resolved through imported module path",
                            "import_resolved",
                        );
                    }
                } else if lang == "Dart" {
                    if let Some(to) = dart::sibling(&self.source.path, candidates) {
                        add(
                            to,
                            0.8,
                            "direct call expression resolved to same-directory symbol",
                            "package",
                        );
                    }
                } else if lang == "Go" {
                    let mut sibling = candidates
                        .filter(|s| directory(&s.file_path) == directory(&self.source.path));
                    if let (Some(s), None) = (sibling.next(), sibling.next()) {
                        add(
                            s,
                            0.8,
                            "direct call expression resolved to same-package symbol",
                            "package",
                        );
                    }
                }
            }
        }
        if let (Some(from), Some(source)) = (from, python) {
            self.dotted(from, &source, emit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(path: &str, language: &str, content: &str) -> File {
        File {
            path: path.into(),
            language: language.into(),
            id: format!("file:{path}"),
            content: content.into(),
            ..Default::default()
        }
    }
    fn function(f: &mut File, name: &str, line: usize) {
        f.symbols.push(Symbol {
            id: format!("{}:{name}", f.path),
            name: name.into(),
            qualified_name: name.into(),
            kind: "function".into(),
            language: f.language.as_str().into(),
            file_path: f.path.as_str().into(),
            start_line: line,
            end_line: line,
            ..Default::default()
        })
    }
    #[test]
    fn receiver_scope_timeout_is_reported_once_per_file() {
        let php = format!(
            "<?php\n/** @param Worker $item */ function run($item) {{ {} }}",
            "$item->hit();\n".repeat(2000)
        );
        let java = format!(
            "class Job {{ Worker client; void run() {{ items.forEach(client -> {{ {} }}); }} }}",
            "client.hit();\n".repeat(2000)
        );
        let mut inv = Inventory {
            full: true,
            files: vec![
                file("job.php", "PHP", &php),
                file("Job.java", "Java", &java),
            ],
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let failures = resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new());
        assert_eq!(failures.len(), 2, "{failures:?}");
        for path in ["job.php", "Job.java"] {
            let diagnostic = failures.iter().find(|d| d.file_path == path).unwrap();
            assert_eq!(diagnostic.code, "E_PARSE_TIMEOUT");
            assert!(diagnostic.detail.contains("1µs"));
            assert!(diagnostic
                .effect_on_semantic_completeness
                .contains("receiver"));
        }
        inv.full = false;
        assert!(resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new()).is_empty());
    }

    #[test]
    fn exporter_timeout_is_not_retried_during_local_resolution() {
        let source = format!(
            "import {{Worker}} from './worker';\nexport const client = new Worker();\n{}",
            "client.run();\n".repeat(2000)
        );
        let inv = Inventory {
            full: true,
            files: vec![
                file("api.js", "JavaScript", &source),
                file("worker.js", "JavaScript", "export class Worker {}"),
            ],
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        let mut imports = 0;
        let failures = resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "IMPORTS" {
                    imports += 1;
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].code, "E_PARSE_TIMEOUT");
        assert_eq!(failures[0].file_path, "api.js");
        assert_eq!(imports, 1);
    }

    #[test]
    fn namespace_with_store_import_reports_one_scope_timeout() {
        let mut factory = file(
            "store.ts",
            "TypeScript",
            "export const useCart = defineStore('cart', {})",
        );
        function(&mut factory, "useCart", 1);
        factory.symbols[0].vue = Some(Box::new(VueDeclaration::Factory {
            pinia: true,
            members: HashMap::new(),
        }));
        let source = format!(
            "import {{ useCart }} from './store'\nnamespace Tools {{}}\nconst cart = useCart()\n{}",
            "cart.reset()\n".repeat(2000)
        );
        let inv = Inventory {
            files: vec![factory, file("app.ts", "TypeScript", &source)],
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        let failures = resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new());
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].code, "E_PARSE_TIMEOUT");
        assert_eq!(failures[0].file_path, "app.ts");
    }

    #[test]
    fn resolves_workspace_named_reexport_and_top_level_call() {
        let mut target = file("pkg/src/lib.ts", "TypeScript", "function run() {}");
        function(&mut target, "run", 1);
        let inv = Inventory {
            files: vec![
                file(
                    "app.ts",
                    "TypeScript",
                    "import {run} from 'widget';\nrun();",
                ),
                file("pkg/package.json", "JSON", r#"{"name":"widget"}"#),
                file(
                    "pkg/src/index.ts",
                    "TypeScript",
                    "export {run} from './lib';",
                ),
                target,
            ],
            ..Default::default()
        };
        let mut out = Vec::new();
        resolve(&inv, &mut |r| out.push(r));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].to_id, "file:pkg/src/index.ts");
        assert_eq!(out[1].to_id, "pkg/src/lib.ts:run");
        assert_eq!(out[1].resolution, "import_resolved");
        assert_eq!(out[1].confidence, 0.8);
    }

    #[test]
    fn go_package_import_prefers_production_file_and_call_resolves_sibling() {
        let mut main = file(
            "app/main.go",
            "Go",
            "import \"host/lib\"\nfunc main(){ start() }",
        );
        function(&mut main, "main", 2);
        let mut sibling = file("app/other.go", "Go", "func start() {}");
        function(&mut sibling, "start", 1);
        let mut inv = Inventory {
            files: vec![
                main,
                sibling,
                file("lib/a_test.go", "Go", ""),
                file("lib/z.go", "Go", ""),
            ],
            ..Default::default()
        };
        inv.manifests
            .insert("go.mod".into(), b"module host\n".to_vec());
        let mut out = Vec::new();
        resolve(&inv, &mut |r| out.push(r));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].to_id, "file:lib/z.go");
        assert_eq!(out[1].to_id, "app/other.go:start");
        assert_eq!(out[1].resolution, "package");
    }

    #[test]
    fn route_scan_honors_claimed_routes_and_byte_masks() {
        let mut f = file(
            "main.go",
            "Go",
            "func init(){ get(\"/one\"); get(\"/two\"); get(\"/three\") }",
        );
        function(&mut f, "init", 1);
        let inv = Inventory {
            files: vec![f],
            ..Default::default()
        };
        let mut out = Vec::new();
        resolve_masked(
            &inv,
            &mut |r| out.push(r),
            &HashMap::from([("main.go".into(), vec![(13, 25)])]),
            &HashSet::from(["/three".into()]),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].to_id, "external:route:/two");
    }

    #[test]
    fn dynamic_imports_handle_static_paths_and_ignore_unknowns() {
        let f = file(
            "app.ts",
            "TypeScript",
            r#"
const base = 'libs';
import(path.join(base, 'one.js'));
import('/' + 'app' + '/');
import(unbound);
"#,
        );
        let mut out = Vec::new();
        resolve(
            &Inventory {
                files: vec![f],
                ..Default::default()
            },
            &mut |r| out.push(r.to_id),
        );
        assert_eq!(
            out,
            ["external:import:/app/", "external:import:libs/one.js"]
        );
    }

    #[test]
    fn python_dotted_alias_calls_do_not_resolve_examples_or_bare_module_names() {
        let mut f = file(
            "main.py",
            "Python",
            "import helper as h\ndef main(): h.go(); \"h.example()\" # h.fail()",
        );
        function(&mut f, "main", 2);
        let mut helper = file(
            "helper.py",
            "Python",
            "def go(): pass\ndef example(): pass\ndef fail(): pass",
        );
        for (i, name) in ["go", "example", "fail"].iter().enumerate() {
            function(&mut helper, name, i + 1);
        }
        let mut out = Vec::new();
        resolve(
            &Inventory {
                files: vec![f, helper],
                ..Default::default()
            },
            &mut |r| {
                if r.kind == "CALLS" {
                    out.push(r.to_id)
                }
            },
        );
        assert_eq!(out, ["helper.py:go"]);
    }

    #[test]
    fn shell_commands_track_substitutions_quotes_and_assignments() {
        let mut out = std::collections::BTreeMap::new();
        shell::scan("name=$(get-name)\nif yes; then\n  ENV=x run-task\nfi\nlocal note=\"internal-only\"\n# comment\n",&mut out);
        assert_eq!(
            out.into_keys().collect::<Vec<_>>(),
            ["get-name", "run-task", "yes"]
        );
    }

    #[test]
    fn nested_python_import_calls_only_belong_to_inner_function() {
        let mut f = file(
            "app.py",
            "Python",
            "from lib.py import run\ndef outer():\n  def child():\n    run()\n  child()",
        );
        function(&mut f, "outer", 2);
        f.symbols[0].end_line = 5;
        function(&mut f, "child", 3);
        f.symbols[1].end_line = 4;
        f.symbols[1].container_id = f.symbols[0].id.as_str().into();
        let mut helper = file("lib/native.c", "C", "void run(void){}");
        function(&mut helper, "run", 1);
        let mut out = Vec::new();
        resolve(
            &Inventory {
                files: vec![f, helper],
                ..Default::default()
            },
            &mut |r| {
                if r.kind == "CALLS" {
                    out.push(r.from_id)
                }
            },
        );
        assert_eq!(out, ["app.py:child"]);
    }
}
