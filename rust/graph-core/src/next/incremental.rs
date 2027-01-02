//! Private index-only relation fragments. Global passes (including dispatch,
//! registrations, similarity and history) still see the entire inventory.
//! Within a pass replay is indistinguishable from a fresh call to emit.
use crate::model::{EvidenceFields, File, Inventory, Relation, RelationFields};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    Arc, Mutex, MutexGuard,
};

#[path = "replay_store.rs"]
mod replay_store;
pub(crate) use replay_store::{Frame as FactFrame, ReplayStore};

type Fingerprint = [u8; 32];
const RESOLUTION_VERSION: u8 = 3;
type MacroDefinitions = Box<[(String, bool)]>;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Resolution {
    version: u8,
    pub(crate) structural: Mutex<crate::next::facts::structural::Bindings>,
    pub(crate) dispatch: Mutex<Option<Box<crate::syntax::go_dispatch::Dispatch>>>,
    pub(crate) sketches: replay_store::Sketches,
    #[serde(skip)]
    scratch: Option<ReplayStore>,
    // Spelling set includes misses. A lookup can succeed for the first
    // time without the caller or any of its old targets having changed.
    words: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rust_macros: Option<MacroDefinitions>,
    // The extraction tree is absent on a warm read. Keep only the digest
    // of facts other files consume from that tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projected: Option<Box<Fingerprint>>,
    // Only registration queries made during this file's own walk, including
    // misses. A new handler for an unrelated route has no effect on it.
    #[serde(default, skip_serializing_if = "no_route_reads")]
    route_reads: RouteReads,
    late: Fingerprint,
    declarations: Fingerprint,
    lookups: Fingerprint,
    context: Fingerprint,
    // Main file walk followed by the three signature stripes, member reads
    // and the independent project resolver (on its first input only).
    passes: [Mutex<Pass>; 6],
    #[serde(skip)]
    pub reused: bool,
    #[serde(skip)]
    remaining: Arc<AtomicUsize>,
    #[serde(skip)]
    overflow: AtomicBool,
}

pub(crate) fn decode(bytes: &[u8], _len: usize) -> Option<Box<Resolution>> {
    let state: Box<Resolution> = serde_json::from_slice(bytes).ok()?;
    if state.version != RESOLUTION_VERSION
        || state.sketches.items.iter().any(|(_, v)| v.len() != 64)
    {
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

// Keep compact references for repeated IDs, paths, reasons and evidence.
// Only the active pass needs an index. The retained answer has no per-string
// allocations and serializes with the exact same schema as live relations.
#[derive(Default, Debug)]
pub(crate) struct Pass {
    spill: Option<Box<replay_store::Span>>,
    records: Vec<RelationFields<u32>>,
    text: String,
    ends: Vec<usize>,
}

type TextIndex = HashMap<u64, u32>;

impl Pass {
    fn get(&self, id: u32) -> &str {
        let i = id as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.text[start..self.ends[i]]
    }

    fn push<T: AsRef<str>>(&mut self, index: &mut TextIndex, r: &RelationFields<T>) {
        let row = map_text(r, |t| {
            use std::hash::Hasher;
            let s = t.as_ref();
            let mut hash = std::hash::DefaultHasher::new();
            hash.write(s.as_bytes());
            let key = hash.finish();
            if let Some(&id) = index.get(&key) {
                if self.get(id) == s {
                    return id;
                }
            }
            // Distinct strings are bounded by the host pack limit (192 MiB).
            let id = self.ends.len() as u32;
            self.text.push_str(s);
            self.ends.push(self.text.len());
            index.insert(key, id);
            id
        });
        self.records.push(row);
    }
}

fn map_text<T, U>(r: &RelationFields<T>, mut text: impl FnMut(&T) -> U) -> RelationFields<U> {
    RelationFields {
        flow_file: r.flow_file,
        record_type: r.record_type,
        from_id: text(&r.from_id),
        to_id: text(&r.to_id),
        kind: text(&r.kind),
        confidence: r.confidence,
        reason: text(&r.reason),
        relation_scope: text(&r.relation_scope),
        resolution: text(&r.resolution),
        target_kind: text(&r.target_kind),
        evidence: r
            .evidence
            .iter()
            .map(|e| EvidenceFields {
                kind: text(&e.kind),
                file_path: text(&e.file_path),
                start_line: e.start_line,
                end_line: e.end_line,
                detail: text(&e.detail),
            })
            .collect(),
        warning_codes: r.warning_codes.iter().map(&mut text).collect(),
        evidence_dropped: r.evidence_dropped,
        provenance: text(&r.provenance),
    }
}

impl Serialize for Pass {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        if let Some(span) = &self.spill {
            return span
                .load::<Pass>()
                .map_err(serde::ser::Error::custom)?
                .serialize(ser);
        }
        ser.collect_seq(self.records.iter().map(|r| map_text(r, |id| self.get(*id))))
    }
}

#[derive(Default, Deserialize)]
struct InputText<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);

impl AsRef<str> for InputText<'_> {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Pass {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        // Validate every field before accepting a fragment, borrowing ordinary
        // strings directly from the request and decoding escaped text once.
        struct ReadPass;
        impl<'de> serde::de::Visitor<'de> for ReadPass {
            type Value = Pass;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array of cached relations")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Pass, A::Error> {
                let mut pass = Pass::default();
                let mut index = TextIndex::default();
                while let Some(mut row) = seq.next_element::<RelationFields<InputText<'de>>>()? {
                    // The static tag is skipped by Deserialize. A pass may
                    // now be serialized again before its ordered replay.
                    row.record_type = "relation";
                    pass.push(&mut index, &row);
                }
                Ok(pass)
            }
        }
        de.deserialize_seq(ReadPass)
    }
}

pub(crate) struct ActivePass<'a> {
    state: &'a Resolution,
    pass: MutexGuard<'a, Pass>,
    index: TextIndex,
    reserved: usize,
}

impl Drop for ActivePass<'_> {
    fn drop(&mut self) {
        let Some(store) = &self.state.scratch else {
            return;
        };
        if self.state.reused {
            return;
        }
        if self.state.overflowed() || store.save_pass(&mut self.pass).is_err() {
            self.state.overflow.store(true, Relaxed);
            *self.pass = Pass::default();
        }
        self.state.remaining.fetch_add(self.reserved, Relaxed);
    }
}

type Rows<'a> = Option<ActivePass<'a>>;
pub(crate) fn rows(f: &File, pass: usize) -> Rows<'_> {
    f.resolution.as_ref().map(|s| {
        let mut pass = s.passes[pass]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Some embedded views append to the same pass. Resume that pass
        // before accepting more rows, preserving its original order.
        if !s.reused {
            if let Some(span) = pass.spill.take() {
                match span.load() {
                    Ok(old) => *pass = old,
                    Err(_) => s.overflow.store(true, Relaxed),
                }
            }
        }
        ActivePass {
            state: s,
            pass,
            index: TextIndex::default(),
            reserved: 0,
        }
    })
}

pub(crate) fn replay(f: &File, rows: &mut Rows<'_>, emit: &mut dyn FnMut(Relation)) -> bool {
    if !reused(f) {
        return false;
    }
    let Some(mut saved) = rows.take() else {
        return false;
    };
    let mut pass = std::mem::take(&mut *saved.pass);
    if let Some(span) = pass.spill.take() {
        let Ok(loaded) = span.load() else {
            // The provider checks the shared error before emitting its final
            // success record. Never mix fresh rows with a partial replay.
            return true;
        };
        pass = loaded;
    }
    for row in &pass.records {
        let mut r = map_text(row, |id| pass.get(*id).to_owned());
        r.record_type = "relation";
        emit(r);
    }
    true
}

pub(crate) fn capture(rows: &mut Rows<'_>, emit: &mut dyn FnMut(Relation), r: Relation) {
    if let Some(ActivePass {
        state,
        pass: out,
        index,
        reserved,
    }) = rows
    {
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
            *reserved += bytes;
            out.push(index, &r);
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

// Cache the inputs a reader can inspect in *other* files. The owner
// always checks its own full source. Project passes have a separate
// ordered membership and source fingerprint (see project_stamp).
#[derive(Clone, Copy)]
enum Reads<'a> {
    // Includes the spelling of failed lookups and inferred test names.
    Named,
    // These readers use paths and declarations. Some also read the
    // indicated projection from other files in their language group.
    Declarations(Option<&'static str>),
    // Foreign lexical or type inference still needs the source view.
    Source(&'a str),
}

fn reads(language: &str) -> Reads<'_> {
    use Reads::*;
    match language {
        "Go" | "Rust" => Named,
        "Apex" | "Blade" | "Liquid" | "COBOL" | "Fortran" | "Common Lisp" | "DreamMaker"
        | "GDScript" | "Gherkin" | "Haskell" | "HCL" | "Julia" | "Markdown" | "MSBuild Project"
        | "Perl" | "Protocol Buffers" | "QML" | "R" | "Robot Framework" | "Solidity" | "SQL"
        | "CUE" | "Visual Basic .NET" | "XAML" | "XML" | "YAML" => Declarations(None),
        "Erlang" => Declarations(Some("erlang")),
        "Elixir" => Declarations(Some("clauses")),
        "Lua" => Declarations(Some("exports")),
        "Dart" => Declarations(Some("libraries")),
        "Bash" | "Zsh" => Declarations(Some("sources")),
        "PowerShell" => Declarations(Some("commands")),
        "Rattle" => Source("rust"),
        "Python" => Declarations(Some("python")),
        "JavaScript" | "TypeScript" | "Vue" | "Svelte" | "Astro" | "EJS" => {
            Declarations(Some("javascript"))
        }
        "Java" | "Groovy" | "Clojure" | "ClojureScript" => Declarations(Some("jvm")),
        "Scala" | "Kotlin" => Source("jvm"),
        "C" | "C++" | "Objective-C" | "Objective-C++" | "Swift" => Source("native"),
        _ => Source(crate::syntax::families::lookup(language).map_or(language, |(name, _)| name)),
    }
}

// Never include randomly seeded map or set iteration order in a stamp.
// These are the parts of the producer's already-extracted module facts
// visible to another file. Calls and lexical shadows stay with their owner.
pub(crate) fn record(h: &mut Sha256, value: impl Serialize) -> Option<()> {
    field(h, &serde_json::to_vec(&value).ok()?);
    Some(())
}

fn module_surface(h: &mut Sha256, f: &File) -> Option<()> {
    field(h, f.path.as_bytes());
    if f.language == "Erlang" {
        // Every direct include can depend on a header's macro definitions.
        // Falling back to its source stamp also covers conditional definitions.
        if f.path.ends_with(".hrl") {
            return None;
        }
        // Remote calls consult parsed arity by declaration offset. Recovery
        // can change that lookup independently of the displayed signature.
        // A supplier's own call sites are private to its implementation.
        return match &f.call_exclusions {
            crate::syntax::call_sites::Exclusions::ErlangCalls(facts) => {
                record(h, &facts.declarations)
            }
            _ => None,
        };
    }
    if f.language == "PowerShell" {
        return record(h, &f.powershell);
    }
    let Some(sites) = &f.module_sites else {
        return Some(());
    };
    match f.language.as_str() {
        "Elixir" => record(h, sites.clauses.iter().collect::<BTreeMap<_, _>>()),
        "Lua" => record(h, &sites.lua_exports),
        "Dart" => record(
            h,
            (&sites.imports, &sites.exports, &sites.parts, &sites.part_of),
        ),
        "Bash" | "Zsh" => {
            record(h, &sites.imports)?;
            if let Some(shell) = &sites.shell {
                let e = &shell.effects;
                record(
                    h,
                    (
                        &shell.sites,
                        &shell.sources,
                        e.opaque,
                        e.redefines,
                        e.moves,
                        e.sources_file,
                        e.names.iter().collect::<BTreeSet<_>>(),
                        e.defines.iter().collect::<BTreeSet<_>>(),
                    ),
                )?;
            }
            Some(())
        }
        _ => None,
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
struct Environment<'a> {
    named_readers: bool,
    surface_readers: bool,
    names: HashMap<&'a str, Sha256>,
    // Ordered module and declaration surfaces. Includes misses: adding a
    // previously absent path or a second candidate changes the digest.
    surface: Sha256,
    // Name-based readers need package clauses and inferred field types
    // even when the lookup spelling is absent from the calling file.
    shared: Sha256,
}

// In a mixed tree a handful of Rust files can otherwise allocate a SHA
// state for every name in millions of foreign declarations. Build a filter
// only when its inputs are smaller than the candidate index. A dense set
// falls back to the same unfiltered buckets without allocating the filter.
type Demand<'a> = Option<HashSet<&'a str>>;

fn demanded<'a>(
    words: &'a [Cow<'_, [String]>],
    initializers: &'a HashMap<&str, BTreeSet<String>>,
    candidates: usize,
) -> Demand<'a> {
    let count = words.iter().map(|w| w.len()).sum::<usize>()
        + initializers.values().map(BTreeSet::len).sum::<usize>();
    (count < candidates).then(|| {
        words
            .iter()
            .flat_map(|w| w.iter())
            .chain(initializers.values().flatten())
            .map(String::as_str)
            .collect()
    })
}

impl<'a> Environment<'a> {
    fn bucket(&mut self, name: &'a str, demand: &Demand<'_>) -> Option<&mut Sha256> {
        if !self.named_readers || demand.as_ref().is_some_and(|d| !d.contains(name)) {
            return None;
        }
        Some(self.names.entry(name).or_default())
    }

    fn declare(&mut self, f: &'a File, demand: &Demand<'_>) -> Fingerprint {
        let mut declarations = Sha256::new();
        // A module can be imported before it declares its first symbol.
        // Include both foo.rs and foo/mod.rs in the bucket for foo.
        let stem = f.path.strip_suffix("/mod.rs").unwrap_or(&f.path);
        let stem = stem.rsplit('/').next().unwrap_or_default();
        let stem = stem.rsplit_once('.').map_or(stem, |(name, _)| name);
        if let Some(bucket) = self.bucket(stem, demand) {
            field(bucket, f.path.as_bytes());
        }
        // Keep the importer identity even for modules with zero declarations.
        // The source partition is keyed by the effective language, while
        // module suffix resolution also depends on the configured alias.
        let suffix = f.import_extension.as_deref().unwrap_or_default().as_bytes();
        if self.surface_readers {
            field(&mut self.surface, f.path.as_bytes());
            field(&mut self.surface, f.language.as_bytes());
            field(&mut self.surface, f.id.as_bytes());
            self.surface.update(f.symbols.len().to_le_bytes());
            field(&mut self.surface, suffix);
        }
        field(&mut declarations, f.path.as_bytes());
        field(&mut declarations, f.id.as_bytes());
        field(&mut declarations, suffix);
        let opaque = !f.failures.is_empty()
            || f.manifest.is_some()
            || crate::syntax::families::lookup(&f.language).is_none();
        // Named readers can encounter cgo declarations, native extensions
        // and Rattle runtime paths. Other families expose candidate metadata,
        // not their private lexical text, to Go and Rust.
        let lexical = self.named_readers
            && (opaque
                || matches!(
                    reads(&f.language),
                    Reads::Named | Reads::Source("native" | "rust")
                ));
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
            // Capture the symbol *before* adding the enclosing declaration's
            // raw text. A class can contain an entire file's method bodies.
            let mut signature = self.surface_readers.then(|| h.clone().finalize());
            if let Some(digest) = signature {
                self.surface.update(digest);
                field(&mut self.surface, s.language.as_bytes());
                for offset in [
                    s.start_line,
                    s.end_line,
                    s.name_line,
                    s.declaration_line,
                    s.source_start_byte,
                    s.source_end_byte,
                ] {
                    self.surface.update(offset.to_le_bytes());
                }
                if let Some(params) = &s.parameter_names {
                    for param in params.iter() {
                        field(&mut self.surface, param.as_bytes());
                    }
                }
            }
            if lexical && !matches!(s.kind.as_str(), "function" | "method") {
                if let Some(body) = f.content.get(s.source_start_byte..s.source_end_byte) {
                    field(&mut h, body);
                    signature = None;
                }
            }
            if self.named_readers && s.kind != "function" {
                // A change to an embedded type, method set, field or type
                // alias can affect dispatch via an inferred receiver.
                self.shared
                    .update(signature.unwrap_or_else(|| h.clone().finalize()));
            }
            // Location can break ties in a named lookup. Moving a method
            // down one line does not change every file's receiver universe.
            h.update(s.start_line.to_le_bytes());
            h.update(s.end_line.to_le_bytes());
            h.update(s.declaration_line.to_le_bytes());
            let digest = h.finalize();
            declarations.update(digest);
            if self.named_readers {
                for name in std::iter::once(&s.name).chain(&s.aliases) {
                    if let Some(bucket) = self.bucket(name, demand) {
                        bucket.update(digest);
                    }
                }
            }
            if lexical
                && s.source_start_byte >= end
                && s.source_end_byte <= f.content.len()
                && s.source_end_byte > s.source_start_byte
            {
                self.module_text(f, &f.content[end..s.source_start_byte]);
                end = s.source_end_byte;
            }
        }
        if lexical {
            self.module_text(f, &f.content[end..]);
        }
        // The producer itself depends on all bytes and routing. This also
        // protects projects with masked component views and empty public rows.
        field(&mut declarations, f.language.as_bytes());
        field(&mut declarations, &f.content);
        let digest: Fingerprint = declarations.finalize().into();
        // For opaque metadata and damaged inputs, a candidate's observable
        // surface may be incomplete. Keep byte-exact protection for them.
        if opaque {
            self.shared.update(digest);
            self.surface.update(digest);
        }
        digest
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
    rust_macros: Option<MacroDefinitions>,
    projected: Option<Box<Fingerprint>>,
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
    // Invalidate fragments captured before per-reader route dependencies.
    context.update(b"routed-inputs-v3\0");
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
    // Bound the temporary spelling set by the number of possible producers.
    // On dense inputs keep scanning words lazily after the name index is
    // finalized, so a large cold read does not retain both complete sets.
    let candidates = inv.files.len() + inv.files.iter().map(|f| f.symbols.len()).sum::<usize>();
    let mut remaining = candidates;
    let mut readers = Vec::new();
    let mut initializers = HashMap::<&str, BTreeSet<String>>::new();
    let mut surface_readers = false;
    for f in inv.files.iter().filter(|f| replayable(f)) {
        if !matches!(reads(&f.language), Reads::Named) {
            surface_readers = true;
            continue;
        }
        if remaining > 0 {
            let words = reader_words(f);
            remaining = remaining.saturating_sub(words.len());
            readers.push(words);
        }
        // client.Run() may depend on Make() through a package initializer.
        // Include indirect and negative reads before filtering any producer.
        if f.language == "Go" {
            for s in f.symbols.iter().filter(|s| s.kind == "variable") {
                if let Some(body) = f.content.get(s.source_start_byte..s.source_end_byte) {
                    initializers
                        .entry(&s.name)
                        .or_default()
                        .extend(lookup_names_for_source(body, &[]));
                }
            }
        }
    }
    let demand = demanded(&readers, &initializers, candidates);
    let mut env = Environment {
        named_readers: !readers.is_empty(),
        surface_readers,
        ..Environment::default()
    };
    let mut declarations = Vec::new();
    let rattle = inv.files.iter().any(|f| f.language == "Rattle");
    let mut macro_sources = Sha256::new();
    let mut macro_files = HashMap::<String, Sha256>::new();
    let mut partitions = HashMap::<&str, Sha256>::new();
    let mut modules = HashMap::<&str, Sha256>::new();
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
        // A listed pubspec can define a Dart root even without a name.
        if f.path.rsplit('/').next() == Some("pubspec.yaml") {
            raw_input(modules.entry("libraries").or_default(), &f.path, &f.content);
        }
        if matches!(
            f.path.rsplit('/').next(),
            Some(
                "pom.xml"
                    | "settings.gradle"
                    | "settings.gradle.kts"
                    | "build.gradle"
                    | "build.gradle.kts"
            )
        ) {
            raw_input(modules.entry("jvm").or_default(), &f.path, &f.content);
        }
        if !replayable(f) {
            continue;
        }
        let declarations_here = env.declare(f, &demand);
        // The marker is a cheap negative filter, never a source of names.
        let mut rust_macros = None;
        if f.language == "Rust" && String::from_utf8_lossy(&f.content).contains("macro_rules") {
            rust_macros = f
                .resolution
                .as_ref()
                .filter(|old| f.cached && old.declarations == declarations_here)
                .and_then(|old| old.rust_macros.clone())
                .or_else(|| {
                    crate::syntax::rust_receivers::macro_definitions(f, inv.scope_timeout.as_ref())
                        .map(Vec::into_boxed_slice)
                });
            if let Some(definitions) = &rust_macros {
                for (name, visible) in definitions.iter() {
                    let bucket = macro_files.entry(name.clone()).or_default();
                    field(bucket, f.path.as_bytes());
                    bucket.update([*visible as u8]);
                }
            } else {
                // Unselected family or incomplete parse: retain the prior
                // conservative source dependency for all Rust readers.
                raw_input(&mut macro_sources, &f.path, &f.content);
            }
        }
        // Preserve source inputs for readers which still inspect a sibling
        // dialect's bytes (e.g. C# reachability reads XAML and project files).
        let mut projected = None;
        let source_group = match reads(&f.language) {
            Reads::Source(key) => Some(key),
            Reads::Declarations(Some(key @ ("python" | "jvm" | "javascript"))) => {
                projected = if f.cached {
                    f.resolution
                        .as_deref()
                        .filter(|old| old.declarations == declarations_here)
                        .and_then(|old| old.projected.clone())
                } else {
                    match key {
                        "python" => crate::syntax::python_scopes::export_stamp(f),
                        "javascript" => crate::syntax::js_scopes::export_stamp(f),
                        _ => crate::edges::jvm_stamp(f),
                    }
                    .map(Box::new)
                };
                let h = modules.entry(key).or_default();
                field(h, f.path.as_bytes());
                h.update([projected.is_some() as u8]);
                h.update(projected.as_deref().unwrap_or(&declarations_here));
                (key == "jvm").then_some("jvm")
            }
            Reads::Declarations(Some(key)) => {
                let h = modules.entry(key).or_default();
                // If any projection cannot be encoded, depend on the
                // complete source instead of reusing a partial stamp.
                if module_surface(h, f).is_none() {
                    h.update([0xff]);
                    h.update(declarations_here);
                }
                None
            }
            Reads::Declarations(None) => match f.language.as_str() {
                "Visual Basic .NET" | "XAML" | "MSBuild Project" => Some("dotnet"),
                "Blade" => Some("php"),
                "Liquid" => Some("ruby"),
                _ => None,
            },
            Reads::Named => None,
        };
        if let Some(key) = source_group {
            // The declaration fingerprint already covers the path,
            // language and complete source. Do not hash them twice.
            partitions.entry(key).or_default().update(declarations_here);
            if matches!(f.language.as_str(), "Scala" | "Kotlin") {
                modules.entry("jvm").or_default().update(declarations_here);
            }
        }
        declarations.push((declarations_here, projected, rust_macros));
    }
    // A package can change its canonical file without gaining or losing a
    // declaration. Index that choice under the last identifier of the import
    // path, which is present in the caller's spelling set even on a miss.
    // Sorting makes collisions (e.g. two packages named util) deterministic.
    let mut targets: Vec<_> = if inv.files.iter().any(|f| f.language == "Go") {
        crate::edges::go_targets(inv).into_iter().collect()
    } else {
        Vec::new()
    };
    targets.sort_unstable();
    for (spec, i) in &targets {
        let key = spec
            .rsplit(|c: char| !unicode_ident::is_xid_continue(c))
            .find(|s| !s.is_empty());
        let bucket = match key {
            Some(name) => env.bucket(name, &demand),
            None => Some(&mut env.shared),
        };
        if let Some(bucket) = bucket {
            field(bucket, spec.as_bytes());
            field(bucket, inv.files[*i].path.as_bytes());
        }
    }
    drop(demand);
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
    let indirect: HashMap<_, _> = initializers
        .into_iter()
        .map(|(name, refs)| {
            let mut h = Sha256::new();
            for word in refs {
                field(&mut h, word.as_bytes());
                field(&mut h, names.get(word.as_str()).map_or(&[][..], |d| &d[..]));
            }
            (name, h.finalize())
        })
        .collect();
    let surface = env.surface.finalize();
    let modules: HashMap<_, _> = modules
        .into_iter()
        .map(|(k, h)| (k, h.finalize()))
        .collect();
    let macro_sources = macro_sources.finalize();
    let macro_files: HashMap<_, _> = macro_files
        .into_iter()
        .map(|(name, hash)| (name, hash.finalize()))
        .collect();
    let rust_registry = inv
        .files
        .iter()
        .any(|f| f.language == "Rust")
        .then(|| crate::edges::rust_registry(inv))
        .flatten();
    let mut readers = readers.into_iter();
    let mut inputs = Vec::with_capacity(declarations.len());
    for (f, (declarations, projected, rust_macros)) in
        inv.files.iter().filter(|f| replayable(f)).zip(declarations)
    {
        // Over-approximate candidates with the scanner's identifier alphabet.
        // Importantly a negative lookup contributes its spelling too. Include
        // synthetic lookups made by the naming-convention TESTS pass.
        let reader = reads(&f.language);
        // A declaration or family stamp already contains every name, so
        // indexing the same spelling set again only retains source tokens.
        let words = match reader {
            Reads::Named => readers.next().unwrap_or_else(|| reader_words(f)),
            _ => Cow::Borrowed(&[][..]),
        };
        let mut h = match reader {
            Reads::Declarations(projection) => {
                let mut h = Sha256::new();
                h.update(surface);
                if let Some(key) = projection {
                    field(&mut h, key.as_bytes());
                    h.update(modules[key]);
                }
                h
            }
            Reads::Source(key) => {
                // Byte-level reads are scoped to their actual source group,
                // including interop contributors supplied above. Independent
                // groups still observe every path, declaration and tie-break
                // location through the same surface as declaration readers.
                let mut h = Sha256::new();
                field(&mut h, key.as_bytes());
                h.update(surface);
                h.update(partitions[key]);
                h
            }
            Reads::Named => {
                let mut h = env.shared.clone();
                if f.language == "Rust" {
                    h.update(macro_sources);
                    if let Some(registry) = rust_registry {
                        h.update(registry);
                    }
                }
                h
            }
        };
        let rust_buckets = (f.language == "Rust").then_some(&macro_files);
        for word in words.iter() {
            field(&mut h, word.as_bytes());
            field(&mut h, names.get(word.as_str()).map_or(&[][..], |d| &d[..]));
            if let Some(digest) = rust_buckets.and_then(|buckets| buckets.get(word)) {
                field(&mut h, b"macro");
                h.update(digest);
            }
            if f.language == "Go" {
                field(
                    &mut h,
                    indirect.get(word.as_str()).map_or(&[][..], |d| &d[..]),
                );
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
            rust_macros,
            projected,
        }));
    }
    Plan {
        inputs,
        context,
        fallback,
    }
}

impl Plan {
    #[cfg(test)]
    pub(crate) fn apply(self, inv: &mut Inventory, limit: usize) -> Summary {
        self.apply_with_store(inv, limit, None)
    }

    pub(crate) fn apply_with_store(
        self,
        inv: &mut Inventory,
        limit: usize,
        scratch: Option<ReplayStore>,
    ) -> Summary {
        let Self {
            inputs,
            context,
            fallback,
        } = self;
        // The host bounds encoded payloads separately and can lower the
        // capture allowance when the index is already spooling to disk.
        let remaining = Arc::new(AtomicUsize::new(limit));
        for (f, input) in inv.files.iter_mut().filter(|f| replayable(f)).zip(inputs) {
            let Some(Inputs {
                words,
                declarations,
                lookups,
                rust_macros,
                projected,
            }) = input
            else {
                if let Some(old) = f.resolution.as_mut() {
                    old.reused = true;
                    old.remaining = remaining.clone();
                    old.scratch = scratch.clone();
                }
                continue;
            };
            // Keep independent structural answers when a different pass
            // invalidated this file. Structural queries recheck their own inputs.
            let (structural, sketches) = f
                .resolution
                .take()
                .map(|old| {
                    // The declaration stamp covers source bytes, ordered symbol
                    // IDs, kinds and line ranges. MinHash reads only these local
                    // inputs, even when a lookup in another file has changed.
                    let retain = f.cached
                        && old.context == context
                        && old.declarations == declarations
                        && !old.overflowed();
                    (old.structural, retain.then_some(old.sketches))
                })
                .unwrap_or_default();
            let mut state = Box::new(Resolution {
                structural,
                version: RESOLUTION_VERSION,
                words,
                rust_macros,
                projected,
                route_reads: Default::default(),
                late: Default::default(),
                dispatch: Default::default(),
                sketches: Default::default(),
                scratch: scratch.clone(),
                remaining: remaining.clone(),
                overflow: AtomicBool::new(false),
                declarations,
                lookups,
                context,
                passes: Default::default(),
                reused: false,
            });
            if let Some(sketches) = sketches {
                // As with whole-file replay, move the already budgeted items
                // or scratch span. Only new captures consume the new allowance.
                state.sketches = sketches;
            } else {
                let reserved = crate::similarity::capture_sketches(f, &mut state);
                if let Some(store) = &scratch {
                    if state.sketches.spill(store).is_err() {
                        state.overflow.store(true, Relaxed);
                        state.sketches = Default::default();
                    }
                    remaining.fetch_add(reserved, Relaxed);
                }
            }
            f.resolution = Some(state);
        }
        Summary {
            files_resolved: 0,
            resolution_fallback: fallback,
        }
    }
}

fn reader_words(f: &File) -> Cow<'_, [String]> {
    match f.resolution.as_deref() {
        Some(old) => Cow::Borrowed(&old.words),
        None => Cow::Owned(lookup_names_for_source(&f.content, &f.symbols)),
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

type RouteReads = Mutex<Option<Box<BTreeMap<String, bool>>>>;

fn no_route_reads(routes: &RouteReads) -> bool {
    routes.lock().is_ok_and(|reads| reads.is_none())
}

// Registration happens before this walk. Observe the decision at its only
// consumer, including a suppressed edge (which produces no cached row).
pub(crate) fn route_handled(
    file: &File,
    handled: &std::collections::HashSet<String>,
    route: &str,
) -> bool {
    let present = handled.contains(route);
    if let Some(state) = file.resolution.as_ref().filter(|s| !s.overflowed()) {
        match state.route_reads.lock() {
            Ok(mut reads) => {
                let reads = reads.get_or_insert_with(Box::default);
                if !reads.contains_key(route) && state.reserve(route.len().saturating_add(64)) {
                    reads.insert(route.into(), present);
                }
            }
            Err(_) => state.overflow.store(true, Relaxed),
        }
    }
    present
}

impl Resolution {
    fn invalidate(&mut self) {
        if self.reused {
            self.reused = false;
            self.passes = Default::default();
            self.route_reads = Default::default();
        }
    }
}

// Structural linking may replace a lexical owner and registration can
// change a route's mask even when no named declaration has moved.
pub(crate) fn check_routes(
    inv: &mut Inventory,
    handled: &std::collections::HashSet<String>,
    masks: &HashMap<String, Vec<(usize, usize)>>,
    js_configs: &Fingerprint,
) {
    if !inv.files.iter().any(|f| f.resolution.is_some()) {
        return;
    }
    let mut base = Sha256::new();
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
        if matches!(reads(&f.language), Reads::Declarations(Some("javascript"))) {
            h.update(js_configs);
        }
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
        let routes_match = state.route_reads.get_mut().is_ok_and(|reads| {
            reads.as_ref().is_none_or(|reads| {
                reads
                    .iter()
                    .all(|(name, seen)| handled.contains(name) == *seen)
            })
        });
        if !routes_match || split_namespace || state.late != current {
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

// Each member's declaration digest includes its complete source. Include
// every member because a pass can span several language families. Stamp external observations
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
        Stage::Dotnet => {
            // VB and XAML use C# partial declarations and namespaces.
            for f in inv.files.iter().filter(|f| !f.skip && f.language == "C#") {
                raw_input(&mut h, &f.path, &f.content);
            }
        }
        // Competing .m paths already contribute to the context.
        Stage::Matlab | Stage::Blood | Stage::Verilog | Stage::Legacy => {}
    }
    h.finalize().into()
}

#[cfg(test)]
#[path = "dependency_tests.rs"]
mod dependency_tests;

#[cfg(test)]
mod capture_tests {
    use super::*;

    fn fresh(limit: usize) -> File {
        let mut inv = Inventory {
            files: vec![File {
                language: "TypeScript".into(),
                path: "src/index.ts".into(),
                ..File::default()
            }],
            ..Inventory::default()
        };
        prepare(&inv, Sha256::new()).apply(&mut inv, limit);
        inv.files.remove(0)
    }

    #[test]
    fn compact_capture_preserves_wire_and_replays_every_pass_once() {
        let mut file = fresh(usize::MAX);
        let records = [
            Relation {
                record_type: "relation",
                from_id: "α".into(),
                to_id: "b".into(),
                kind: "CALLS".into(),
                confidence: 1.0,
                ..Relation::default()
            },
            Relation {
                flow_file: 37,
                record_type: "relation",
                from_id: "a\n\\b".into(),
                to_id: "c\0d".into(),
                kind: "RETURNS_TYPE".into(),
                confidence: 0.375,
                reason: "quoted \"name\"".into(),
                relation_scope: "internal".into(),
                resolution: "import_resolved".into(),
                target_kind: "class".into(),
                evidence: vec![
                    crate::model::Evidence::new("call", "a.ts", 2, 4, "first"),
                    crate::model::Evidence::new("line", "", 0, 0, ""),
                ],
                warning_codes: vec!["a".into(), "b".into()],
                evidence_dropped: 12,
                provenance: "test".into(),
            },
        ];
        // Pin the pre-interning JSON independently of both generic forms.
        assert_eq!(
            serde_json::to_string(&records[0]).unwrap(),
            r#"{"record_type":"relation","from_id":"α","to_id":"b","type":"CALLS","confidence":1,"reason":"","relation_scope":"","resolution":"","target_kind":"","warning_codes":[],"provenance":""}"#
        );
        assert_eq!(
            serde_json::to_string(&records[1]).unwrap(),
            concat!(
                r#"{"flow_file":37,"record_type":"relation","from_id":"a\n\\b","to_id":"c\u0000d","type":"RETURNS_TYPE","confidence":0.375,"#,
                r#""reason":"quoted \"name\"","relation_scope":"internal","resolution":"import_resolved","target_kind":"class","#,
                r#""evidence":[{"kind":"call","file_path":"a.ts","start_line":2,"end_line":4,"detail":"first"},{"kind":"line"}],"#,
                r#""warning_codes":["a","b"],"evidence_dropped":12,"provenance":"test"}"#
            )
        );
        let expected = [&records[0], &records[1], &records[0]];
        let bytes = serde_json::to_vec(&expected).unwrap();
        let state = file.resolution.as_ref().unwrap();
        for (i, pass) in state.passes.iter().enumerate() {
            let mut live = Vec::new();
            let mut pending = rows(&file, i);
            for row in expected {
                capture(&mut pending, &mut |r| live.push(r), row.clone());
            }
            drop(pending);
            assert_eq!(serde_json::to_vec(&live).unwrap(), bytes);
            assert_eq!(serde_json::to_vec(pass).unwrap(), bytes);
            let compact = pass.lock().unwrap();
            assert_eq!(compact.text.matches("α").count(), 1);
            assert_eq!(compact.records[0].from_id, compact.records[2].from_id);
        }
        let wire = serde_json::to_vec(state).unwrap();
        let mut bad: serde_json::Value = serde_json::from_slice(&wire).unwrap();
        bad["passes"][5][1]["confidence"] = serde_json::json!("invalid");
        assert!(decode(&serde_json::to_vec(&bad).unwrap(), 0).is_none());

        bad["passes"][5][1]["confidence"] = serde_json::json!(0.375);
        bad["passes"][5][1]["evidence"][0]["detail"] = serde_json::json!(false);
        assert!(decode(&serde_json::to_vec(&bad).unwrap(), 0).is_none());

        for disk in [false, true] {
            let mut restored = decode(&wire, 0).unwrap();
            let spool = ReplayStore::default();
            if disk {
                spool.spill(&mut restored).unwrap();
                for pass in &restored.passes {
                    let pass = pass.lock().unwrap();
                    assert!(
                        pass.spill.is_some() && pass.records.is_empty() && pass.text.is_empty()
                    );
                }
                assert_eq!(serde_json::to_vec(&restored).unwrap(), wire);
            }
            restored.reused = true;
            file.resolution = Some(restored);
            for i in 0..6 {
                let mut output = Vec::new();
                assert!(replay(&file, &mut rows(&file, i), &mut |r| output.push(r)));
                assert_eq!(serde_json::to_vec(&output).unwrap(), bytes);
                assert!(replay(&file, &mut rows(&file, i), &mut |_| panic!(
                    "duplicate"
                )));
            }
            spool.check().unwrap();
        }
    }

    #[test]
    fn constrained_capture_appends_embedded_views_and_returns_reservations() {
        let mut file = fresh(8192);
        let store = ReplayStore::default();
        let state = file.resolution.as_mut().unwrap();
        state.scratch = Some(store.clone());
        state.sketches.items.push(("symbol".into(), vec![8; 64]));
        state.sketches.spill(&store).unwrap();
        for from in ["script", "template"] {
            capture(
                &mut rows(&file, 0),
                &mut |_| {},
                Relation {
                    from_id: from.into(),
                    ..Default::default()
                },
            );
        }
        let state = file.resolution.as_ref().unwrap();
        assert_eq!(state.remaining.load(Relaxed), 8192);
        assert!(state.passes[0].lock().unwrap().spill.is_some());
        let wire = serde_json::to_vec(state).unwrap();
        let mut saved = decode(&wire, 0).unwrap();
        assert_eq!(saved.sketches.items[0].1, vec![8; 64]);
        saved.reused = true;
        file.resolution = Some(saved);
        let mut ids = Vec::new();
        assert!(replay(&file, &mut rows(&file, 0), &mut |r| ids.push(r.from_id)));
        assert_eq!(ids, ["script", "template"]);
        store.check().unwrap();
    }

    #[test]
    fn compact_capture_keeps_budget_and_emits_after_overflow() {
        let file = fresh(2 * size_of::<Relation>());
        let state = file.resolution.as_ref().unwrap();
        let mut live = 0;
        let mut emit = |_: Relation| live += 1;
        capture(&mut rows(&file, 0), &mut emit, Relation::default());
        assert_eq!(state.remaining.load(Relaxed), 0);
        assert!(!state.overflowed());
        capture(&mut rows(&file, 1), &mut emit, Relation::default());
        assert!(state.overflowed());
        assert_eq!(live, 2);
        assert_eq!(serde_json::to_string(&state.passes[1]).unwrap(), "[]");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Symbol;

    fn fixture() -> Inventory {
        let mut inv = Inventory::default();
        inv.files.push(File {
            path: "app.go".into(),
            language: "Go".into(),
            content: b"package app\n".to_vec(),
            ..Default::default()
        });
        prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        inv.files[0].cached = true;
        inv
    }

    #[test]
    fn decomposed_lookup_tracks_added_and_removed_nfc_candidate() {
        let mut inv = Inventory::default();
        inv.files.push(File {
            path: "caller.go".into(),
            language: "Go".into(),
            content: "package app\nfunc Use(){ Cafe\u{301}() }\n"
                .as_bytes()
                .to_vec(),
            ..Default::default()
        });
        let refresh = |inv: &mut Inventory| {
            prepare(inv, Sha256::new()).apply(inv, 1 << 20);
            reused(&inv.files[0])
        };
        assert!(!refresh(&mut inv));
        inv.files[0].cached = true;
        assert!(refresh(&mut inv));
        inv.files.push(File {
            path: "defs.go".into(),
            language: "Go".into(),
            symbols: vec![Symbol {
                kind: "function".into(),
                name: "Café".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert!(!refresh(&mut inv));
        assert!(refresh(&mut inv));
        inv.files.pop();
        assert!(!refresh(&mut inv));
    }

    #[test]
    fn changed_route_masks_discard_all_replay_passes() {
        let mut inv = fixture();
        let registration = std::collections::HashSet::from(["GET /items".to_owned()]);
        let empty = HashMap::new();
        check_routes(&mut inv, &registration, &empty, &Default::default());
        *inv.files[0]
            .resolution
            .as_ref()
            .unwrap()
            .route_reads
            .lock()
            .unwrap() = Some(Box::new(BTreeMap::from([("GET /items".into(), true)])));
        for pass in 0..4 {
            capture(
                &mut rows(&inv.files[0], pass),
                &mut |_| {},
                Relation::default(),
            );
        }
        prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        check_routes(&mut inv, &registration, &empty, &Default::default());
        assert!(reused(&inv.files[0]));
        check_routes(&mut inv, &Default::default(), &empty, &Default::default());
        assert!(!reused(&inv.files[0]));
        for pass in 0..4 {
            assert!(rows(&inv.files[0], pass).unwrap().pass.records.is_empty());
        }
    }

    #[test]
    fn shared_receiver_inputs_ignore_positions_but_include_embedding_and_methods() {
        let digest = |source: &str, method: &str, line: usize| {
            let file = File {
                path: "types.go".into(),
                language: "Go".into(),
                content: source.as_bytes().to_vec(),
                symbols: vec![
                    Symbol {
                        kind: "type".into(),
                        name: "Client".into(),
                        source_end_byte: source.len(),
                        start_line: line,
                        ..Default::default()
                    },
                    Symbol {
                        kind: "method".into(),
                        name: "Run".into(),
                        signature: method.into(),
                        start_line: line + 1,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            };
            let mut env = Environment {
                named_readers: true,
                ..Default::default()
            };
            env.declare(&file, &None);
            env.shared.finalize()
        };
        let base = digest("type Client struct{ A }", "Run()", 1);
        assert_eq!(base, digest("type Client struct{ A }", "Run()", 2));
        assert_ne!(base, digest("type Client struct{ B }", "Run()", 1));
        assert_ne!(base, digest("type Client struct{ A }", "Run(int)", 1));
    }

    #[test]
    fn exhausted_capture_keeps_streaming_but_never_publishes_a_prefix() {
        let inv = fixture();
        let f = &inv.files[0];
        let state = f.resolution.as_ref().unwrap();
        let mut output = Vec::new();
        let mut slot = rows(f, 0);
        capture(&mut slot, &mut |r| output.push(r), Relation::default());
        state.remaining.store(0, Relaxed);
        capture(&mut slot, &mut |r| output.push(r), Relation::default());
        assert_eq!(output.len(), 2);
        assert_eq!(slot.unwrap().pass.records.len(), 1);
        assert!(state.overflowed());
    }

    #[test]
    fn rejected_fragments_force_resolution() {
        let mut inv = fixture();
        let file = &mut inv.files[0];
        let size = file.content.len();
        let state = file.resolution.as_mut().unwrap();
        let encode = |s: &Resolution| serde_json::to_vec(s).unwrap();
        assert!(decode(&encode(state), size).is_some());
        state.version += 1;
        assert!(decode(&encode(state), size).is_none());
        state.version -= 1;
        state.sketches.items.push(("id".into(), vec![0; 63]));
        file.resolution = decode(&encode(state), size);
        assert!(
            prepare(&inv, Sha256::new())
                .apply(&mut inv, 1 << 20)
                .resolution_fallback
        );
        assert!(!reused(&inv.files[0]));
    }

    #[test]
    fn check_routes_resets_only_dirty_file_when_handled_digest_unchanged() {
        let mut inv = Inventory::default();
        for name in ["dirty.go", "sibling.go"] {
            inv.files.push(File {
                path: name.into(),
                language: "Go".into(),
                content: b"package app\n".to_vec(),
                ..Default::default()
            });
        }
        prepare(&inv, Sha256::new()).apply(&mut inv, 1 << 20);
        for f in &mut inv.files {
            f.cached = true;
            if let Some(state) = &mut f.resolution {
                state.reused = true;
                state.passes[0]
                    .lock()
                    .unwrap()
                    .push(&mut Default::default(), &Relation::default());
                *state.dispatch.lock().unwrap() = Some(Default::default());
            }
        }
        let handled = std::collections::HashSet::new();
        // Prime handled_routes digest on both files first.
        check_routes(&mut inv, &handled, &HashMap::new(), &Default::default());
        for f in &mut inv.files {
            let state = f.resolution.as_mut().unwrap();
            state.reused = true;
            state.passes[0]
                .lock()
                .unwrap()
                .push(&mut Default::default(), &Relation::default());
            *state.dispatch.lock().unwrap() = Some(Default::default());
        }

        let mut changed_masks = HashMap::new();
        changed_masks.insert("dirty.go".to_owned(), vec![(0, 3)]);
        check_routes(&mut inv, &handled, &changed_masks, &Default::default());

        let dirty = inv.files[0].resolution.as_ref().unwrap();
        assert!(!dirty.reused);
        assert!(dirty.passes[0].lock().unwrap().records.is_empty());
        assert!(dirty.dispatch.lock().unwrap().is_none());

        let sibling = inv.files[1].resolution.as_ref().unwrap();
        assert!(sibling.reused);
        assert!(!sibling.passes[0].lock().unwrap().records.is_empty());
        assert!(sibling.dispatch.lock().unwrap().is_some());
    }
}
