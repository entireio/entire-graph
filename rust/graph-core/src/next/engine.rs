// Family engine entry points. The router chooses a backend before reading input.
#[path = "emit/boundaries.rs"]
mod boundaries;
#[path = "lang/c_family/headers.rs"]
mod c;

#[path = "lang/dotnet/project.rs"]
mod dotnet;
#[path = "link/workspace.rs"]
mod edges;
#[path = "../encoding.rs"]
mod encoding;
#[path = "extract/documents.rs"]
mod fallback;
#[path = "lang/jvm/gradle.rs"]
mod gradle;
#[path = "lang/hcl/resources.rs"]
mod hcl;

#[path = "../identity.rs"]
mod identity;
mod incremental;
mod resident;

#[path = "input/mod.rs"]
mod inventory;
#[path = "lang/legacy/declarations.rs"]
mod legacy;
#[path = "link/manifests.rs"]
mod manifests;
#[path = "lang/scientific/matlab.rs"]
mod matlab;
#[path = "facts/model.rs"]
mod model;
#[path = "mod.rs"]
mod next;

#[path = "lang/pascal/declarations.rs"]
mod pascal;
mod provider;
mod raw;
mod similarity;
#[path = "../stream.rs"]
mod stream;
#[path = "emit/symbols.rs"]
mod symbols;
#[path = "extract/mod.rs"]
mod syntax;
#[path = "../unicode.rs"]
mod unicode;
#[path = "lang/yaml/declarations.rs"]
mod yaml;
use model::*;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::path::Path;

fn populate(inv: &mut Inventory) {
    extern "C" {
        fn graph_physical_cores() -> std::os::raw::c_uint;
        fn graph_available_bytes() -> u64;
    }
    // SAFETY: both OS probes take no arguments and return scalar counts.
    let (physical, bytes) = unsafe { (graph_physical_cores() as usize, graph_available_bytes()) };
    let limit = available_workers();
    let cores = if physical == 0 {
        limit
    } else {
        physical.min(limit)
    };
    next::scheduler::prepare(inv, standalone_workers(cores, bytes), false, false);
}

fn standalone_workers(cores: usize, available: u64) -> usize {
    // As in the host, reserve four maximum-size inputs per worker for
    // parsing and scratch. Keep the old cap if headroom is unknown.
    let limit = if available == 0 {
        8
    } else {
        (available / (4 * inventory::LIMIT as u64)).max(1)
    };
    (cores as u64).min(limit) as usize
}

fn available_workers() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Stores a file's parse result and returns its warnings.
fn apply_declarations(
    key: &str,
    syntax_only: bool,
    f: &mut File,
    (parsed, view): (Parsed, Option<fallback::components::View>),
) -> Vec<Diagnostic> {
    if let Some(facts) = parsed.rattle.filter(|_| !syntax_only) {
        f.facts.get_or_insert_with(Default::default).rattle = Some(facts);
    }
    if !syntax_only && parsed.python_field_stamp.is_some() {
        f.facts.get_or_insert_with(Default::default).python_field_stamp = parsed.python_field_stamp;
    }
    if !syntax_only && !parsed.component_calls.is_empty() {
        f.facts.get_or_insert_with(Default::default).component_calls =
            Some(parsed.component_calls.into_boxed_slice());
    }
    if let Some(calls) = parsed.bare_calls.filter(|_| !syntax_only) {
        f.facts.get_or_insert_with(Default::default).bare_calls = Some(calls);
    }
    if let Some(scala) = parsed.scala.filter(|_| !syntax_only) {
        f.facts.get_or_insert_with(Default::default).scala = Some(scala);
    }
    if let Some(view) = view {
        if !syntax_only {
            view.apply(f);
        }
    }
    f.call_exclusions = parsed.call_exclusions;
    f.objcpp = parsed.objcpp;
    f.powershell = parsed.powershell;
    f.solidity = parsed.solidity;
    f.blood = parsed.blood;
    f.failures.extend(parsed.failures);
    if !syntax_only {
        if let Some(facts) = parsed.proto {
            f.project(crate::next::Projection::Proto(std::sync::Mutex::new(Some(
                facts,
            ))));
        }
        if let Some(text) = parsed.relation_text.into_inner() {
            let _ = f.relation_text.set(text);
        }
        if let Some(sites) = parsed.namespace_sites {
            f.namespace_sites = Ok(sites).into();
        }
        f.import_sites = parsed.import_sites;
        f.module_sites = parsed.module_sites;
        f.legacy = parsed.legacy;
    }
    if let Some((_, backend)) = syntax::families::lookup(&f.language) {
        backend.finish_view(f, syntax_only);
    }
    f.symbols = symbols::records(key, f, parsed.entities);
    if !syntax_only {
        f.manifest = parsed
            .manifest
            .map(|m| Box::new(manifests::declared(f, *m)));
    }
    parsed.warnings
}

/// The most files parsed again alone after a grouped timeout, which bounds
/// the extra wall time to this many parse budgets.
const RETRY_ALONE_LIMIT: usize = 8;

fn retryable_timeout(parsed: &Parsed) -> bool {
    // A recovery timeout retains the usable declarations from the first tree.
    !parsed.recovery_timed_out && parsed.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT")
}

fn map_files<T: Send + Default, R>(
    workers: usize,
    read: impl FnOnce(&mut dyn FnMut(File)) -> R,
    process: impl Fn(&mut File) -> T + Sync,
    mut reduce: impl FnMut(File, T),
) -> R {
    use std::collections::VecDeque;
    use std::sync::{mpsc, Mutex};

    type Output<T> = (File, T);
    let workers = workers.max(1);
    let (send, jobs) = mpsc::sync_channel::<(File, mpsc::SyncSender<Output<T>>)>(workers);
    let jobs = Mutex::new(jobs);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let job = jobs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
                let Ok((mut file, result)) = job else { break };
                let items = if file.skip {
                    T::default()
                } else {
                    process_guarded(&mut file, &process)
                };
                if result.send((file, items)).is_err() {
                    break;
                }
            });
        }
        let mut drain = |rx: mpsc::Receiver<Output<T>>| {
            // Every worker answers each job it takes, a panic included.
            // A disconnected sender has unwound. The scope joins the worker
            // and propagates that failure after the remaining queues drain.
            if let Ok((file, items)) = rx.recv() {
                reduce(file, items);
            }
        };
        let mut pending = VecDeque::new();
        let result = read(&mut |file| {
            if pending.len() == 2 * workers {
                if let Some(rx) = pending.pop_front() {
                    drain(rx);
                }
            }
            let (tx, rx) = mpsc::sync_channel(1);
            // The job queue outlives the workers. Should a send still fail,
            // the scope propagates the worker failure on join.
            let _ = send.send((file, tx));
            pending.push_back(rx);
        });
        drop(send);
        for rx in pending {
            drain(rx);
        }
        result
    })
}

fn process_guarded<T: Default>(f: &mut File, parse: impl FnOnce(&mut File) -> T) -> T {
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
    T::default()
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

// The structural pass emits every file once in inventory order. A DEFINES
// edge always originates at that file, even when its target has an owner
// in another file. Only those keys can be retired at the next file boundary.
// CONTAINS and every other multi-producer kind keep workspace-wide keys.
#[derive(Default)]
struct EdgeKeys {
    file: String,
    definitions: HashSet<u64>,
    workspace: HashSet<u64>,
}

impl EdgeKeys {
    fn insert(&mut self, r: &Relation) -> bool {
        let key = edge_key(r);
        if r.kind != "DEFINES" {
            return self.workspace.insert(key);
        }
        if self.file != r.from_id {
            self.file.clone_from(&r.from_id);
            // Don't keep clearing a huge generated file's table on every
            // subsequent small source file.
            if self.definitions.capacity() > 4096 {
                self.definitions = HashSet::new();
            } else {
                self.definitions.clear();
            }
        }
        self.definitions.insert(key)
    }
}

#[test]
fn definition_keys_follow_file_boundaries_and_keep_other_kinds() {
    let mut keys = EdgeKeys::default();
    let mut row = Relation {
        kind: "DEFINES".into(),
        from_id: "file:a".into(),
        to_id: "a".into(),
        ..Default::default()
    };
    let other = Relation {
        kind: "CONTAINS".into(),
        from_id: "owner".into(),
        to_id: "a".into(),
        ..Default::default()
    };
    assert!(keys.insert(&row));
    assert!(keys.insert(&other));
    assert!(!keys.insert(&row));
    row.from_id = "file:b".into();
    assert!(keys.insert(&row));
    assert!(!keys.insert(&other));
    assert_eq!(keys.definitions.len(), 1);
    assert_eq!(keys.workspace.len(), 1);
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
        [flag] if flag == "--next-families-v1" => {
            return io::stdout()
                .lock()
                .write_all(include_bytes!("../../../../internal/identity/families.txt"));
        }
        [flag] if flag == "--provider-v2" => return provider::run(),
        [flag] if flag == "--parse-v2" => return raw::run(),
        [flag] if flag == "--m-verdict-v1" => return inventory::m_verdict::run(),
        [flag, dest, mode, path] if flag == "--resident" && (mode == "fast" || mode == "full") => {
            let profile = if mode == "full" {
                Profile::Full
            } else {
                Profile::Fast
            };
            return project(
                Path::new(path),
                profile,
                io::stdout().lock(),
                Some(Path::new(dest)),
            );
        }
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
                "usage: standalone-graph [--profile fast|full | --resident INDEX fast|full] REPO",
            ))
        }
    };
    snapshot(Path::new(path), profile, io::stdout().lock())
}

/// Stream the repository's HEAD graph as NDJSON, including its health summary.
/// The caller supplies the output sink. Analysis uses the local Git repository.
pub fn snapshot(repo: &Path, profile: Profile, output: impl Write) -> io::Result<()> {
    project(repo, profile, output, None)
}

struct Positioned<'a, W>(W, &'a std::cell::Cell<u64>);
impl<W: Write> Write for Positioned<'_, W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.0.write(b)?;
        self.1.set(self.1.get() + n as u64);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn project(
    repo: &Path,
    profile: Profile,
    output: impl Write,
    destination: Option<&Path>,
) -> io::Result<()> {
    let mut index = destination.map(|_| resident::Projection::default());
    let trace = std::env::var_os("ENTIRE_GRAPH_CPU_TRACE").is_some();
    let mut last = std::time::Instant::now();
    let mut timing = |stage: &str| {
        if trace {
            eprintln!("graph-stage {stage} {:.6}", last.elapsed().as_secs_f64());
            last = std::time::Instant::now();
        }
    };
    let full = profile == Profile::Full;
    let mut inv = inventory::load(repo)?;
    timing("load");
    inv.full = full;
    let pos = std::cell::Cell::new(0);
    let mut out = stream::Stream::new(Positioned(
        BufWriter::with_capacity(256 * 1024, output),
        &pos,
    ));
    out.header(&inv, full)?;
    let mut generation = std::env::var_os("ENTIRE_GRAPH_RESIDENT_CACHE")
        .filter(|s| !s.is_empty())
        .map(|dir| provider::Generation::open(dir.into(), &mut inv))
        .transpose()?;
    populate(&mut inv);
    timing("populate");
    let initial_failures = inv.failures.len();
    let plan = if let Some(cache) = &mut generation {
        Some(cache.extracted(&mut inv)?)
    } else {
        symbols::registration_aliases(&mut inv);
        None
    };
    for f in &mut inv.files {
        if let Some(idx) = &mut index {
            idx.node(&f.id, pos.get())?;
        }
        out.row(f)?;
        for s in &mut f.symbols {
            if let Some(idx) = &mut index {
                idx.node(&s.id, pos.get())?;
            }
            out.row(s)?;
            s.release_wire_fields();
        }
    }
    if let Some(idx) = &mut index {
        idx.install()?;
    }
    if let Some(plan) = plan {
        plan.apply_with_store(&mut inv, 96 << 20, None);
    }
    timing("symbols");
    let mut counts = BTreeMap::new();
    let mut external = BTreeMap::<String, Option<(String, String)>>::new();
    let mut status = Ok(());
    let mut publish = |mut r: Relation, seen: &mut EdgeKeys| {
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
        if !seen.insert(&r) {
            return;
        }
        if !full {
            // A test-scope TESTS relation keeps its scope marker, the only
            // sign that its source is test code in a production file, and a
            // recursive call keeps the mark that leaves it out of counts.
            let marker = r.evidence.first().is_some_and(|e| match r.kind.as_str() {
                "TESTS" => matches!(
                    e.kind.as_str(),
                    edges::rust_tests::TEST_SCOPE | edges::rust_tests::TEST_SUPPORT
                ),
                _ => edges::recursive(&r),
            });
            r.evidence.truncate(usize::from(marker));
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
        if let Some(idx) = &mut index {
            if let Err(err) = idx.relation(&r, pos.get()) {
                status = Err(err);
                return;
            }
        }
        status = out.row(&r);
        *counts.entry(r.kind).or_default() += 1usize;
    };
    {
        let mut keys = EdgeKeys::default();
        let mut emit = |r| publish(r, &mut keys);
        if full && generation.is_some() {
            edges::flows::resolve_cached(&mut inv, &mut emit);
        } else {
            next::link::resolve_with_sites(&mut inv, &mut emit, None);
        }
    }
    timing("relations");
    let history_error = if full {
        // Only these two passes produce SIMILAR_TO and FILE_CHANGES_WITH.
        // Drop the linker's keys before allocating similarity sketches.
        let mut keys = EdgeKeys::default();
        let mut emit = |r| publish(r, &mut keys);
        if generation.is_some() {
            similarity::resolve(&inv, &mut emit);
        } else {
            similarity::resolve_consuming_sources(&mut inv, &mut emit);
        }
        timing("similarity");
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
    if let Some(idx) = &mut index {
        idx.complete();
        out.externals_with(&inv, external, |id| idx.external(id, pos.get()))?;
    } else {
        out.externals(&inv, external)?;
    }
    out.summary(&inv, counts)?;
    out.flush()?;
    if let (Some(idx), Some(dest)) = (index, destination) {
        idx.finish(pos.get(), dest)?;
    }
    if let Some(cache) = generation {
        cache.publish(&inv, initial_failures)?;
    }
    timing("finish");
    Ok(())
}
