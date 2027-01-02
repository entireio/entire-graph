//! Opt-in reference occurrences on the private provider wire. Positions never
//! enter public Relation/Evidence, cached declarations or search snapshots.
use super::*;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

const LIMIT: usize = 4096;

pub(crate) type Sink<'a> = dyn Fn(Frame<'_>) + 'a;

#[derive(Serialize)]
pub(crate) struct Frame<'a> {
    pub(super) record_type: &'static str,
    pub(crate) file_path: &'a str,
    pub(super) from_id: &'a str,
    pub(crate) to_id: &'a str,
    #[serde(rename = "type")]
    pub(crate) kind: &'a str,
    pub(crate) sites: Vec<[usize; 4]>,
    pub(super) sites_dropped: usize,
    pub(super) sites_omitted: usize,
}

impl<'a> Frame<'a> {
    pub(crate) fn with_path(self, file_path: &'a str) -> Self {
        Self { file_path, ..self }
    }
}

// Signature and hierarchy edges are resolved outside the per-file call
// pass. Project only written type identifiers from the matching declaration,
// after checking the actual qualifier against that pass's selected target.
pub(super) fn declared_type(
    file: &File,
    from: &Symbol,
    to: &Symbol,
    edge: &Relation,
    sink: &Sink<'_>,
    matches: impl Fn(Option<&str>) -> bool,
) {
    let Some(tokens) = file.call_exclusions.validation().and_then(|facts| {
        let owner = from.source_start_byte as u32;
        match &facts.go {
            Some(go) => go.types.get(&owner).map(Vec::as_slice),
            None => facts.types.get(from.source_start_byte),
        }
    }) else {
        return;
    };
    let mut sites = Vec::new();
    let mut dropped = 0;
    for token in tokens {
        let role = match edge.kind.as_str() {
            "EXTENDS" | "INHERITS" => token.kind == "embedded",
            "USES_TYPE" => matches!(token.kind, "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE"),
            other => token.kind == other,
        };
        if !role
            || file.content.get(token.start as usize..token.end as usize)
                != Some(to.name.as_bytes())
        {
            continue;
        }
        let qualifier = match token.qualifier {
            Some((start, end)) => {
                let Some(module) = file
                    .content
                    .get(start as usize..end as usize)
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                else {
                    continue;
                };
                Some(module)
            }
            None => None,
        };
        if !matches(qualifier) {
            continue;
        }
        if sites.len() == LIMIT {
            dropped += 1;
            continue;
        }
        let line = token.line as usize;
        let start = token.column as usize;
        sites.push([line, start, line, start + to.name.len()]);
    }
    if !sites.is_empty() {
        sink(Frame {
            record_type: "scip_site",
            file_path: &file.path,
            from_id: &edge.from_id,
            to_id: &edge.to_id,
            kind: &edge.kind,
            sites,
            sites_dropped: dropped,
            sites_omitted: 0,
        });
    }
}

// Scanner scratch lives for one source block only. Store byte offsets into
// that block, not a copy of its text or a full evidence record per call.
#[derive(Default)]
pub(crate) struct Tokens {
    offsets: HashMap<String, Vec<usize>>,
    callbacks: HashSet<usize>,
}

impl Tokens {
    pub(super) fn push(&mut self, name: &str, pos: usize) {
        if let Some(offsets) = self.offsets.get_mut(name) {
            offsets.push(pos);
        } else {
            self.offsets.insert(name.to_owned(), vec![pos]);
        }
    }

    pub(super) fn push_callback(&mut self, name: &str, pos: usize) {
        self.push(name, pos);
        self.callbacks.insert(pos);
    }

    pub(super) fn callback(&self, pos: usize) -> bool {
        self.callbacks.contains(&pos)
    }

    pub(super) fn sort_dedup(&mut self) {
        for offsets in self.offsets.values_mut() {
            offsets.sort_unstable();
            offsets.dedup();
        }
    }

    /// Drop sites resolved independently. A name with no recorded tokens
    /// may have been contributed by another scan and is left alone.
    pub(super) fn retain_offsets(&mut self, name: &str, keep: impl FnMut(&usize) -> bool) -> bool {
        let Some(offsets) = self.offsets.get_mut(name) else {
            return true;
        };
        offsets.retain(keep);
        !offsets.is_empty()
    }

    pub(super) fn offsets(&self, name: &str) -> &[usize] {
        self.offsets.get(name).map_or(&[], Vec::as_slice)
    }
}

#[derive(Default)]
struct Ranges {
    spans: BTreeSet<(usize, usize)>,
    dropped: usize,
    omitted: usize,
}

impl Ranges {
    fn insert(&mut self, span: (usize, usize)) {
        if self.spans.insert(span) && self.spans.len() > LIMIT {
            self.spans.pop_last();
            self.dropped += 1;
        }
    }
}

type Edge = (String, String, String);

// Scratch for one caller only. Async syntax is a candidate, not a binding.
// The ordinary resolver confirms each span before either cap is applied.
#[derive(Default)]
struct PendingAsync {
    candidates: Vec<(usize, usize)>,
    matched: Ranges,
}

pub(super) struct Batch(BTreeMap<Edge, Ranges>);

pub(crate) struct Sites<'a> {
    path: &'a str,
    source: &'a str,
    lines: &'a [usize],
    file_id: &'a str,
    validation: Option<&'a crate::syntax::call_sites::Validation>,
    component: Option<&'a str>,
    edges: RefCell<BTreeMap<Edge, Ranges>>,
    pending_async: RefCell<BTreeMap<Edge, PendingAsync>>,
}

fn supported(kind: &str) -> bool {
    matches!(
        kind,
        "CALLS"
            | "ASYNC_CALLS"
            | "CONSTRUCTS"
            | "READS_FIELD"
            | "WRITES_FIELD"
            | "ACCESSES"
            | "USES_TYPE"
            | "X-ENTIRE:REFERENCES"
            | "PARAM_TYPE"
            | "RETURNS_TYPE"
            | "EXTENDS"
            | "IMPLEMENTS"
            | "INHERITS"
            | "OVERRIDES"
            | "IMPORTS"
    )
}

impl<'a> Sites<'a> {
    pub(super) fn new(file: &'a File, source: &'a str, lines: &'a [usize]) -> Self {
        // A top-level script edge on a component is reparented by the
        // dispatcher after the direct-call resolver returns.
        let component = file
            .symbols
            .iter()
            .find(|s| s.kind == "component" && js(&file.language))
            .map(|s| s.id.as_str());
        Self {
            path: &file.path,
            source,
            lines,
            file_id: &file.id,
            validation: file.call_exclusions.validation(),
            component,
            edges: RefCell::new(BTreeMap::new()),
            pending_async: RefCell::default(),
        }
    }

    fn key(&self, edge: &Relation) -> Edge {
        // An empty caller is the file's top level (see top_level_receivers).
        let from = if edge.from_id == self.file_id || edge.from_id.is_empty() {
            self.component.unwrap_or(self.file_id)
        } else {
            &edge.from_id
        };
        (from.into(), edge.to_id.clone(), edge.kind.clone())
    }

    pub(super) fn component_validation(
        &mut self,
        validation: &'a crate::syntax::call_sites::Validation,
    ) {
        self.validation = Some(validation);
    }

    pub(super) fn receiver_scope(&self, pos: usize) -> Option<usize> {
        self.validation?.receiver_scopes.get(&pos).copied()
    }

    pub(super) fn excluded(&self, start: usize) -> bool {
        self.validation.is_some_and(|check| {
            let i = check.excluded.partition_point(|range| range.end <= start);
            check
                .excluded
                .get(i)
                .is_some_and(|range| range.contains(&start))
        })
    }

    pub(super) fn record(&self, edge: &Relation, name: &str, base: usize, tokens: &Tokens) {
        self.record_offsets(
            edge,
            name,
            base,
            tokens
                .offsets(name)
                .iter()
                .copied()
                .filter(|&pos| edge.kind != "CONSTRUCTS" || !tokens.callback(pos)),
        );
    }

    // Unscoped JS resolution can select one function for a whole caller.
    // Cross-check that selected declaration against each lexical binding.
    pub(super) fn javascript(
        &self,
        edge: &Relation,
        name: &str,
        base: usize,
        tokens: &Tokens,
        target: Option<&Symbol>,
    ) {
        let Some(check) = self.validation else {
            return self.record(edge, name, base, tokens);
        };
        let mut omitted = 0;
        let offsets = tokens.offsets(name).iter().copied().filter(|pos| {
            if self.excluded(base + pos) || edge.kind == "CONSTRUCTS" && tokens.callback(*pos) {
                return false;
            }
            let valid = match check.bindings.get(&(base + pos)) {
                Some(Some(start)) => target.is_some_and(|s| s.source_start_byte == *start),
                Some(None) => false,
                None => target.is_none_or(|s| !s.local),
            };
            omitted += usize::from(!valid);
            valid
        });
        self.record_offsets(edge, name, base, offsets);
        self.omit(edge, omitted);
    }

    pub(super) fn omit(&self, edge: &Relation, count: usize) {
        if count != 0 && supported(&edge.kind) {
            self.edges
                .borrow_mut()
                .entry(self.key(edge))
                .or_default()
                .omitted += count;
        }
    }

    pub(super) fn base(&self, edge: &Relation, from: &Symbol, name: &str) {
        let Some(tokens) = self
            .validation
            .and_then(|v| v.types.get(from.source_start_byte))
        else {
            return;
        };
        let kind = if edge.kind == "INHERITS" {
            "EXTENDS"
        } else {
            edge.kind.as_str()
        };
        self.record_offsets(
            edge,
            name,
            0,
            tokens.iter().filter_map(|token| {
                let start = token.start as usize;
                (token.kind == kind && self.source.get(start..token.end as usize) == Some(name))
                    .then_some(start)
            }),
        );
    }

    pub(super) fn token(&self, edge: &Relation, name: &str, pos: usize) {
        self.record_offsets(edge, name, 0, [pos]);
    }

    // Svelte and Astro hand us the tag and its original '<' offset
    // before blanking markup in the script view. Vue supplies a subslice
    // of its byte-preserving markup view. Both share the script line index.
    pub(super) fn markup(&self, edge: &Relation, token: &str, start: usize) {
        let end = start.saturating_add(token.len());
        if token.is_empty() || token.contains(['\r', '\n']) || end > self.source.len() {
            self.omit(edge, 1);
            return;
        }
        self.edges
            .borrow_mut()
            .entry(self.key(edge))
            .or_default()
            .insert((start, end));
    }

    pub(super) fn line_start(&self, line: usize) -> Option<usize> {
        self.lines.get(line).copied()
    }

    pub(super) fn record_offsets(
        &self,
        edge: &Relation,
        name: &str,
        base: usize,
        offsets: impl IntoIterator<Item = usize>,
    ) {
        if !supported(&edge.kind) || name.is_empty() {
            return;
        }
        let mut offsets = offsets.into_iter().peekable();
        if offsets.peek().is_none() {
            return;
        }
        let key = self.key(edge);
        let mut pending = self.pending_async.borrow_mut();
        let mut asynchronous = pending.get_mut(&key);
        let mut edges = self.edges.borrow_mut();
        let ranges = edges.entry(key).or_default();
        for offset in offsets {
            let start = base.saturating_add(offset);
            let end = start.saturating_add(name.len());
            if let Some(check) = self.validation {
                if self.excluded(start) {
                    continue;
                }
                if check.bindings.get(&start) == Some(&None) {
                    ranges.omitted += 1;
                    continue;
                }
            }
            if self.source.get(start..end) != Some(name) || name.contains(['\n', '\r']) {
                ranges.omitted += 1;
                continue;
            }
            if let Some(batch) = asynchronous.as_mut() {
                if batch.candidates.binary_search(&(start, end)).is_ok() {
                    batch.matched.insert((start, end));
                }
            }
            ranges.insert((start, end));
        }
    }

    pub(super) fn expect_async(
        &self,
        target: &Relation,
        name: &str,
        base: usize,
        offsets: &[usize],
    ) {
        if target.kind != "CALLS" {
            return;
        }
        let mut pending = self.pending_async.borrow_mut();
        let batch = pending.entry(self.key(target)).or_default();
        batch.candidates.extend(
            offsets
                .iter()
                .map(|pos| (base + pos, base + pos + name.len())),
        );
    }

    pub(super) fn validate_async(&self, direct: impl FnOnce()) {
        // Aliases can share a target. Sort once after all of its spellings
        // have been collected, then validate against the direct resolver.
        for batch in self.pending_async.borrow_mut().values_mut() {
            batch.candidates.sort_unstable();
        }
        direct();
        let mut edges = self.edges.borrow_mut();
        for (mut key, batch) in std::mem::take(&mut *self.pending_async.borrow_mut()) {
            if batch.matched.spans.is_empty() {
                continue;
            }
            key.2 = "ASYNC_CALLS".into();
            let ranges = edges.entry(key).or_default();
            ranges.dropped += batch.matched.dropped;
            for span in batch.matched.spans {
                ranges.insert(span);
            }
        }
    }

    pub(super) fn pause(self) -> Batch {
        Batch(self.edges.into_inner())
    }

    pub(super) fn resume(&mut self, batch: Batch) {
        *self.edges.get_mut() = batch.0;
    }

    pub(super) fn flush(self, sink: &Sink<'_>) {
        for ((from, to, kind), batch) in self.edges.into_inner() {
            if batch.spans.is_empty() && batch.omitted == 0 {
                continue;
            }
            let sites = batch
                .spans
                .into_iter()
                .map(|(start, end)| {
                    let line = self.lines.partition_point(|&offset| offset <= start) - 1;
                    let origin = self.lines[line];
                    [line, start - origin, line, end - origin]
                })
                .collect();
            sink(Frame {
                record_type: "scip_site",
                file_path: self.path,
                from_id: &from,
                to_id: &to,
                kind: &kind,
                sites,
                sites_dropped: batch.dropped,
                sites_omitted: batch.omitted,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retains_earliest_distinct_sites_and_counts_overflow() {
        let mut ranges = Ranges::default();
        for i in (0..=LIMIT).rev() {
            ranges.insert((i, i + 1));
        }
        ranges.insert((9, 10));
        assert_eq!(ranges.spans.len(), LIMIT);
        assert_eq!(ranges.dropped, 1);
        assert_eq!(ranges.spans.first(), Some(&(0, 1)));
        assert_eq!(ranges.spans.last(), Some(&(LIMIT - 1, LIMIT)));
    }

    #[test]
    fn utf8_offsets_validate_the_original_token() {
        let file = File::default();
        let source = "x\r\n🐈 f(); f()";
        let sites = Sites::new(&file, source, &[0, 3]);
        let relation = Relation {
            kind: "CALLS".into(),
            ..Default::default()
        };
        sites.record_offsets(&relation, "f", 3, [10, 5, 5, 2, usize::MAX]);
        let count = std::cell::Cell::new(0);
        sites.flush(&|frame| {
            assert_eq!(frame.sites, [[1, 5, 1, 6], [1, 10, 1, 11]]);
            assert_eq!(frame.sites_omitted, 2);
            count.set(count.get() + 1);
        });
        assert_eq!(count.get(), 1);
    }

    fn resolve(
        language: &str,
        path: &str,
        source: &str,
        enabled: bool,
    ) -> (Vec<u8>, Vec<[usize; 4]>) {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: vec![File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate_for_provider(&mut inv, 1, false, enabled);
        assert!(inv.failures.is_empty());
        let ranges = RefCell::new(Vec::new());
        let sink = |frame: Frame| ranges.borrow_mut().extend(frame.sites);
        let mut rows = vec![];
        let emit = |r| serde_json::to_writer(&mut rows, &r).unwrap();
        if enabled {
            crate::resolve_with_sites(&mut inv, emit, Some(&sink));
        } else {
            crate::resolve_base_relations(&mut inv, emit);
        }
        (rows, ranges.into_inner())
    }

    #[test]
    fn ocaml_top_level_sites_come_from_their_own_item() {
        // The file's call is measured where the top-level item applies
        // `helper`, never at the call inside `run`.
        let source = "let helper () = 1\nlet run () = helper ()\nlet () = ignore (helper ())\n";
        let (native, _) = resolve("OCaml", "app.ml", source, false);
        let (measured, mut ranges) = resolve("OCaml", "app.ml", source, true);
        assert_eq!(native, measured);
        ranges.sort();
        assert_eq!(ranges, [[1, 13, 1, 19], [2, 17, 2, 23]]);
    }

    #[test]
    fn direct_go_sites_skip_shadowed_local_values_without_changing_native_relations() {
        let source = "package p\nfunc work() {}\nfunc run() {\n work()\n if true { work := func() {}; work() }\n work()\n}\nfunc skip(work func()) { work() }\n";
        let (native, empty) = resolve("Go", "app.go", source, false);
        let (measured, ranges) = resolve("Go", "app.go", source, true);
        assert!(empty.is_empty());
        assert_eq!(native, measured);
        assert_eq!(ranges, [[3, 1, 3, 5], [5, 1, 5, 5]]);
    }

    #[test]
    fn lua_comments_and_strings_are_not_sites() {
        let source = "function work() end\nfunction run()\n work()\n -- work()\n local x = [[work()]]\n work()\nend\n";
        let (native, _) = resolve("Lua", "app.lua", source, false);
        let (measured, ranges) = resolve("Lua", "app.lua", source, true);
        assert_eq!(native, measured);
        assert_eq!(ranges, [[2, 1, 2, 5], [5, 1, 5, 5]]);
    }

    #[test]
    fn rust_rejects_qualified_calls_and_scoped_bindings() {
        let source = "fn work() {}\nfn run() {\n work();\n { let work = || {}; work(); }\n work(); other::work();\n}\nfn pass(work: fn()) { work(); }\n";
        let (native, _) = resolve("Rust", "app.rs", source, false);
        let (measured, sites) = resolve("Rust", "app.rs", source, true);
        assert_eq!(native, measured);
        assert_eq!(sites, [[2, 1, 2, 5], [4, 1, 4, 5]]);
    }

    #[test]
    fn zig_path_calls_keep_every_site_of_one_relation() {
        // Two calls through the same path give one relation and two sites.
        let source = "const A = struct {\n    const Inner = struct {\n        fn init() void {}\n    };\n};\nfn run() void {\n    A.Inner.init();\n    A.Inner.init();\n}\n";
        let (native, _) = resolve("Zig", "app.zig", source, false);
        let (measured, mut sites) = resolve("Zig", "app.zig", source, true);
        assert_eq!(native, measured);
        assert_eq!(
            String::from_utf8_lossy(&native)
                .matches("\"CALLS\"")
                .count(),
            1
        );
        sites.sort_unstable();
        assert_eq!(sites, [[6, 12, 6, 16], [7, 12, 7, 16]]);
    }

    #[test]
    fn scripts_check_lexical_binding_without_an_import_collision() {
        let source = "function work() {}\nfunction run() { work(); { const work = () => {}; work() }; work() }\nfunction pass(work) { work(); }\nfunction next() { const z = /work()/; work() }\n";
        for (lang, path) in [("TypeScript", "app.ts"), ("JavaScript", "app.js")] {
            let (native, _) = resolve(lang, path, source, false);
            let (measured, mut sites) = resolve(lang, path, source, true);
            assert_eq!(native, measured);
            sites.sort_unstable();
            assert_eq!(
                sites,
                [
                    [1, 17, 1, 21],
                    [1, 50, 1, 54],
                    [1, 60, 1, 64],
                    [3, 38, 3, 42]
                ],
                "{lang}"
            );
        }
    }

    #[test]
    fn native_exclusion_storage_size_is_unchanged() {
        assert_eq!(
            std::mem::size_of::<crate::syntax::call_sites::Exclusions>(),
            std::mem::size_of::<Vec<std::ops::Range<usize>>>()
        );
    }
}
