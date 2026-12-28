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
        static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(&crate::unicode::pattern($pattern)).unwrap()
        });
        &*RE
    }};
}
mod apex;
mod call_forms;
mod dart;
mod erlang;
mod flows;
mod fsharp;
pub(crate) mod full_c;
mod full_calls;
pub(crate) mod full_go;
mod haskell;
mod julia;
mod markdown;
mod members;
mod ocaml;
mod powershell;
pub(crate) mod rust_tests;
pub(crate) mod services;
pub(crate) mod signature;
mod solidity;
mod specialists;
mod sql_tables;
mod swift_exposure;
mod templates;
pub(crate) mod test_calls;
mod type_imports;
mod verilog;
mod vue;
mod zig_paths;

pub(crate) fn resolved_call(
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
mod java_header;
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
pub(crate) use modules::clean as clean_path;
pub(crate) use modules::{go_targets, rust_import_names, rust_targets};
mod python;
mod python_modules;
mod reach;
use reach::{
    bare_methods, dart_on, kotlin_receiver, kotlin_receiver_spelling, Lookup, Reach, Receiver,
};
mod references;
pub(crate) mod routes;
mod ruby;
pub(crate) mod scip;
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
    [
        "js", "jsx", "ts", "tsx", "ets", "vue", "svelte", "astro", "mjs", "cjs", "mts", "cts",
    ]
    .iter()
    .any(|s| ext.eq_ignore_ascii_case(s))
}
fn js(language: &str) -> bool {
    matches!(
        language,
        "JavaScript" | "TypeScript" | "Vue" | "Svelte" | "Astro"
    )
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
            | "Objective-C++"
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
            | "Svelte"
            | "Astro"
            | "Zig"
            | "Zsh"
    )
}
// The text every relation scan of a file reads. A Luau or ArkTS file the
// base grammar rejects is read through its dialect projection, computed
// once per file, so the calls inside Luau interpolations are scanned and
// `import lazy` reads as an import.
//
// PHP symbol and namespace spans use raw byte offsets. In legacy files
// a replacement character can expand a single byte, shifting every later
// block. Mask only malformed bytes and preserve the rest of the source.
fn edge_source(file: &File) -> std::borrow::Cow<'_, str> {
    let projected = file.relation_text.get_or_init(|| {
        crate::syntax::dialect::relation_text(&file.language, &file.path, &file.content)
            .map(|text| String::from_utf8_lossy(&text).into_owned())
    });
    if let Some(text) = projected {
        return text.as_str().into();
    }
    if file.language != "PHP" {
        return String::from_utf8_lossy(&file.content);
    }
    if let Ok(text) = std::str::from_utf8(&file.content) {
        return text.into();
    }
    let mut text = String::with_capacity(file.content.len());
    for chunk in file.content.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|_| ' '));
    }
    text.into()
}

// The tree-read code of a file's top level (`receiver_code::read`) with the
// declarations and the sites other passes consumed blanked as in `top`.
fn top_level_receiver_code(f: &File, top: &str) -> Option<String> {
    let mut code = crate::syntax::receiver_code::read(&f.path, &f.language, &f.content)?;
    if code.len() != top.len() {
        return None;
    }
    for (c, t) in code.iter_mut().zip(top.bytes()) {
        if t == b' ' && !c.is_ascii_whitespace() {
            *c = b' ';
        }
    }
    String::from_utf8(code).ok()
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
    resolve_masked_with_sites(inv, emit, masks, handled, None)
}

pub(crate) fn resolve_masked_with_sites(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    masks: &HashMap<String, Vec<(usize, usize)>>,
    handled: &HashSet<String>,
    site_sink: Option<&scip::Sink<'_>>,
) -> Vec<Diagnostic> {
    crate::gradle::resolve(inv, emit);
    crate::legacy::resolve(inv, emit);
    crate::dotnet::resolve(inv, emit);
    crate::fallback::scripts::resolve(inv, emit);
    crate::matlab::resolve(inv, emit);
    verilog::resolve(inv, emit);
    solidity::resolve(inv, emit);
    if inv.full {
        markdown::resolve(inv, emit);
    }
    let modules = modules::Modules::new(inv);
    let type_imports = &modules.type_imports;
    let mut initializers = modules.python_initializers(site_sink.is_some());
    let templates = templates::Index::new(inv);
    let mut vue = vue::Vue::new(inv, &modules);
    vue.script_members(inv, emit);
    let mut vue_scripts = std::mem::take(&mut vue.scripts);
    let go = inv.files.iter().any(|f| f.language == "Go").then(|| {
        let mut go = full_go::Index::new(inv);
        go.index_dispatch(inv, masks, emit, site_sink);
        go
    });
    let c = inv.full.then(|| full_c::Index::new(inv, &type_imports.cpp));
    let mut failures = modules.js_maps.failures.clone();
    if inv.full {
        let tables = sql_tables::Tables::new(inv);
        for f in inv.files.iter().filter(|f| !f.skip && f.language == "SQL") {
            if let Err(failure) = tables.resolve(f, emit) {
                failures.push(failure);
            }
        }
    }
    use crate::syntax::js_scopes::{ComponentScript, Scan, ScopeRequest};
    let mut exports = Vec::new();
    let mut timed_out = HashSet::new();
    let prepare = |f: &File,
                   source: &str,
                   namespace: bool,
                   instances: bool,
                   failures: &mut Vec<Diagnostic>,
                   skip_scope: bool,
                   script: Option<ComponentScript<'_>>,
                   bindings: &imports::Bindings<'_>| {
        let mut stores = vue.store_imports(f, bindings);
        let mut tests = (inv.full
            && matches!(f.language.as_str(), "JavaScript" | "TypeScript")
            && specs::test_path(&f.path))
        .then(|| {
            specs::Specs::new(bindings.iter().map(|(local, b)| {
                (
                    local.as_str(),
                    b.member.as_deref().unwrap_or(local),
                    b.raw.first().map_or("", String::as_str),
                )
            }))
        });
        let mut collisions = js_calls::collisions(f, bindings);
        if let Some(ComponentScript::SvelteInstance(_, declarations)) = &script {
            collisions.extend(declarations.iter().map(|s| s.name.as_str()));
        }
        let aliases = inv.full
            && matches!(f.language.as_str(), "JavaScript" | "TypeScript")
            && (source.contains("class") && (source.contains("this") || source.contains("static"))
                || re!(r"\bconst\s+[\w$]+\s*(?::\s*[\w$]+\s*)?=\s*this\s*(?:[;,}/\n]|$)")
                    .is_match(source));
        // Components are resolved against byte-preserving script masks,
        // including separate views for module and instance code in Svelte.
        let mut validation = (site_sink.is_some()
            && matches!(f.language.as_str(), "Vue" | "Svelte" | "Astro")
            && !f.content.trim_ascii().is_empty())
        .then(Box::<crate::syntax::call_sites::Validation>::default);
        let scan = if !skip_scope
            && (namespace
                || aliases
                || !collisions.is_empty()
                || !stores.factories.is_empty()
                || tests.is_some())
        {
            let track = (!stores.factories.is_empty()).then_some(&mut stores);
            Scan::new_with_validation(
                f,
                ScopeRequest {
                    collisions: &collisions,
                    aliases,
                    receivers: instances
                        || inv.full
                            && !collisions.is_empty()
                            && (f.language == "JavaScript"
                                || f.language == "TypeScript"
                                    && bindings.values().any(|b| b.js_whole_require)),
                    instances,
                },
                inv.scope_timeout.as_ref(),
                failures,
                track,
                tests.as_mut(),
                script,
                validation.as_deref_mut(),
            )
        } else {
            if let Some(facts) = validation.as_deref_mut() {
                Scan::validate_component(f, inv.scope_timeout.as_ref(), failures, facts);
            }
            None
        };
        (stores, tests, scan, validation)
    };
    let mut js_scans = js_calls::Scans::new();
    // Reopened namespaces, JSX and Vue need a workspace-wide index.
    // Buffer their imports to share one walk even on timeout.
    let mut prepared = HashMap::new();
    // Classes with a base need only import declarations before the main
    // pass. Build stores, lexical scans and relation evidence at emission.
    let mut deferred = HashMap::new();
    for f in &inv.files {
        if f.skip || f.svelte_module.is_some() {
            continue;
        }
        let instances = inv.full && Scan::needs_instances(f);
        if !(Scan::needs_namespace(f)
            || Scan::is_jsx(f)
            || !f.template_tags.is_empty()
            || vue_scripts.contains_key(f.path.as_str()))
        {
            // Ordinary exporters need only cross-file facts now. Stream their
            // imports and build local scopes on demand at their own turn.
            if instances {
                if let Some(summary) =
                    Scan::export_summary(f, inv.scope_timeout.as_ref(), &mut failures)
                {
                    exports.push((f, summary));
                } else {
                    timed_out.insert(f.path.as_str());
                }
            }
            if inv.full && full_calls::has_bases(f) {
                let declarations = imports::declarations(f, &edge_source(f), &modules, true);
                if !declarations.0.is_empty() {
                    deferred.insert(f.path.as_str(), declarations);
                }
            }
            continue;
        }
        let mut imports = Vec::new();
        let source = edge_source(f);
        let bindings = imports::scan(f, &source, &modules, &mut |r| imports.push(r));
        let (stores, tests, scan, validation) = prepare(
            f,
            &source,
            true,
            instances,
            &mut failures,
            false,
            vue_scripts
                .get_mut(f.path.as_str())
                .map(ComponentScript::Vue),
            &bindings,
        );
        if let Some(mut scan) = scan {
            if instances {
                exports.push((f, std::mem::take(&mut scan.exports)));
            }
            js_scans.insert(f.path.as_str(), scan);
        }
        prepared.insert(
            f.path.as_str(),
            (bindings, stores, tests, imports, validation),
        );
    }

    // Files whose module facts could not be parsed, reported in path order.
    let scope_failures = std::cell::RefCell::new(std::collections::BTreeMap::new());
    // Each JavaScript or TypeScript file's module facts, among them where
    // it declares global names, parsed once for the hierarchy and calls.
    let js_scripts = std::cell::RefCell::new(HashMap::new());
    let mut extra = inv.full.then(|| {
        full_calls::Index::new(
            inv,
            &vue,
            &modules,
            &mut failures,
            &scope_failures,
            &js_scripts,
            |path| {
                prepared
                    .get(path)
                    .map(|p| &p.0)
                    .or_else(|| deferred.get(path).map(|p| &p.0))
            },
        )
    });
    let apex = apex::Index::new(inv);
    let powershell = powershell::Index::new(inv);
    if let Some(index) = extra.as_mut() {
        for (f, summary) in exports {
            index.prepare_js_constructors(f, &modules, summary);
        }
        for (i, f) in inv
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.skip && f.language == "Python")
        {
            if let Some(scopes) = index.prepare_python(f, initializers.remove(&i)) {
                initializers.insert(i, scopes);
            }
        }
    }
    let fsharp = fsharp::Project::new(inv);
    let pascal = crate::pascal::Project::new(inv);
    let erlang_modules: HashSet<_> = inv
        .files
        .iter()
        .filter(|f| f.language == "Erlang")
        .flat_map(|f| f.symbols.iter())
        .filter(|s| s.kind == "module")
        .map(|s| (s.file_path.as_str(), s.name.as_str()))
        .collect();
    let ocaml_files = ocaml::files(&inv.files);
    let global = index(
        inv.files
            .iter()
            .filter(|f| scans(&f.language) || inv.full && f.language == "C++")
            .flat_map(|f| modules.workspace_symbols(f)),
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
    // Each Python file's from-imports, parsed once per snapshot.
    let python_imports = std::cell::RefCell::new(HashMap::new());
    // The C# files' lexical scopes, parsed once per snapshot.
    let csharp_trees = full_calls::CsharpTrees::new(inv);
    let reach_types = reach::Types::new(inv, type_imports);
    // Each Rust file's chained calls and return types, parsed once per
    // snapshot.
    let rust_facts = std::cell::RefCell::new(HashMap::new());
    // The names the repository's `macro_rules!` macros declare.
    let rust_macros = std::cell::OnceCell::new();
    let mut pending = flows::Pending::new(inv);
    // Resolve each Svelte script independently. Keep a single file ordinal
    // for data flows and allocate the two masks only while visiting that file.
    let files = inv.files.iter().enumerate().flat_map(|(i, file)| {
        let split = file.svelte_module.is_some();
        std::iter::once(split)
            .chain(split.then_some(false))
            .map(move |module| (i, file, module))
    });
    let mut module_sites = None;
    let mut script_imports = imports::ImportSpecs::default();
    let mut module_bindings: Option<imports::Bindings<'_>> = None;
    let mut template_imports = Vec::new();
    for (index_file, original, module) in files {
        if index_file > 0 && (original.svelte_module.is_none() || module) {
            pending.flush(index_file - 1, emit);
        }
        // These languages bind only through their own resolvers.
        if original.skip
            || matches!(
                original.language.as_str(),
                "Verilog" | "SystemVerilog" | "MATLAB"
            )
        {
            continue;
        }
        if original.language == "Pascal" {
            pascal.scan(original, emit);
            continue;
        }
        if original.language == "Apex" {
            apex.resolve(original, emit);
            continue;
        }
        if original.language == "PowerShell" {
            powershell.resolve(original, emit);
            continue;
        }
        // Replay before the ordinary observers, in the same file slot.
        // The pending-flow flush above must also run for an empty replay.
        let mut file_rows = crate::incremental::rows(original, 0);
        if crate::incremental::replay(original, &mut file_rows, &mut |mut r| {
            if r.flow_file != 0 {
                pending.reposition(index_file, &mut r);
            }
            emit(r)
        }) {
            continue;
        }
        let emit = &mut |r| crate::incremental::capture(&mut file_rows, emit, r);
        let scope = original
            .svelte_module
            .as_ref()
            .map(|range| crate::fallback::components::scope(original, range, module));
        // The module's top-level callables participate in instance lookup,
        // but only the module pass scans their bodies or emits their edges.
        let inherited: Vec<_> = original
            .svelte_module
            .as_ref()
            .filter(|_| !module)
            .into_iter()
            .flat_map(|range| {
                original.symbols.iter().filter(|s| {
                    range.contains(&s.source_start_byte)
                        && !s.local
                        && matches!(s.kind.as_str(), "function" | "class")
                })
            })
            .collect();
        let f = scope.as_ref().unwrap_or(original);
        let source = edge_source(f);
        if matches!(f.language.as_str(), "Blade" | "Liquid" | "Razor") {
            if f.language == "Razor" {
                imports::scan(f, &source, &modules, emit);
            }
            templates.resolve(f, &source, inv.full, emit);
            continue;
        }
        let (bindings, mut stores, tests, validation) =
            if let Some((bindings, stores, tests, imports, validation)) =
                prepared.remove(f.path.as_str())
            {
                imports.into_iter().for_each(&mut *emit);
                (bindings, stores, tests, validation)
            } else {
                let mut bindings = if let Some((bindings, specs)) = deferred.remove(f.path.as_str())
                {
                    imports::emit_specs(f, &modules, specs, emit);
                    bindings
                } else if scope.is_some() {
                    // Bind the two scripts separately, but classify each
                    // file import once. An eager site can be in either one.
                    let (bindings, specs) = imports::declarations(f, &source, &modules, true);
                    script_imports.extend(specs);
                    if !module {
                        imports::emit_specs(f, &modules, std::mem::take(&mut script_imports), emit);
                    }
                    bindings
                } else {
                    imports::scan(f, &source, &modules, emit)
                };
                if let Some(outer) = module_bindings.take() {
                    for (local, binding) in outer {
                        bindings.entry(local).or_insert(binding);
                    }
                }
                if scope.is_some() {
                    js_scans.remove(original.path.as_str());
                }
                let (stores, tests, scan, validation) = prepare(
                    f,
                    &source,
                    scope.is_some(),
                    false,
                    &mut failures,
                    timed_out.contains(f.path.as_str()),
                    scope.as_ref().map(|_| {
                        if module {
                            template_imports.clear();
                            ComponentScript::SvelteModule(&mut template_imports)
                        } else {
                            ComponentScript::SvelteInstance(&template_imports, &inherited)
                        }
                    }),
                    &bindings,
                );
                if let Some(scan) = scan {
                    js_scans.insert(original.path.as_str(), scan);
                }
                (bindings, stores, tests, validation)
            };
        let lines = std::cell::OnceCell::new();
        let offsets = || {
            lines.get_or_init(|| {
                std::iter::once(0)
                    .chain(source.match_indices('\n').map(|(i, _)| i + 1))
                    .collect::<Vec<usize>>()
            })
        };
        // SCIP columns use the decoded UTF-8 text. The original on-disk
        // byte count can differ for UTF-16 or Windows-1252 sources.
        // Reject lossy or length-changing source views.
        let sink = site_sink.filter(|_| {
            (scans(&f.language) || matches!(f.language.as_str(), "C" | "C++"))
                && std::str::from_utf8(&f.content).is_ok()
                && f.content.len() == source.len()
        });
        let positions = sink.map(|_| {
            let mut sites = scip::Sites::new(f, &source, offsets());
            if let Some(facts) = validation.as_deref() {
                sites.component_validation(facts);
            }
            if let Some(batch) = module_sites.take() {
                sites.resume(batch);
            }
            sites
        });
        let sites = positions.as_ref();
        let direct = modules.module_calls(f, &global, &source, emit, sites);
        let store = vue.bindings(f);
        if f.language == "F#" {
            fsharp.scan(f, &source, index_file, &mut pending, emit, sites);
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let c = c
            .as_ref()
            .filter(|_| matches!(f.language.as_str(), "C" | "C++"))
            .zip(extra.as_ref())
            .map(|(index, calls)| index.resolver(calls, &reach_types));
        let go = go.as_ref().filter(|_| f.language == "Go");
        let mut literals = go.map_or_else(Default::default, |go| go.composites(f, sites, inv.full));
        let go = go.filter(|_| inv.full);
        if let Some(index) = go {
            index.values(f, &source, emit, sites);
        }
        if !scans(&f.language) && !inv.full {
            continue;
        }
        let file = index(f.symbols.iter().chain(inherited));
        let children = f
            .symbols
            .iter()
            .map(|s| (s.container_id.as_str(), s.name.as_str()))
            .chain(dart::local_declarers(f))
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
            vue_renders = vue.templates(
                inv,
                &modules,
                f,
                &bindings,
                &stores,
                &vue_scripts,
                emit,
                sites,
            );
        }
        let offsets = offsets();
        let calls = Calls {
            sites,
            line_starts: offsets,
            type_imports,
            modules: &modules,
            stores: &stores,
            js: &js_scans,
            file,
            global: &global,
            foreign: &foreign,
            children,
            bindings: &bindings,
            supers: extra.as_ref().map(|index| &index.supers),
            reach_types: &reach_types,
            by_id: Default::default(),
            bare_facts: Default::default(),
            unmodelled_text: Default::default(),
            caller_reach: Default::default(),
            unjudged: inv.unjudged_bare_calls,
            python_stars: Default::default(),
            js_scripts: &js_scripts,
            scope_timeout: inv.scope_timeout.as_ref(),
            scope_failures: &scope_failures,
            python_imports: &python_imports,
            source: f,
            lexical: Default::default(),
            csharp_trees: &csharp_trees,
            csharp_bases: Default::default(),
            csharp_verbatim: Default::default(),
            objc: Default::default(),
            zig_sites: Default::default(),
            alias_gate: Default::default(),
            rust_facts: &rust_facts,
            rust_macros: &rust_macros,
            dart_locals: Default::default(),
            py_values: Default::default(),
            php_included: if f.language == "PHP" {
                modules.php_included(f)
            } else {
                Vec::new()
            },
            py: (f.language == "Python"
                && (inv.full
                    || source.contains("import")
                    || f.symbols
                        .iter()
                        .any(|s| matches!(s.kind.as_str(), "method" | "class"))
                    || f.symbols
                        .windows(2)
                        .any(|s| s[0].end_line >= s[1].relation_start())))
            .then(|| {
                initializers.remove(&index_file).unwrap_or_else(|| {
                    crate::syntax::python_scopes::Scopes::new_with_sites(
                        &source,
                        &f.symbols,
                        sites.is_some(),
                    )
                })
            }),
        };
        if f.language == "Objective-C++" {
            calls.objcpp_calls(extra.as_ref(), emit);
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let mut renders = js_scans
            .get(f.path.as_str())
            .map(|scan| jsx::Renders::new(f, &scan.renders, &global, &modules, sites))
            .unwrap_or_default();
        // All call producers, including the full-profile receiver pass,
        // must see pending render sites before the stream drops duplicates.
        let downstream = &mut *emit;
        let emit = &mut |mut relation| {
            renders.merge(&mut relation);
            literals.merge(&mut relation);
            downstream(relation)
        };
        let haskell_imports = (f.language == "Haskell").then(|| haskell::Imports::new(&source));
        let ocaml_scope = (f.language == "OCaml")
            .then(|| ocaml::scope(&f.path, &source, &f.symbols, &ocaml_files));
        let mut top = direct.as_bytes().to_vec();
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
        // All call producers must see the same exclusions, including the
        // file-level scan. Routes and services still need unmodified strings.
        let filtered = crate::syntax::call_sites::filtered(f, &source);
        if let Some(code) = &filtered {
            top.copy_from_slice(code.as_bytes());
        }
        let constants = std::cell::OnceCell::new();
        let component = f
            .symbols
            .iter()
            .find(|s| s.kind == "component" && js(&f.language));
        // Symbols that share a line with a sibling, such as members of a
        // one-line Rust impl, are scanned by their exact byte range so one
        // member's declaration is not read as a call from the other.
        let shared = shared_lines(&f.symbols);
        for (index, from) in f.symbols.iter().enumerate() {
            // A namespace owns declarations, but it is not executable. Keep
            // top-level expressions visible to the file and its scoped passes.
            if from.kind == "namespace" && matches!(f.language.as_str(), "PHP" | "C++") {
                continue;
            }
            if component.is_some()
                && matches!(from.kind.as_str(), "document" | "component" | "element")
            {
                continue;
            }
            // Lua table initializers also run at file scope. Scanning the
            // module would duplicate the calls inside its function fields.
            if matches!(f.language.as_str(), "Go" | "Python") && from.kind == "variable"
                || f.language == "Lua" && from.kind == "module"
            {
                continue;
            }
            let range = if (js(&f.language)
                || matches!(
                    f.language.as_str(),
                    "Julia"
                        | "OCaml"
                        | "Dart"
                        | "C#"
                        | "C"
                        | "C++"
                        | "Clojure"
                        | "ClojureScript"
                        | "Kotlin"
                        | "Scala"
                        | "PHP"
                        | "SQL"
                )
                || shared.contains(&index)
                // A Lua member can share a line with a table initializer.
                || f.language == "Lua" && !from.container_id.is_empty()
                // A block symbol can share its lines with file-level code.
                || matches!(f.language.as_str(), "Ruby" | "Zig")
                    && matches!(from.kind.as_str(), "task" | "test"))
                && from.source_start_byte < from.source_end_byte
                && from.source_end_byte <= source.len()
            {
                from.source_start_byte..from.source_end_byte
            } else {
                // Leave decorators visible to the file scan if syntax recovery
                // could not build a separate class-body scan.
                let first = if f.language == "Python"
                    && from.kind == "class"
                    && calls
                        .py
                        .as_ref()
                        .is_some_and(|s| s.class_bodies.contains_key(&from.id))
                {
                    from.start_line
                } else {
                    from.relation_start()
                };
                let Some(&start) = offsets.get(first.wrapping_sub(1)) else {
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
            let owner = calls.py.as_ref().and_then(|py| {
                python::owner_block(block, range.start, from, &f.symbols[index + 1..], py)
            });
            // Keep Python nested headers visible to parameter-flow analysis,
            // while limiting both direct and receiver calls to their owner.
            let executable = filtered
                .as_deref()
                .and_then(|s| s.get(range.clone()))
                .unwrap_or(block);
            // A named block's own calls: the body of a block nested in it (a
            // task a task registers) runs only when that block runs, and a
            // function or class declared in a class static block runs only
            // when called. Its header stays with the enclosing block.
            let static_block = js(&f.language) && from.kind == "block";
            let nested: Vec<_> = if static_block
                || matches!(f.language.as_str(), "Ruby" | "Zig")
                    && matches!(from.kind.as_str(), "task" | "test")
            {
                f.symbols
                    .iter()
                    .filter(|s| {
                        (static_block || matches!(s.kind.as_str(), "task" | "test"))
                            && s.id != from.id
                            && range.start <= s.source_start_byte
                            && s.source_end_byte <= range.end
                    })
                    .map(|s| s.source_start_byte - range.start..s.source_end_byte - range.start)
                    .collect()
            } else {
                Vec::new()
            };
            let own = |text: &str| -> Option<String> {
                if nested.is_empty() {
                    return None;
                }
                let mut bytes = text.as_bytes().to_vec();
                for r in &nested {
                    for c in bytes.get_mut(r.clone()).into_iter().flatten() {
                        if *c != b'\n' {
                            *c = b' ';
                        }
                    }
                }
                String::from_utf8(bytes).ok()
            };
            let own_executable = own(executable);
            let call_block = owner
                .as_deref()
                .or(own_executable.as_deref())
                .unwrap_or(executable);
            let java = extra
                .as_ref()
                .filter(|_| f.language == "Java")
                .and_then(|idx| calls.java_receivers(idx, from, call_block, range.start, emit));
            let call_block = java.as_deref().unwrap_or(call_block);
            if f.language == "Erlang" {
                specialists::scan(f, range.clone(), sites, emit, |emit| {
                    erlang::scan(from, block, &global, &erlang_modules, emit)
                });
            } else if let Some(imports) = &haskell_imports {
                specialists::scan(f, range.clone(), sites, emit, |emit| {
                    imports.scan(from, block, &global, emit)
                });
            } else if let Some(scope) = &ocaml_scope {
                specialists::scan(f, range.clone(), sites, emit, |emit| {
                    ocaml::scan(from, executable, &global, scope, inv.full, emit)
                });
            } else if f.language == "Python" && from.kind == "class" {
                if let Some(body) = calls.py.as_ref().and_then(|s| s.class_bodies.get(&from.id)) {
                    calls.scan_profile(extra.as_ref(), Some(from), body, range.start, emit);
                }
            } else if !is_type(from) {
                if let Some(go) = go {
                    // Interface method specs and calls of locals are excluded.
                    go.scan(f, Some(from), executable, range.start, emit, sites);
                } else if let Some(c) = c {
                    c.scan(
                        f,
                        Some(from),
                        call_block,
                        &calls.children,
                        emit,
                        range.start,
                        sites,
                    );
                } else if scans(&f.language) {
                    // Module resolution masks consumed callees. Other languages
                    // use their syntax exclusions and Python owner ranges.
                    let own_direct = f
                        .module_sites
                        .as_ref()
                        .and_then(|_| own(&direct[range.clone()]));
                    let direct_block = if f.module_sites.is_some() {
                        own_direct.as_deref().unwrap_or(&direct[range.clone()])
                    } else {
                        call_block
                    };
                    calls.scan_profile(extra.as_ref(), Some(from), direct_block, range.start, emit);
                }
            }
            if inv.full {
                if !is_type(from) && from.kind != "module" {
                    flows::scan(
                        from,
                        executable,
                        |name| calls.scoped_use(Some(from), name).is_some(),
                        |name, offsets, masked| {
                            if from.language == "PHP" {
                                return calls.php_flow_targets(from, name, offsets, masked);
                            }
                            if let Some(go) = go {
                                go.targets(from, name)
                            } else if let Some(c) = c {
                                c.targets(from, name, range.start, offsets)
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
                    (&f.symbols, offsets),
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
                    offsets,
                    &constants,
                    store.is_some(),
                    emit,
                );
                if let Some(go) = go {
                    go.receivers(f, from, block, range.start, &bindings, emit, sites);
                } else if f.language == "C++" || c.is_none() && scans(&f.language) {
                    // A scoped Elixir alias can also name an unrelated
                    // module. Do not re-resolve a consumed call by spelling.
                    let block = if f.language == "Elixir" {
                        &direct[range.clone()]
                    } else {
                        call_block
                    };
                    if f.language == "Objective-C" {
                        calls.objc_messages(extra, from, range.clone(), emit);
                    }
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
        if let Some(scope) = &ocaml_scope {
            // Each item is its own range, so a reference position is taken
            // only from the item that made the call. Its code has the same
            // exclusions as a function body, so a local binding shadows.
            let code = filtered.as_deref().unwrap_or(&source);
            for item in ocaml::top_level_items(f, &source) {
                specialists::scan(f, item.clone(), sites, emit, |emit| {
                    ocaml::scan_item(f, code, item, &global, scope, inv.full, emit)
                });
            }
        }
        if matches!(f.language.as_str(), "Erlang" | "Haskell" | "OCaml") {
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let mut top = String::from_utf8(top).unwrap();
        // Declaration lines without a symbol to mask them. The receiver pass
        // reads file offsets, so it always sees them blanked in place.
        let stubs = if js(&f.language) {
            Some(re!(
                r"(?m)^[ \t\r]*(?:export\s+)?(?:(?:public|private|protected|readonly|static|abstract|override|declare|async)\s+)*[A-Za-z_$][A-Za-z0-9_$]*\s*(?:<[^>{}\n]*>)?\([^{};\n]*\)\s*:\s*[^{};\n]+;?\s*$"
            ))
        } else if f.language == "Python" {
            // Ellipsis stubs have no symbol to mask their declaration line.
            Some(re!(
                r"(?m)^[ \t\r]*(?:async[ \t]+)?def[ \t]+[A-Za-z_][A-Za-z0-9_]*[ \t]*\([^{}\n]*\)[ \t]*(?:->[^:\n]+)?:[ \t]*\.\.\.[ \t\r]*$"
            ))
        } else {
            None
        };
        // Only Python stubs shorten `top` before the receiver pass reads it.
        let mut receiver_top = None;
        if let Some(stub) = stubs {
            let blank = |top: &str| {
                stub.replace_all(top, |m: &regex::Captures| " ".repeat(m[0].len()))
                    .into_owned()
            };
            top = if sites.is_some() {
                blank(&top)
            } else {
                if f.language == "Python" {
                    receiver_top = Some(blank(&top));
                }
                stub.replace_all(&top, "").into_owned()
            };
        }
        if let Some(go) = go {
            go.scan(f, None, &top, 0, emit, sites);
        } else if let Some(c) = c {
            c.scan(f, None, &top, &calls.children, emit, 0, sites);
        } else if scans(&f.language) {
            if inv.full {
                if let Some(owner) = component.filter(|_| f.language == "Vue") {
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
            let mut seen = HashSet::new();
            calls.scan_profile(extra.as_ref(), None, &top, 0, &mut |mut r| {
                if let Some(owner) = component.filter(|_| r.from_id == f.id) {
                    r.from_id = owner.id.clone();
                    vue_renders.merge(&mut r);
                } else if r.from_id == f.id {
                    seen.insert((r.kind.clone(), r.to_id.clone()));
                }
                emit(r)
            });
            // Receiver calls outside every declaration, such as
            // `Widget.tally` in a script, belong to the file. The syntax tree
            // decides which of them are calls (see `receiver_code`); the
            // shared receiver resolver decides their targets. JavaScript and
            // its dialects resolve their top-level receivers above, and a
            // language without a tree here gives none.
            if let Some(extra) = extra.as_ref() {
                let top = receiver_top.as_deref().unwrap_or(&top);
                if let Some(code) = top_level_receiver_code(f, top) {
                    // A PHP namespace section is read with its own scope.
                    let sections = if f.language == "PHP" {
                        type_imports.php_sections(&f.path, code.len())
                    } else {
                        vec![0..code.len()]
                    };
                    for section in sections {
                        // The syntax mask leaves only real receiver operators.
                        // Skip empty intervals between consecutive PHP imports.
                        if f.language == "PHP"
                            && code
                                .get(section.clone())
                                .is_none_or(|part| !part.contains("::") && !part.contains("->"))
                        {
                            continue;
                        }
                        let mut text = code.clone().into_bytes();
                        for (i, b) in text.iter_mut().enumerate() {
                            if !section.contains(&i) && *b != b'\n' {
                                *b = b' ';
                            }
                        }
                        if let Ok(text) = String::from_utf8(text) {
                            calls.top_level_receivers(extra, &text, section.start, &seen, emit);
                        }
                    }
                }
            }
            // Finish top-level calls (including Vue renders) before class edges.
            vue_renders.flush(emit);
        }
        if let Some(index) = &extra {
            index.inheritance(&calls, emit);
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
        literals.flush(downstream);
        if let Some((sites, sink)) = positions.zip(sink) {
            if module {
                // Both script masks preserve original byte offsets. The paired
                // Svelte scopes must share one cap per component edge.
                module_sites = Some(sites.pause());
            } else {
                sites.flush(sink);
            }
        }
        if module {
            // The paired instance is next in the same file. Its own
            // declarations and imports take precedence over this outer scope.
            module_bindings = Some(bindings);
        }
        if let Some(index) = extra.as_mut().filter(|_| f.language == "Java") {
            index.finish_java_file(&f.path);
        }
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
    failures.extend(inv.files.iter().filter_map(|f| {
        f.namespace_sites
            .get()?
            .as_ref()
            .err()
            .map(|d| (**d).clone())
    }));
    failures.extend(scope_failures.into_inner().into_values());
    // After the ordinary scans: an edge they already emit keeps their row,
    // and this pass adds only what they do not resolve.
    failures.extend(references::resolve(inv, emit));
    failures
}

/// Indexes of symbols that share their first or last line with a sibling
/// that neither contains them nor is contained in them.
fn shared_lines(symbols: &[Symbol]) -> HashSet<usize> {
    let mut starts: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut ends: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, s) in symbols.iter().enumerate() {
        starts.entry(s.start_line).or_default().push(i);
        ends.entry(s.end_line).or_default().push(i);
    }
    let nested = |a: &Symbol, b: &Symbol| {
        a.source_start_byte <= b.source_start_byte && b.source_end_byte <= a.source_end_byte
    };
    let mut shared = HashSet::new();
    for (i, s) in symbols.iter().enumerate() {
        let touching = starts
            .get(&s.end_line)
            .into_iter()
            .chain(ends.get(&s.start_line))
            .flatten()
            .map(|&j| &symbols[j]);
        if touching
            .into_iter()
            .any(|o| o.id != s.id && o.source_end_byte > 0 && !nested(o, s) && !nested(s, o))
        {
            shared.insert(i);
        }
    }
    shared
}

/// Reason and evidence kind of a direct recursion edge, the mark every
/// consumer reads to leave it out of caller and dependent counts.
pub(crate) const RECURSIVE: &str = "recursive";
const RECURSIVE_REASON: &str = "direct recursion: call expression resolved to the caller itself";

/// Whether `r` is a call of a symbol to itself carrying the recursive mark,
/// the one test every pass and the host apply to leave it out of counts.
pub(crate) fn recursive(r: &Relation) -> bool {
    matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
        && r.from_id == r.to_id
        && r.evidence.first().is_some_and(|e| e.kind == RECURSIVE)
}

/// Puts the recursive mark first on a call `r` of `from` to itself, so any
/// pass that emits a self-call (a call scan, a component rendering itself)
/// marks it alike. Any other relation is left unchanged.
pub(crate) fn mark_recursive(r: &mut Relation, from: &Symbol) {
    if !matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS" | "ASYNC_CALLS")
        || r.from_id != r.to_id
        || r.from_id != from.id
        || recursive(r)
    {
        return;
    }
    r.evidence.insert(
        0,
        Evidence::new(
            RECURSIVE,
            &from.file_path,
            from.start_line,
            from.end_line,
            &from.name,
        ),
    );
}

/// A file's symbols by id, and its types by name.
#[derive(Default)]
struct FileTypes {
    by_id: HashMap<String, usize>,
    by_name: HashMap<String, Vec<usize>>,
}

impl FileTypes {
    fn new(symbols: &[Symbol]) -> Self {
        let mut out = Self::default();
        for (i, s) in symbols.iter().enumerate() {
            out.by_id.insert(s.id.clone(), i);
            if is_type(s) {
                out.by_name.entry(s.name.clone()).or_default().push(i);
            }
        }
        out
    }
}

/// What the bare-call reach rule knows of one caller (see `Calls::bare_reaches`).
struct CallerReach {
    // False where the caller's bare calls keep their eligibility by name.
    judged: bool,
    reach: Reach,
    // Rust: the names the caller calls without and with a path.
    unqualified: HashSet<String>,
    qualified: HashSet<String>,
}

struct Calls<'a> {
    sites: Option<&'a scip::Sites<'a>>,
    line_starts: &'a [usize],
    type_imports: &'a type_imports::Index<'a>,
    modules: &'a modules::Modules<'a>,
    stores: &'a crate::syntax::js_scopes::stores::Stores<'a>,
    js: &'a js_calls::Scans<'a>,
    py: Option<crate::syntax::python_scopes::Scopes>,
    source: &'a File,
    file: ByName<'a>,
    children: HashSet<(&'a str, &'a str)>,
    global: &'a ByName<'a>,
    foreign: &'a [&'a Symbol],
    bindings: &'a imports::Bindings<'a>,
    // Every resolved supertype by type id, from the full profile's
    // hierarchy; None in the fast profile.
    supers: Option<&'a HashMap<&'a str, Vec<&'a str>>>,
    // The types of every file, as the bare-call reach rule asks for them.
    reach_types: &'a reach::Types<'a>,
    // This file's symbols by id, its types, and what its syntax tree tells
    // the bare-call reach rule, read on first use.
    by_id: std::cell::OnceCell<FileTypes>,
    bare_facts: std::cell::OnceCell<Option<crate::syntax::bare_calls::Facts>>,
    // Whether this Groovy, Kotlin or Scala file's text shows a construct the reach
    // rule does not model (`Calls::unmodelled_text`).
    unmodelled_text: std::cell::OnceCell<bool>,
    // The reach rule's facts of the last caller asked about, by its id.
    caller_reach: std::cell::RefCell<Option<(String, std::rc::Rc<CallerReach>)>>,
    // Leave every bare call eligible by name (`Inventory::unjudged_bare_calls`).
    unjudged: bool,
    // Files this PHP source includes. Their global functions are loaded.
    php_included: Vec<usize>,
    // Lexical scopes of Rust and Java files, parsed on first use.
    lexical:
        std::cell::RefCell<HashMap<String, Option<std::rc::Rc<crate::syntax::lexical::Scopes>>>>,
    // Those of the C# files, and what they tell, shared by every source file.
    csharp_trees: &'a full_calls::CsharpTrees<'a>,
    // The direct bases of C# types by full path, resolved on first use,
    // whether one of them could not be resolved, and whether resolving
    // them met a name written verbatim.
    csharp_bases: std::cell::RefCell<HashMap<String, std::rc::Rc<(Vec<String>, bool, bool)>>>,
    // Whether the C# type-path lookup under way met a name written verbatim.
    csharp_verbatim: std::cell::Cell<bool>,
    python_stars: std::cell::OnceCell<full_calls::PythonStars>,
    js_scripts:
        &'a std::cell::RefCell<HashMap<String, Option<crate::syntax::js_scopes::ModuleFacts>>>,
    scope_timeout: Option<&'a (u64, String)>,
    scope_failures: &'a std::cell::RefCell<std::collections::BTreeMap<String, Diagnostic>>,
    python_imports: &'a std::cell::RefCell<HashMap<String, Option<full_calls::FromImports>>>,
    // Objective-C message facts of this source file, parsed on first use.
    objc: std::cell::OnceCell<Option<crate::syntax::objc::Facts>>,
    // What the syntax tree decides for each Zig method call on a value in
    // this source file, read on first use.
    zig_sites: std::cell::OnceCell<full_calls::ZigSites>,
    alias_gate: js_calls::AliasGate,
    // Rust chained calls and return types per file, parsed on first use.
    rust_facts: &'a std::cell::RefCell<
        HashMap<String, Option<std::rc::Rc<crate::syntax::rust_receivers::Facts>>>,
    >,
    // The names the repository's `macro_rules!` macros declare, read from
    // every Rust file's facts on first use.
    rust_macros: &'a std::cell::OnceCell<HashSet<String>>,
    // Call sites of this Dart source's local functions, collected on first use.
    dart_locals: std::cell::OnceCell<dart::LocalSites>,
    // Python names the file uses other than as a callee, once per file.
    py_values: std::cell::OnceCell<HashSet<String>>,
}

/// Direct recursion: the edge from the caller to itself, when a bare call
/// to its own name in its body can bind to nothing else. Each call scan
/// drops that name because a scanned block also holds the declaration
/// header; this asks again for the body alone. A call counts only below
/// the header, which ends where the syntax tree's body node starts (or,
/// where the source differs from the normalized signature, at the end of
/// the name token's line), so a header never counts;
/// only outside every declaration nested in the caller, whose calls are
/// its own; and only as a call, never as a callback argument or behind a
/// qualifier (`a::f`, `a->f`, `$a`, `\\f`). The caller must be the only
/// declaration of the name in `same_file`, and the scan must not have found
/// the name `shadowed` by an import, parameter or scope. Only a function of
/// C, Go, Python or Rust qualifies: none of them overloads a function, so
/// no same-named declaration of another file can take the call, whereas a
/// method, a C++ member defined out of line, or a function of a language
/// that overloads or redefines functions may bind elsewhere. Every other use of the name in the body (a
/// local binding such as `f := other`, an assignment, a value reference)
/// leaves the call undecided, so it gives no edge. `block` starts at byte `offset` of `content` and
/// may be masked, keeping its byte positions; `symbols` are the file's.
pub(super) fn recursion(
    from: &Symbol,
    same_file: &[&Symbol],
    shadowed: bool,
    content: &[u8],
    symbols: &[Symbol],
    block: &str,
    offset: usize,
) -> Option<Relation> {
    let lang = from.language.as_str();
    if from.kind != "function"
        || !matches!(lang, "C" | "Go" | "Python" | "Rust")
        // A header read as C can hold a C++ member defined out of line, or
        // a C++ overload declared without a body that the call takes.
        || lang == "C" && (from.qualified_name.contains("::") || from.file_path.ends_with(".h"))
        || shadowed
        || flows::params(from).contains(from.name.as_str())
        || !matches!(same_file, [only] if only.id == from.id)
    {
        return None;
    }
    let source = content.get(from.source_start_byte..from.source_end_byte.min(content.len()))?;
    // The signature is the header up to the body node of the syntax tree;
    // where the source starts with it verbatim, the body follows it, on the
    // same line or not. Otherwise the body starts at the end of the name
    // token's line: as many line breaks after the declaration's first byte
    // as the name lies below its first line, plus one.
    let header = if !from.signature.is_empty() && source.starts_with(from.signature.as_bytes()) {
        from.signature.len()
    } else {
        let below = from.name_line.checked_sub(from.start_line)? + 1;
        source
            .iter()
            .enumerate()
            .filter(|(_, &b)| b == b'\n')
            .nth(below - 1)?
            .0
            + 1
    };
    // A parameter named like the function, such as a C function pointer
    // `int f(int (*f)(int))` that the parameter list does not report,
    // shadows it: the name may appear in the header only once.
    let head = resolver::masked(&String::from_utf8_lossy(source.get(..header)?));
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80;
    let named = head
        .as_bytes()
        .split(|&b| !word(b))
        .filter(|w| *w == from.name.as_bytes())
        .count();
    if named > 1 {
        return None;
    }
    let body = (from.source_start_byte + header).checked_sub(offset)?;
    let text = block.get(body..)?;
    let mut tokens = scip::Tokens::default();
    resolver::scan_names_with_sites(
        text,
        js(lang),
        lang == "Dart",
        false,
        None,
        Some(&mut tokens),
    );
    // The spans of the declarations nested in the caller, merged and sorted
    // once, so each call is looked up rather than tested against every symbol.
    let mut spans: Vec<(usize, usize)> = symbols
        .iter()
        .filter(|s| {
            s.id != from.id
                && from.source_start_byte <= s.source_start_byte
                && s.source_end_byte <= from.source_end_byte
        })
        .map(|s| (s.source_start_byte, s.source_end_byte))
        .collect();
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let nested = |at: usize| {
        let i = merged.partition_point(|&(a, _)| a <= at);
        i > 0 && at < merged[i - 1].1
    };
    let qualified = |at: usize| {
        let before = text.as_bytes()[..at].trim_ascii_end();
        [b"::".as_slice(), b"->", b".", b"\\", b"$"]
            .iter()
            .any(|q| before.ends_with(q))
    };
    let name = from.name.as_bytes();
    // Every whole-word use of the name in the body outside strings and
    // comments: a caller may pass the block unmasked, so it is masked here,
    // keeping byte positions, as the call scan skips literals.
    let masked = resolver::masked(text);
    let bytes = masked.as_bytes();
    let uses: Vec<usize> = (0..bytes.len().saturating_sub(name.len() - 1))
        .filter(|&at| {
            bytes[at..].starts_with(name)
                && !bytes
                    .get(at.wrapping_sub(1))
                    .is_some_and(|&b| at > 0 && word(b))
                && !bytes.get(at + name.len()).is_some_and(|&b| word(b))
        })
        .collect();
    let mut calls = tokens.offsets(&from.name).to_vec();
    // A Rust call with explicit type arguments, `f::<T>(n)`, is a call the
    // generic scan does not read: the name, `::<`, balanced type arguments
    // without parentheses or a block, then `(`.
    if lang == "Rust" {
        for &at in &uses {
            let rest = &bytes[at + name.len()..];
            let Some(args) = rest.trim_ascii_start().strip_prefix(b"::") else {
                continue;
            };
            let Some(args) = args.trim_ascii_start().strip_prefix(b"<") else {
                continue;
            };
            let mut depth = 1usize;
            let mut end = None;
            for (i, &b) in args.iter().enumerate() {
                match b {
                    b'<' => depth += 1,
                    b'>' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(i);
                            break;
                        }
                    }
                    b'(' | b')' | b'{' | b'}' | b';' => break,
                    _ => {}
                }
            }
            if end.is_some_and(|e| args[e + 1..].trim_ascii_start().starts_with(b"(")) {
                calls.push(at);
            }
        }
        calls.sort_unstable();
        calls.dedup();
    }
    let call_set: HashSet<usize> = calls.iter().copied().collect();
    if uses.iter().any(|at| !call_set.contains(at))
        || !calls
            .iter()
            .any(|&at| !tokens.callback(at) && !qualified(at) && !nested(offset + body + at))
    {
        return None;
    }
    let mut r = resolved_call(from, from, 0.92, RECURSIVE_REASON, "file", "exact");
    mark_recursive(&mut r, from);
    Some(r)
}

impl Calls<'_> {
    /// The names this Python file uses anywhere other than right before a
    /// call's `(`: an assignment, a value reference or an attribute
    /// access. Strings and comments are masked; computed once per file.
    fn python_values(&self) -> &HashSet<String> {
        self.py_values.get_or_init(|| {
            let masked = python::mask(&String::from_utf8_lossy(&self.source.content));
            let b = masked.as_bytes();
            let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
            let mut out = HashSet::new();
            let mut i = 0;
            while i < b.len() {
                if !word(b[i]) || b[i].is_ascii_digit() {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < b.len() && word(b[i]) {
                    i += 1;
                }
                let next = b[i..].iter().find(|c| !matches!(c, b' ' | b'\t'));
                if next != Some(&b'(') {
                    out.insert(String::from_utf8_lossy(&b[start..i]).into_owned());
                }
            }
            out
        })
    }

    /// `recursion` for a bare call to `name` in this source file.
    fn recursion(
        &self,
        from: Option<&Symbol>,
        name: &str,
        block: &str,
        offset: usize,
    ) -> Option<Relation> {
        let from = from.filter(|s| s.name == name)?;
        // A Java method shadows a static import of its own name.
        let imported =
            self.bindings.contains_key(name) && !(from.language == "Java" && from.kind == "method");
        let shadowed = imported
            || self
                .py
                .as_ref()
                .is_some_and(|py| !py.generic_allowed(Some(from), name))
            // A Python module can rebind the function anywhere (`f = g`,
            // `f = deco(f)`); a name the file uses other than as a callee
            // is never decided.
            || from.language == "Python" && self.python_values().contains(name)
            // The JavaScript scopes do not record a local `const` that
            // shadows the function, so a JavaScript call is never decided.
            || js(&from.language);
        let same_file = self.file.get(name).map_or(&[][..], Vec::as_slice);
        recursion(
            from,
            same_file,
            shadowed,
            &self.source.content,
            &self.source.symbols,
            block,
            offset,
        )
    }
}

impl Calls<'_> {
    // Keep fast and full direct calls on the same declaration target.
    fn direct_candidate(&self, s: &Symbol) -> bool {
        // C# constructor overloads share their class's name. A new
        // expression targets the class, not one of these declarations.
        if s.language == "C#" && s.kind == "method" {
            return !s
                .qualified_name
                .rsplit_once('.')
                .is_some_and(|(owner, name)| owner.rsplit('.').next() == Some(name));
        }
        // Anonymous mixin classes borrow their factory's name for
        // type edges. A call invokes the enclosing factory itself.
        if s.language == "TypeScript" && s.kind == "class" {
            return !self.global.get(s.name.as_str()).is_some_and(|symbols| {
                symbols.iter().any(|factory| {
                    factory.kind == "function"
                        && factory.file_path == s.file_path
                        && factory.source_start_byte < s.source_start_byte
                        && s.source_end_byte <= factory.source_end_byte
                })
            });
        }
        true
    }

    fn scala_names<'a>(
        &self,
        block: &'a str,
        offset: usize,
        consumed: Option<&HashSet<usize>>,
        mut tokens: Option<&mut scip::Tokens>,
    ) -> std::collections::BTreeMap<&'a str, bool> {
        let mut names = std::collections::BTreeMap::new();
        let crate::syntax::call_sites::Exclusions::ScalaCalls(facts) = &self.source.call_exclusions
        else {
            return names;
        };
        let calls = &facts.direct;
        let first = calls.partition_point(|call| call.name.start < offset);
        for call in &calls[first..] {
            let site = &call.name;
            if site.end > offset + block.len() {
                break;
            }
            if consumed.is_some_and(|sites| sites.contains(&site.start)) {
                continue;
            }
            let start = site.start - offset;
            // The file-level block has its declarations blanked in place.
            let Some(name) = block.get(start..site.end - offset) else {
                continue;
            };
            if self.source.content.get(site.clone()) != Some(name.as_bytes())
                || resolver::ignored_call(name.as_bytes(), false)
            {
                continue;
            }
            // Like a callback, an infix operator can target a method but
            // cannot instantiate a same-named type. Keep ordinary calls
            // eligible even when both forms occur in the same block.
            if call.infix {
                if let Some(tokens) = tokens.as_deref_mut() {
                    tokens.push_callback(name, start);
                }
                names.entry(name).or_insert(true);
            } else {
                if let Some(tokens) = tokens.as_deref_mut() {
                    tokens.push(name, start);
                }
                names.insert(name, false);
            }
        }
        names
    }

    /// Whether a bare call of `name` in `from` can bind to `to` (see
    /// `Reach`). The rule does not judge a name an import binds, nor a call
    /// whose bare name another scope can rebind or whose class is not
    /// decided: in a Kotlin caller with a lambda, a Groovy caller with a
    /// closure or a nested block, an anonymous class whose supertype does not
    /// resolve, a Scala file importing the name or a wildcard, an Elixir
    /// module with `import` or `use`, or a Rust call with a path. Those keep
    /// the eligibility by name.
    fn bare_reaches(&self, from: Option<&Symbol>, name: &str, to: &Symbol) -> bool {
        if self.unjudged || to.kind != "method" || self.bindings.contains_key(name) {
            return true;
        }
        let caller = self.caller_reach(from);
        if !caller.judged {
            return true;
        }
        let named = match self.source.language.as_str() {
            "Scala" => self
                .bare_facts()
                .is_some_and(|f| f.scala_wildcard || f.scala_names.contains(name)),
            // A static import names its target, also one it binds no name
            // for (a class a workspace package may declare in another file).
            "Java" => self.bare_facts().is_some_and(|f| {
                f.static_imports
                    .iter()
                    .any(|member| member.as_deref().is_none_or(|m| m == name))
            }),
            // Only a call without a path is judged.
            "Rust" => !caller.unqualified.contains(name) || caller.qualified.contains(name),
            _ => false,
        };
        named
            || caller
                .reach
                .reaches(to, self.type_imports.type_path(&to.container_id))
            || self.extension_reaches(&caller.reach, to)
    }

    /// The reach rule's facts of `from`, built once per caller.
    fn caller_reach(&self, from: Option<&Symbol>) -> std::rc::Rc<CallerReach> {
        let key = from.map_or("", |s| s.id.as_str());
        if let Some((id, cached)) = self.caller_reach.borrow().as_ref() {
            if id == key {
                return cached.clone();
            }
        }
        let built = std::rc::Rc::new(self.build_caller_reach(from));
        *self.caller_reach.borrow_mut() = Some((key.to_owned(), built.clone()));
        built
    }

    fn build_caller_reach(&self, from: Option<&Symbol>) -> CallerReach {
        let lang = self.source.language.as_str();
        let symbols = &self.source.symbols;
        let files = self.by_id.get_or_init(|| FileTypes::new(symbols));
        let mut caller = CallerReach {
            judged: true,
            reach: Reach::unjudged(),
            unqualified: HashSet::new(),
            qualified: HashSet::new(),
        };
        let span = from.map_or(0..self.source.content.len(), |s| {
            s.source_start_byte..s.source_end_byte
        });
        let facts = self.bare_facts();
        caller.judged = match lang {
            "Elixir" => facts.is_some_and(|f| {
                // The outermost module holding the caller, or the file.
                let outer = f
                    .modules
                    .iter()
                    .filter(|m| m.start <= span.start && span.end <= m.end)
                    .min_by_key(|m| m.start);
                f.imports.iter().all(|&at| {
                    outer.is_some_and(|m| !m.contains(&at))
                        && f.modules.iter().any(|m| m.contains(&at))
                })
            }),
            "Rust" | "Scala" | "Java" | "Kotlin" => facts.is_some(),
            _ => true,
        } && !facts.is_some_and(|f| {
            // A source the grammar could not read there may hold anything.
            f.unmodelled || crate::syntax::shape::overlaps(&f.errors, &span)
        }) && match lang {
            // A static import names its target.
            "C#" => {
                let mut named = self
                    .type_imports
                    .csharp_static_types(&self.source.path, span.start);
                named.next().is_none()
                    && !self.type_imports.csharp_global_unread
                    && !*self.unmodelled_text.get_or_init(|| self.unmodelled_text())
            }
            "Groovy" | "Kotlin" | "Scala" => {
                !*self.unmodelled_text.get_or_init(|| self.unmodelled_text())
            }
            _ => true,
        };
        if lang == "Rust" {
            if let Some(f) = facts {
                let within = |sites: &[(String, usize)]| -> HashSet<String> {
                    let first = sites.partition_point(|&(_, at)| at < span.start);
                    sites[first..]
                        .iter()
                        .take_while(|&&(_, at)| at < span.end)
                        .map(|(name, _)| name.clone())
                        .collect()
                };
                caller.unqualified = within(&f.unqualified);
                caller.qualified = within(&f.qualified);
            }
        }
        let Some(from) = from.filter(|_| caller.judged) else {
            return caller;
        };
        let named = |name: &str| self.global.get(name).into_iter().flatten().copied();
        let types = |name: &str| -> Vec<&Symbol> {
            let short = name.rsplit('.').next().unwrap_or(name);
            let all = || named(short).filter(|s| is_type(s) && s.language == lang);
            let mut found: Vec<_> = all().filter(|s| s.qualified_name == name).collect();
            // `extension Outer.In` spells the path of a nested Swift type,
            // whose own name leaves its outer type out.
            if found.is_empty() && lang == "Swift" && short != name {
                found.extend(all().filter(|s| {
                    let path = self.type_imports.type_path(&s.id).unwrap_or_default();
                    path.strip_suffix(name)
                        .is_some_and(|outer| outer.is_empty() || outer.ends_with('.'))
                }));
            }
            found
        };
        // The types around the caller, from the outline of its file.
        let place = if crate::syntax::shape::known(lang) {
            let Some(place) = self.reach_types.place(from) else {
                caller.judged = false;
                return caller;
            };
            place
        } else {
            Default::default()
        };
        let mut roots = vec![];
        // A Kotlin extension's receiver: the type its name resolves to in
        // this file, else none.
        match kotlin_receiver_spelling(from) {
            Receiver::None if !place.receiver => {}
            Receiver::None | Receiver::Unknown => {
                caller.judged = false;
                return caller;
            }
            Receiver::Type(receiver) => match self.kotlin_root(from, &receiver) {
                Some(Some(t)) => roots.push(t.id.as_str()),
                Some(None) => {}
                None => {
                    caller.judged = false;
                    return caller;
                }
            },
        }
        // The supertypes of anonymous classes and objects (`new G() { }`,
        // `object : G() { }`) around the caller or in it, whose calls are its
        // own too. Resolved as the hierarchy resolves a type name in this
        // file; one from outside the repository adds nothing.
        for name in &place.objects {
            match self.object_base(from, name) {
                Some(Some(t)) => roots.push(t.id.as_str()),
                Some(None) => {}
                None => {
                    caller.judged = false;
                    return caller;
                }
            }
        }
        // A type id in any file: the caller's own, else the workspace's.
        let find = |id: &str| -> Option<&Symbol> {
            match files.by_id.get(id) {
                Some(&i) => Some(&symbols[i]),
                None => self.reach_types.by_id.get(id).copied(),
            }
        };
        // The declaration's own name of a base `name` that `s` declares: a
        // using alias or a renaming import stands for it.
        let base_name = |s: &Symbol, name: &str| -> String {
            let file = self.modules.file(&s.file_path);
            let name = match (s.language.as_str(), file) {
                ("C#", Some(f)) => self.type_imports.lookup_name(f, Some(s), name),
                ("Kotlin", Some(f)) => self
                    .type_imports
                    .kotlin_imported_name(f, name)
                    .unwrap_or(name),
                _ => name,
            };
            name.to_owned()
        };
        caller.reach = Reach::new(
            lang,
            Some(from),
            &from.container_id,
            roots,
            self.supers,
            &Lookup {
                find: &find,
                enclosing: &place.types,
                extended: &place.extended,
                companions: &|id| self.reach_types.companions(id).to_vec(),
                types: &types,
                path: &|id| self.type_imports.type_path(id),
                parts: &|path| self.reach_types.parts(path),
                expanded: &self.reach_types.expanded,
                declared: &|s| {
                    if !crate::syntax::shape::known(&s.language) {
                        let file = self.modules.file(&s.file_path)?;
                        return Some(full_calls::declared_bases(s, &file.content));
                    }
                    let mut names = self.reach_types.bases(s, &|s, mark| {
                        // An annotation that may add bases or members: a
                        // macro of the repository, or for Groovy any
                        // transformation not known to add none.
                        match s.language.as_str() {
                            "Scala" => self.global.get(mark).is_some_and(|all| {
                                all.iter().any(|t| is_type(t) && t.language == "Scala")
                            }),
                            "Swift" => self.type_imports.stand_ins.contains("Swift macro", mark),
                            "Groovy" => !reach::groovy_annotation(mark),
                            _ => false,
                        }
                    })?;
                    // The pinned Dart grammar has no augmentations.
                    if s.language == "Dart"
                        && self
                            .type_imports
                            .stand_ins
                            .contains("Dart augment", &s.name)
                    {
                        return None;
                    }
                    // A Swift extension can declare more of them.
                    if s.language == "Swift" {
                        let more = self.type_imports.swift_conformances.get(&s.name);
                        names.extend(more.into_iter().flatten().cloned());
                    }
                    Some(names)
                },
                conformances: &|name| {
                    let more = self.type_imports.swift_conformances.get(name);
                    more.map_or(&[][..], Vec::as_slice)
                },
                named: &|s, name| {
                    let name = base_name(s, name);
                    // The fast profile takes a type of the declaring file
                    // first: do not read every namesake of the repository.
                    if self.supers.is_none() && s.file_path == self.source.path {
                        let quoted = format!("`{name}`");
                        let local = [&name, &quoted].into_iter();
                        let local = local.filter_map(|n| files.by_name.get(n)).flatten();
                        let local = local.map(|&i| &symbols[i]).filter(|t| t.id != s.id);
                        let local: Vec<_> = local
                            .filter(|t| full_calls::compatible(&s.language, &t.language))
                            .collect();
                        if !local.is_empty() {
                            return local;
                        }
                    }
                    let quoted = format!("`{name}`");
                    named(&name)
                        .chain(named(&quoted))
                        .filter(|t| is_type(t) && full_calls::compatible(&s.language, &t.language))
                        .collect()
                },
                alias: &|s, name| {
                    let name = base_name(s, name);
                    self.type_imports.stand_ins.contains(&s.language, &name)
                        || s.language == "C#"
                            && self.type_imports.csharp_project_aliases.contains(&name)
                },
            },
        );
        // The types a `global using static` of any file names.
        if lang == "C#" {
            caller.reach.open(&self.type_imports.csharp_global_statics);
        }
        caller
    }

    // The supertype of an anonymous class or object by its last name:
    // `Some(None)` for one outside the repository, None where unknown.
    fn object_base(&self, from: &Symbol, name: &str) -> Option<Option<&Symbol>> {
        let lang = self.source.language.as_str();
        if lang == "Kotlin" {
            if let Some(Some(t)) = self.kotlin_visible(from, name) {
                return Some(Some(t));
            }
        }
        let named = self.global.get(name).into_iter().flatten().copied();
        let candidates = named.filter(|s| is_type(s) && full_calls::compatible(lang, &s.language));
        if lang == "Java" {
            let binding = self.bindings.get(name);
            let source = self.source;
            let choice =
                self.type_imports
                    .choose(source, Some(from), name, binding, candidates.clone());
            if let type_imports::Choice::Bound(t) = choice {
                return Some(Some(t));
            }
        }
        let elsewhere = self.type_imports.imported_elsewhere(
            self.source,
            name,
            candidates.clone().map(|s| s.id.as_str()),
        );
        let external = !self.type_imports.stand_ins.contains(lang, name)
            && (elsewhere || candidates.clone().next().is_none());
        external.then_some(None)
    }

    // Whether a bare call can reach a method the reach of the caller does
    // not hold: one a declaration elsewhere gives the caller's type.
    fn extension_reaches(&self, reach: &Reach, to: &Symbol) -> bool {
        let named = |name: &str| self.global.get(name).into_iter().flatten().copied();
        // An extension of a type in the reach, or of one no file declares
        // where the reach holds such a type.
        let on = |name: &str, language: &str| {
            let mut types = named(name)
                .filter(|t| is_type(t) && t.language == language)
                .peekable();
            if types.peek().is_none() {
                return reach.has_external()
                    || self.type_imports.stand_ins.contains(language, name);
            }
            types.any(|t| reach.holds(&t.id))
        };
        match to.language.as_str() {
            "Dart" => {
                let Some(extension) = self.reach_types.by_id.get(to.container_id.as_str()) else {
                    return false;
                };
                if !extension.signature.starts_with("extension") {
                    return false;
                }
                dart_on(extension).is_none_or(|name| {
                    matches!(name, "Object" | "dynamic")
                        || on(name.rsplit('.').next().unwrap_or(name), "Dart")
                })
            }
            "Swift" => {
                to.container_id.is_empty()
                    && to
                        .qualified_name
                        .strip_suffix(to.name.as_str())
                        .and_then(|owner| owner.strip_suffix('.'))
                        .is_some_and(|owner| {
                            let short = owner.rsplit('.').next().unwrap_or(owner);
                            named(short).all(|t| !is_type(t)) && on(short, "Swift")
                        })
            }
            // A category or extension module: a static method whose first
            // parameter is the type it extends.
            "Groovy" => re!(r"\bstatic\b[^(]*\(\s*([\w.]+)(?:<[^()]*>)?\s+\w+")
                .captures(&to.signature)
                .is_some_and(|c| {
                    let name = c[1].rsplit('.').next().unwrap_or_default().to_owned();
                    matches!(name.as_str(), "Object" | "def") || on(&name, "Groovy")
                }),
            _ => false,
        }
    }

    // The type a Kotlin receiver names: `Some(None)` for one outside the
    // repository, None where the name may stand for another type.
    fn kotlin_root(&self, from: &Symbol, spelling: &str) -> Option<Option<&Symbol>> {
        match self.kotlin_visible(from, spelling) {
            Some(Some(t)) => Some(Some(t)),
            _ if self.kotlin_stands_in(from, spelling) => None,
            _ => Some(None),
        }
    }

    // The type a Kotlin spelling names in this file, by the name an import
    // gives it too (`import a.Base as Root`). `Some(None)` for one imported
    // from outside the repository, None where it is not decided.
    fn kotlin_visible(&self, from: &Symbol, spelling: &str) -> Option<Option<&Symbol>> {
        let written = spelling.rsplit('.').next().unwrap_or(spelling);
        let declared = self.kotlin_declared(spelling);
        let named = |name: &str| self.global.get(name).into_iter().flatten().copied();
        let candidates = named(written)
            .chain(named(declared).filter(|_| declared != written))
            .filter(|s| is_type(s) && full_calls::compatible("Kotlin", &s.language));
        let found = self
            .type_imports
            .kotlin_type(self.source, from, spelling, candidates)?;
        // An import can name a `typealias`, which is no type.
        if found.is_none() && self.kotlin_stands_in(from, spelling) {
            return None;
        }
        Some(found)
    }

    // The last name of a Kotlin type as its declaration spells it.
    fn kotlin_declared<'s>(&'s self, spelling: &'s str) -> &'s str {
        match spelling.rsplit_once('.') {
            Some((_, last)) => last,
            None => self
                .type_imports
                .kotlin_imported_name(self.source, spelling)
                .unwrap_or(spelling),
        }
    }

    // Whether a Kotlin type name may stand for another type: an alias, or a
    // type parameter of a class around `from`.
    fn kotlin_stands_in(&self, from: &Symbol, spelling: &str) -> bool {
        let name = self.kotlin_declared(spelling);
        let owner = from.qualified_name.strip_suffix(from.name.as_str());
        self.type_imports.stand_ins.contains("Kotlin", name)
            || !spelling.contains('.')
                && owner.is_some_and(|o| !o.is_empty())
                && self.source.symbols.iter().any(|s| {
                    is_type(s)
                        && s.source_start_byte <= from.source_start_byte
                        && from.source_end_byte <= s.source_end_byte
                        && String::from_utf8_lossy(
                            // The signature can end at a parameter's bound.
                            self.source.content[s.source_start_byte..s.source_end_byte]
                                .split(|&b| b == b'{')
                                .next()
                                .unwrap_or_default(),
                        )
                        .split_once(&s.name)
                        .and_then(|(_, rest)| rest.trim_start().strip_prefix('<'))
                        .is_some_and(|list| {
                            list.split([',', '>']).any(|p| {
                                let name = p.split(':').next().unwrap_or_default();
                                name.split_whitespace().next_back() == Some(spelling)
                            })
                        })
                })
    }

    // Whether the masked text of a file shows a construct that brings members
    // into a bare name's reach unseen: in Groovy an `import static` or a
    // `@Delegate`, in Kotlin a context receiver or parameter list
    // (`context(Svc)` before a declaration), which its grammar does not have,
    // in Scala a package object, whose members reach every file of its package.
    fn unmodelled_text(&self) -> bool {
        let text = resolver::masked(&String::from_utf8_lossy(&self.source.content));
        match self.source.language.as_str() {
            // A generic type (`using static Util<int>;`) is not read.
            "C#" => return re!(r"\busing\s+static\s+[^;]*<").is_match(&text),
            "Groovy" => return re!(r"\bimport\s+static\b|@(?:\w+\.)*(?:Delegate|BaseScript)\b|\buse\s*\(|\bmetaClass\b|\.mixin\b").is_match(&text),
            "Kotlin" => return reach::kotlin_context(&text),
            _ => {}
        }
        let objects = &self.type_imports.scala_package_objects;
        !objects.is_empty()
            && re!(r"\bpackage\s+(?:object\s+)?([\w.]+)")
                .captures_iter(&text)
                .any(|c| c[1].split('.').any(|name| objects.contains(name)))
    }

    /// The bare-call facts of this file's syntax tree.
    fn bare_facts(&self) -> Option<&crate::syntax::bare_calls::Facts> {
        self.bare_facts
            .get_or_init(|| {
                let mut facts = crate::syntax::bare_calls::read(
                    &self.source.path,
                    &self.source.language,
                    &self.source.content,
                )?;
                if self.source.language == "Java" {
                    let text = String::from_utf8_lossy(&self.source.content);
                    facts.static_imports = java_header::java_class_header(&text)
                        .static_imports
                        .into_iter()
                        .map(|import| import.member)
                        .collect();
                }
                Some(facts)
            })
            .as_ref()
    }

    fn scan(
        &self,
        from: Option<&Symbol>,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let lang = self.source.language.as_str();
        let id = from.map_or(&self.source.id, |s| &s.id);
        let methods = bare_methods(lang);
        let eligible = |s: &&Symbol| {
            self.direct_candidate(s)
                && (methods || s.kind != "method")
                && (lang != "PHP" || !is_type(s))
                && &s.id != id
                && (!s.local || from.is_some_and(|p| self.local_reachable(p, s)))
        };
        // A bare call binds to a method only of a class the caller can
        // reach. An import binding names its target and is not judged here.
        let reaches = |name: &str, s: &Symbol| !methods || self.bare_reaches(from, name, s);
        let python = (lang == "Python").then(|| python::mask(block));
        let template = (lang == "Rust")
            .then(|| modules::mask_codegen(block))
            .flatten();
        let block = python.as_deref().or(template.as_deref()).unwrap_or(block);
        let julia_mask = (lang == "Julia").then(|| julia::mask(block));
        let ruby = (lang == "Ruby").then(|| ruby::mask(block));
        let block = ruby.as_deref().unwrap_or(block);
        let zig_mask = (lang == "Zig")
            .then(|| self.zig_mask(block, offset))
            .flatten();
        let block = zig_mask.as_deref().unwrap_or(block);
        let mut names = if julia_mask.is_some() {
            std::collections::BTreeMap::new()
        } else if lang == "PHP" {
            self.php_names(from, block, false, emit, None)
        } else if lang == "Scala" {
            self.scala_names(block, offset, None, None)
        } else {
            resolver::scan_names(block, js(lang), lang == "Dart", python.is_some())
        };
        // A Zig call through a namespace path binds only to what the path
        // names, never to a bare name of its last segment.
        let mut zig = vec![];
        call_forms::extend(
            lang,
            julia_mask.as_deref().unwrap_or(block),
            &mut names,
            None,
            &mut |at| match (lang == "Zig")
                .then(|| self.zig_call(offset + at))
                .flatten()
            {
                None | Some(zig_paths::Named::Unknown) => true,
                Some(zig_paths::Named::To(to)) => {
                    zig.push((to, at));
                    false
                }
                Some(_) => false,
            },
        );
        for (to, _) in zig_paths::targets(from, zig) {
            emit(self.zig_relation(from, to));
        }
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
        let rust;
        if lang == "Rust" && block.contains("::") {
            rust = resolver::masked(block);
            for cap in re!(r"\b([a-z_]\w*)\s*::\s*<[^()\n]+>\s*\(").captures_iter(&rust) {
                names.insert(cap.get(1).unwrap().as_str(), false);
            }
        }
        // Shell commands at the top level of a script are calls too.
        if matches!(lang, "Bash" | "Zsh") {
            shell::scan(block, &mut names, None);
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
                if let Some(r) = self.recursion(from, name, block, offset) {
                    emit(r);
                }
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
            if targets.is_some_and(|targets| targets.is_empty()) {
                continue;
            }
            let sites = self.scoped_use(from, name);
            if let Some(sites) = sites {
                for pos in &sites.locals {
                    if let Some(binding) = self.destructured(name, *pos) {
                        let member = binding.member.as_deref().unwrap_or(name);
                        let mut targets = self
                            .global
                            .get(member)
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(eligible)
                            .filter(|s| {
                                js(&s.language)
                                    && binding.matches_call(&self.source.path, &s.file_path)
                            });
                        if let (Some(to), None) = (targets.next(), targets.next()) {
                            add(
                                to,
                                0.86,
                                "direct call expression resolved through import path",
                                "import_resolved",
                            );
                        }
                        continue;
                    }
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
            if targets.is_none() {
                let binding = self.bindings.get(name);
                let member = binding.and_then(|b| b.member.as_deref()).unwrap_or(name);
                if self
                    .constructor(from, member, binding, eligible)
                    .emit_constructor(&mut add)
                {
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
                // An unreachable namesake still counts; it only gets no edge.
                if local.next().is_none() && reaches(name, to) {
                    add(to, 0.92, call_forms::local_reason(lang, to), "exact")
                }
                continue;
            }
            if self.stores.pinia(name) {
                // The local binding shadows the import; no external fallback.
                continue;
            }
            let bound = self.bindings.get(name);
            let member = bound.and_then(|b| b.member.as_deref());
            let local_name = name;
            let name = member.unwrap_or(name);
            if let Some((to, c, reason, _, resolution)) = self.alias_edge(from, name, bound) {
                add(to, c, reason, resolution);
                continue;
            }
            let bound_targets = targets
                .into_iter()
                .flatten()
                .map(|(target, module)| (target.as_str(), Some(module)));
            for (name, module) in bound_targets.chain(targets.is_none().then_some((name, None))) {
                let origin =
                    module.and_then(|m| self.modules.python_origin(&self.source.path, m, name));
                let name = origin.map_or(name, |(_, member)| member);
                let all = self.global.get(name).map_or(&[][..], Vec::as_slice);
                let candidates = all
                    .iter()
                    .copied()
                    .filter(eligible)
                    .filter(|s| s.language == lang || (js(lang) && js(&s.language)));
                if let Some(bound) = self.bindings.get(local_name) {
                    let scoped;
                    let bound = if let Some((path, _)) = origin {
                        scoped = imports::Binding {
                            resolved: HashSet::from([path]),
                            ..Default::default()
                        };
                        &scoped
                    } else if let Some(module) = module.filter(|_| bound.raw.len() > 1) {
                        scoped = imports::Binding::python(module, name);
                        &scoped
                    } else {
                        bound
                    };
                    if targets.is_some() {
                        if self
                            .constructor(from, name, Some(bound), eligible)
                            .emit_constructor(&mut add)
                        {
                            continue;
                        }
                    }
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
                        // Every path match counts toward ambiguity; a unique
                        // one binds only when the importer can load it.
                        if !full_calls::importable(lang, &s.language) {
                            continue;
                        }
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
            self.dotted(Some(from), &source, emit);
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
    fn direct_recursion_is_one_marked_self_edge() {
        let sources = [
            (
                "a.py",
                "Python",
                "def fact(n):\n    return 1 if n < 2 else n * fact(n - 1)\n\ndef plain(n):\n    return n\n\ndef hidden(hidden):\n    return hidden(1)\n",
            ),
            (
                "a.go",
                "Go",
                "package a\n\nfunc fib(n int) int {\n\treturn fib(n - 1)\n}\n\nfunc plain(n int) int {\n\treturn n\n}\n",
            ),
            (
                "b.c",
                "C",
                "int fact(int n)\n{\n    return fact(n - 1);\n}\n\nint plain(int n)\n{\n    return n;\n}\n",
            ),
            (
                "t.jsx",
                "JavaScript",
                "export function Tree({ node }) {\n  return <ul>{node.kids.map((k) => <Tree node={k} />)}</ul>;\n}\n",
            ),
        ];
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: sources.iter().map(|&(p, l, c)| file(p, l, c)).collect(),
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let mut rows = vec![];
            resolve_masked(
                &inv,
                &mut |r| rows.push(r),
                &HashMap::new(),
                &HashSet::new(),
            );
            let selves: Vec<_> = rows.iter().filter(|r| r.from_id == r.to_id).collect();
            let mut names: Vec<_> = selves.iter().map(|r| r.to_id.as_str()).collect();
            names.sort();
            // C keeps no fast-profile self-edge: its fast scan is not hooked.
            // A component rendering itself carries the same mark.
            let mut want = vec![
                "a.go:function:fib",
                "t.jsx:function:Tree",
                "a.py:function:fact",
            ];
            if full {
                want.insert(0, "b.c:function:fact");
            }
            assert_eq!(names.len(), want.len(), "full={full}: {names:?}");
            for (got, want) in names.iter().zip(&want) {
                assert!(got.ends_with(want), "full={full}: {got} is not {want}");
            }
            for r in selves {
                assert_eq!((r.kind.as_str(), r.resolution.as_str()), ("CALLS", "exact"));
                assert_eq!(r.evidence[0].kind, RECURSIVE);
                assert!(recursive(r));
                if !r.from_id.contains("t.jsx") {
                    assert_eq!(r.confidence, 0.92);
                    assert_eq!(r.reason, RECURSIVE_REASON);
                }
            }
        }
    }

    // A Python module that rebinds the function anywhere, a C header,
    // where a C++ overload declared without a body can take the call, and a
    // C function pointer parameter named like the function give no edge.
    #[test]
    fn recursion_refuses_a_rebound_name_and_a_header() {
        let sources = [
            (
                "a.py",
                "Python",
                "def f(n):\n    return f(n - 1)\n\ndef g(n):\n    return 0\n\nf = g\n",
            ),
            (
                "b.py",
                "Python",
                "def h(n):\n    return h(n - 1)\n\nh = wrap(h)\n",
            ),
            (
                "u.h",
                "C",
                "int f(int n);\nstatic inline int f2(double x) { return f2(1); }\n",
            ),
            ("p.c", "C", "int f(int (*f)(int)) { return f(0); }\n"),
            // A turbofish that is not followed by a call is a value use.
            ("v.rs", "Rust", "fn v<T>(n: usize) -> usize {\n    let g = v::<T>;\n    if n > 0 { v::<T>(n - 1) } else { 0 }\n}\n"),
        ];
        let mut inv = Inventory {
            full: true,
            files: sources.iter().map(|&(p, l, c)| file(p, l, c)).collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut rows = vec![];
        resolve_masked(
            &inv,
            &mut |r| rows.push(r),
            &HashMap::new(),
            &HashSet::new(),
        );
        let selves: Vec<_> = rows.iter().filter(|r| r.from_id == r.to_id).collect();
        assert!(selves.is_empty(), "{selves:?}");
    }

    // A generated body with many self-calls and nested declarations is
    // decided in time linear in its size.
    #[test]
    fn recursion_scales_with_many_self_calls() {
        let mut body = String::from("def f(n):\n");
        for i in 0..5_000 {
            body.push_str("    f(0)\n");
            if i % 4 == 0 {
                body.push_str(&format!("    def g{i}():\n        return f(1)\n"));
            }
        }
        let mut inv = Inventory {
            full: true,
            files: vec![file("big.py", "Python", &body)],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let started = std::time::Instant::now();
        let mut rows = vec![];
        resolve_masked(
            &inv,
            &mut |r| rows.push(r),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        let selves = rows
            .iter()
            .filter(|r| r.from_id == r.to_id && r.to_id.ends_with("big.py:function:f"))
            .count();
        assert_eq!(selves, 1);
    }

    // A comment or a string naming the function is no use of it: the body
    // is masked before its uses are counted, whatever block the scan passed.
    #[test]
    fn recursion_ignores_the_name_in_comments_and_strings() {
        let rust = "fn walk(n: u32) -> u32 {\n    // walk again\n    log(\"walk\");\n    if n == 0 { 0 } else { walk(n - 1) }\n}\n\nfn log(_: &str) {}\n\nfn typed<T>(n: usize) {\n    if n > 0 {\n        typed::<Vec<T>>(n - 1);\n    }\n}\n";
        for full in [false, true] {
            let mut inv = Inventory {
                full,
                files: vec![file("src/lib.rs", "Rust", rust)],
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let mut rows = vec![];
            resolve_masked(
                &inv,
                &mut |r| rows.push(r),
                &HashMap::new(),
                &HashSet::new(),
            );
            let mut selves: Vec<_> = rows.iter().filter(|r| r.from_id == r.to_id).collect();
            selves.sort_by(|a, b| a.to_id.cmp(&b.to_id));
            // A turbofish self-call `typed::<Vec<T>>(n - 1)` is a call too.
            assert_eq!(selves.len(), 2, "full={full}: {selves:?}");
            assert!(selves[0].to_id.ends_with("src/lib.rs:function:typed"));
            assert!(selves[1].to_id.ends_with("src/lib.rs:function:walk"));
            assert!(selves.iter().all(|r| recursive(r)));
        }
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
    fn php_trait_scope_timeout_cannot_expose_shadowed_parent_members() {
        let user = format!(
            r"<?php namespace App;
use Good\Actual as Alias;
class User extends \Other\Base {{
    use Alias;
    function own() {{}}
    function run() {{ $this->hit(); $this->client->work(); $this->own(); }}
    function bulk() {{ {} }}
}}",
            "$x = 1;\n".repeat(2000)
        );
        let mut inv = Inventory {
            full: true,
            files: vec![
                file(
                    "trait.php",
                    "PHP",
                    r"<?php namespace Good;
trait Actual { function hit(){} protected Worker $client; }
class Worker { function work(){} }",
                ),
                file(
                    "base.php",
                    "PHP",
                    r"<?php namespace Other;
trait Alias { function hit(){} }
class Wrong { function work(){} }
class Base { function hit(){} private Wrong $client; }",
                ),
                file("user.php", "PHP", &user),
            ],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty());
        for timeout in [false, true] {
            inv.scope_timeout = timeout.then(|| (1, "1µs".into()));
            let mut edges = Vec::new();
            let failures = resolve_masked(
                &inv,
                &mut |edge| {
                    if matches!(edge.kind.as_str(), "CALLS" | "INHERITS") {
                        edges.push((edge.kind, edge.to_id));
                    }
                },
                &HashMap::new(),
                &HashSet::new(),
            );
            let mut targets: Vec<_> = edges
                .iter()
                .map(|(kind, to)| (kind.as_str(), to.rsplit(':').next().unwrap()))
                .collect();
            targets.sort_unstable();
            if timeout {
                assert_eq!(
                    targets,
                    [("CALLS", "App.User.own"), ("INHERITS", "Other.Base")]
                );
                assert_eq!(failures.len(), 1);
                let d = &failures[0];
                assert_eq!(d.code, "E_PARSE_TIMEOUT");
                assert_eq!(d.file_path, "user.php");
                assert_eq!(d.effect_scope, "file");
                assert!(d.effect_on_semantic_completeness.contains("trait"));
            } else {
                assert!(failures.is_empty());
                assert_eq!(
                    targets,
                    [
                        ("CALLS", "App.User.own"),
                        ("CALLS", "Good.Actual.hit"),
                        ("CALLS", "Good.Worker.work"),
                        ("INHERITS", "Good.Actual"),
                        ("INHERITS", "Other.Base")
                    ]
                );
            }
        }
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
    fn unparsed_python_star_imports_are_reported_and_not_followed() {
        let filler = "x = 1\n".repeat(4000);
        let body = format!("from lib import *\n{filler}def caller():\n    return libFn()\n");
        let mut caller = file("app.py", "Python", &body);
        function(&mut caller, "caller", 4002);
        let mut lib = file("lib.py", "Python", "def libFn():\n    return 1\n");
        function(&mut lib, "libFn", 1);
        let inv = Inventory {
            files: vec![caller, lib],
            full: true,
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        let mut calls = Vec::new();
        let failures = resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r.to_id)
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        // The star import is not followed, and that is reported once.
        assert!(!calls.iter().any(|to| to.ends_with("libFn")), "{calls:?}");
        let reported: Vec<_> = failures
            .iter()
            .filter(|d| {
                d.effect_on_semantic_completeness
                    .contains("star imports of this file are not followed")
            })
            .collect();
        assert_eq!(reported.len(), 1, "{failures:?}");
        assert_eq!(reported[0].file_path, "app.py");
        assert_eq!(reported[0].code, "E_PARSE_TIMEOUT");
    }

    #[test]
    fn unparsed_script_reports_its_unbound_call_fallback() {
        let body = format!("function bigHelper() {{}}\n{}", "var x = 1;\n".repeat(4000));
        let mut target = file("big.js", "JavaScript", &body);
        function(&mut target, "bigHelper", 1);
        let mut caller = file("use.js", "JavaScript", "function useBig() { bigHelper(); }");
        function(&mut caller, "useBig", 1);
        let inv = Inventory {
            files: vec![target, caller],
            full: true,
            scope_timeout: Some((1, "1µs".into())),
            ..Default::default()
        };
        let mut calls = Vec::new();
        let failures = resolve_masked(
            &inv,
            &mut |r| {
                if r.kind == "CALLS" {
                    calls.push(r.to_id)
                }
            },
            &HashMap::new(),
            &HashSet::new(),
        );
        // The file is treated as a module, and the dropped fallback is reported.
        assert!(
            !calls.iter().any(|to| to.ends_with("bigHelper")),
            "{calls:?}"
        );
        let reported: Vec<_> = failures
            .iter()
            .filter(|d| {
                d.file_path == "big.js"
                    && d.effect_on_semantic_completeness
                        .contains("treated as a module")
            })
            .collect();
        assert_eq!(reported.len(), 1, "{failures:?}");
        assert_eq!(reported[0].code, "E_PARSE_TIMEOUT");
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
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].kind, "IMPORTS");
        assert_eq!(out[2].from_id, "file:pkg/src/index.ts");
        assert_eq!(out[2].to_id, "file:pkg/src/lib.ts");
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
        let mut f = file(
            "app.ts",
            "TypeScript",
            r#"
const base = 'libs';
import(path.join(base, 'one.js'));
import('/' + 'app' + '/');
import(unbound);
"#,
        );
        f.import_sites = crate::parse(&f).import_sites;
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
        shell::scan("name=$(get-name)\nif yes; then\n  ENV=x run-task\nfi\nlocal note=\"internal-only\"\n# comment\n",&mut out, None);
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

#[cfg(test)]
mod import_binding_tests;
#[cfg(test)]
mod non_calls;

#[cfg(test)]
mod import_forms;

#[cfg(test)]
mod import_languages;
#[cfg(test)]
mod top_level_tests;
