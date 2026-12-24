//! Uncapped fast and full committed-tree snapshot.
mod boundaries;
#[path = "shared/c.rs"]
mod c;
#[cfg(test)]
mod declaration_tests;
mod dotnet;
mod edges;
mod fallback;
mod hcl;
mod inventory;
mod legacy;
mod model;
mod pascal;
mod provider;
mod raw;
mod similarity;
mod stream;
mod symbols;
mod syntax;
mod yaml;
use model::*;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::path::Path;

fn parse(file: &File) -> Parsed {
    let (p, l, s) = (
        file.path.as_str(),
        file.language.as_str(),
        file.content.as_slice(),
    );
    match l {
        "COBOL" | "Fortran" => legacy::parse(file),
        "Svelte" | "Astro" => fallback::components::parse(file).0,
        "C" | "C++" => Parsed {
            entities: c::extract(s),
            ..Default::default()
        },
        "Go" | "JavaScript" | "TypeScript" | "Python" | "Rust" | "Bash" | "Objective-C"
        | "Ruby" | "Perl" => syntax::parse(p, l, s),
        "Verilog" | "SystemVerilog" => syntax::verilog::parse(file),
        "PowerShell" => syntax::powershell::parse(p, s),
        "Protocol Buffers" => syntax::parse_proto(p, s),
        "YAML" => yaml::parse(p, l, s),
        "Pascal" => pascal::parse(p, s),
        l if syntax::supports(l) => syntax::parse(p, l, s),
        _ => fallback::parse(p, l, s),
    }
}
fn populate(inv: &mut Inventory) {
    extern "C" {
        fn graph_physical_cores() -> std::os::raw::c_uint;
    }
    // SAFETY: the shared topology probe takes no arguments and returns a count.
    let physical = unsafe { graph_physical_cores() } as usize;
    let workers = if physical == 0 {
        available_workers()
    } else {
        physical
    };
    populate_with_options(inv, workers, false)
}

fn available_workers() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn populate_file(key: &str, full: bool, syntax_only: bool, f: &mut File) -> Vec<Diagnostic> {
    if f.cached {
        // Keep cached declarations. Recover only the call-site
        // information that is absent from private symbol rows.
        if !syntax_only {
            f.module_sites = syntax::module_sites::rebuild(f);
            syntax::call_sites::restore(f, full);
        }
        return Vec::new();
    }
    let parsed = if matches!(f.language.as_str(), "Svelte" | "Astro") {
        let (parsed, view) = fallback::components::parse(f);
        if !syntax_only {
            view.apply(f);
        }
        parsed
    } else if full && matches!(f.language.as_str(), "C" | "C++") {
        syntax::c_family::classify(f);
        syntax::c_family::parse(f)
    } else {
        parse(f)
    };
    if f.language == "Vue" {
        let view = fallback::vue::view(&f.content);
        f.content = view.script;
        f.script_sources = view.sources;
        if !syntax_only && !view.blocks.is_empty() {
            f.vue_blocks = view.blocks;
            f.vue_setup = view.setup;
            f.vue_template = view.markup;
        }
    }
    f.call_exclusions = parsed.call_exclusions;
    f.powershell = parsed.powershell;
    f.solidity = parsed.solidity;
    f.failures.extend(parsed.failures);
    if !syntax_only {
        f.module_sites = parsed.module_sites;
        f.legacy = parsed.legacy;
        syntax::js_scopes::check_truncation(f);
    }
    f.symbols = symbols::records(key, f, parsed.entities);
    parsed.warnings
}

pub(crate) fn populate_with_options(inv: &mut Inventory, workers: usize, syntax_only: bool) {
    let files = std::mem::take(&mut inv.files);
    populate_stream(inv, workers.min(files.len()), syntax_only, |send| {
        files.into_iter().for_each(send)
    });
}

fn populate_stream<R>(
    inv: &mut Inventory,
    workers: usize,
    syntax_only: bool,
    read: impl FnOnce(&mut dyn FnMut(File)) -> R,
) -> R {
    let key = &inv.key;
    let full = inv.full;
    inv.workers = workers.clamp(1, available_workers());
    let result = map_files(
        inv.workers,
        read,
        |f| populate_file(key, full, syntax_only, f),
        |mut f, warnings| {
            inv.warnings.extend(warnings);
            inv.failures.append(&mut f.failures);
            inv.files.push(f);
        },
    );
    inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    result
}

// Start parsing while the host is still sending files. Workers claim the
// next file as they become free. Each file has its own result slot, drained
// in submission order. Bound the backlog even when the first file is slow.
fn map_files<T: Send, R>(
    workers: usize,
    read: impl FnOnce(&mut dyn FnMut(File)) -> R,
    process: impl Fn(&mut File) -> Vec<T> + Sync,
    mut reduce: impl FnMut(File, Vec<T>),
) -> R {
    use std::collections::VecDeque;
    use std::sync::{mpsc, Mutex};

    type Output<T> = (File, Vec<T>);
    let workers = workers.max(1);
    let (send, jobs) = mpsc::sync_channel::<(File, mpsc::SyncSender<Output<T>>)>(workers);
    let jobs = Mutex::new(jobs);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let job = jobs.lock().unwrap().recv();
                let Ok((mut file, result)) = job else { break };
                let items = if file.skip {
                    Vec::new()
                } else {
                    process_guarded(&mut file, &process)
                };
                if result.send((file, items)).is_err() {
                    break;
                }
            });
        }
        let mut drain = |rx: mpsc::Receiver<Output<T>>| {
            let (file, items) = rx.recv().unwrap();
            reduce(file, items);
        };
        let mut pending = VecDeque::new();
        let result = read(&mut |file| {
            if pending.len() == 2 * workers {
                drain(pending.pop_front().unwrap());
            }
            let (tx, rx) = mpsc::sync_channel(1);
            send.send((file, tx)).unwrap();
            pending.push_back(rx);
        });
        drop(send);
        for rx in pending {
            drain(rx);
        }
        result
    })
}

fn process_guarded<T>(f: &mut File, parse: impl FnOnce(&mut File) -> Vec<T>) -> Vec<T> {
    if let Ok(items) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parse(f))) {
        return items;
    }
    // Discard all partially rewritten source views, cached symbols and
    // resolver inputs. Only the file's inventory record survives an unwind.
    let failure = Diagnostic {
        code: "E_PARSE_ERROR".into(),
        severity: "warning".into(),
        file_path: f.path.clone(),
        language: f.language.clone(),
        effect_scope: "file".into(),
        effect_on_semantic_completeness: "file worker failed; semantic facts may be missing".into(),
        detail: "file worker panicked".into(),
    };
    *f = File {
        record_type: f.record_type,
        id: std::mem::take(&mut f.id),
        path: std::mem::take(&mut f.path),
        blob: std::mem::take(&mut f.blob),
        language: std::mem::take(&mut f.language),
        bytes: f.bytes,
        skip: true,
        failures: vec![failure],
        ..Default::default()
    };
    Vec::new()
}

#[test]
fn parser_panic_loses_only_its_file() {
    let files: Vec<_> = (0..17)
        .map(|i| File {
            path: format!("{i}.ts"),
            language: "TypeScript".into(),
            content: vec![1],
            ..Default::default()
        })
        .collect();
    let mut results = Vec::new();
    map_files(
        4,
        |send| files.into_iter().for_each(send),
        |f| {
            f.symbols.push(Symbol::default());
            if f.path == "3.ts" {
                panic!("test panic");
            }
            vec![Diagnostic {
                file_path: f.path.clone(),
                ..Default::default()
            }]
        },
        |f, w| results.push((f, w)),
    );
    assert_eq!(results.len(), 17);
    for (i, (f, w)) in results.into_iter().enumerate() {
        assert_eq!(f.path, format!("{i}.ts"));
        if i == 3 {
            assert!(f.skip && f.content.is_empty() && f.symbols.is_empty() && w.is_empty());
            assert_eq!(f.failures.len(), 1);
            assert_eq!(f.failures[0].file_path, f.path);
            assert_eq!(f.failures[0].code, "E_PARSE_ERROR");
        } else {
            assert!(!f.skip && f.failures.is_empty());
            assert_eq!(f.symbols.len(), 1);
            assert_eq!(w[0].file_path, f.path);
        }
    }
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
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (path, profile) = match args.as_slice() {
        [flag] if flag == "--provider-v2" => return provider::run(),
        [flag] if flag == "--parse-v2" => return raw::run(),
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
    let mut rust_tests = full.then(|| edges::rust_tests::Scopes::new(inv));
    let mut observe = |r: Relation| {
        if full {
            bridges.observe(&r)
        }
        if let Some(tests) = rust_tests.as_mut() {
            tests.observe(&r)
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
    // Ahead of the naming-convention TESTS pass: when both relate one pair,
    // the scope-evidenced relation is the one kept, so the test stays marked.
    if let Some(tests) = rust_tests {
        tests.finish(&mut emit);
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
