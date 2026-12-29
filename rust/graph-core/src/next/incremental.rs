//! Private index-only relation fragments. Global passes (including dispatch,
//! registrations, similarity and history) still see the entire inventory.
//! Within a pass replay is indistinguishable from a fresh call to emit.
use crate::model::{File, Inventory, Relation};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    Arc, Mutex, MutexGuard,
};

type Fingerprint = [u8; 32];
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Resolution {
    version: u8,
    pub(crate) structural: Mutex<crate::next::facts::structural::Bindings>,
    pub(crate) dispatch: Mutex<Option<Box<crate::syntax::go_dispatch::Dispatch>>>,
    pub(crate) sketches: Vec<(String, Vec<u64>)>,
    // Spelling set includes misses. A lookup can succeed for the first
    // time without the caller or any of its old targets having changed.
    words: Vec<String>,
    late: Fingerprint,
    declarations: Fingerprint,
    lookups: Fingerprint,
    context: Fingerprint,
    // Main file walk followed by the three signature stripes, member reads
    // and the independent project resolver (on its first input only).
    passes: [Mutex<Vec<Relation>>; 6],
    #[serde(skip)]
    pub reused: bool,
    #[serde(skip)]
    remaining: Arc<AtomicUsize>,
    #[serde(skip)]
    overflow: AtomicBool,
}

pub(crate) fn decode(bytes: &[u8], _len: usize) -> Option<Box<Resolution>> {
    let state: Box<Resolution> = serde_json::from_slice(bytes).ok()?;
    if state.version != 1 || state.sketches.iter().any(|(_, v)| v.len() != 64) {
        return None;
    }
    Some(state)
}

pub(crate) fn reused(f: &File) -> bool {
    f.resolution.as_ref().is_some_and(|s| s.reused)
}

// Bound new retained row and sketch payloads across all workers. The
// host separately enforces its pack limit on the actual serialized bytes.
// Crossing either limit drops the entire file fragment, never a suffix.
impl Resolution {
    pub(crate) fn overflowed(&self) -> bool {
        self.overflow.load(Relaxed)
    }

    pub(crate) fn reserve(&self, bytes: usize) -> bool {
        if self.overflowed() {
            return false;
        }
        if self
            .remaining
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(bytes))
            .is_err()
        {
            self.overflow.store(true, Relaxed);
            return false;
        }
        true
    }
}

type Rows<'a> = Option<(&'a Resolution, MutexGuard<'a, Vec<Relation>>)>;
pub(crate) fn rows(f: &File, pass: usize) -> Rows<'_> {
    f.resolution.as_ref().map(|s| {
        (
            s.as_ref(),
            s.passes[pass]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    })
}

pub(crate) fn replay(f: &File, rows: &mut Rows<'_>, emit: &mut dyn FnMut(Relation)) -> bool {
    if !reused(f) {
        return false;
    }
    let Some((_, mut saved)) = rows.take() else {
        return false;
    };
    for mut r in saved.drain(..) {
        r.record_type = "relation";
        emit(r);
    }
    true
}

pub(crate) fn capture(rows: &mut Rows<'_>, emit: &mut dyn FnMut(Relation), r: Relation) {
    if let Some((state, out)) = rows {
        let bytes = 2 * size_of::<Relation>()
            + r.from_id.len()
            + r.to_id.len()
            + r.kind.len()
            + r.reason.len()
            + r.relation_scope.len()
            + r.resolution.len()
            + r.target_kind.len()
            + r.provenance.len()
            + r.warning_codes
                .iter()
                .map(|w| size_of::<String>() + w.len())
                .sum::<usize>()
            + r.evidence
                .iter()
                .map(|e| size_of_val(e) + e.kind.len() + e.file_path.len() + e.detail.len())
                .sum::<usize>();
        if state.reserve(bytes) {
            out.push(r.clone());
        }
    }
    emit(r)
}

#[derive(Serialize)]
pub(crate) struct Summary {
    pub files_resolved: usize,
    resolution_fallback: bool,
}

// Every classified view gets a fragment. Opaque cross-file queries use a
// complete family stamp in addition to the shared candidate tables.
pub(crate) fn supports_language(language: &str) -> bool {
    !language.is_empty()
}

fn replayable(f: &File) -> bool {
    supports_language(&f.language) && crate::edges::resolution_candidate(f)
}

// Only readers with dedicated module-target and receiver dependencies can
// drop the whole-family input. Coupled dialects must move together.
fn partition(language: &str) -> Option<&str> {
    match language {
        "Go" | "Rust" => None,
        "Rattle" => Some("rust"),
        "Java" | "Scala" | "Groovy" | "Kotlin" => Some("jvm"),
        "C" | "C++" | "Objective-C" | "Objective-C++" | "Swift" => Some("native"),
        _ => Some(crate::syntax::families::lookup(language).map_or(language, |(name, _)| name)),
    }
}

fn field(h: &mut Sha256, value: &[u8]) {
    h.update((value.len() as u64).to_le_bytes());
    h.update(value);
}

// A name denotes an ordered bucket of candidates, not just the winner.
// Rebuilding the buckets also accounts for deleted declarations, including
// the last candidate for a name. Keep module and receiver facts that do not
// have a single spelling in a shared dependency.
#[derive(Default)]
struct Environment {
    names: HashMap<String, Sha256>,
    // client.Run() can resolve through a package variable initialized by
    // Make(). The caller need not contain the spelling Make.
    initializers: HashMap<String, BTreeSet<String>>,
    shared: Sha256,
    // Exact paths and exported shapes are observable across families.
    // A shell command may invoke a Python file by a punctuated path
    // without spelling any of its identifiers.
    public: Sha256,
}
impl Environment {
    fn declare(&mut self, f: &File) -> Fingerprint {
        let mut declarations = Sha256::new();
        // A module can be imported before it declares its first symbol.
        // Include both foo.rs and foo/mod.rs in the bucket for foo.
        let stem = f.path.strip_suffix("/mod.rs").unwrap_or(&f.path);
        let stem = stem.rsplit('/').next().unwrap_or_default();
        let stem = stem.rsplit_once('.').map_or(stem, |(name, _)| name);
        field(
            self.names.entry(stem.into()).or_default(),
            f.path.as_bytes(),
        );
        field(&mut self.public, f.path.as_bytes());
        field(&mut self.public, f.language.as_bytes());
        field(&mut declarations, f.path.as_bytes());
        let mut end = 0;
        for s in &f.symbols {
            let mut h = Sha256::new();
            // Hash the declaration visible to consumers, excluding the body.
            for text in [
                s.id.as_str(),
                &s.name,
                &s.qualified_name,
                &s.signature,
                s.kind.as_str(),
                s.container_id.as_str(),
                &f.path,
            ] {
                field(&mut h, text.as_bytes());
            }

            h.update([s.local as u8, s.bodyless as u8, s.test_marker as u8]);
            for alias in &s.aliases {
                field(&mut h, alias.as_bytes());
            }
            if let Some(types) = &s.signature_types {
                field(&mut h, types.0.as_bytes());
                field(&mut h, types.1.as_bytes());
            }
            if !matches!(s.kind.as_str(), "function" | "method") {
                if let Some(body) = f.content.get(s.source_start_byte..s.source_end_byte) {
                    field(&mut h, body);
                    if f.language == "Go" && s.kind == "variable" {
                        self.initializers
                            .entry(s.name.clone())
                            .or_default()
                            .extend(lookup_names_for_source(body, &[]));
                    }
                }
            }
            if s.kind != "function" {
                // A change to an embedded type, method set, field or type
                // alias can affect dispatch via an inferred receiver.
                self.shared.update(h.clone().finalize());
            }
            // Location can break ties in a named lookup. Moving a method
            // down one line does not change every file's receiver universe.
            h.update(s.start_line.to_le_bytes());
            h.update(s.end_line.to_le_bytes());
            h.update(s.declaration_line.to_le_bytes());
            let digest = h.finalize();
            self.public.update(digest);
            declarations.update(digest);
            self.names.entry(s.name.clone()).or_default().update(digest);
            for alias in &s.aliases {
                self.names
                    .entry(alias.to_string())
                    .or_default()
                    .update(digest);
            }
            if s.source_start_byte >= end
                && s.source_end_byte <= f.content.len()
                && s.source_end_byte > s.source_start_byte
            {
                self.module_text(f, &f.content[end..s.source_start_byte]);
                end = s.source_end_byte;
            }
        }
        self.module_text(f, &f.content[end..]);
        // The producer itself depends on all bytes and routing. This also
        // protects projects with masked component views and empty public rows.
        field(&mut declarations, f.language.as_bytes());
        field(&mut declarations, &f.content);
        declarations.finalize().into()
    }

    fn module_text(&mut self, f: &File, bytes: &[u8]) {
        // Non-symbol inputs include imports, module declarations, package
        // names and Go package-level assignments. Ignore empty gaps between
        // declarations, e.g. when adding an otherwise unrelated function.
        let bytes = bytes.trim_ascii();
        // Keep the path with the package clause. Moving a file from
        // p to p_test can change a reader in that same directory even
        // when both packages were already present.
        if !bytes.is_empty() {
            field(&mut self.shared, f.path.as_bytes());
            field(&mut self.shared, bytes);
        }
    }
}

pub(crate) fn raw_input(h: &mut Sha256, path: &str, bytes: &[u8]) {
    field(h, path.as_bytes());
    field(h, bytes);
}

struct Inputs {
    declarations: Fingerprint,
    lookups: Fingerprint,
    words: Vec<String>,
}

pub(crate) struct Plan {
    // None keeps the previous fragment in the same file slot.
    inputs: Vec<Option<Inputs>>,
    fallback: bool,
    context: Fingerprint,
}

// Only inspect immutable extraction results here. The writer may still be
// sending declaration metadata, including unclassified response slots.
pub(crate) fn prepare(inv: &Inventory, mut context: Sha256) -> Plan {
    context.update([0xff]);
    if let Some((micros, label)) = &inv.scope_timeout {
        context.update(micros.to_le_bytes());
        field(&mut context, label.as_bytes());
    }
    for (name, bytes) in &inv.manifests {
        field(&mut context, name.as_bytes());
        field(&mut context, bytes);
    }
    for (link, target) in &inv.aliases {
        field(&mut context, link.as_bytes());
        field(&mut context, target.as_bytes());
    }
    let mut env = Environment::default();
    let mut declarations = Vec::new();
    let rattle = inv.files.iter().any(|f| f.language == "Rattle");
    let mut macro_sources = Sha256::new();
    let mut partitions = HashMap::<&str, Sha256>::new();
    for f in inv.files.iter().filter(|f| !f.language.is_empty()) {
        if f.path.ends_with(".m") {
            // MATLAB sees competing .m paths even when routed as Objective-C.
            field(&mut context, f.path.as_bytes());
            field(&mut context, f.language.as_bytes());
        }
        // Rattle resolves runtime aliases through Rust source paths.
        if rattle && (f.language == "Rattle" || f.path.ends_with(".rs")) {
            field(&mut context, f.path.as_bytes());
            field(&mut context, &f.content);
            context.update([f.skip as u8]);
        }
        if !replayable(f) {
            continue;
        }
        // Local macro definitions can shadow a built-in invocation in
        // another file. Cover the full defining source, including definitions
        // inside function bodies that have no declaration of their own.
        if f.language == "Rust" && String::from_utf8_lossy(&f.content).contains("macro_rules") {
            raw_input(&mut macro_sources, &f.path, &f.content);
        }
        let declarations_here = env.declare(f);
        declarations.push(declarations_here);
        if let Some(key) = partition(&f.language) {
            let h = partitions.entry(key).or_default();
            field(h, f.language.as_bytes());
            field(h, f.path.as_bytes());
            field(h, &f.content);
            h.update(declarations_here);
        }
    }
    // A package can change its canonical file without gaining or losing a
    // declaration. Index that choice under the last identifier of the import
    // path, which is present in the caller's spelling set even on a miss.
    // Sorting makes collisions (e.g. two packages named util) deterministic.
    let mut targets: Vec<_> = crate::edges::go_targets(inv).into_iter().collect();
    targets.sort_unstable();
    for (spec, i) in targets {
        let key = spec
            .rsplit(|c: char| !unicode_ident::is_xid_continue(c))
            .find(|s| !s.is_empty());
        let bucket = match key {
            Some(name) => env.names.entry(name.to_owned()).or_default(),
            None => &mut env.shared,
        };
        field(bucket, spec.as_bytes());
        field(bucket, inv.files[i].path.as_bytes());
    }
    let context: Fingerprint = context.finalize().into();
    let partitions: HashMap<_, _> = partitions
        .into_iter()
        .map(|(key, h)| (key, h.finalize()))
        .collect();
    // A missing fragment is a local miss. A changed manifest, skip set or
    // alias is visible to every file and requires a complete relink.
    let fallback = !inv.files.iter().any(|f| {
        replayable(f) && f.cached && f.resolution.as_ref().is_some_and(|s| s.context == context)
    });
    let names: HashMap<_, _> = env
        .names
        .into_iter()
        .map(|(name, h)| (name, h.finalize()))
        .collect();

    // Include negative initializer lookups. Hash each dependency set
    // once, then attach it to every lookup of the variable.
    let indirect: HashMap<_, _> = env
        .initializers
        .into_iter()
        .map(|(name, refs)| {
            let mut h = Sha256::new();
            for word in refs {
                field(&mut h, word.as_bytes());
                field(&mut h, names.get(&word).map_or(&[][..], |d| &d[..]));
            }
            (name, h.finalize())
        })
        .collect();
    let public = env.public.finalize();
    let macro_sources = macro_sources.finalize();
    let rust_registry = inv
        .files
        .iter()
        .any(|f| f.language == "Rust")
        .then(|| crate::edges::rust_registry(inv))
        .flatten();
    let mut inputs = Vec::with_capacity(declarations.len());
    for (f, declarations) in inv.files.iter().filter(|f| replayable(f)).zip(declarations) {
        // Over-approximate candidates with the scanner's identifier alphabet.
        // Importantly a negative lookup contributes its spelling too. Include
        // synthetic lookups made by the naming-convention TESTS pass.
        let words = match f.resolution.as_deref() {
            Some(old) => std::borrow::Cow::Borrowed(old.words.as_slice()),
            None => std::borrow::Cow::Owned(lookup_names_for_source(&f.content, &f.symbols)),
        };
        let mut h = env.shared.clone();
        if f.language == "Rust" {
            h.update(macro_sources);
            if let Some(registry) = rust_registry {
                h.update(registry);
            }
        }
        if let Some(key) = partition(&f.language) {
            field(&mut h, key.as_bytes());
            h.update(public);
            h.update(partitions[key]);
        }
        for word in words.iter() {
            field(&mut h, word.as_bytes());
            field(&mut h, names.get(word).map_or(&[][..], |d| &d[..]));
            if f.language == "Go" {
                field(&mut h, indirect.get(word).map_or(&[][..], |d| &d[..]));
            }
        }
        let lookups = h.finalize().into();
        let reuse = !fallback
            && (f.language != "Rust" || rust_registry.is_some())
            && f.cached
            && f.resolution.as_ref().is_some_and(|old| {
                old.context == context && old.declarations == declarations && old.lookups == lookups
            });
        inputs.push((!reuse).then(|| Inputs {
            declarations,
            lookups,
            words: words.into_owned(),
        }));
    }
    Plan {
        inputs,
        context,
        fallback,
    }
}

impl Plan {
    pub(crate) fn apply(self, inv: &mut Inventory) -> Summary {
        let Self {
            inputs,
            context,
            fallback,
        } = self;
        // Same initial allowance as maxExtractionBytes in internal/sem/index_extraction.go.
        // This estimates retained rows and sketches. Go checks encoded bytes separately.
        let remaining = Arc::new(AtomicUsize::new(192 << 20));
        for (f, input) in inv.files.iter_mut().filter(|f| replayable(f)).zip(inputs) {
            let Some(Inputs {
                words,
                declarations,
                lookups,
            }) = input
            else {
                if let Some(old) = f.resolution.as_mut() {
                    old.reused = true;
                    old.remaining = remaining.clone();
                }
                continue;
            };
            // Keep independent structural answers when a different pass
            // invalidated this file. Structural queries recheck their own inputs.
            let structural = f
                .resolution
                .take()
                .map(|state| state.structural)
                .unwrap_or_default();
            let mut state = Box::new(Resolution {
                structural,
                version: 1,
                words,
                late: Default::default(),
                dispatch: Default::default(),
                sketches: Vec::new(),
                remaining: remaining.clone(),
                overflow: AtomicBool::new(false),
                declarations,
                lookups,
                context,
                passes: Default::default(),
                reused: false,
            });
            crate::similarity::capture_sketches(f, &mut state);
            f.resolution = Some(state);
        }
        Summary {
            files_resolved: 0,
            resolution_fallback: fallback,
        }
    }
}

fn lookup_names_for_source(content: &[u8], symbols: &[crate::model::Symbol]) -> Vec<String> {
    let text = String::from_utf8_lossy(content);
    let mut words: BTreeSet<_> = text
        .split(|c: char| !unicode_ident::is_xid_continue(c))
        .filter(|w| !w.is_empty())
        .collect();
    for s in symbols {
        if let Some(name) = crate::edges::signature::subject(&s.name) {
            words.insert(name);
        }
    }
    let mut result = Vec::with_capacity(words.len());
    for word in words {
        if let std::borrow::Cow::Owned(normalized) = crate::unicode::nfc(word) {
            if normalized != word {
                result.push(normalized);
            }
        }
        result.push(word.to_owned());
    }
    result
}

impl Resolution {
    fn invalidate(&mut self) {
        if self.reused {
            self.reused = false;
            self.passes = Default::default();
        }
    }
}

// Structural linking may replace a lexical owner and registration can
// change a route's mask even when no named declaration has moved.
pub(crate) fn check_routes(
    inv: &mut Inventory,
    handled: &std::collections::HashSet<String>,
    masks: &HashMap<String, Vec<(usize, usize)>>,
) {
    if !inv.files.iter().any(|f| f.resolution.is_some()) {
        return;
    }
    let mut base = Sha256::new();
    for name in handled.iter().collect::<BTreeSet<_>>() {
        field(&mut base, name.as_bytes());
    }
    // The lexical owner in a declaration may have been replaced with
    // a workspace anchor. Other readers can observe the selected owner.
    for s in inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .filter(|s| !s.container_id.is_empty())
    {
        field(&mut base, s.id.as_bytes());
        field(&mut base, s.container_id.as_bytes());
    }
    let projects = crate::edges::bind::passes(inv);
    let stamps: HashMap<_, _> = projects
        .iter()
        .filter_map(|project| {
            let &anchor = project.members.first()?;
            Some((anchor, project_stamp(inv, project)))
        })
        .collect();
    for (index, f) in inv.files.iter_mut().enumerate() {
        // Split scripts can seed namespace bindings during the first walk.
        let split_namespace =
            f.svelte_module.is_some() && crate::syntax::js_scopes::Scan::needs_namespace(f);
        let Some(state) = f.resolution.as_mut() else {
            continue;
        };
        let mut h = base.clone();
        // A newly selected anchor must never replay its old empty slot.
        if let Some(stamp) = stamps.get(&index) {
            field(&mut h, b"project");
            h.update(stamp);
        }
        for s in &f.symbols {
            field(&mut h, s.container_id.as_bytes());
        }
        if let Some(spans) = masks.get(&f.path) {
            for (start, end) in spans {
                h.update(start.to_le_bytes());
                h.update(end.to_le_bytes());
            }
        }
        let current = h.finalize().into();
        if split_namespace || state.late != current {
            state.invalidate();
            state.dispatch = Default::default();
            state.late = current;
        }
    }

    // A project-only input has no separate file walk. Count all such
    // inputs as resolved whenever their shared pass must run again.
    for project in projects {
        let Some(&anchor) = project.members.first() else {
            continue;
        };
        if project.members.iter().any(|&i| !reused(&inv.files[i])) {
            if let Some(state) = &mut inv.files[anchor].resolution {
                state.invalidate();
            }
            if matches!(project.stage, Stage::Matlab | Stage::Blood | Stage::Verilog) {
                for i in project.members {
                    if let Some(state) = &mut inv.files[i].resolution {
                        state.invalidate();
                    }
                }
            }
        }
    }
}

use crate::edges::bind::{Project, Stage};

// Each contributor's lookup digest already incorporates the ordered source
// and declaration stamp of its entire language family. Include all of them
// because the script pass spans several families. Stamp external observations
// on the anchor only, leaving unrelated per-file walks reusable.
fn project_stamp(inv: &Inventory, project: &Project) -> Fingerprint {
    let mut h = Sha256::new();
    h.update([project.stage as u8, inv.full as u8]);
    for &i in &project.members {
        let f = &inv.files[i];
        field(&mut h, f.path.as_bytes());
        field(&mut h, f.id.as_bytes());
        if let Some(state) = &f.resolution {
            h.update(state.declarations);
            h.update(state.lookups);
        }
    }
    match project.stage {
        Stage::Gradle => {
            // Both DSLs consult build and settings files by path, including
            // build files whose own language nominated another stage.
            for f in inv.files.iter().filter(|f| !f.skip) {
                let name = f.path.rsplit('/').next().unwrap_or_default();
                if crate::gradle::build(&f.path)
                    || matches!(name, "settings.gradle" | "settings.gradle.kts")
                {
                    raw_input(&mut h, &f.path, &f.content);
                    field(&mut h, f.id.as_bytes());
                    for task in f.symbols.iter().filter(|s| s.kind == "task") {
                        field(&mut h, task.name.as_bytes());
                        field(&mut h, task.id.as_bytes());
                    }
                }
            }
        }
        Stage::Markdown => {
            // Code spans resolve only when a name is unique across languages.
            // Include both spellings, even when the previous lookup missed.
            for symbol in inv
                .files
                .iter()
                .filter(|f| !f.skip && f.language != "Markdown")
                .flat_map(|f| &f.symbols)
                .filter(|s| !matches!(s.kind.as_str(), "document" | "section"))
            {
                field(&mut h, symbol.id.as_bytes());
                field(&mut h, symbol.name.as_bytes());
                field(&mut h, symbol.qualified_name.as_bytes());
            }
        }
        Stage::Scripts => {
            // Imports may target any path. GDScript also follows the first
            // class at an explicit path. project.godot is in the manifest key.
            for f in &inv.files {
                field(&mut h, f.path.as_bytes());
                field(&mut h, f.id.as_bytes());
                field(&mut h, f.language.as_bytes());
                h.update([f.skip as u8]);
                field(
                    &mut h,
                    f.symbols
                        .first()
                        .map_or("", |s| s.qualified_name.as_str())
                        .as_bytes(),
                );
                field(
                    &mut h,
                    f.symbols
                        .iter()
                        .find(|s| s.kind == "class")
                        .map_or("", |s| s.id.as_str())
                        .as_bytes(),
                );
            }
        }
        Stage::Solidity => {
            // Even an unread Solidity path can be an import target.
            for f in inv
                .files
                .iter()
                .filter(|f| f.skip && f.language == "Solidity")
            {
                field(&mut h, f.path.as_bytes());
                field(&mut h, f.id.as_bytes());
            }
        }
        // C# declarations share the .NET partition with VB, XAML and
        // MSBuild. Competing .m paths already contribute to the context.
        Stage::Dotnet | Stage::Matlab | Stage::Blood | Stage::Verilog | Stage::Legacy => {}
    }
    h.finalize().into()
}
