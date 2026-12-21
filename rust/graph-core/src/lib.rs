//! Uncapped fast and full committed-tree snapshot.
mod boundaries;
#[path = "shared/c.rs"]
mod c;
mod edges;
mod fallback;
mod hcl;
mod inventory;
mod model;
#[cfg(feature = "parity")]
mod parity;
mod provider;
mod raw;
mod similarity;
mod stream;
mod symbols;
mod syntax;
mod yaml;
use model::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::path::Path;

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
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    populate_with_options(inv, workers, false)
}

pub(crate) fn populate_with_options(inv: &mut Inventory, workers: usize, syntax_only: bool) {
    let key = &inv.key;
    let full = inv.full;
    let chunk = inv.files.len().div_ceil(workers.max(1)).max(1);
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for files in inv.files.chunks_mut(chunk) {
            tasks.push(scope.spawn(move || {
                let mut warnings = Vec::new();
                for f in files.iter_mut().filter(|f| !f.skip) {
                    let parsed = if full && matches!(f.language.as_str(), "C" | "C++") {
                        syntax::c_family::classify(f);
                        syntax::c_family::parse(f)
                    } else {
                        parse(f)
                    };
                    f.failures.extend(parsed.failures);
                    if !syntax_only {
                        syntax::js_scopes::check_truncation(f);
                    }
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

/// Supported analysis levels for an uncapped committed-tree snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Fast,
    Full,
}

/// Run the graph-core command with the current process arguments and streams.
pub fn run() -> io::Result<()> {
    #[cfg(feature = "parity")]
    if parity::dispatch() {
        return Ok(());
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (path, profile) = match args.as_slice() {
        [flag] if flag == "--provider-v1" => return provider::run(),
        [flag] if flag == "--parse-v1" => return raw::run(),
        [path] => (path, Profile::Fast),
        [flag, mode, path] if flag == "--profile" && (mode == "fast" || mode == "full") => (
            path,
            if mode == "full" {
                Profile::Full
            } else {
                Profile::Fast
            },
        ),
        _ => {
            return Err(io::Error::other(
                "usage: standalone-graph [--profile fast|full] REPO",
            ))
        }
    };
    snapshot(Path::new(path), profile, io::stdout().lock())
}

/// Stream the repository's HEAD graph as NDJSON, including its health summary.
/// The caller supplies the output sink. Analysis uses the local Git repository.
pub fn snapshot(repo: &Path, profile: Profile, output: impl Write) -> io::Result<()> {
    let full = profile == Profile::Full;
    let mut inv = inventory::load(repo)?;
    inv.full = full;
    let mut out = stream::Stream::new(BufWriter::with_capacity(256 * 1024, output));
    out.header(&inv, full)?;
    populate(&mut inv);
    symbols::registration_aliases(&mut inv);
    for f in &mut inv.files {
        out.row(f)?;
        for s in &mut f.symbols {
            out.row(s)?;
            s.release_wire_fields();
        }
    }
    let mut seen = HashSet::new();
    let mut flow_evidence = HashMap::new();
    let mut duplicate_flows = 0usize;
    let mut counts = BTreeMap::new();
    let mut external = BTreeMap::<String, Option<(String, String)>>::new();
    let mut status = Ok(());
    let mut emit = |mut r: Relation| {
        if status.is_err()
            || !full
                && matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS")
                && !matches!(
                    r.resolution.as_str(),
                    "exact" | "package" | "import_resolved"
                )
        {
            return;
        }
        let key = edge_key(&r);
        let fresh = seen.insert(key);
        if r.kind == "DATA_FLOWS" {
            let hash = r
                .evidence
                .iter()
                .flat_map(|e| e.kind.bytes().chain([0]).chain(e.detail.bytes()).chain([0]))
                .fold(14695981039346656037u64, |h, b| {
                    (h ^ b as u64).wrapping_mul(1099511628211)
                });
            if fresh {
                flow_evidence.insert(key, hash);
            } else if flow_evidence.get(&key).is_some_and(|&old| old != hash) {
                flow_evidence.remove(&key);
                duplicate_flows += 1;
            }
        }
        if !fresh {
            return;
        }
        if !full {
            r.evidence.clear();
        }
        r.record_type = "relation";
        r.provenance = match (r.kind.as_str(), r.resolution.as_str()) {
            (
                "HANDLES_ROUTE" | "HANDLES_TOOL" | "HANDLES_GRPC" | "HANDLES_GRAPHQL"
                | "HANDLES_TRPC" | "HTTP_CALLS" | "EMITS" | "LISTENS_ON" | "SIMILAR_TO" | "TESTS",
                _,
            )
            | (_, "type_inferred") => "INFERRED",
            (_, "exact" | "full" | "resolved" | "import_resolved" | "package") => "EXTRACTED",
            _ => "AMBIGUOUS",
        }
        .into();
        for id in [&r.from_id, &r.to_id] {
            if id.starts_with("external:") {
                let record = external.entry(id.clone()).or_default();
                if full
                    && record.is_none()
                    && matches!(
                        r.kind.as_str(),
                        "HANDLES_ROUTE"
                            | "HANDLES_GRPC"
                            | "HANDLES_GRAPHQL"
                            | "HANDLES_TRPC"
                            | "HTTP_CALLS"
                            | "EMITS"
                            | "LISTENS_ON"
                            | "CONFIGURES"
                    )
                {
                    let source = if id == &r.from_id {
                        &r.to_id
                    } else {
                        &r.from_id
                    };
                    *record = Some((source.clone(), r.reason.clone()));
                }
            }
        }
        status = out.row(&r);
        *counts.entry(r.kind).or_default() += 1usize;
    };
    resolve_base_relations(&mut inv, &mut emit);
    if full {
        // History, external endpoints and the summary still borrow the inventory.
        similarity::resolve(&inv, &mut emit);
    }
    let history_error = if full {
        inventory::history::resolve(&inv, &mut emit).err()
    } else {
        None
    };
    status?;
    if duplicate_flows > 0 {
        inv.warnings.push(Diagnostic{
            code:"W_DATA_FLOW_EVIDENCE_UNMERGED".into(),severity:"info".into(),
            effect_scope:"snapshot".into(),
            effect_on_semantic_completeness:"each DATA_FLOWS relation carries every flow found by the symbol that produced it; on these edges a second symbol justified the same edge and its flows were dropped, so the evidence array explains the edge from one side only. The affected edges are counted, not identified: each record had already been written when its second producer appeared, so none of them can be marked individually and a consumer cannot tell from a relation alone whether it is one of them".into(),
            detail:format!("{} DATA_FLOWS edge(s) were justified by more than one symbol, typically mutual recursion where one side forwards a parameter and the other returns a call; the relation, its confidence and its reason are unaffected. Independent of EVIDENCE_TRUNCATED: one edge can be both, neither supersedes the other, and this count includes edges that were also truncated",duplicate_flows),
            ..Default::default()
        });
    }
    if let Some(err) = history_error {
        inv.warnings.push(Diagnostic{code:"W_COCHANGE_HISTORY_UNAVAILABLE".into(), severity:"warning".into(),
            effect_on_semantic_completeness:"git history could not be read, so this snapshot has no FILE_CHANGES_WITH (co-change) relations; an empty co-change answer means unknown, not uncoupled".into(),
            effect_scope:"snapshot".into(),detail:err.to_string(),..Default::default()});
    }
    out.externals(&inv, external)?;
    out.summary(&inv, counts)?;
    out.flush()
}

/// Resolve semantic edges preceding similarity in stream order. The caller handles history, edge
/// deduplication, profile-specific wire projection and output errors.
fn resolve_base_relations(inv: &mut Inventory, mut emit: impl FnMut(Relation)) {
    let full = inv.full;
    let mut bridges = edges::services::Bridges::default();
    let mut observe = |r: Relation| {
        if full {
            bridges.observe(&r)
        }
        emit(r)
    };
    symbols::structural(inv, &mut observe);
    let mut routes = syntax::registrations::resolve(inv, &mut observe);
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
    let failures = edges::resolve_masked(inv, &mut observe, &routes.masks, &routes.handled);
    drop(routes);
    if !failures.is_empty() {
        inv.failures.extend(failures);
        inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    }
    syntax::registrations::mounted(inv, &mut observe);
    if full {
        bridges.finish(inv, &mut emit);
    }
    if full {
        edges::signature::resolve(inv, &mut emit);
    }
    hcl::resolve(inv, &mut emit);
    yaml::resolve(inv, &mut emit);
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
}
