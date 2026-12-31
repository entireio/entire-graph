//! Uncapped fast and full committed-tree snapshot.
mod boundaries;
#[path = "shared/c.rs"]
mod c;
#[cfg(test)]
mod declaration_tests;
#[cfg(test)]
mod dialect_tests;
mod dotnet;
mod edges;
mod encoding;
mod fallback;
mod gradle;
mod hcl;
#[cfg(test)]
mod hostile_input_tests;
mod identity;
mod incremental;
mod inventory;
mod legacy;
mod manifests;
mod matlab;
mod model;
#[cfg(test)]
mod non_ascii_tests;
mod pascal;
mod provider;
mod raw;
mod similarity;
mod stream;
mod symbols;
mod syntax;
mod unicode;
mod yaml;
use model::*;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufWriter, Write};
use std::path::Path;

fn parse(file: &File) -> Parsed {
    parse_keeping(file, None)
}

/// As `parse`; a language read by the generic Tree-sitter path also leaves
/// its tree in `keep` when the tree is of the file's own bytes.
fn parse_keeping(file: &File, keep: Option<&mut Option<syntax::Tree>>) -> Parsed {
    let (p, l, s) = (
        file.path.as_str(),
        file.language.as_str(),
        file.content.as_slice(),
    );
    match l {
        "COBOL" | "Fortran" => legacy::parse(file),
        "EJS" => fallback::ejs::parse(p, s),
        "Gherkin" => fallback::gherkin::parse(p, s),
        "QML" => syntax::qml::parse(p, s),
        "Svelte" | "Astro" => fallback::components::parse(file).0,
        "C" | "C++" => syntax::c_family::fast(file),
        "Go" | "JavaScript" | "TypeScript" | "Python" | "Rust" | "Bash" | "Objective-C"
        | "Ruby" | "Perl" => syntax::parse_keeping(p, l, s, keep),
        "Objective-C++" => syntax::c_family::objcpp::parse(file),
        "Verilog" | "SystemVerilog" => syntax::verilog::parse(file),
        "PowerShell" => syntax::powershell::parse(p, s),
        "Blood" => syntax::blood::parse(p, s),
        "Protocol Buffers" => syntax::parse_proto(p, s),
        "YAML" => yaml::parse(p, l, s),
        "Pascal" => pascal::parse(p, s),
        "MATLAB" => matlab::parse(p, s),
        "Groovy" | "Kotlin" if gradle::build(p) => {
            let mut parsed = syntax::parse_keeping(p, l, s, keep);
            gradle::tasks(p, s, &mut parsed.entities);
            parsed
        }
        l if syntax::supports(l) => syntax::parse_keeping(p, l, s, keep),
        _ => fallback::parse(p, l, s),
    }
}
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
    populate_with_options(inv, standalone_workers(cores, bytes), false)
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

#[test]
fn standalone_limits_parse_memory() {
    assert_eq!(standalone_workers(16, 0), 8);
    assert_eq!(standalone_workers(16, 1), 1);
    assert_eq!(standalone_workers(16, 48 << 20), 3);
    assert_eq!(standalone_workers(16, 1 << 30), 16);
}

#[test]
fn standalone_memory_probe_matches_host_table() {
    // The Go host's membudget test reads the same table, so the C probe and
    // the host cannot disagree about one container's headroom.
    use std::ffi::{c_char, CString};
    extern "C" {
        fn graph_linux_headroom(root: *const c_char) -> i64;
    }
    #[derive(serde::Deserialize)]
    struct Row {
        name: String,
        files: std::collections::BTreeMap<String, String>,
        headroom: Option<i64>,
    }
    let table = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../internal/membudget/testdata/linux_headroom.json"
    );
    let rows: Vec<Row> = serde_json::from_str(&std::fs::read_to_string(table).unwrap()).unwrap();
    assert!(!rows.is_empty());
    let base = std::env::temp_dir().join(format!("graph-headroom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for (i, row) in rows.iter().enumerate() {
        let root = base.join(i.to_string());
        for (name, text) in &row.files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        let text = CString::new(root.to_str().unwrap()).unwrap();
        // SAFETY: the probe reads a NUL-terminated path and returns a scalar.
        let got = unsafe { graph_linux_headroom(text.as_ptr()) };
        assert_eq!((got >= 0).then_some(got), row.headroom, "{}", row.name);
        if row.name == "container limit on a large host" {
            // A 128 MiB limit on a host with 39 GiB available caps the pool.
            assert_eq!(standalone_workers(16, got as u64), 8);
        }
    }
    std::fs::remove_dir_all(base).unwrap();
}

fn available_workers() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Parses one file's declarations without changing it, so a parse that ran
/// out of time can be repeated on the same input. Only the C header
/// classification writes to the file, and it is idempotent.
fn parse_declarations(
    f: &mut File,
    full: bool,
    scip_sites: bool,
) -> (Parsed, Option<fallback::components::View>) {
    if f.cached {
        debug_assert_eq!(f.language, "Scala");
        (syntax::call_sites::cached_scala(f), None)
    } else if scip_sites && syntax::call_sites::needs_validation(&f.language) {
        (syntax::parse_for_sites(f), None)
    } else if matches!(f.language.as_str(), "Svelte" | "Astro") {
        let (parsed, view) = fallback::components::parse(f);
        (parsed, Some(view))
    } else if matches!(f.language.as_str(), "C" | "C++") {
        (syntax::c_family::declarations(f, full), None)
    } else {
        (parse(f), None)
    }
}

fn apply_vue_view(f: &mut File, syntax_only: bool) {
    let view = fallback::vue::view(&f.content);
    f.content = view.script;
    f.script_sources = view.sources;
    if !syntax_only && !view.blocks.is_empty() {
        f.vue_blocks = view.blocks;
        f.vue_setup = view.setup;
        f.vue_template = view.markup;
    }
}

/// Stores a file's parse result and returns its warnings.
fn apply_declarations(
    key: &str,
    syntax_only: bool,
    f: &mut File,
    (parsed, view): (Parsed, Option<fallback::components::View>),
) -> Vec<Diagnostic> {
    if let Some(calls) = parsed.bare_calls.filter(|_| !syntax_only) {
        f.facts.get_or_insert_with(Default::default).bare_calls = Some(calls);
    }
    // Cached Scala sites are transient. Refresh declaration facts only
    // after a successful parse, retaining the cached ones on timeout.
    if let Some(scala) = parsed.scala.filter(|_| !syntax_only) {
        f.facts.get_or_insert_with(Default::default).scala = Some(scala);
    }
    if f.cached {
        // The host owns the cached symbols and any syntax diagnostics.
        debug_assert_eq!(f.language, "Scala");
        f.call_exclusions = parsed.call_exclusions;
        for mut failure in parsed.failures {
            let has_declarations = f.facts.as_ref().is_some_and(|facts| facts.scala.is_some());
            let effect = if has_declarations {
                "cached Scala symbols retained; direct calls and constructions may be missing"
            } else {
                "cached Scala symbols retained; direct calls, constructions, inheritance \
                 and dependent calls in other files may be missing"
            };
            failure.effect_on_semantic_completeness = effect.into();
            f.failures.push(failure);
        }
        return parsed.warnings;
    }
    if let Some(view) = view {
        if !syntax_only {
            view.apply(f);
        }
    }
    if f.language == "Vue" {
        apply_vue_view(f, syntax_only);
    }
    f.call_exclusions = parsed.call_exclusions;
    f.objcpp = parsed.objcpp;
    f.powershell = parsed.powershell;
    f.solidity = parsed.solidity;
    f.blood = parsed.blood;
    f.failures.extend(parsed.failures);
    if !syntax_only {
        if let Some(sites) = parsed.namespace_sites {
            f.namespace_sites = Ok(sites).into();
        }
        f.import_sites = parsed.import_sites;
        f.module_sites = parsed.module_sites;
        f.legacy = parsed.legacy;
        syntax::js_scopes::check_truncation(f);
    }
    f.symbols = symbols::records(key, f, parsed.entities);
    parsed.warnings
}

/// The most files parsed again alone after a grouped timeout, which bounds
/// the extra wall time to this many parse budgets.
const RETRY_ALONE_LIMIT: usize = 8;

fn retryable_timeout(parsed: &Parsed) -> bool {
    // A second first parse could lose the original declarations and syntax
    // error. Keep that tree when only the recovery pass exhausted its budget.
    !parsed.recovery_timed_out && parsed.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT")
}

pub(crate) fn populate_with_options(inv: &mut Inventory, workers: usize, syntax_only: bool) {
    populate_for_provider(inv, workers, syntax_only, false)
}

fn populate_for_provider(inv: &mut Inventory, workers: usize, syntax_only: bool, scip_sites: bool) {
    let files = std::mem::take(&mut inv.files);
    populate_stream(
        inv,
        workers.min(files.len()),
        syntax_only,
        scip_sites,
        |_, _| {},
        |send| files.into_iter().for_each(send),
    );
}

fn populate_stream<R>(
    inv: &mut Inventory,
    workers: usize,
    syntax_only: bool,
    scip_sites: bool,
    mut completed: impl FnMut(&File, bool),
    read: impl FnOnce(&mut dyn FnMut(File)) -> R,
) -> R {
    let key = &inv.key;
    let full = inv.full;
    let workers = workers.max(1);
    // Parsing uses every requested worker. Later resolver stages keep their
    // historical bound, since only parse memory is budgeted per worker.
    inv.workers = workers.min(8);
    // The Tree-sitter parse budget is a clock, not a count of work. On macOS
    // that clock is the CPU time of the whole process, so files parsed side
    // by side spend each other's budget, and elsewhere a loaded machine does
    // the same to wall time. A file that times out while other workers run is
    // therefore set aside and parsed again alone once they have finished; only
    // a timeout that survives that retry is reported. A file that times out
    // even alone costs a whole budget on one thread, so at most
    // RETRY_ALONE_LIMIT files are retried, in file order; any others keep the
    // timeout from their grouped parse.
    let grouped = workers > 1;
    let mut retry = Vec::new();
    let mut warnings = Vec::new();
    let result = map_files(
        workers,
        read,
        |f| {
            if f.cached
                && !f.declaration_frame.is_empty()
                && provider::restore_declarations(f).is_err()
            {
                f.cached = false;
                return (Vec::new(), None);
            }
            // A failed Scala restore would lose every direct call. Let it
            // use the bounded retry below, keeping its cached symbols.
            if f.cached && (syntax_only || f.language != "Scala") {
                // A symbols-only cache entry may omit the private syntax facts.
                if !syntax_only
                    && f.language == "C#"
                    && f.facts.as_ref().is_none_or(|f| f.bare_calls.is_none())
                {
                    let parsed = parse(f);
                    f.facts.get_or_insert_with(Default::default).bare_calls = parsed.bare_calls;
                    f.failures.extend(
                        parsed
                            .failures
                            .into_iter()
                            .filter(|d| d.code == "E_PARSE_TIMEOUT"),
                    );
                }
                // Import sites are file-local facts. They survive even
                // when a changed neighbor invalidates resolution replay.
                if !syntax_only {
                    if f.language == "Objective-C++" {
                        // Cached declarations omit the two trees' call sites.
                        let parsed = syntax::c_family::objcpp::parse(f);
                        f.objcpp = parsed.objcpp;
                        // Syntax errors accompany the cached declarations.
                        // A new timeout during call-site recovery does not.
                        f.failures.extend(
                            parsed
                                .failures
                                .into_iter()
                                .filter(|d| d.code == "E_PARSE_TIMEOUT"),
                        );
                    } else if scip_sites && syntax::call_sites::needs_validation(&f.language) {
                        let parsed = syntax::parse_for_sites(f);
                        f.call_exclusions = parsed.call_exclusions;
                        f.import_sites = parsed.import_sites;
                        f.module_sites = parsed.module_sites;
                        f.failures.extend(parsed.failures);
                    } else {
                        f.module_sites = syntax::module_sites::rebuild(f);
                        // Decode with the existing extraction workers. A
                        // rejected fragment triggers the full resolver.
                        if !f.resolution_frame.is_empty() {
                            let frame = std::mem::take(&mut f.resolution_frame);
                            f.resolution = incremental::decode(&frame, f.content.len());
                        }
                        let restored = syntax::import_context::Cached::restore(f);
                        if !restored && (f.resolution.is_none() || f.language == "Python") {
                            // A pack at its size limit or a symbols-only
                            // input may lack the optional file facts.
                            syntax::call_sites::restore(f, full);
                        }
                        if let Some(state) = &f.resolution {
                            f.call_exclusions =
                                syntax::call_sites::Exclusions::Native(state.exclusions.clone());
                        }
                    }
                }
                return (Vec::new(), None);
            }
            let parsed = parse_declarations(f, full, scip_sites);
            #[cfg(test)]
            let parsed = timeout_hook::apply(f, parsed, grouped);
            if (grouped || f.cached) && retryable_timeout(&parsed.0) {
                return (Vec::new(), Some(Box::new(parsed)));
            }
            (apply_declarations(key, syntax_only, f, parsed), None)
        },
        |mut f, (mut file_warnings, timed_out)| {
            // Results arrive in input order, so retries are reserved in file
            // order and run after all workers stop.
            completed(&f, timed_out.is_none() && file_warnings.is_empty());
            if let Some(parsed) = timed_out {
                if retry.len() < RETRY_ALONE_LIMIT {
                    retry.push(inv.files.len());
                } else {
                    file_warnings = process_guarded(&mut f, |f| {
                        apply_declarations(key, syntax_only, f, *parsed)
                    });
                }
            }
            warnings.push(file_warnings);
            inv.files.push(f);
        },
    );
    for i in retry {
        warnings[i] = process_guarded(&mut inv.files[i], |f| {
            let parsed = parse_declarations(f, full, scip_sites);
            #[cfg(test)]
            let parsed = timeout_hook::apply(f, parsed, false);
            apply_declarations(key, syntax_only, f, parsed)
        });
    }
    syntax::c_family::qualify_included_types(inv);
    inv.warnings.extend(warnings.into_iter().flatten());
    for f in &mut inv.files {
        inv.failures.append(&mut f.failures);
    }
    inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    result
}

// Start parsing while the host is still sending files. Workers claim the
// next file as they become free. Each file has its own result slot, drained
// in submission order. Bound the backlog even when the first file is slow.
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
            let (file, items) = rx.recv().expect("file worker result");
            reduce(file, items);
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
            // the dropped result sender stops the drain below loudly.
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
        [flag] if flag == "--m-verdict-v1" => return inventory::m_verdict::run(),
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

/// Registration reads declarations and produces masks for dispatch. The
/// independent Go value pass only fills file-local syntax cells, consumed in
/// inventory order by the call resolver. A failed scan leaves its cell empty
/// for the usual on-demand scan. Without fact capture retain streaming scans.
fn registrations(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
) -> syntax::registrations::Registered {
    if !inv.full || inv.workers < 2 {
        return syntax::registrations::resolve(inv, emit);
    }
    let scans: Vec<_> = inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "Go")
        .filter_map(|f| Some((&f.content, &f.facts.as_ref()?.values)))
        .filter(|(_, sites)| sites.get().is_none())
        .collect();
    let chunk = scans.len().div_ceil(inv.workers - 1).max(1);
    std::thread::scope(|scope| {
        for files in scans.chunks(chunk) {
            scope.spawn(move || {
                for &(source, sites) in files {
                    model::file_facts(sites, || {
                        syntax::go_values::collect(&String::from_utf8_lossy(source))
                    });
                }
            });
        }
        syntax::registrations::resolve(inv, emit)
    })
}

/// Resolve semantic edges preceding similarity in stream order. The caller handles history, edge
/// deduplication, profile-specific wire projection and output errors.
fn resolve_base_relations(inv: &mut Inventory, emit: impl FnMut(Relation)) {
    resolve_with_sites(inv, emit, None)
}

fn resolve_with_sites(
    inv: &mut Inventory,
    mut emit: impl FnMut(Relation),
    sites: Option<&edges::scip::Sink<'_>>,
) {
    if !inv.files.iter().any(|file| file.language == "Rattle") {
        return resolve_runtime(inv, &mut emit, sites);
    }
    syntax::rattle::resolve(inv, &mut emit, sites);
}

fn resolve_runtime(
    inv: &mut Inventory,
    mut emit: &mut dyn FnMut(Relation),
    sites: Option<&edges::scip::Sink<'_>>,
) {
    let full = inv.full;
    let mut bridges = edges::services::Bridges::default();
    // Every profile that resolves calls marks Rust test scopes: without them a
    // test in an inline #[cfg(test)] module reads as a production caller.
    let mut rust_tests = edges::rust_tests::Scopes::new(inv);
    let mut dependencies = manifests::Links::new(inv);
    let mut test_calls = if full {
        edges::test_calls::Calls::new(inv)
    } else {
        edges::test_calls::Calls::default()
    };
    let mut observe = |r: Relation| {
        if full {
            bridges.observe(&r);
            test_calls.observe(&r);
        }
        rust_tests.observe(&r);
        dependencies.observe(&r);
        emit(r)
    };
    symbols::structural(inv, &mut observe);
    let mut detached = edges::python_fields::Detached::new(inv);
    let inv = &mut *detached;
    let mut routes = registrations(inv, &mut observe);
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
    incremental::check_routes(inv, &routes.handled, &routes.changed_masks);
    let mut failures =
        edges::resolve_masked_with_sites(inv, &mut observe, &routes.masks, &routes.handled, sites);
    drop(routes);
    syntax::java_scopes::mapper::resolve(inv, &mut observe, &mut failures);
    if !failures.is_empty() {
        inv.failures.extend(failures);
        inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    }
    syntax::registrations::mounted(inv, &mut observe);
    if full {
        bridges.finish(inv, &mut emit);
        syntax::desktop_bridge::resolve(inv, &mut emit);
    }
    // After every pass that emits imports, before the passes that follow.
    dependencies.finish(inv, &mut emit);
    // Ahead of the naming-convention TESTS pass: when both relate one pair,
    // the scope-evidenced relation is the one kept, so the test stays marked.
    rust_tests.finish(&mut emit);
    if full {
        let failures = edges::signature::resolve_with_sites(inv, &mut emit, sites);
        if !failures.is_empty() {
            inv.failures.extend(failures);
            inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
        }
        // After the naming-convention pass, which keeps the pairs it relates.
        test_calls.finish(&mut emit);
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

/// Simulated parse timeouts, keyed by file path so parallel tests do not
/// share state. A machine's clock cannot be loaded on demand, so the tests
/// replace the parse result instead.
#[cfg(test)]
mod timeout_hook {
    use super::{File, Parsed};
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Clone, Copy)]
    pub(crate) enum Mode {
        /// The file runs out of time only while other workers parse.
        Grouped,
        /// The file runs out of time however it is parsed.
        Always,
        /// Recovery exhausts the grouped budget. A fresh parse alone fails.
        Recovery,
    }

    static FILES: Mutex<Option<HashMap<String, Mode>>> = Mutex::new(None);

    pub(crate) fn set(path: &str, mode: Mode) {
        FILES
            .lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(path.into(), mode);
    }

    pub(crate) fn apply<V>(
        f: &File,
        parsed: (Parsed, Option<V>),
        grouped: bool,
    ) -> (Parsed, Option<V>) {
        let mode = FILES
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|m| m.get(&f.path).copied());
        match mode {
            Some(Mode::Recovery) if grouped => {
                super::syntax::FIRST_PARSE_MICROS.set(Some(u64::MAX));
                (super::parse(f), None)
            }
            Some(Mode::Always | Mode::Recovery) => (timed_out(f), None),
            Some(Mode::Grouped) if grouped => (timed_out(f), None),
            _ => parsed,
        }
    }

    fn timed_out(f: &File) -> Parsed {
        Parsed {
            failures: vec![crate::syntax::diagnostic(
                &f.path,
                "E_PARSE_TIMEOUT",
                "tree-sitter parse exceeded 5s".into(),
            )],
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod timeout_retry_tests {
    use super::timeout_hook::{set, Mode};
    use super::*;

    fn inventory(dir: &str) -> Inventory {
        Inventory {
            key: "repo".into(),
            full: true,
            files: ["a", "b", "c"]
                .iter()
                .map(|name| {
                    let path = format!("{dir}/{name}.py");
                    File {
                        id: format!("repo:file:{path}"),
                        path,
                        language: "Python".into(),
                        content: format!("def {name}_marker():\n    return 1\n").into_bytes(),
                        ..Default::default()
                    }
                })
                .collect(),
            ..Default::default()
        }
    }

    fn names(inv: &Inventory) -> Vec<&str> {
        inv.files
            .iter()
            .flat_map(|f| f.symbols.iter().map(|s| s.name.as_str()))
            .collect()
    }

    fn timeouts(inv: &Inventory) -> Vec<&str> {
        inv.failures
            .iter()
            .filter(|d| d.code == "E_PARSE_TIMEOUT")
            .map(|d| d.file_path.as_str())
            .collect()
    }

    // A file that runs out of time beside others but parses alone keeps its
    // symbols: the timeout is a property of the run, not of the bytes.
    #[test]
    fn grouped_timeout_is_retried_alone() {
        set("grouped/b.py", Mode::Grouped);
        let mut inv = inventory("grouped");
        populate_with_options(&mut inv, 3, false);
        assert_eq!(names(&inv), ["a_marker", "b_marker", "c_marker"]);
        assert!(timeouts(&inv).is_empty(), "{:?}", inv.failures);
    }

    // Control: with the retry in place a file that runs out of time even
    // alone is still reported, and keeps no symbols.
    #[test]
    fn timeout_that_survives_the_retry_is_reported() {
        set("always/b.py", Mode::Always);
        let mut inv = inventory("always");
        populate_with_options(&mut inv, 3, false);
        assert_eq!(names(&inv), ["a_marker", "c_marker"]);
        assert_eq!(timeouts(&inv), ["always/b.py"]);
    }

    // The retry is bounded: past RETRY_ALONE_LIMIT, a grouped timeout is
    // reported as it was, so files that time out even alone cannot add an
    // unbounded run of serial parse budgets.
    #[test]
    fn retries_alone_at_most_the_limit() {
        let mut inv = Inventory {
            key: "repo".into(),
            full: true,
            files: (0..RETRY_ALONE_LIMIT + 2)
                .map(|n| {
                    let path = format!("capped/f{n:02}.py");
                    set(&path, Mode::Grouped);
                    File {
                        id: format!("repo:file:{path}"),
                        path,
                        language: "Python".into(),
                        content: format!("def f{n:02}():\n    return 1\n").into_bytes(),
                        ..Default::default()
                    }
                })
                .collect(),
            ..Default::default()
        };
        populate_with_options(&mut inv, 4, false);
        let kept: Vec<String> = (0..RETRY_ALONE_LIMIT).map(|n| format!("f{n:02}")).collect();
        assert_eq!(names(&inv), kept);
        assert_eq!(
            timeouts(&inv),
            [
                format!("capped/f{:02}.py", RETRY_ALONE_LIMIT),
                format!("capped/f{:02}.py", RETRY_ALONE_LIMIT + 1)
            ]
        );
    }

    // A single worker already parses every file alone, so a timeout there is
    // final: it is reported once and not parsed a second time.
    #[test]
    fn single_worker_reports_timeout_once() {
        set("single/b.py", Mode::Always);
        let mut inv = inventory("single");
        populate_with_options(&mut inv, 1, false);
        assert_eq!(names(&inv), ["a_marker", "c_marker"]);
        assert_eq!(timeouts(&inv), ["single/b.py"]);
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    fn fixture(workers: usize) -> Inventory {
        let mut files = Vec::new();
        for i in 0..11 {
            let path = format!("routes/f{i}.go");
            let content = format!(
                r#"package routes
import "net/http"
type Item{i} struct{{}}
var callback{i} = target{i}
func target{i}(arg Item{i}) Item{i} {{return arg}}
func serve{i}(w http.ResponseWriter, r *http.Request) {{}}
func register{i}() {{ http.HandleFunc("/item/{i}", serve{i}) }}
func generic{i}[T any](t T) T {{return t}}
"#
            )
            .into_bytes();
            files.push(File {
                id: format!("repo:file:{path}"),
                path,
                language: "Go".into(),
                content,
                facts: Some(Box::default()),
                ..Default::default()
            });
        }
        let mut inv = Inventory {
            key: "repo".into(),
            full: true,
            files,
            ..Default::default()
        };
        populate_with_options(&mut inv, workers, false);
        inv
    }

    #[test]
    fn parallel_resolution_preserves_relation_order_and_facts() {
        let run = |workers| {
            let mut inv = fixture(workers);
            let mut bytes = Vec::new();
            let mut kinds = HashSet::new();
            resolve_base_relations(&mut inv, |r| {
                serde_json::to_writer(&mut bytes, &r).unwrap();
                kinds.insert(r.kind);
            });
            for kind in [
                "X-ENTIRE:REFERENCES",
                "HANDLES_ROUTE",
                "USES_TYPE",
                "PARAM_TYPE",
                "RETURNS_TYPE",
            ] {
                assert!(kinds.contains(kind), "missing {kind}: {kinds:?}");
            }
            for f in &inv.files {
                let facts = f.facts.as_ref().unwrap();
                assert!(!facts.values.get().unwrap().is_empty());
                serde_json::to_writer(&mut bytes, facts).unwrap();
            }
            serde_json::to_writer(&mut bytes, &inv.failures).unwrap();
            bytes
        };
        let serial = run(1);
        for workers in [2, 3, 8] {
            assert_eq!(run(workers), serial);
        }
    }

    #[test]
    fn registration_warms_only_uncached_eligible_go_values() {
        let mut inv = fixture(3);
        inv.files[0].skip = true;
        inv.files[1]
            .facts
            .as_ref()
            .unwrap()
            .values
            .set(Vec::new())
            .unwrap();
        inv.files[2].facts = None;
        registrations(&inv, &mut |_| {});
        let values = |i: usize| inv.files[i].facts.as_ref().unwrap().values.get();
        assert!(values(0).is_none());
        assert!(values(1).unwrap().is_empty());
        assert!(inv.files[2].facts.is_none());
        assert!(!values(3).unwrap().is_empty());
    }
}
