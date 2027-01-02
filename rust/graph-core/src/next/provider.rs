//! Private provider transport. The host supplies the exact, policy-filtered
//! input bytes. No paths in these frames are ever opened by the core.
mod cache;
pub(crate) use cache::persistent::Generation;

use crate::incremental;
use crate::model::{Diagnostic, File, Inventory};
use crate::next::emit::{declarations, row, Records};
use serde::Deserialize;
use std::io::{self, BufRead, Read};

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    checkpoint_files: bool,
    #[serde(default)]
    capture_facts: bool,
    #[serde(default)]
    capture_resolution: bool,
    capture_limit: Option<usize>,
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
    cached: Option<usize>,
    facts: Option<Box<cache::Facts>>,
    #[serde(default)]
    resolution_size: usize,
    // The host decided a `.m` file's language for its repository or
    // folder: the content rule does not apply.
    #[serde(default)]
    decided: bool,
}

impl Source {
    fn classify(
        self,
        raw: Vec<u8>,
        encoding_warnings: &mut Vec<Diagnostic>,
        context: Option<&mut sha2::Sha256>,
    ) -> File {
        let mut decoded = None;
        let mut warning = None;
        let mut failures = Vec::new();
        if !self.skip {
            match crate::encoding::decode(&raw) {
                Ok(None) => {}
                Ok(Some(text)) => decoded = Some(text),
                Err(problem) if problem.marked => {
                    failures.push(crate::encoding::diagnostic(&self.path, problem))
                }
                Err(problem) => warning = Some(problem),
            }
        }
        let content = decoded.as_deref().unwrap_or(&raw);
        // Preserve frame order through the file response. An unclassified
        // ambiguous extension has no public file or resolver entry.
        // Only oversized .inc files use a prefix. Binary and minified
        // includes still need the full input for classification.
        let unclassified = if !failures.is_empty() || self.cached.is_some() {
            false
        } else if self.language == "Pascal" {
            crate::pascal::unrelated_include(&self.path, content)
        } else {
            !self.skip
                && ((self.language == "Apex"
                    && crate::syntax::apex::unrelated_class(&self.path, content))
                    || crate::fallback::scripts::unclassified(&self.path, &self.language, content))
        };
        if !unclassified
            && !self.skip
            && failures.is_empty()
            && crate::encoding::binary(decoded.as_deref().unwrap_or(&raw))
        {
            failures.push(crate::encoding::binary_failure(&self.path, &self.language));
            decoded = Some(Vec::new());
        }
        if !unclassified && failures.is_empty() {
            if let Some(problem) = warning {
                encoding_warnings.push(crate::encoding::diagnostic(&self.path, problem));
            }
        }
        let undecodable = !failures.is_empty();
        let content = decoded.as_deref().unwrap_or(&raw);
        let language = if unclassified {
            String::new()
        } else if self.skip || self.cached.is_some() {
            self.language
        } else if self.decided {
            // A MATLAB verdict yields to a decisive Objective-C
            // marker in the file.
            crate::inventory::m_verdict::decided_language(&self.language, content)
                .map_or(self.language, str::to_owned)
        } else {
            crate::inventory::classify_content(&self.path, &self.language, content).to_owned()
        };
        let skip = unclassified || undecodable || self.skip;
        if let Some(hash) = context {
            if skip || !incremental::supports_language(&language) {
                incremental::raw_input(hash, &self.path, &raw);
            }
        }
        File {
            id: self.id,
            path: self.path,
            import_extension: self.import_extension,
            language,
            record_type: "file",
            bytes: self.size,
            content: decoded.unwrap_or(raw),
            skip,
            failures,
            ..Default::default()
        }
    }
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
    if (req.capture_resolution && (req.profile != "full" || req.scip_sites))
        || (req.capture_facts && syntax_only)
        || (req.scip_sites && (req.capture_facts || req.checkpoint_files))
    {
        return Err(io::Error::other("unsupported routed cache request"));
    }
    let mut inv = Inventory {
        key: req.key,
        stream_flows: true,
        scope_timeout: req.scope_timeout_us.zip(req.scope_timeout_label),
        full: req.profile == "full",
        aliases: req.aliases,
        ..Default::default()
    };
    let mut raw = sha2::Sha256::default();
    let limit = req
        .capture_limit
        .unwrap_or(cache::PACK_LIMIT)
        .min(cache::PACK_LIMIT);
    let mut restore = cache::RestoreBudget::new(limit);
    let mut reused = 0;
    let mut manifests = std::collections::BTreeMap::new();
    let mut encoding_warnings = Vec::new();
    // Finish reading the entire request before publishing the first byte:
    // the host sends the inventory and trailing manifests on the same pipe.
    crate::next::populate(
        &mut inv,
        req.workers.clamp(1, crate::available_workers()),
        syntax_only,
        req.scip_sites,
        |send| -> io::Result<()> {
            loop {
                line.clear();
                input.read_line(&mut line)?;
                let Some(mut src): Option<Source> = serde_json::from_str(&line)? else {
                    break;
                };
                let cached = src.cached;
                let facts = src.facts.take();
                let resolution_size = src.resolution_size;
                if (resolution_size != 0 && (!req.capture_resolution || cached.is_none()))
                    || (cached.is_some() && (src.skip || src.id.is_empty() || req.scip_sites))
                    || facts.is_some() != (cached.is_some() && !syntax_only)
                {
                    return Err(io::Error::other("invalid routed extraction frames"));
                }
                let mut content = vec![0; src.size];
                input.read_exact(&mut content)?;
                if src.id.is_empty() {
                    manifests.insert(src.path, content);
                    continue;
                }
                let mut file = src.classify(
                    content,
                    &mut encoding_warnings,
                    req.capture_resolution.then_some(&mut raw),
                );
                if let Some(count) = cached {
                    if file.skip || file.language.is_empty() {
                        return Err(io::Error::other("invalid cached source view"));
                    }
                    cache::restore(&mut file, count, facts, &mut input, &mut line)?;
                    cache::read_resolution(&mut file, &mut input, resolution_size, &mut restore)?;
                    reused += 1;
                }
                send(file);
            }
            Ok(())
        },
    )?;
    inv.manifests = manifests;
    inv.warnings.splice(0..0, encoding_warnings);
    let mut out = io::BufWriter::with_capacity(256 * 1024, io::stdout().lock());
    let scratch = (req.capture_resolution && limit < cache::PACK_LIMIT && limit > 0)
        .then(|| restore.store.clone());
    let captured = cache::capture(
        &mut inv,
        req.checkpoint_files,
        req.capture_facts,
        limit,
        scratch.as_ref(),
        &mut out,
    )?;
    crate::symbols::registration_aliases(&mut inv);
    if req.scip_sites {
        row(&mut out, (2, inv.files.len(), 0, 1))?;
    } else if reused > 0 {
        row(&mut out, (2, inv.files.len(), reused))?;
    } else {
        row(&mut out, (2, inv.files.len()))?;
    }
    // Build dependency keys from the complete current inventory, before
    // releasing wire fields. Apply only to the files retained for linking.
    let plan = req
        .capture_resolution
        .then(|| incremental::prepare(&inv, raw));
    declarations(&inv, &mut out)?;
    inv.files.retain(|f| !f.language.is_empty());
    for f in &mut inv.files {
        if syntax_only {
            f.content = Vec::new();
        }
        for s in &mut f.symbols {
            s.release_wire_fields();
        }
    }
    let mut summary = plan.map(|plan| plan.apply_with_store(&mut inv, limit, scratch));
    let mut stream = Records::new(out, req.compact_relations && !req.scip_sites);
    if syntax_only {
        crate::symbols::syntax_only(&inv, &mut |r| stream.relation(r));
        crate::syntax::isolation::check_workers(workers_before, &mut inv);
    } else {
        let initial_failures = inv.failures.len();
        if req.scip_sites {
            // Only SCIP needs a second synchronous callback into this writer.
            let writer = std::cell::RefCell::new(&mut stream);
            crate::next::link::resolve_with_sites(
                &mut inv,
                |r| writer.borrow_mut().relation(r),
                Some(&|site| writer.borrow_mut().send(site)),
            );
        } else {
            crate::next::link::resolve_with_sites(&mut inv, |r| stream.relation(r), None);
        }
        crate::syntax::isolation::check_workers(workers_before, &mut inv);
        if inv.full && !stream.failed() {
            if let Some(stats) = &mut summary {
                // Resolution can be invalidated by late registration or
                // binding inputs. Keep the final state until publication.
                crate::similarity::resolve(&inv, &mut |r| stream.relation(r));
                stats.files_resolved = inv
                    .files
                    .iter()
                    .filter(|file| !file.skip && !incremental::reused(file))
                    .count();
                // A failed workspace query can affect otherwise healthy
                // readers. Revoke all answer frames while keeping local facts.
                if inv.failures.len() != initial_failures {
                    for f in &mut inv.files {
                        f.resolution = None;
                    }
                }
            } else {
                crate::similarity::resolve_owned(&mut inv, &mut |r| stream.relation(r));
            }
        }
    }
    restore.check()?;
    stream.finish(&inv, captured, summary.as_ref())
}

// The single scheduler completes a batch before cache capture. A parse
// timeout must never publish a reusable frame for the failed source.
#[test]
fn checkpoints_exclude_timeouts_and_keep_valid_siblings() {
    for (path, language, source) in [
        ("worker.py", "Python", "def before(): pass\n"),
        ("worker.rs", "Rust", "fn before() {}"),
    ] {
        let mut inv = crate::inventory::fixture_files(&[
            (path.into(), source.into()),
            ("worker.go".into(), "package p\nfunc Healthy() {}\n".into()),
        ]);
        crate::populate_with_options(&mut inv, 2, false);
        assert!(inv.failures.is_empty());
        let file = inv.files.iter().find(|f| f.language == language).unwrap();
        assert!(!file.symbols.is_empty());
        inv.failures.push(crate::syntax::diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "test timeout".into(),
        ));
        let mut journal = Vec::new();
        let frames =
            cache::capture(&mut inv, true, true, cache::PACK_LIMIT, None, &mut journal).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, "worker.go");
        let headers: Vec<_> = serde_json::Deserializer::from_slice(&journal)
            .into_iter::<serde_json::Value>()
            .map(Result::unwrap)
            .collect();
        assert!(headers
            .iter()
            .any(|row| row["path"] == path && row["count"].is_null()));
        assert!(headers
            .iter()
            .any(|row| row["path"] == "worker.go" && row["count"] == 1));
    }
}

#[cfg(test)]
pub(crate) use cache::round_trip;
