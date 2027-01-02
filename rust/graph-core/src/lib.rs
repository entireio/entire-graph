//! Graph extraction, incremental resolution and the companion protocol.
include!("next/engine.rs");

pub use syntax::isolation::{serve as serve_parser_worker, PARSER_EXECUTABLE};

#[cfg(test)]
mod declaration_tests;
#[cfg(test)]
mod dialect_tests;
#[cfg(test)]
mod hostile_input_tests;
#[cfg(test)]
mod non_ascii_tests;

#[cfg(test)]
fn populate_with_options(inv: &mut Inventory, workers: usize, syntax_only: bool) {
    next::scheduler::prepare(inv, workers, syntax_only, false);
}
#[cfg(test)]
use next::scheduler::prepare as populate_for_provider;

#[cfg(test)]
fn resolve_base_relations(inv: &mut Inventory, emit: impl FnMut(Relation)) {
    next::link::resolve_with_sites(inv, emit, None);
}

#[cfg(test)]
use next::link::resolve_with_sites;

#[cfg(test)]
fn parse(file: &File) -> Parsed {
    let Some((_, backend)) = syntax::families::lookup(&file.language) else {
        return fallback::parse_file(file);
    };
    let mut source = File {
        id: file.id.clone(),
        path: file.path.clone(),
        language: file.language.clone(),
        content: file.content.clone(),
        import_extension: file.import_extension.clone(),
        ..Default::default()
    };
    backend.declarations(&mut source, false, false, None).0
}
