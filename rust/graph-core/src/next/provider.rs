//! Private provider transport. The host supplies the exact, policy-filtered
//! input bytes. No paths in these frames are ever opened by the core.
mod cache;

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
    fn classify(self, mut content: Vec<u8>, encoding_warnings: &mut Vec<Diagnostic>) -> File {
        let mut failures = Vec::new();
        if !self.skip {
            match crate::encoding::decode(&content) {
                Ok(None) => {}
                Ok(Some(text)) => content = text,
                Err(problem) if problem.marked => {
                    failures.push(crate::encoding::diagnostic(&self.path, problem))
                }
                Err(problem) => {
                    encoding_warnings.push(crate::encoding::diagnostic(&self.path, problem))
                }
            }
        }
        let undecodable = !failures.is_empty();
        // Preserve frame order through the file response. An unclassified
        // ambiguous extension has no public file or resolver entry.
        // For skipped .inc files the host sends the minified source or
        // the bounded prefix retained when streaming an oversized blob.
        let unclassified = if undecodable || self.cached.is_some() {
            false
        } else if self.language == "Pascal" {
            crate::pascal::unrelated_include(&self.path, &content)
        } else {
            !self.skip
                && ((self.language == "Apex"
                    && crate::syntax::apex::unrelated_class(&self.path, &content))
                    || crate::fallback::scripts::unclassified(&self.path, &self.language, &content))
        };
        let language = if unclassified {
            String::new()
        } else if self.skip || self.cached.is_some() {
            self.language
        } else if self.decided {
            // A MATLAB verdict yields to a decisive Objective-C
            // marker in the file.
            crate::inventory::m_verdict::decided_language(&self.language, &content)
                .map_or(self.language, str::to_owned)
        } else {
            crate::inventory::classify_content(&self.path, &self.language, &content).to_owned()
        };
        File {
            id: self.id,
            path: self.path,
            language,
            record_type: "file",
            bytes: self.size,
            content,
            skip: unclassified || undecodable || self.skip,
            failures,
            ..Default::default()
        }
    }
}

pub(crate) fn run() -> io::Result<()> {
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
    if req.capture_resolution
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
                if src.resolution_size != 0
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
                let mut file = src.classify(content, &mut encoding_warnings);
                if let Some(count) = cached {
                    if file.skip || file.language.is_empty() {
                        return Err(io::Error::other("invalid cached source view"));
                    }
                    cache::restore(&mut file, count, facts, &mut input, &mut line)?;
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
    let captured = cache::capture(&mut inv, req.checkpoint_files, req.capture_facts, &mut out)?;
    crate::symbols::registration_aliases(&mut inv);
    if req.scip_sites {
        row(&mut out, (2, inv.files.len(), 0, 1))?;
    } else if reused > 0 {
        row(&mut out, (2, inv.files.len(), reused))?;
    } else {
        row(&mut out, (2, inv.files.len()))?;
    }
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
    let mut stream = Records::new(out, req.compact_relations && !req.scip_sites);
    if syntax_only {
        crate::symbols::syntax_only(&inv, &mut |r| stream.relation(r));
    } else {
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
        if inv.full && !stream.failed() {
            crate::similarity::resolve_owned(&mut inv, &mut |r| stream.relation(r));
        }
    }
    stream.finish(&inv, captured.frames, captured.files_resolved)
}
