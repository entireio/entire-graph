//! Uncapped fast-profile committed-tree snapshot.
mod boundaries;
#[path = "../../rust-production/src/c.rs"]
mod c;
mod edges;
mod fallback;
mod hcl;
mod inventory;
mod model;
#[cfg(feature = "parity")]
mod parity;
mod stream;
mod symbols;
mod syntax;
mod yaml;
use model::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{self, BufWriter};
fn parse(file: &File) -> Parsed {
    let (p, l, s) = (
        file.path.as_str(),
        file.language.as_str(),
        file.content.as_slice(),
    );
    match l {
        "C" | "C++" => Parsed {
            entities: c::extract(s),
            ..Default::default()
        },
        "Go" | "JavaScript" | "TypeScript" | "Python" | "Rust" | "Bash" | "Objective-C"
        | "Ruby" | "Perl" => syntax::parse(p, l, s),
        "Protocol Buffers" => syntax::parse_proto(p, s),
        "YAML" => yaml::parse(p, l, s),
        l if syntax::supports(l) => syntax::parse(p, l, s),
        _ => fallback::parse(p, l, s),
    }
}
fn populate(inv: &mut Inventory) {
    let key = &inv.key;
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    let chunk = inv.files.len().div_ceil(workers).max(1);
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for files in inv.files.chunks_mut(chunk) {
            tasks.push(scope.spawn(move || {
                let mut warnings = Vec::new();
                for f in files.iter_mut().filter(|f| !f.skip) {
                    let parsed = parse(f);
                    f.failures.extend(parsed.failures);
                    syntax::js_scopes::check_truncation(f);
                    warnings.extend(parsed.warnings);
                    f.symbols = symbols::records(key, f, parsed.entities);
                }
                warnings
            }));
        }
        for t in tasks {
            inv.warnings.extend(t.join().unwrap());
        }
    });
    for f in &mut inv.files {
        inv.failures.append(&mut f.failures);
    }
    inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
}
fn edge_key(r: &Relation) -> u64 {
    let mut h = 14695981039346656037u64;
    for b in r
        .from_id
        .bytes()
        .chain([0])
        .chain(r.to_id.bytes())
        .chain([0])
        .chain(r.kind.bytes())
    {
        h = (h ^ b as u64).wrapping_mul(1099511628211);
    }
    h
}
fn main() -> io::Result<()> {
    #[cfg(feature = "parity")]
    if parity::dispatch() {
        return Ok(());
    }
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("usage: standalone-graph REPO"))?;
    let mut inv = inventory::load(std::path::Path::new(&path))?;
    let mut out = stream::Stream::new(BufWriter::with_capacity(256 * 1024, io::stdout().lock()));
    out.header(&inv)?;
    populate(&mut inv);
    symbols::registration_aliases(&mut inv);
    for f in &inv.files {
        out.row(f)?;
        for s in &f.symbols {
            out.row(s)?;
        }
    }
    let mut seen = HashSet::new();
    let mut counts = BTreeMap::new();
    let mut external = BTreeSet::new();
    let mut status = Ok(());
    let mut emit = |mut r: Relation| {
        if status.is_err()
            || matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS")
                && !matches!(
                    r.resolution.as_str(),
                    "exact" | "package" | "import_resolved"
                )
            || !seen.insert(edge_key(&r))
        {
            return;
        }
        r.record_type = "relation";
        r.provenance = match (r.kind.as_str(), r.resolution.as_str()) {
            ("HANDLES_ROUTE" | "HANDLES_TOOL", _) | (_, "type_inferred") => "INFERRED",
            (_, "exact" | "full" | "resolved" | "import_resolved" | "package") => "EXTRACTED",
            _ => "AMBIGUOUS",
        }
        .into();
        for id in [&r.from_id, &r.to_id] {
            if id.starts_with("external:") {
                external.insert(id.clone());
            }
        }
        status = out.row(&r);
        *counts.entry(r.kind).or_default() += 1usize;
    };
    symbols::structural(&mut inv, &mut emit);
    let mut routes = syntax::registrations::resolve(&inv, &mut emit);
    if !routes.failures.is_empty() {
        for failure in routes.failures.drain(..) {
            if let Some(old) = inv
                .failures
                .iter_mut()
                .find(|f| f.file_path == failure.file_path && f.code == failure.code)
            {
                for (value, extra) in [
                    (&mut old.detail, failure.detail),
                    (
                        &mut old.effect_on_semantic_completeness,
                        failure.effect_on_semantic_completeness,
                    ),
                ] {
                    if !extra.is_empty() && *value != extra {
                        if !value.is_empty() {
                            value.push_str("; also: ");
                        }
                        value.push_str(&extra);
                    }
                }
            } else {
                inv.failures.push(failure);
            }
        }
        inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    }
    routes.handled.extend(
        inv.files
            .iter()
            .flat_map(|f| f.symbols.iter())
            .filter(|s| s.kind == "route")
            .map(|s| s.name.clone()),
    );
    edges::resolve_masked(&inv, &mut emit, &routes.masks, &routes.handled);
    syntax::registrations::mounted(&inv, &mut emit);
    hcl::resolve(&inv, &mut emit);
    yaml::resolve(&inv, &mut emit);
    let mut config_files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| {
            matches!(
                f.language.as_str(),
                "YAML"
                    | "JSON"
                    | "JSON5"
                    | "TOML"
                    | "Make"
                    | "Kustomize"
                    | "XML"
                    | "Dockerfile"
                    | "HCL"
            )
        })
        .collect();
    config_files.sort_unstable_by_key(|f| &f.path);
    for f in config_files {
        if f.language == "YAML" {
            yaml::configs(f, &mut emit)
        } else if f.language == "HCL" {
            hcl::configs(f, &mut emit)
        } else {
            fallback::configs(f, &mut emit)
        }
    }
    status?;
    for id in external {
        out.external(&id)?;
    }
    out.summary(&inv, counts)?;
    out.flush()
}
