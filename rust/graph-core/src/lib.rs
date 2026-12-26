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
        "Svelte" | "Astro" => fallback::components::parse(file).0,
        "C" | "C++" => Parsed {
            entities: c::extract(s),
            ..Default::default()
        },
        "Go" | "JavaScript" | "TypeScript" | "Python" | "Rust" | "Bash" | "Objective-C"
        | "Ruby" | "Perl" => syntax::parse_keeping(p, l, s, keep),
        "Objective-C++" => syntax::c_family::objcpp::parse(file),
        "Verilog" | "SystemVerilog" => syntax::verilog::parse(file),
        "PowerShell" => syntax::powershell::parse(p, s),
        "Protocol Buffers" => syntax::parse_proto(p, s),
        "YAML" => yaml::parse(p, l, s),
        "Pascal" => pascal::parse(p, s),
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
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    populate_with_options(inv, workers, false)
}

/// Parses one file's declarations without changing it, so a parse that ran
/// out of time can be repeated on the same input. Only the C header
/// classification writes to the file, and it is idempotent.
fn parse_declarations(
    f: &mut File,
    full: bool,
    scip_sites: bool,
) -> (Parsed, Option<fallback::components::View>) {
    if scip_sites && syntax::call_sites::needs_validation(&f.language) {
        (syntax::parse_for_sites(f), None)
    } else if matches!(f.language.as_str(), "Svelte" | "Astro") {
        let (parsed, view) = fallback::components::parse(f);
        (parsed, Some(view))
    } else if full && matches!(f.language.as_str(), "C" | "C++") {
        syntax::c_family::classify(f);
        (syntax::c_family::parse(f), None)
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
    f.failures.extend(parsed.failures);
    if !syntax_only {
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

fn parse_timed_out(parsed: &Parsed) -> bool {
    parsed.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT")
}

pub(crate) fn populate_with_options(inv: &mut Inventory, workers: usize, syntax_only: bool) {
    populate_for_provider(inv, workers, syntax_only, false)
}

fn populate_for_provider(inv: &mut Inventory, workers: usize, syntax_only: bool, scip_sites: bool) {
    let key = &inv.key;
    let full = inv.full;
    inv.workers = workers.clamp(1, 8);
    let chunk = inv.files.len().div_ceil(inv.workers).max(1);
    // The Tree-sitter parse budget is a clock, not a count of work. On macOS
    // that clock is the CPU time of the whole process, so files parsed side
    // by side spend each other's budget, and elsewhere a loaded machine does
    // the same to wall time. A file that times out while other workers run is
    // therefore set aside and parsed again alone once they have finished; only
    // a timeout that survives that retry is reported. A file that times out
    // even alone costs a whole budget on one thread, so at most
    // RETRY_ALONE_LIMIT files are retried, in file order; any others keep the
    // timeout from their grouped parse.
    let grouped = inv.files.len() > chunk;
    let mut warnings: Vec<(usize, Vec<Diagnostic>)> = Vec::new();
    let mut retry = Vec::new();
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for (n, files) in inv.files.chunks_mut(chunk).enumerate() {
            tasks.push(scope.spawn(move || {
                let mut warnings = Vec::new();
                let mut retry = Vec::new();
                for (i, f) in files.iter_mut().enumerate().filter(|(_, f)| !f.skip) {
                    if f.cached {
                        if !f.declaration_frame.is_empty()
                            && provider::restore_declarations(f).is_err()
                        {
                            f.cached = false;
                            continue;
                        }
                        // Keep cached declarations. Recover only the call-site
                        // information that is absent from private symbol rows.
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
                            } else if scip_sites
                                && syntax::call_sites::needs_validation(&f.language)
                            {
                                let parsed = syntax::parse_for_sites(f);
                                f.call_exclusions = parsed.call_exclusions;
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
                                if let Some(state) = &f.resolution {
                                    f.call_exclusions = syntax::call_sites::Exclusions::Native(
                                        state.exclusions.clone(),
                                    );
                                } else {
                                    syntax::call_sites::restore(f, full);
                                }
                            }
                        }
                        continue;
                    }
                    let parsed = parse_declarations(f, full, scip_sites);
                    #[cfg(test)]
                    let parsed = timeout_hook::apply(f, parsed, grouped);
                    if grouped && parse_timed_out(&parsed.0) {
                        retry.push((n * chunk + i, parsed));
                        continue;
                    }
                    warnings.push((
                        n * chunk + i,
                        apply_declarations(key, syntax_only, f, parsed),
                    ));
                }
                (warnings, retry)
            }));
        }
        for t in tasks {
            let (w, r) = t.join().unwrap();
            warnings.extend(w);
            retry.extend(r);
        }
    });
    retry.sort_by_key(|(i, _)| *i);
    for (n, (i, grouped_parse)) in retry.into_iter().enumerate() {
        let f = &mut inv.files[i];
        let parsed = if n < RETRY_ALONE_LIMIT {
            let parsed = parse_declarations(f, full, scip_sites);
            #[cfg(test)]
            let parsed = timeout_hook::apply(f, parsed, false);
            parsed
        } else {
            grouped_parse
        };
        warnings.push((i, apply_declarations(key, syntax_only, f, parsed)));
    }
    // Keep warnings in file order whether or not a file was retried.
    warnings.sort_by_key(|(i, _)| *i);
    inv.warnings
        .extend(warnings.into_iter().flat_map(|(_, w)| w));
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
            // A test-scope TESTS relation keeps its scope marker, the only
            // sign that its source is test code in a production file.
            let marker = r.kind == "TESTS"
                && r.evidence.first().is_some_and(|e| {
                    matches!(
                        e.kind.as_str(),
                        edges::rust_tests::TEST_SCOPE | edges::rust_tests::TEST_SUPPORT
                    )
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
    let full = inv.full;
    let mut bridges = edges::services::Bridges::default();
    // Every profile that resolves calls marks Rust test scopes: without them a
    // test in an inline #[cfg(test)] module reads as a production caller.
    let mut rust_tests = edges::rust_tests::Scopes::new(inv);
    let mut dependencies = manifests::Links::new(inv);
    let mut observe = |r: Relation| {
        if full {
            bridges.observe(&r)
        }
        rust_tests.observe(&r);
        dependencies.observe(&r);
        emit(r)
    };
    symbols::structural(inv, &mut observe);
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
    incremental::check_routes(inv, &routes.handled);
    let failures =
        edges::resolve_masked_with_sites(inv, &mut observe, &routes.masks, &routes.handled, sites);
    drop(routes);
    if !failures.is_empty() {
        inv.failures.extend(failures);
        inv.failures.sort_by(|a, b| a.file_path.cmp(&b.file_path));
    }
    syntax::registrations::mounted(inv, &mut observe);
    if full {
        bridges.finish(inv, &mut emit);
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
            Some(Mode::Always) => (timed_out(f), None),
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
