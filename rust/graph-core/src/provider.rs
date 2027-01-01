//! Private provider transport. The host supplies the exact, policy-filtered
//! input bytes. No paths in these frames are ever opened by the core.
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    checkpoint_files: bool,
    #[serde(default)]
    capture_facts: bool,
    #[serde(default)]
    capture_resolution: bool,
    #[serde(default)]
    compact_relations: bool,
    version: u32,
    key: String,
    profile: String,
    workers: usize,
    #[serde(default)]
    scip_sites: bool,
    scope_timeout_us: Option<u64>,
    scope_timeout_label: Option<String>,
    #[serde(default)]
    aliases: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Source {
    path: String,
    id: String,
    language: String,
    import_extension: Option<Box<str>>,
    size: usize,
    skip: bool,
    // Only supplied for verified, unchanged inputs. Read the private
    // metadata one symbol at a time after the source bytes.
    cached: Option<usize>,
    facts: Option<Box<LocalFacts>>,
    #[serde(default)]
    resolution_size: usize,
    // The host decided a `.m` file's language for its repository or
    // folder: the content rule does not apply.
    #[serde(default)]
    decided: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Cached {
    vue: Option<Box<VueDeclaration>>,
    symbol: Symbol,
    local: bool,
    bodyless: bool,
    start: usize,
    end: usize,
    line: usize,
    declaration: usize,
    #[serde(rename = "js_block")]
    js_block: [u32; 2],
    #[serde(default, rename = "js_object_owner")]
    js_object_owner: u32,
    params: Option<Box<[String]>>,
    types: Option<Box<(String, String)>>,
    linkage: bool,
    owners: Option<Vec<String>>,
    definition: String,
    #[serde(default)]
    test: bool,
}

// Restore declaration frames on the same bounded workers as the parse misses.
pub(crate) fn restore_declarations(f: &mut File) -> serde_json::Result<()> {
    let data = std::mem::take(&mut f.declaration_frame);
    for line in data.split_inclusive(|&b| b == b'\n') {
        f.symbols
            .push(serde_json::from_slice::<Cached>(line)?.restore());
    }
    Ok(())
}

impl Cached {
    fn restore(self) -> Symbol {
        let mut s = self.symbol;
        s.vue = self.vue;
        s.local = self.local;
        s.bodyless = self.bodyless;
        s.source_start_byte = self.start;
        s.source_end_byte = self.end;
        s.name_line = self.line;
        s.declaration_line = self.declaration;
        s.js_block = self.js_block[0]..self.js_block[1];
        s.js_object_owner = self.js_object_owner;
        s.parameter_names = self.params;
        s.signature_types = self.types;
        s.test_marker = self.test;
        if self.linkage || self.owners.is_some() || !self.definition.is_empty() {
            s.cpp = Some(Box::new(CppMetadata {
                c_linkage: self.linkage,
                owners: self.owners.unwrap_or_default(),
                definition_name: self.definition,
            }));
        }
        s
    }
}

#[derive(Serialize)]
struct Metadata<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    vue: Option<&'a VueDeclaration>,
    symbol: &'a Symbol,
    local: bool,
    bodyless: bool,
    start: usize,
    end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    js_block: Option<[u32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    js_object_owner: Option<u32>,
    line: usize,
    declaration: usize,
    params: Option<&'a [String]>,
    types: Option<&'a (String, String)>,
    linkage: bool,
    owners: &'a [String],
    definition: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    test: bool,
}

// The private index transport can avoid JSON field discovery for the
// common case. NUL separates fields, LF ends the frame. Use ordinary JSON
// for arbitrary source text containing either delimiter or for rich rows.
fn index_relation(out: &mut impl Write, r: &Relation, buf: &mut Vec<u8>) -> io::Result<()> {
    if !r.warning_codes.is_empty() || r.evidence_dropped != 0 || r.evidence.len() > 1 {
        return row(out, r);
    }
    buf.clear();
    write!(
        buf,
        "\0{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}",
        r.flow_file,
        r.from_id,
        r.to_id,
        r.kind,
        r.confidence,
        r.reason,
        r.relation_scope,
        r.resolution,
        r.target_kind
    )?;
    if let Some(e) = r.evidence.first() {
        write!(
            buf,
            "\0{}\0{}\0{}\0{}\0{}",
            e.kind, e.file_path, e.start_line, e.end_line, e.detail
        )?;
    }
    if buf.contains(&b'\n') || buf.iter().filter(|&&b| b == 0).count() != 9 + 5 * r.evidence.len() {
        return row(out, r);
    }
    buf.push(b'\n');
    out.write_all(buf)
}

fn row(out: &mut impl Write, value: impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &value)?;
    out.write_all(b"\n")
}

pub(crate) fn run() -> io::Result<()> {
    let workers_before = crate::syntax::isolation::worker_failures();
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let req: Request = serde_json::from_str(&line)?;
    if req.version != 2 || !matches!(req.profile.as_str(), "full" | "fast" | "syntax-only") {
        return Err(io::Error::other("unsupported provider request"));
    }
    if req.scip_sites && req.profile != "full" {
        return Err(io::Error::other("SCIP sites require the full profile"));
    }
    let syntax_only = req.profile == "syntax-only";
    let mut inv = Inventory {
        key: req.key,
        stream_flows: true,
        scope_timeout: req.scope_timeout_us.zip(req.scope_timeout_label),
        full: req.profile == "full",
        aliases: req.aliases,
        ..Default::default()
    };
    let mut raw = sha2::Sha256::default();
    let mut cached = Vec::new();
    let mut missing_facts = std::collections::HashSet::new();
    let full = inv.full;
    let mut manifests = std::collections::BTreeMap::new();
    let mut encoding_warnings = Vec::new();
    let mut out = io::BufWriter::with_capacity(256 * 1024, io::stdout().lock());
    // A requesting host drains these frames concurrently with its input.
    // Report only file-local declarations. Registration aliases and all
    // global passes still run on the complete, restored inventory.
    let mut checkpoint = Ok(());
    // Parse each file while the host is still sending the next ones.
    crate::populate_stream(
        &mut inv,
        req.workers.clamp(1, crate::available_workers()),
        syntax_only,
        req.scip_sites,
        |f, clean| {
            if req.checkpoint_files && checkpoint.is_ok() {
                checkpoint = checkpoint_file(&mut out, f, clean);
            }
        },
        |send| -> io::Result<()> {
            let mut index = 0;
            loop {
                line.clear();
                input.read_line(&mut line)?;
                let Some(src): Option<Source> = serde_json::from_str(&line)? else {
                    break;
                };
                let mut content = vec![0; src.size];
                std::io::Read::read_exact(&mut input, &mut content)?;
                if src.id.is_empty() {
                    manifests.insert(src.path, content);
                    continue;
                }
                // Cached declarations were parsed from the same decoding, so
                // their byte offsets still match the decoded source.
                if req.capture_resolution
                    && (src.skip || !crate::incremental::supports_language(&src.language))
                {
                    crate::incremental::raw_input(&mut raw, &src.path, &content);
                }
                let mut warning = None;
                let mut failures = Vec::new();
                if !src.skip {
                    match crate::encoding::decode(&content) {
                        Ok(None) => {}
                        Ok(Some(text)) => content = text,
                        Err(problem) if problem.marked => {
                            failures.push(crate::encoding::diagnostic(&src.path, problem))
                        }
                        Err(problem) => warning = Some(problem),
                    }
                }
                // Preserve frame order through the file response. An unclassified
                // ambiguous extension has no public file or resolver entry.
                // Only oversized .inc files use a prefix. Binary and minified
                // includes still need the full input for classification.
                let unclassified = if src.cached.is_some() || !failures.is_empty() {
                    false
                } else if src.language == "Pascal" {
                    crate::pascal::unrelated_include(&src.path, &content)
                } else {
                    !src.skip
                        && ((src.language == "Apex"
                            && crate::syntax::apex::unrelated_class(&src.path, &content))
                            || crate::fallback::scripts::unclassified(
                                &src.path,
                                &src.language,
                                &content,
                            ))
                };
                if !unclassified
                    && !src.skip
                    && failures.is_empty()
                    && crate::encoding::binary(&content)
                {
                    failures.push(crate::encoding::binary_failure(&src.path, &src.language));
                    content.clear();
                }
                if !unclassified && failures.is_empty() {
                    if let Some(problem) = warning {
                        encoding_warnings.push(crate::encoding::diagnostic(&src.path, problem));
                    }
                }
                let undecodable = !failures.is_empty();
                let mut symbols = Vec::new();
                let mut declaration_frame = Vec::new();
                if let Some(count) = src.cached {
                    if !undecodable {
                        cached.push(index);
                        // Journal hits restore declarations only. Send newly
                        // computed facts back for the next complete pack.
                        if req.capture_facts && src.facts.is_none() && src.resolution_size == 0 {
                            missing_facts.insert(src.path.clone());
                        }
                    }
                    for _ in 0..count {
                        if src.resolution_size > 0 {
                            input.read_until(b'\n', &mut declaration_frame)?;
                            continue;
                        }
                        line.clear();
                        input.read_line(&mut line)?;
                        let row: Cached = serde_json::from_str(&line)?;
                        if !undecodable {
                            symbols.push(row.restore());
                        }
                    }
                }
                let mut resolution_frame = Vec::new();
                if src.resolution_size > 0 {
                    if !req.capture_resolution
                        || !full
                        || src.cached.is_none()
                        || src.skip
                        || undecodable
                    {
                        return Err(io::Error::other("unexpected resolution frame"));
                    }
                    input.read_until(b'\n', &mut resolution_frame)?;
                    if resolution_frame.len().checked_sub(1) != Some(src.resolution_size) {
                        return Err(io::Error::other("invalid resolution frame"));
                    }
                }
                let language = if unclassified {
                    String::new()
                } else if src.skip || src.cached.is_some() {
                    src.language
                } else if src.decided {
                    // A MATLAB verdict yields to a decisive Objective-C
                    // marker in the file.
                    crate::inventory::m_verdict::decided_language(&src.language, &content)
                        .map_or(src.language, str::to_owned)
                } else {
                    crate::inventory::classify_content(&src.path, &src.language, &content)
                        .to_owned()
                };
                index += 1;
                send(File {
                    declaration_frame,
                    resolution_frame,
                    facts: (req.capture_facts && !syntax_only && !src.skip)
                        .then(|| src.facts.unwrap_or_default()),
                    symbols,
                    id: src.id,
                    path: src.path,
                    import_extension: src.import_extension,
                    language,
                    record_type: "file",
                    bytes: src.size,
                    content,
                    skip: unclassified || undecodable || (src.skip && src.cached.is_none()),
                    cached: src.cached.is_some() && !undecodable,
                    failures,
                    ..Default::default()
                });
            }
            Ok(())
        },
    )?;
    checkpoint?;
    inv.manifests = manifests;
    // Decoding warnings precede parse warnings, as when files were read first.
    inv.warnings.splice(0..0, encoding_warnings);
    // The resolver needs source views and scripts even when the entity
    // parser was skipped. Diagnostics for cached parses stay with the host.
    for &index in &cached {
        let f = &mut inv.files[index];
        if f.skip {
            // A worker panic already replaced the file with its failure.
            inv.failures.append(&mut f.failures);
            continue;
        }
        if !f.cached {
            return Err(io::Error::other("invalid cached declarations"));
        }
        if let Some(err) = crate::process_guarded(f, |f| restore_cached(f, syntax_only).err()) {
            return Err(err);
        }
        if !syntax_only || f.skip {
            inv.failures.append(&mut f.failures);
        }
    }
    crate::symbols::registration_aliases(&mut inv);
    if req.scip_sites {
        // Confirm range support before sending declarations. A v2 companion
        // unaware of the request can silently ignore unknown fields.
        row(&mut out, (2, inv.files.len(), cached.len(), 1))?;
    } else if cached.is_empty() {
        row(&mut out, (2, inv.files.len()))?;
    } else {
        row(&mut out, (2, inv.files.len(), cached.len()))?;
    }
    // Validate cached dependencies while the host consumes declaration
    // rows. Complete both before changing the inventory or resolving edges.
    let capture = req.capture_resolution && inv.full && !req.scip_sites;
    let plan = if capture && !cached.is_empty() && inv.workers > 1 {
        std::thread::scope(|scope| -> io::Result<_> {
            let task = scope.spawn(|| crate::incremental::prepare(&inv, raw));
            declarations(&inv, &mut out)?;
            Ok(Some(task.join().unwrap()))
        })?
    } else {
        declarations(&inv, &mut out)?;
        capture.then(|| crate::incremental::prepare(&inv, raw))
    };
    inv.files.retain(|f| !f.language.is_empty());
    for f in &mut inv.files {
        if syntax_only {
            f.content = Vec::new();
        }
        for s in &mut f.symbols {
            s.release_wire_fields();
        }
    }
    let mut summary = plan.map(|plan| plan.apply(&mut inv));
    let mut captured = std::collections::BTreeMap::new();
    let mut stream = Records {
        out: &mut out,
        status: Ok(()),
        compact: (req.compact_relations && capture).then(Vec::new),
    };
    if syntax_only {
        crate::symbols::syntax_only(&inv, &mut |r| stream.relation(r));
        crate::syntax::isolation::check_workers(workers_before, &mut inv);
    } else {
        if req.scip_sites {
            // Both synchronous callbacks write to the same stream. Only the
            // opt-in export needs a second callback or a checked borrow.
            let writer = std::cell::RefCell::new(&mut stream);
            crate::resolve_with_sites(
                &mut inv,
                |r| writer.borrow_mut().relation(r),
                Some(&|frame| writer.borrow_mut().send(frame)),
            );
        } else {
            crate::resolve_base_relations(&mut inv, |r| stream.relation(r));
        }
        // Propagate a partial write before emitting any cache frames or
        // installing the similarity sink.
        if stream.status.is_err() {
            return stream.status;
        }
        if req.capture_facts {
            for f in &mut inv.files {
                if let Some(mut facts) = f
                    .facts
                    .take()
                    .filter(|_| !f.cached || missing_facts.contains(&f.path))
                {
                    facts.imports = crate::syntax::import_context::Cached::take(f);
                    if facts.imports.is_some()
                        || facts.scala.is_some()
                        || facts.bare_calls.is_some()
                        || facts.values.get().is_some()
                        || facts.scopes.get().is_some()
                    {
                        captured.insert(f.path.clone(), facts);
                    }
                }
            }
        }
        crate::syntax::isolation::check_workers(workers_before, &mut inv);
        if inv.full {
            if let Some(summary) = &mut summary {
                summary.files_resolved = inv
                    .files
                    .iter()
                    .filter(|f| !f.skip && !crate::incremental::reused(f))
                    .count();
                #[derive(Serialize)]
                struct Frame<'a> {
                    record_type: &'static str,
                    path: &'a str,
                    resolution_data: Option<&'a crate::incremental::Resolution>,
                }
                for f in &inv.files {
                    if let Some(state) = f.resolution.as_ref().filter(|s| !s.reused) {
                        stream.send(Frame {
                            record_type: "resolution",
                            path: &f.path,
                            resolution_data: (!state.overflowed()).then_some(state),
                        });
                    }
                }
            }
            // The provider only needs diagnostics after similarity.
            crate::similarity::resolve_owned(&mut inv, &mut |r| stream.relation(r));
        }
    }
    stream.status?;
    for (path, facts) in captured {
        row(
            &mut out,
            serde_json::json!({"record_type":"facts","path":path,"facts":facts}),
        )?;
    }
    row(
        &mut out,
        serde_json::json!({"record_type":"done","failures":inv.failures,"warnings":inv.warnings,"resolution_stats":summary}),
    )?;
    out.flush()
}

fn declarations(inv: &Inventory, out: &mut impl Write) -> io::Result<()> {
    for f in &inv.files {
        if f.language.is_empty() {
            row(
                out,
                serde_json::json!({"id":f.id,"unclassified":true,"count":0}),
            )?;
            continue;
        }
        let mut frame = serde_json::json!({"id":f.id,"language":f.language,"count":f.symbols.len(),"vue_metadata":true});
        if f.skip {
            frame["skipped"] = true.into();
        }
        row(out, frame)?;
        declaration_rows(out, f)?;
    }
    out.flush()
}

fn checkpoint_file(out: &mut impl Write, f: &File, clean: bool) -> io::Result<()> {
    let save = clean && !f.cached && !f.skip && f.failures.is_empty() && !f.language.is_empty();
    row(
        out,
        serde_json::json!({
            "path": f.path, "language": f.language,
            "symbols": f.symbols.len(), "count": save.then_some(f.symbols.len())
        }),
    )?;
    if save {
        declaration_rows(out, f)?;
    }
    out.flush()
}

fn declaration_rows(out: &mut impl Write, f: &File) -> io::Result<()> {
    for s in &f.symbols {
        let cpp = s.cpp.as_deref();
        row(
            out,
            Metadata {
                symbol: s,
                vue: s.vue.as_deref(),
                local: s.local,
                bodyless: s.bodyless,
                start: s.source_start_byte,
                end: s.source_end_byte,
                js_block: (!s.js_block.is_empty()).then_some([s.js_block.start, s.js_block.end]),
                js_object_owner: (s.js_object_owner != 0).then_some(s.js_object_owner),
                line: s.name_line,
                declaration: s.declaration_line,
                params: s.parameter_names.as_deref(),
                types: s.signature_types.as_deref(),
                linkage: cpp.is_some_and(|c| c.c_linkage),
                owners: cpp.map_or(&[], |c| c.owners.as_slice()),
                definition: cpp.map_or("", |c| c.definition_name.as_str()),
                test: s.test_marker,
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
fn grouped_recovery_timeout(path: &str, language: &str, source: &[u8]) -> Inventory {
    crate::timeout_hook::set(path, crate::timeout_hook::Mode::Recovery);
    let mut inv = Inventory {
        key: "repo".into(),
        files: vec![
            File {
                id: format!("repo:file:{path}"),
                path: path.into(),
                language: language.into(),
                content: source.to_vec(),
                ..Default::default()
            },
            // A second input enables the grouped worker path.
            File {
                skip: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 2, true);
    inv.files.pop();
    assert!(inv.failures.iter().any(|d| d.code == "E_PARSE_ERROR"));
    assert!(inv.failures.iter().any(|d| d.code == "E_PARSE_TIMEOUT"));
    assert!(inv.files[0]
        .symbols
        .iter()
        .any(|s| s.name == "before" && !s.recovered));
    assert!(!inv.files[0].symbols.iter().any(|s| s.recovered));
    inv
}

#[test]
fn rust_timeout_keeps_grouped_declarations() {
    grouped_recovery_timeout(
        "recovery/worker.rs",
        "Rust",
        b"fn before() {}\nconst X: [i32; 1] = [\nfn after() { before(); }\n",
    );
}

#[test]
fn python_timeout_keeps_grouped_declarations() {
    let inv = grouped_recovery_timeout(
        "recovery/worker.py",
        "Python",
        b"def before(): pass\nbroken = [\ndef after():\n    before()\nclass Later:\n    def method(self):\n        after()\n",
    );
    assert_eq!(inv.files[0].symbols.len(), 1, "{:?}", inv.failures);

    // The Go cache regression consumes these same provider frames.
    let mut out = Vec::new();
    row(&mut out, (2, inv.files.len())).unwrap();
    declarations(&inv, &mut out).unwrap();
    row(&mut out, serde_json::json!({"record_type":"done","failures":inv.failures,"warnings":inv.warnings,"resolution_stats":null})).unwrap();
    let golden = include_str!("../../../internal/sem/testdata/python-retry-timeout.ndjson.golden");
    assert_eq!(
        std::str::from_utf8(&out).unwrap(),
        golden.replace("\r\n", "\n")
    );
}

struct Records<W> {
    out: W,
    status: io::Result<()>,
    compact: Option<Vec<u8>>,
}

impl<W: Write> Records<W> {
    fn send(&mut self, value: impl Serialize) {
        if self.status.is_ok() {
            self.status = row(&mut self.out, value);
        }
    }

    fn relation(&mut self, mut r: Relation) {
        if r.record_type == "flow_end" {
            self.send(serde_json::json!({"record_type":"flow_end","flow_file":r.flow_file}));
            return;
        }
        r.record_type = if r.flow_file > 0 { "flow" } else { "relation" };
        if let Some(buf) = &mut self.compact {
            if self.status.is_ok() {
                self.status = index_relation(&mut self.out, &r, buf);
            }
        } else {
            self.send(r);
        }
    }
}

fn restore_cached(f: &mut File, syntax_only: bool) -> io::Result<()> {
    // The host caches declarations, but command nodes belong to the source view.
    if !syntax_only && f.language == "PowerShell" {
        f.powershell = crate::parse(f).powershell;
    }
    if f.language == "Vue" {
        crate::apply_vue_view(f, syntax_only);
    } else if !syntax_only && matches!(f.language.as_str(), "Svelte" | "Astro") {
        crate::fallback::components::view(f).apply(f);
    }
    if !syntax_only {
        if matches!(f.language.as_str(), "COBOL" | "Fortran") {
            f.legacy = Some(crate::legacy::cached_references(f)?);
        } else if f.language == "Solidity" {
            // Import bindings and call sites are private to the AST walk,
            // outside the provider's cached declaration metadata.
            let parsed = crate::syntax::solidity::parse(&f.path, &f.content);
            f.solidity = parsed.solidity;
            if f.solidity.is_none() {
                f.failures.extend(parsed.failures);
            }
        } else if f.language == "Blood" {
            let parsed = crate::syntax::blood::parse(&f.path, &f.content);
            f.blood = parsed.blood;
            if f.blood.is_none() {
                f.failures.extend(parsed.failures);
            }
        }
        crate::syntax::js_scopes::check_truncation(f);
    }
    Ok(())
}

#[test]
fn checkpoints_precede_end_of_input_and_skip_failed_files() {
    let mut inv = Inventory::default();
    let received = std::cell::Cell::new(0);
    let mut journal = Vec::new();
    crate::populate_stream(
        &mut inv,
        1,
        true,
        false,
        |f, clean| {
            checkpoint_file(&mut journal, f, clean).unwrap();
            received.set(received.get() + 1);
        },
        |send| {
            for i in 0..8 {
                send(File {
                    path: format!("{i}.go"),
                    language: "Go".into(),
                    content: if i == 0 {
                        b"package p\nfunc Broken( {".to_vec()
                    } else {
                        b"package p\nfunc Healthy() {}".to_vec()
                    },
                    ..Default::default()
                });
            }
            assert!(received.get() > 0);
        },
    );
    let mut frames =
        serde_json::Deserializer::from_slice(&journal).into_iter::<serde_json::Value>();
    assert!(frames.next().unwrap().unwrap()["count"].is_null());
    assert_eq!(frames.next().unwrap().unwrap()["count"], 1);
    assert_eq!(received.get(), 8);
}
