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
    pub exclusions: Vec<std::ops::Range<usize>>,
    #[serde(with = "crate::model::lazy_facts")]
    pub package: std::sync::OnceLock<crate::edges::full_go::PackageFacts>,
    pub dispatch: Mutex<Option<crate::syntax::go_dispatch::Dispatch>>,
    pub routes: Mutex<Option<crate::syntax::registrations::GoRoutes>>,
    pub sketches: Vec<(String, Vec<u64>)>,
    // Spelling set includes misses. A lookup can succeed for the first
    // time without the caller or any of its old targets having changed.
    words: Vec<String>,
    handled_routes: Fingerprint,
    declarations: Fingerprint,
    lookups: Fingerprint,
    context: Fingerprint,
    // Main file walk followed by the three signature stripes.
    passes: [Mutex<Vec<Relation>>; 4],
    #[serde(skip)]
    pub reused: bool,
    #[serde(skip)]
    remaining: Arc<AtomicUsize>,
    #[serde(skip)]
    overflow: AtomicBool,
}

pub(crate) fn decode(bytes: &[u8], len: usize) -> Option<Box<Resolution>> {
    let state: Box<Resolution> = serde_json::from_slice(bytes).ok()?;
    if state.sketches.iter().any(|(_, v)| v.len() != 64)
        || state
            .exclusions
            .iter()
            .any(|r| r.start > r.end || r.end > len)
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

type Rows<'a> = Option<(&'a Resolution, MutexGuard<'a, Vec<Relation>>)>;
pub(crate) fn rows(f: &File, pass: usize) -> Rows<'_> {
    f.resolution
        .as_ref()
        .map(|s| (s.as_ref(), s.passes[pass].lock().unwrap()))
}

pub(crate) fn replay(f: &File, rows: &mut Rows<'_>, emit: &mut dyn FnMut(Relation)) -> bool {
    if !reused(f) {
        return false;
    }
    for mut r in rows.take().unwrap().1.drain(..) {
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

// Only edits to Go and Rust support selective invalidation. Two additional
// readers have differential coverage while their entire language partition
// is identical. Changing *any* other input invalidates the whole partition.
fn replayable(f: &File) -> bool {
    supported(f) || (!f.skip && matches!(f.language.as_str(), "Python" | "Markdown"))
}

fn supported(f: &File) -> bool {
    !f.skip && supports_language(&f.language)
}

pub(crate) fn supports_language(language: &str) -> bool {
    matches!(language, "Go" | "Rust")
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
    packages: BTreeSet<(String, String)>,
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

            h.update([s.local as u8, s.bodyless as u8]);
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
            h.update(s.declaration_line.to_le_bytes());
            let digest = h.finalize();
            declarations.update(digest);
            self.names.entry(s.name.clone()).or_default().update(digest);
            if s.source_start_byte >= end
                && s.source_end_byte <= f.content.len()
                && s.source_end_byte > s.source_start_byte
            {
                self.module_text(f, &f.content[end..s.source_start_byte]);
                end = s.source_end_byte;
            }
        }
        self.module_text(f, &f.content[end..]);
        declarations.finalize().into()
    }

    fn module_text(&mut self, f: &File, bytes: &[u8]) {
        // Non-symbol inputs include imports, module declarations, package
        // names and Go package-level assignments. Ignore empty gaps between
        // declarations, e.g. when adding an otherwise unrelated function.
        let bytes = bytes.trim_ascii();
        // The package is a directory property. A second file declaring the
        // same package does not change that property.
        if f.language == "Go" {
            if let Some(name) = bytes
                .strip_prefix(b"package ")
                .and_then(|b| std::str::from_utf8(b.trim_ascii()).ok())
                .filter(|s| !s.is_empty() && s.chars().all(unicode_ident::is_xid_continue))
            {
                let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
                self.packages.insert((dir.into(), name.into()));
                return;
            }
        }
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
    for f in inv.files.iter().filter(|f| !f.language.is_empty()) {
        if replayable(f) {
            declarations.push(env.declare(f));
        }
        if !supported(f) {
            field(&mut context, f.path.as_bytes());
            field(&mut context, f.language.as_bytes());
            field(&mut context, &f.content);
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
    for (dir, package) in env.packages {
        field(&mut env.shared, dir.as_bytes());
        field(&mut env.shared, package.as_bytes());
    }
    let context: Fingerprint = context.finalize().into();
    let fallback = !inv.files.iter().any(|f| supported(f) && f.cached)
        || inv.files.iter().any(|f| {
            replayable(f) && f.cached && f.resolution.as_ref().is_none_or(|s| s.context != context)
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
    let rust_target = crate::edges::rust_targets(inv);
    let mut inputs = Vec::with_capacity(declarations.len());
    for (f, declarations) in inv.files.iter().filter(|f| replayable(f)).zip(declarations) {
        // Over-approximate candidates with the scanner's identifier alphabet.
        // Importantly a negative lookup contributes its spelling too. Include
        // synthetic lookups made by the naming-convention TESTS pass.
        let words = match f.resolution.as_deref() {
            Some(old) => std::borrow::Cow::Borrowed(old.words.as_slice()),
            None => {
                let mut words = lookup_names_for_source(&f.content, &f.symbols);
                if f.language == "Rust" {
                    // The prefix is outside the identifier alphabet.
                    words.extend(
                        crate::edges::rust_import_names(&f.content)
                            .into_iter()
                            .map(|spec| format!("\0use:{spec}")),
                    );
                }
                std::borrow::Cow::Owned(words)
            }
        };
        let mut h = env.shared.clone();
        for word in words.iter() {
            field(&mut h, word.as_bytes());
            if let Some(spec) = word.strip_prefix("\0use:") {
                field(
                    &mut h,
                    rust_target(&f.path, spec).unwrap_or_default().as_bytes(),
                );
                continue;
            }
            field(&mut h, names.get(word).map_or(&[][..], |d| &d[..]));
            if f.language == "Go" {
                field(&mut h, indirect.get(word).map_or(&[][..], |d| &d[..]));
            }
        }
        let lookups = h.finalize().into();
        let reuse = !fallback
            && f.cached
            && f.resolution
                .as_ref()
                .is_some_and(|old| old.declarations == declarations && old.lookups == lookups);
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
                let old = f
                    .resolution
                    .as_mut()
                    .expect("replay requires a validated fragment");
                old.reused = true;
                old.remaining = remaining.clone();
                continue;
            };
            let mut state = Box::new(Resolution {
                words,
                handled_routes: Default::default(),
                exclusions: f.call_exclusions.native().to_vec(),
                package: Default::default(),
                dispatch: Default::default(),
                routes: Default::default(),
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

// A registration in another file can suppress a generic route literal even
// if every named declaration stayed the same. Compare after collecting all
// registrations and before the first file slot is replayed.
pub(crate) fn check_routes(
    inv: &mut Inventory,
    (handled, data): (
        &std::collections::HashSet<String>,
        &std::collections::HashSet<String>,
    ),
    changed_masks: &std::collections::HashSet<String>,
) {
    if !inv.files.iter().any(|f| f.resolution.is_some()) {
        return;
    }
    let mut hash = Sha256::new();
    for name in handled.iter().collect::<BTreeSet<_>>() {
        field(&mut hash, name.as_bytes());
    }
    // These paths mask literals in the tests of other files.
    field(&mut hash, b"data");
    for name in data.iter().collect::<BTreeSet<_>>() {
        field(&mut hash, name.as_bytes());
    }
    let digest: Fingerprint = hash.finalize().into();
    for f in &mut inv.files {
        if !matches!(f.language.as_str(), "Go" | "Python") {
            continue;
        }
        let mask_changed = changed_masks.contains(&f.path);
        if let Some(state) = &mut f.resolution {
            if mask_changed || state.handled_routes != digest {
                if state.reused {
                    state.reused = false;
                    state.passes = Default::default();
                }
                if mask_changed {
                    if let Ok(mut slot) = state.dispatch.lock() {
                        *slot = None;
                    }
                }
                state.handled_routes = digest;
            }
        }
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
        prepare(&inv, Sha256::new()).apply(&mut inv);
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
            prepare(inv, Sha256::new()).apply(inv);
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
        let empty = std::collections::HashSet::new();
        check_routes(&mut inv, (&registration, &empty), &empty);
        for pass in 0..4 {
            rows(&inv.files[0], pass)
                .unwrap()
                .1
                .push(Relation::default());
        }
        prepare(&inv, Sha256::new()).apply(&mut inv);
        check_routes(&mut inv, (&registration, &empty), &empty);
        assert!(reused(&inv.files[0]));
        check_routes(&mut inv, (&empty, &registration), &empty);
        assert!(!reused(&inv.files[0]));
        for pass in 0..4 {
            assert!(rows(&inv.files[0], pass).unwrap().1.is_empty());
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
            let mut env = Environment::default();
            env.declare(&file);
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
        assert_eq!(slot.unwrap().1.len(), 1);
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
        state.exclusions.push(0..size + 1);
        assert!(decode(&encode(state), size).is_none());
        state.exclusions.clear();
        state.sketches.push(("id".into(), vec![0; 63]));
        file.resolution = decode(&encode(state), size);
        assert!(
            prepare(&inv, Sha256::new())
                .apply(&mut inv)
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
        prepare(&inv, Sha256::new()).apply(&mut inv);
        for f in &mut inv.files {
            f.cached = true;
            if let Some(state) = &mut f.resolution {
                state.reused = true;
                state.passes[0].lock().unwrap().push(Relation::default());
                *state.dispatch.lock().unwrap() = Some(Default::default());
            }
        }
        let handled = std::collections::HashSet::new();
        // Prime handled_routes digest on both files first.
        check_routes(
            &mut inv,
            (&handled, &Default::default()),
            &std::collections::HashSet::new(),
        );
        for f in &mut inv.files {
            let state = f.resolution.as_mut().unwrap();
            state.reused = true;
            state.passes[0].lock().unwrap().push(Relation::default());
            *state.dispatch.lock().unwrap() = Some(Default::default());
        }

        let mut changed_masks = std::collections::HashSet::new();
        changed_masks.insert("dirty.go".to_owned());
        check_routes(&mut inv, (&handled, &Default::default()), &changed_masks);

        let dirty = inv.files[0].resolution.as_ref().unwrap();
        assert!(!dirty.reused);
        assert!(dirty.passes[0].lock().unwrap().is_empty());
        assert!(dirty.dispatch.lock().unwrap().is_none());

        let sibling = inv.files[1].resolution.as_ref().unwrap();
        assert!(sibling.reused);
        assert!(!sibling.passes[0].lock().unwrap().is_empty());
        assert!(sibling.dispatch.lock().unwrap().is_some());
    }
}
