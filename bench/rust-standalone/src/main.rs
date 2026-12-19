//! Uncapped fast-profile committed-tree snapshot.
#[path = "../../rust-production/src/c.rs"]
mod c;
mod edges;
mod fallback;
mod inventory;
mod model;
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
    let path = std::env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("usage: standalone-graph REPO"))?;
    let mut inv = inventory::load(std::path::Path::new(&path))?;
    let mut out = stream::Stream::new(BufWriter::with_capacity(256 * 1024, io::stdout().lock()));
    out.header(&inv)?;
    populate(&mut inv);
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
    let routes = syntax::registrations::resolve(&inv, &mut emit);
    edges::resolve_masked(&inv, &mut emit, &routes.masks, &routes.handled);
    yaml::resolve(&inv, &mut emit);
    let mut config_files: Vec<_> = inv
        .files
        .iter()
        .filter(|f| {
            matches!(
                f.language.as_str(),
                "YAML" | "JSON" | "JSON5" | "TOML" | "Make" | "Kustomize" | "XML" | "Dockerfile"
            )
        })
        .collect();
    config_files.sort_unstable_by_key(|f| &f.path);
    for f in config_files {
        if f.language == "YAML" {
            yaml::configs(f, &mut emit)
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
