//! One link transaction for the whole inventory, including mixed routes.
//! Consumers observe every contribution before the output writer can collapse
//! duplicate edges. A project's reductions finish only after the final producer.

use super::facts::Store;
use crate::edges::{self, scip::Sink};
use crate::model::{Diagnostic, Inventory, Relation};
use crate::{fallback, hcl, manifests, syntax, yaml};

pub(crate) fn resolve_with_sites(
    inv: &mut Inventory,
    mut emit: impl FnMut(Relation),
    sites: Option<&Sink<'_>>,
) {
    if inv.files.iter().any(|f| f.language == "Rattle") {
        syntax::rattle::with_runtime(inv, &mut emit, sites, runtime);
    } else {
        runtime(inv, &mut emit, sites);
    }
    // The similarity pass reads only symbols and source bytes. Release
    // projections and local binding facts before allocating its sketches.
    for file in &mut inv.files {
        file.release_link_inputs();
    }
    inv.manifests.clear();
    inv.aliases.clear();
    if let Some(diagnostic) = crate::next::pattern::failure() {
        append_failures(inv, [diagnostic]);
    }
}

fn runtime(inv: &mut Inventory, emit: &mut dyn FnMut(Relation), sites: Option<&Sink<'_>>) {
    let facts = match Store::collect(inv) {
        Ok(store) => store,
        Err(failure) => {
            append_failures(inv, [*failure]);
            return;
        }
    };
    let mut observers = Observers::new(inv);
    let mut observe = |row: Relation| {
        observers.observe(&row);
        emit(row);
    };

    let rust = facts.structural(inv, &mut observe);
    // Consume all positions before taking fields out of the symbol vectors.
    let route_names: Vec<_> = facts.route_names(inv).collect();
    drop(facts);
    let mut detached = edges::python_fields::Detached::new(inv);
    let inv = &mut *detached;
    // Registration owns dispatch exclusions. Even a declaration with no
    // registration contributes to the negative lookup of unhandled routes.
    let mut routes = syntax::registrations::resolve(inv, &mut observe);
    merge_registration_failures(inv, std::mem::take(&mut routes.failures));
    routes.handled.extend(route_names);
    // Finalize exclusions before any project or file can replay a row.
    // Imports, calls and signatures read the same module graph, including its
    // negative lookups. Commit their diagnostics together after its final use.
    let maps = edges::modules::ScriptMaps::new(inv);
    crate::incremental::check_routes(inv, &routes.handled, &routes.masks, &maps.config_inputs);
    let modules = edges::modules::Modules::with_maps(inv, maps);
    let mut failures = edges::bind::resolve(inv, &modules, &mut observe, routes, rust, sites);
    syntax::java_scopes::mapper::resolve(inv, &mut observe, &mut failures);
    syntax::registrations::mounted(inv, &mut observe);

    failures.extend(observers.finish(inv, modules, emit, sites));
    append_failures(inv, failures);
    configurations(inv, emit);
}

struct Observers {
    scopes: edges::rust_tests::Scopes,
    dependencies: manifests::Links,
    full: Option<(edges::services::Bridges, edges::test_calls::Calls)>,
}

impl Observers {
    fn new(inv: &Inventory) -> Self {
        Self {
            scopes: edges::rust_tests::Scopes::new(inv),
            dependencies: manifests::Links::new(inv),
            full: inv
                .full
                .then(|| (Default::default(), edges::test_calls::Calls::new(inv))),
        }
    }

    fn observe(&mut self, row: &Relation) {
        if let Some((bridges, calls)) = &mut self.full {
            bridges.observe(row);
            calls.observe(row);
        }
        self.scopes.observe(row);
        self.dependencies.observe(row);
    }

    fn finish<'a>(
        self,
        inv: &'a Inventory,
        modules: edges::modules::Modules<'a>,
        emit: &mut dyn FnMut(Relation),
        sites: Option<&Sink<'_>>,
    ) -> Vec<Diagnostic> {
        let calls = self.full.map(|(bridges, calls)| {
            bridges.finish(inv, emit);
            syntax::desktop_bridge::resolve(inv, emit);
            calls
        });
        self.dependencies.finish(inv, emit);
        // When TESTS has several witnesses, prefer the actual scope over a
        // naming convention, then the naming convention over call inference.
        self.scopes.finish(emit);
        if let Some(calls) = calls {
            let failures = edges::signature::resolve_with_sites(inv, modules, emit, sites);
            calls.finish(emit);
            failures
        } else {
            Vec::new()
        }
    }
}

fn append_failures(inv: &mut Inventory, failures: impl IntoIterator<Item = Diagnostic>) {
    let previous = inv.failures.len();
    inv.failures.extend(failures);
    if inv.failures.len() != previous {
        inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    }
}

fn merge_registration_failures(inv: &mut Inventory, failures: Vec<Diagnostic>) {
    if failures.is_empty() {
        return;
    }
    for d in failures {
        let Some(old) = inv
            .failures
            .iter_mut()
            .find(|old| old.file_path == d.file_path && old.code == d.code)
        else {
            inv.failures.push(d);
            continue;
        };
        for (value, extra) in [
            (&mut old.detail, d.detail),
            (
                &mut old.effect_on_semantic_completeness,
                d.effect_on_semantic_completeness,
            ),
        ] {
            if extra.is_empty() || *value == extra {
                continue;
            }
            if !value.is_empty() {
                value.push_str("; also: ");
            }
            value.push_str(&extra);
        }
    }
    inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
}

fn configurations(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    hcl::resolve(inv, emit);
    yaml::resolve(inv, emit);
    let mut files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| {
            matches!(
                f.language.as_str(),
                "YAML"
                    | "HCL"
                    | "JSON"
                    | "JSON5"
                    | "TOML"
                    | "Make"
                    | "Kustomize"
                    | "XML"
                    | "Dockerfile"
            )
        })
        .collect();
    files.sort_unstable_by_key(|f| &f.path);
    for file in files {
        match file.language.as_str() {
            "YAML" => yaml::configs(file, emit),
            "HCL" => hcl::configs(file, emit),
            _ => fallback::configs(file, emit),
        }
    }
}
