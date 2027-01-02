//! Ordered workspace binder. A family supplies the passes, projections and
//! call conventions for a source view. All views share one set of indexes.
use self::bind::{FilePass, Names, Script};
use crate::model::*;
use crate::syntax::js_scopes::specs;
use std::collections::{HashMap, HashSet};
#[path = "relations.rs"]
pub(crate) mod resolver;
#[path = "structure.rs"]
mod structure;
use bind::js_import_extension;
pub(crate) use structure::Index as PathIndex;

macro_rules! re {
    ($pattern:literal) => {{
        static RE: std::sync::LazyLock<crate::next::pattern::Regex> =
            std::sync::LazyLock::new(|| {
                crate::next::pattern::Regex::new(&crate::unicode::pattern($pattern))
            });
        &*RE
    }};
}
#[path = "../lang/apex/bindings.rs"]
mod apex;
#[path = "bind.rs"]
pub(crate) mod bind;
#[path = "../lang/blood/bindings.rs"]
mod blood;
#[path = "call_forms.rs"]
mod call_forms;
#[path = "../lang/dart/bindings.rs"]
mod dart;
#[path = "../lang/beam/bindings.rs"]
mod erlang;
#[path = "flows.rs"]
pub(crate) mod flows;
#[path = "../lang/dotnet/fsharp.rs"]
mod fsharp;
#[path = "../lang/c_family/bindings.rs"]
pub(crate) mod full_c;
#[path = "full_calls.rs"]
mod full_calls;
#[path = "../lang/go/index.rs"]
pub(crate) mod full_go;
#[path = "../lang/functional/haskell.rs"]
mod haskell;
#[path = "../lang/scientific/bindings.rs"]
mod julia;
#[path = "../lang/markup/links.rs"]
mod markdown;
#[path = "members.rs"]
mod members;
#[path = "../lang/jvm/method_values.rs"]
mod method_values;
#[path = "../lang/functional/ocaml.rs"]
mod ocaml;
#[path = "../lang/shell/ps_bindings.rs"]
mod powershell;
#[path = "../lang/rust/test_scopes.rs"]
pub(crate) mod rust_tests;
#[path = "../lang/rust/rust_world.rs"]
pub(crate) mod rust_world;
#[path = "services.rs"]
pub(crate) mod services;
#[path = "signature.rs"]
pub(crate) mod signature;
#[path = "../lang/solidity/bindings.rs"]
mod solidity;
#[path = "specialists.rs"]
mod specialists;
#[path = "../lang/data/catalog.rs"]
mod sql_catalog;
#[path = "../lang/data/tables_index.rs"]
mod sql_tables;
#[path = "../lang/swift/imports.rs"]
mod swift_exposure;
#[path = "templates.rs"]
mod templates;
#[path = "test_calls.rs"]
pub(crate) mod test_calls;
#[path = "type_imports.rs"]
mod type_imports;
pub(crate) use type_imports::jvm_stamp;
#[path = "../lang/verilog/bindings.rs"]
mod verilog;
#[path = "../lang/javascript/vue.rs"]
mod vue;
#[path = "../lang/zig/imports.rs"]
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
#[path = "imports.rs"]
mod imports;
#[path = "../lang/jvm/imports.rs"]
mod java_header;
#[path = "../lang/jvm/method_ranges.rs"]
mod java_methods;
#[path = "../lang/javascript/bindings.rs"]
mod js_calls;
#[path = "../lang/javascript/jsx.rs"]
mod jsx;
#[path = "../lang/lisp/reader_calls.rs"]
mod reader_calls;

pub(crate) fn append_evidence(edge: &mut Relation, item: Evidence) {
    if edge.evidence.len() == 8 {
        if edge.evidence_dropped == 0 {
            edge.warning_codes.push("EVIDENCE_TRUNCATED".into())
        }
        edge.evidence_dropped += 1;
    } else {
        edge.evidence.push(item);
    }
}
#[path = "../lang/javascript/imports.rs"]
mod js_maps;
#[path = "modules.rs"]
pub(crate) mod modules;
#[path = "ordered.rs"]
mod ordered;
#[path = "overloads.rs"]
pub(crate) mod overloads;
pub(crate) use modules::{clean as clean_path, go_targets, rust_registry};

pub(crate) fn resolution_candidate(f: &File) -> bool {
    !f.skip
}

#[path = "../lang/python/bindings.rs"]
mod python;
#[path = "../lang/python/field_links.rs"]
pub(crate) mod python_fields;
#[cfg(test)]
use crate::next::link::resolve_with_sites as resolve_field_fixture;
#[path = "../lang/python/imports.rs"]
mod python_modules;
#[path = "reach.rs"]
mod reach;
#[path = "references.rs"]
mod references;
#[path = "routes.rs"]
pub(crate) mod routes;
#[path = "../lang/ruby/bindings.rs"]
mod ruby;
#[path = "scip.rs"]
pub(crate) mod scip;
#[path = "../lang/shell/bindings.rs"]
mod shell;

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}
fn extension(path: &str) -> &str {
    path.rsplit('/')
        .next()
        .unwrap_or_default()
        .rsplit_once('.')
        .map_or("", |p| p.1)
}
impl File {
    fn import_suffix(&self) -> &str {
        self.import_extension
            .as_deref()
            .and_then(|ext| ext.strip_prefix('.'))
            .unwrap_or_else(|| extension(&self.path))
    }

    fn python_import_stem(&self) -> Option<&str> {
        self.path
            .strip_suffix(".py")
            .or_else(|| self.path.strip_suffix(".pyi"))
            .or_else(|| (self.import_extension.as_deref() == Some(".py")).then(|| stem(&self.path)))
    }
}
fn stem(path: &str) -> &str {
    let ext = extension(path);
    if ext.is_empty() {
        path
    } else {
        &path[..path.len() - ext.len() - 1]
    }
}
fn js_importer(path: &str) -> bool {
    bind::js_importer(path)
}

pub(crate) fn js(language: &str) -> bool {
    bind::rules(language).script != bind::Script::None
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
    if bind::rules(&file.language).names != Names::Namespaced {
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
fn top_level_receiver_code(f: &File, top: &str, view: Option<bind::View>) -> Option<String> {
    let mut code = match view {
        Some(view) => view.receivers,
        None => crate::syntax::receiver_code::read(f),
    }?;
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

fn swift_span(from: &Symbol, len: usize) -> bool {
    matches!(from.kind.as_str(), "function" | "method")
        && from.source_start_byte < from.source_end_byte
        && from.source_end_byte <= len
}

// The worker and ordered consumer must agree about the exact source slice.
// Recovered Python class decorations are an owner-only adjustment.
fn body_range(
    from: &Symbol,
    rules: bind::Rules,
    shared: bool,
    offsets: &[usize],
    len: usize,
    swift: bool,
    class_body: bool,
) -> Option<std::ops::Range<usize>> {
    let exact = match rules.extent {
        bind::Extent::Bytes | bind::Extent::StaticBlocks => true,
        bind::Extent::Members => !from.container_id.is_empty(),
        bind::Extent::Tasks => matches!(from.kind.as_str(), "task" | "test"),
        bind::Extent::Lines => false,
    };
    if (swift || exact || shared)
        && from.source_start_byte < from.source_end_byte
        && from.source_end_byte <= len
    {
        return Some(from.source_start_byte..from.source_end_byte);
    }
    let first = if class_body {
        from.start_line
    } else {
        from.relation_start()
    };
    let start = *offsets.get(first.wrapping_sub(1))?;
    let end = offsets.get(from.end_line).map_or(len, |i| i - 1);
    Some(start..end)
}

fn is_type(s: &Symbol) -> bool {
    resolver::type_like(s.kind.as_bytes())
}

type ByName<'a> = HashMap<&'a str, Vec<&'a Symbol>>;
fn index<'a>(symbols: impl Iterator<Item = &'a Symbol>) -> ByName<'a> {
    let mut result = ByName::new();
    for s in symbols.filter(|s| matches!(s.kind.as_str(), "function" | "method") || is_type(s)) {
        // Reserve two pointers for small buckets. A first push on an
        // empty Vec would reserve four pointers for every distinct name.
        result
            .entry(&s.name)
            .or_insert_with(|| Vec::with_capacity(2))
            .push(s);
    }
    result
}

/// Stateful indexes, flows and site sinks have a single writer. Module and
/// instance views of a component commit in one file slot.
fn bind_workspace<'scope, 'env: 'scope, 'a: 'env>(
    inv: &'a Inventory,
    modules: &'env modules::Modules<'a>,
    emit: &mut dyn FnMut(Relation),
    masks: &HashMap<String, Vec<(usize, usize)>>,
    handled: &HashSet<String>,
    site_sink: Option<&scip::Sink<'_>>,
    rust: rust_world::Parsed,
    scope: &'scope std::thread::Scope<'scope, 'env>,
) -> Vec<Diagnostic> {
    let type_imports = &modules.type_imports;
    let mut initializers = modules.python_initializers(site_sink.is_some());
    let templates = templates::Index::new(inv);
    let mut vue = vue::Vue::new(inv, modules);
    vue.script_members(inv, emit);
    let mut vue_scripts = std::mem::take(&mut vue.scripts);
    let go = inv
        .files
        .iter()
        .any(|f| bind::rules(&f.language).pass == FilePass::Go)
        .then(|| {
            let mut go = full_go::Index::new(inv);
            go.index_dispatch(inv, masks, emit, site_sink);
            go
        });
    let c = inv.full.then(|| full_c::Index::new(inv, &type_imports.cpp));
    let mut failures = modules.js_maps.failures.clone();
    let python_fields = python_fields::Fields::new(inv, modules, &mut failures);
    if inv.full {
        let tables = sql_tables::Tables::new(inv);
        for f in inv
            .files
            .iter()
            .filter(|f| !f.skip && bind::rules(&f.language).pass == FilePass::Sql)
        {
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
        let style = bind::rules(&f.language).script;
        let mut stores = vue.store_imports(f, bindings);
        let mut tests = (inv.full && style.standalone() && specs::test_path(&f.path)).then(|| {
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
        let captures = inv.full && Scan::may_capture_typed_local(f, source);
        let aliases = inv.full
            && style.standalone()
            && (source.contains("class") && (source.contains("this") || source.contains("static"))
                || re!(r"\bconst\s+[\w$]+\s*(?::\s*[\w$]+\s*)?=\s*this\s*(?:[;,}/\n]|$)")
                    .is_match(source));
        // Components are resolved against byte-preserving script masks,
        // including separate views for module and instance code in Svelte.
        let mut validation =
            (site_sink.is_some() && style.component() && !f.content.trim_ascii().is_empty())
                .then(Box::<crate::syntax::call_sites::Validation>::default);
        let (scan, scope_failed) = if !skip_scope
            && (namespace
                || captures
                || aliases
                || !collisions.is_empty()
                || !stores.factories.is_empty()
                || tests.is_some())
        {
            let track = (!stores.factories.is_empty()).then_some(&mut stores);
            let scan = Scan::new_with_validation(
                f,
                ScopeRequest {
                    collisions: &collisions,
                    captures,
                    aliases,
                    receivers: instances
                        || inv.full
                            && !collisions.is_empty()
                            && (style == Script::Dynamic
                                || style == Script::Typed
                                    && bindings.values().any(|b| b.js_whole_require)),
                    instances,
                },
                inv.scope_timeout.as_ref(),
                failures,
                track,
                tests.as_mut(),
                script,
                validation.as_deref_mut(),
            );
            match scan {
                Ok(facts) => (facts, false),
                Err(()) => (None, true),
            }
        } else if let Some(facts) = validation.as_deref_mut() {
            let parsed = Scan::validate_component(f, inv.scope_timeout.as_ref(), failures, facts);
            (None, !parsed)
        } else {
            (None, skip_scope)
        };

        (stores, tests, scan, validation, scope_failed)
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
        // Hierarchy construction may still need this file's imports even
        // when all of its own calls replay. Keep every type-bearing input.
        if crate::incremental::reused(f)
            && Scan::private_jsx(f, instances, inv.scope_timeout.as_ref())
            && !f.symbols.iter().any(is_type)
        {
            continue;
        }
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
                let declarations = imports::declarations(f, &edge_source(f), modules, true);
                if !declarations.0.is_empty() {
                    deferred.insert(f.path.as_str(), declarations);
                }
            }
            continue;
        }
        let mut imports = Vec::new();
        let source = edge_source(f);
        let bindings = imports::scan(f, &source, modules, &mut |r| imports.push(r));
        let (stores, tests, scan, validation, scope_failed) = prepare(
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
            (bindings, stores, tests, imports, validation, scope_failed),
        );
    }

    // Prebound namespace and inheritance inputs already have import targets.
    // All remaining ordinary files can bind against the same immutable graph
    // while the owner constructs the class and call indexes.
    let plan = bind::Plan::new(scope, inv, modules, |f| {
        prepared.contains_key(f.path.as_str()) || deferred.contains_key(f.path.as_str())
    });

    // Files whose module facts could not be parsed, reported in path order.
    let scope_failures = std::cell::RefCell::new(rust.failures);
    // Each JavaScript or TypeScript file's module facts, among them where
    // it declares global names, parsed once for the hierarchy and calls.
    let js_scripts = std::cell::RefCell::new(HashMap::new());
    let mut extra = inv.full.then(|| {
        full_calls::Index::new(
            inv,
            &vue,
            modules,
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
            index.prepare_js_constructors(f, modules, summary);
        }
        for (i, f) in inv
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| !f.skip && bind::rules(&f.language).names == Names::Python)
        {
            if let Some(scopes) = index.prepare_python(f, initializers.remove(&i)) {
                initializers.insert(i, scopes);
            }
        }
    }
    let fsharp = fsharp::Project::new(inv);
    let pascal = crate::pascal::Project::new(inv);
    let erlang = erlang::Project::new(&inv.files);
    let ocaml_files = ocaml::files(&inv.files);
    let global = index(
        inv.files
            .iter()
            .filter(|f| plan.indexed(f, inv.full))
            .flat_map(|f| modules.workspace_symbols(f)),
    );
    // Explicit imports and full-profile Clang interoperability can reach
    // declarations excluded from the fast call scan. Keep the index flat
    // to avoid a hash bucket and vector per C identifier. Imported receiver
    // selectors can also target macros, while bare calls cannot.
    let mut foreign: Vec<_> = inv
        .files
        .iter()
        .filter(|f| !plan.indexed(f, inv.full))
        .flat_map(|f| f.symbols.iter())
        .filter(|s| s.kind == "function" || is_type(s) || inv.full && s.kind == "macro")
        .collect();
    foreign.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    // Each Python file's from-imports, parsed once per snapshot.
    let python_imports = std::cell::RefCell::new(HashMap::new());
    // One entry per successfully parsed Rust file. Only the extracted scope
    // facts survive the parse, and the map dies with this resolution pass.
    let rust_lexical = LexicalCache::default();
    // The C# files' lexical scopes, parsed once per snapshot.
    let csharp_trees = full_calls::CsharpTrees::new(inv);
    let reach = reach::Index::new(inv, type_imports);
    // Each Rust file's chained calls and return types, parsed once per
    // snapshot.
    let rust_facts = std::cell::RefCell::new(rust.facts);
    let rust_world = rust_world::World::default();
    // The names the repository's `macro_rules!` macros declare.
    let rust_macros = std::cell::OnceCell::new();
    let java_declarations = std::cell::OnceCell::new();
    let mut pending = flows::Pending::new(inv);
    let reader = reader_calls::Index::default();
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
        let first_view = original.svelte_module.is_none() || module;
        if index_file > 0 && first_view {
            pending.flush(index_file - 1, emit);
        }
        let bind::Slot {
            mut view,
            imports: resolved_imports,
        } = if first_view {
            plan.take(index_file, original)
        } else {
            bind::Slot::default()
        };
        if original.skip {
            continue;
        }
        let (scan_file, rules) = plan.policy(&original.language);
        // Both Svelte views append to the same frame and drain at the
        // first view only. Neither participates in the projection queue.
        if rules.pass == FilePass::ProjectOnly
            || !first_view && crate::incremental::reused(original)
        {
            continue;
        }
        let mut rows = crate::incremental::rows(original, 0);
        if crate::incremental::replay(original, &mut rows, &mut |mut r| {
            if r.flow_file != 0 {
                pending.reposition(index_file, &mut r);
            }
            emit(r);
        }) {
            prepared.remove(original.path.as_str());
            deferred.remove(original.path.as_str());
            initializers.remove(&index_file);
            finish_file(original, rules, &mut extra, &mut js_scans);
            continue;
        }
        let emit = &mut |r| crate::incremental::capture(&mut rows, emit, r);
        reader.emit(inv, original, emit);
        match rules.pass {
            FilePass::Pascal => {
                pascal.scan(original, emit);
                continue;
            }
            FilePass::Apex => {
                apex.resolve(original, emit);
                continue;
            }
            FilePass::PowerShell => {
                powershell.resolve(original, emit);
                continue;
            }
            _ => {}
        }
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
        let (scan_file, rules) = if f.language == original.language {
            (scan_file, rules)
        } else {
            plan.policy(&f.language)
        };
        let source = edge_source(f);
        if matches!(rules.pass, FilePass::Template | FilePass::TemplateImports) {
            if rules.pass == FilePass::TemplateImports {
                imports::scan(f, &source, modules, emit);
            }
            templates.resolve(f, &source, inv.full, emit);
            continue;
        }
        let (bindings, mut stores, tests, validation, scope_failed) =
            if let Some((bindings, stores, tests, imports, validation, scope_failed)) =
                prepared.remove(f.path.as_str())
            {
                imports.into_iter().for_each(&mut *emit);
                (bindings, stores, tests, validation, scope_failed)
            } else {
                let mut bindings = if let Some((bindings, specs)) =
                    resolved_imports.or_else(|| deferred.remove(f.path.as_str()))
                {
                    imports::emit_specs(f, modules, specs, emit);
                    bindings
                } else if scope.is_some() {
                    // Bind the two scripts separately, but classify each
                    // file import once. An eager site can be in either one.
                    let (bindings, specs) = imports::declarations(f, &source, modules, true);
                    script_imports.extend(specs);
                    if !module {
                        imports::emit_specs(f, modules, std::mem::take(&mut script_imports), emit);
                    }
                    bindings
                } else {
                    imports::scan(f, &source, modules, emit)
                };
                if let Some(outer) = module_bindings.take() {
                    for (local, binding) in outer {
                        bindings.entry(local).or_insert(binding);
                    }
                }
                if scope.is_some() {
                    js_scans.remove(original.path.as_str());
                }
                let (stores, tests, scan, validation, scope_failed) = prepare(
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
                (bindings, stores, tests, validation, scope_failed)
            };
        let lines = std::cell::OnceCell::new();
        if let Some(v) = &mut view {
            let _ = lines.set(std::mem::take(&mut v.starts));
        }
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
            (scan_file || rules.pass == FilePass::Native)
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
        if rules.pass == FilePass::FSharp {
            fsharp.scan(f, &source, index_file, &mut pending, emit, sites);
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let c = c
            .as_ref()
            .filter(|_| rules.pass == FilePass::Native)
            .zip(extra.as_ref())
            .map(|(index, calls)| index.resolver(calls));
        let go = go.as_ref().filter(|_| rules.pass == FilePass::Go);
        let mut literals = go.map_or_else(Default::default, |go| go.composites(f, sites, inv.full));
        let go = go.filter(|_| inv.full);
        if let Some(index) = go {
            index.values(f, &source, emit, sites);
        }
        if !scan_file && !inv.full {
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
                vue.spec_edges(f, &tests, &bindings, modules, &stores, &index.methods, emit);
            }
        }
        let mut vue_renders = vue::templates::Renders::default();
        if rules.script == Script::Vue {
            vue_renders = vue.templates(
                inv,
                modules,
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
            modules,
            stores: &stores,
            js: &js_scans,
            file,
            global: &global,
            foreign: &foreign,
            children,
            bindings: &bindings,
            python_stars: Default::default(),
            js_scripts: &js_scripts,
            scope_timeout: inv.scope_timeout.as_ref(),
            scope_failures: &scope_failures,
            python_imports: &python_imports,
            source: f,
            rust_lexical: &rust_lexical,
            local_lexical: Default::default(),
            csharp_trees: &csharp_trees,
            reach: &reach,
            csharp_bases: Default::default(),
            csharp_verbatim: Default::default(),
            objc: Default::default(),
            zig_sites: Default::default(),
            alias_gate: Default::default(),
            rust_facts: &rust_facts,
            rust_world: &rust_world,
            rust_macros: &rust_macros,
            dart_locals: Default::default(),
            py_values: Default::default(),
            php_included: if rules.names == Names::Namespaced {
                modules.php_included(f)
            } else {
                Vec::new()
            },
            py: (rules.names == Names::Python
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
                    crate::syntax::python_scopes::Scopes::for_file(f, &source, sites.is_some())
                })
            }),
        };
        let component = f
            .symbols
            .iter()
            .find(|s| s.kind == "component" && rules.script != Script::None);
        if rules.script != Script::None && !scope_failed {
            // Top-level references have the same owner as top-level calls.
            let owner = component.map_or(&f.id, |s| &s.id);
            calls.value_references(owner, &vue_renders.values, emit);
        }
        if inv.full && rules.names == Names::Python {
            calls.python_value_references(emit);
            if let Some(fields) = &python_fields {
                fields.resolve(index_file, offsets, sites, emit);
            }
        }
        if inv.full && f.language == "Java" {
            let declared = || {
                java_declarations.get_or_init(|| {
                    method_values::Declared::new(&global, type_imports, extra.as_ref())
                })
            };
            calls.method_values(&source, &declared, emit);
        }
        if rules.pass == FilePass::ObjCpp {
            calls.objcpp_calls(extra.as_ref(), emit);
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let mut renders = js_scans
            .get(f.path.as_str())
            .map(|scan| jsx::Renders::new(f, &scan.renders, &global, modules, sites))
            .unwrap_or_default();
        // All call producers, including the full-profile receiver pass,
        // must see pending render sites before the stream drops duplicates.
        let downstream = &mut *emit;
        let emit = &mut |mut relation| {
            renders.merge(&mut relation);
            literals.merge(&mut relation);
            downstream(relation)
        };
        let haskell_imports =
            (rules.pass == FilePass::Haskell).then(|| haskell::Imports::new(&source));
        let ocaml_scope = (rules.pass == FilePass::Ocaml)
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
        let filtered = match &mut view {
            Some(v) => v.filtered.take(),
            None => crate::syntax::call_sites::filtered(f, &source),
        };
        if let Some(code) = &filtered {
            top.copy_from_slice(code.as_bytes());
        }
        let constants = std::cell::OnceCell::new();
        // Symbols that share a line with a sibling, such as members of a
        // one-line Rust impl, are scanned by their exact byte range so one
        // member's declaration is not read as a call from the other.
        let shared = match &mut view {
            Some(v) => std::mem::take(&mut v.shared),
            None => shared_lines(&f.symbols),
        };
        // Swift can parse a receiver such as `copy` as an operator. Use the
        // declaration spans to keep both call scans inside the caller.
        let swift_functions = (f.language == "Swift").then(|| {
            f.symbols
                .iter()
                .filter(|s| matches!(s.kind.as_str(), "function" | "method"))
                .filter(|s| s.source_start_byte < s.source_end_byte)
                .map(|s| (s.source_start_byte, s.source_end_byte))
                .collect::<std::collections::BTreeMap<_, _>>()
        });
        for (index, from) in f.symbols.iter().enumerate() {
            if rules.file_scope == Some(from.kind.as_str())
                || component.is_some()
                    && matches!(from.kind.as_str(), "document" | "component" | "element")
            {
                continue;
            }
            let static_block =
                matches!(rules.extent, bind::Extent::StaticBlocks) && from.kind == "block";
            let task = matches!(rules.extent, bind::Extent::Tasks)
                && matches!(from.kind.as_str(), "task" | "test");
            let swift_caller = swift_functions
                .as_ref()
                .filter(|_| swift_span(from, source.len()));
            let class_body = rules.names == Names::Python
                && from.kind == "class"
                && calls
                    .py
                    .as_ref()
                    .is_some_and(|s| s.class_bodies.contains_key(&from.id));
            let Some(range) = body_range(
                from,
                rules,
                shared.contains(&index),
                offsets,
                source.len(),
                swift_caller.is_some(),
                class_body,
            ) else {
                continue;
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
            let nested: Vec<_> = if let Some(functions) = swift_caller {
                functions
                    .range(range.start + 1..range.end)
                    .filter(|(_, end)| **end <= range.end)
                    .map(|(&start, &end)| start - range.start..end - range.start)
                    .collect()
            } else if rules.java_receivers && matches!(from.kind.as_str(), "method" | "annotation")
            {
                java_methods::nested(from, &f.symbols[index + 1..], &range)
            } else if static_block || task {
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
            let prepared = view.as_mut().and_then(|v| v.bodies.remove(&index));
            let shared_calls = prepared.as_ref().and_then(|b| b.calls.as_ref());
            let java = extra
                .as_ref()
                .filter(|_| rules.java_receivers)
                .and_then(|idx| calls.java_receivers(idx, from, call_block, range.start, emit));
            let call_block = java.as_deref().unwrap_or(call_block);
            if rules.pass == FilePass::Erlang {
                {
                    erlang.scan(from, block, range.start, &global, sites, emit);
                }
            } else if let Some(imports) = &haskell_imports {
                specialists::scan(f, range.clone(), sites, emit, |emit| {
                    imports.scan(from, block, &global, emit)
                });
            } else if let Some(scope) = &ocaml_scope {
                specialists::scan(f, range.clone(), sites, emit, |emit| {
                    ocaml::scan(from, executable, &global, scope, inv.full, emit)
                });
            } else if rules.names == Names::Python && from.kind == "class" {
                if let Some(body) = calls.py.as_ref().and_then(|s| s.class_bodies.get(&from.id)) {
                    calls.scan_profile(extra.as_ref(), Some(from), body, range.start, None, emit);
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
                        shared_calls.filter(|_| std::ptr::eq(call_block, executable)),
                        &calls.children,
                        emit,
                        range.start,
                        sites,
                    );
                } else if scan_file {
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
                    calls.scan_profile(
                        extra.as_ref(),
                        Some(from),
                        direct_block,
                        range.start,
                        shared_calls.filter(|_| std::ptr::eq(direct_block, executable)),
                        emit,
                    );
                }
            }
            if inv.full {
                if !is_type(from) && from.kind != "module" {
                    flows::scan(
                        from,
                        executable,
                        prepared,
                        |name| calls.scoped_use(Some(from), name).is_some(),
                        |name, offsets, masked| {
                            if bind::rules(&from.language).names == Names::Namespaced {
                                return calls.php_flow_targets(from, name, offsets, masked);
                            }
                            if let Some(go) = go {
                                go.targets(from, name)
                            } else if let Some(c) = c {
                                c.targets(from, name, range.start, offsets)
                            } else {
                                let sites = calls.scoped_flow_use(from, name, offsets);
                                calls.targets_at(Some(from), name, true, sites.as_ref())
                            }
                        },
                        &mut |r| pending.add(index_file, from, r, emit),
                    );
                }
                let service_block = if rules.pass == FilePass::Go
                    && from.source_end_byte > from.source_start_byte
                {
                    source
                        .get(from.source_start_byte..from.source_end_byte)
                        .unwrap_or(block)
                } else {
                    block
                };
                services::boundaries(from, service_block, emit);
            }
            if rules.routes {
                let masked = route_source
                    .as_ref()
                    .and_then(|s| s.get(range.clone()))
                    .unwrap_or(block);
                let filtered;
                let masked = if rules.script != Script::None {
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
                    |route| crate::incremental::route_handled(original, handled, route),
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
                if rules.script == Script::Vue || store.is_some() {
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
                } else if matches!(rules.receivers, bind::Receivers::NativeAndShared)
                    || c.is_none() && scan_file
                {
                    // A scoped Elixir alias can also name an unrelated
                    // module. Do not re-resolve a consumed call by spelling.
                    let block = if matches!(rules.receivers, bind::Receivers::MaskedDirect) {
                        &direct[range.clone()]
                    } else {
                        call_block
                    };
                    if matches!(rules.receivers, bind::Receivers::Messages) {
                        calls.objc_messages(extra, from, range.clone(), emit);
                    }
                    let owners = vue.owners(from);
                    if owners.is_empty() {
                        if rules.script == Script::Vue {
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
        if matches!(
            rules.pass,
            FilePass::Erlang | FilePass::Haskell | FilePass::Ocaml
        ) {
            if let Some((sites, sink)) = positions.zip(sink) {
                sites.flush(sink);
            }
            continue;
        }
        let mut top =
            String::from_utf8(top).unwrap_or_else(|error| " ".repeat(error.as_bytes().len()));
        // Declaration lines without a symbol to mask them. The receiver pass
        // reads file offsets, so it always sees them blanked in place.
        let stubs = rules.stubs.map(|pattern| pattern());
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
                if rules.names == Names::Python {
                    receiver_top = Some(blank(&top));
                }
                stub.replace_all(&top, "").into_owned()
            };
        }
        if let Some(go) = go {
            go.scan(f, None, &top, 0, emit, sites);
        } else if let Some(c) = c {
            c.scan(f, None, &top, None, &calls.children, emit, 0, sites);
        } else if scan_file {
            if inv.full {
                if let Some(owner) = component.filter(|_| rules.script == Script::Vue) {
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
            calls.scan_profile(extra.as_ref(), None, &top, 0, None, &mut |mut r| {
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
                if let Some(code) = top_level_receiver_code(f, top, view) {
                    // A PHP namespace section is read with its own scope.
                    let sections = if rules.names == Names::Namespaced {
                        type_imports.php_sections(&f.path, code.len())
                    } else {
                        vec![0..code.len()]
                    };
                    for section in sections {
                        // The syntax mask leaves only real receiver operators.
                        // Skip empty intervals between consecutive PHP imports.
                        if rules.names == Names::Namespaced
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
        if inv.full && rules.extensions {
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
        finish_file(f, rules, &mut extra, &mut js_scans);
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
        let error = if bind::rules(&f.language).pass == FilePass::Ocaml {
            f.ocaml_types.get()?.as_ref().err()
        } else {
            f.namespace_sites.get()?.as_ref().err()
        };
        error.map(|d| (**d).clone())
    }));
    failures.extend(scope_failures.into_inner().into_values());
    // After the ordinary scans: an edge they already emit keeps their row,
    // and this pass adds only what they do not resolve.
    failures.extend(references::resolve(inv, emit));
    failures
}

fn finish_file(
    f: &File,
    rules: bind::Rules,
    extra: &mut Option<full_calls::Index<'_>>,
    js_scans: &mut js_calls::Scans<'_>,
) {
    if let Some(index) = extra.as_mut().filter(|_| rules.java_receivers) {
        index.finish_java_file(&f.path);
    }
    // Only reopened namespaces are consulted after a file's turn.
    if rules.script != Script::None
        && js_scans
            .get(f.path.as_str())
            .is_some_and(|scan| scan.namespace.is_empty())
    {
        js_scans.remove(f.path.as_str());
    }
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

type LexicalCache =
    std::cell::RefCell<HashMap<String, Option<std::sync::Arc<crate::syntax::lexical::Scopes>>>>;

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
    // Files this PHP source includes. Their global functions are loaded.
    php_included: Vec<usize>,
    rust_lexical: &'a LexicalCache,
    // Java scopes and Rust failures belong to the current source file.
    local_lexical: LexicalCache,
    // C# scopes and type-path facts are also shared across source files.
    csharp_trees: &'a full_calls::CsharpTrees<'a>,
    reach: &'a reach::Index<'a>,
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
    rust_world: &'a rust_world::World,
    // The names the repository's `macro_rules!` macros declare, read from
    // every Rust file's facts on first use.
    rust_macros: &'a std::cell::OnceCell<HashSet<String>>,
    // Call sites of this Dart source's local functions, collected on first use.
    dart_locals: std::cell::OnceCell<dart::LocalSites>,
    // Python names the file uses other than as a callee, once per file.
    py_values: std::cell::OnceCell<HashSet<String>>,
}

#[path = "direct.rs"]
mod direct;
pub(crate) use direct::recursion;

/// Exercise the binder in isolation from registration and structural passes.
#[cfg(test)]
pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let modules = modules::Modules::new(inv);
    bind::resolve(
        inv,
        &modules,
        emit,
        Default::default(),
        Default::default(),
        None,
    );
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
        for file in &mut inv.files {
            file.facts = None;
        }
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
        js_calls::FACT_PARSES.with(|p| p.borrow_mut().clear());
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
        assert!(failures[0]
            .effect_on_semantic_completeness
            .contains("function value references"));
        js_calls::FACT_PARSES.with(|p| assert!(!p.borrow().contains_key("app.ts")));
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
#[path = "../../edges/bare_call_tests.rs"]
mod bare_call_tests;

#[cfg(test)]
#[path = "../../edges/import_binding_tests.rs"]
mod import_binding_tests;

#[cfg(test)]
#[path = "../../edges/import_forms.rs"]
mod import_forms;

#[cfg(test)]
#[path = "../../edges/import_languages.rs"]
mod import_languages;

#[cfg(test)]
#[path = "../../edges/non_calls.rs"]
mod non_calls;

#[cfg(test)]
#[path = "../../edges/top_level_tests.rs"]
mod top_level_tests;

#[cfg(test)]
pub(crate) fn resolve_masked(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    masks: &HashMap<String, Vec<(usize, usize)>>,
    handled: &HashSet<String>,
) -> Vec<Diagnostic> {
    resolve_masked_with_sites(inv, emit, masks, handled, None, Default::default())
}

#[cfg(test)]
pub(crate) fn resolve_masked_with_sites(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    masks: &HashMap<String, Vec<(usize, usize)>>,
    handled: &HashSet<String>,
    sites: Option<&scip::Sink<'_>>,
    rust: rust_world::Parsed,
) -> Vec<Diagnostic> {
    let routes = crate::syntax::registrations::Registered {
        masks: masks.clone(),
        handled: handled.clone(),
        ..Default::default()
    };
    let modules = modules::Modules::new(inv);
    bind::resolve(inv, &modules, emit, routes, rust, sites)
}
