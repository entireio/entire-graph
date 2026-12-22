//! Private provider transport. The host supplies the exact, policy-filtered
//! input bytes. No paths in these frames are ever opened by the core.
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};

#[derive(Deserialize)]
struct Request {
    version: u32,
    key: String,
    profile: String,
    workers: usize,
    scope_timeout_us: Option<u64>,
    scope_timeout_label: Option<String>,
}

#[derive(Deserialize)]
struct Source {
    path: String,
    id: String,
    language: String,
    size: usize,
    skip: bool,
}

#[derive(Serialize)]
struct Metadata<'a> {
    symbol: &'a Symbol,
    local: bool,
    bodyless: bool,
    start: usize,
    end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    js_block: Option<[u32; 2]>,
    line: usize,
    declaration: usize,
    params: Option<&'a [String]>,
    types: Option<&'a (String, String)>,
    linkage: bool,
    owners: &'a [String],
    definition: &'a str,
}

fn row(out: &mut impl Write, value: impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &value)?;
    out.write_all(b"\n")
}

pub(crate) fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let req: Request = serde_json::from_str(&line)?;
    if req.version != 2 || !matches!(req.profile.as_str(), "full" | "fast" | "syntax-only") {
        return Err(io::Error::other("unsupported provider request"));
    }
    let syntax_only = req.profile == "syntax-only";
    let mut inv = Inventory {
        key: req.key,
        stream_flows: true,
        scope_timeout: req.scope_timeout_us.zip(req.scope_timeout_label),
        full: req.profile == "full",
        ..Default::default()
    };
    loop {
        line.clear();
        input.read_line(&mut line)?;
        let Some(src): Option<Source> = serde_json::from_str(&line)? else {
            break;
        };
        let mut content = vec![0; src.size];
        std::io::Read::read_exact(&mut input, &mut content)?;
        if src.id.is_empty() {
            inv.manifests.insert(src.path, content);
        } else {
            inv.files.push(File {
                id: src.id,
                path: src.path,
                language: if src.skip {
                    src.language
                } else {
                    crate::inventory::classify_content(&src.language, &content).to_owned()
                },
                record_type: "file",
                bytes: src.size,
                content,
                skip: src.skip,
                ..Default::default()
            });
        }
    }
    crate::populate_with_options(&mut inv, req.workers.clamp(1, 8), syntax_only);
    crate::symbols::registration_aliases(&mut inv);
    let mut out = io::BufWriter::with_capacity(256 * 1024, io::stdout().lock());
    row(&mut out, (2, inv.files.len()))?;
    for f in &mut inv.files {
        if syntax_only {
            f.content = Vec::new();
        }
        row(
            &mut out,
            serde_json::json!({"id":f.id,"language":f.language,"count":f.symbols.len()}),
        )?;
        for s in &mut f.symbols {
            let cpp = s.cpp.as_deref();
            row(
                &mut out,
                Metadata {
                    symbol: s,
                    local: s.local,
                    bodyless: s.bodyless,
                    start: s.source_start_byte,
                    end: s.source_end_byte,
                    js_block: (!s.js_block.is_empty())
                        .then_some([s.js_block.start, s.js_block.end]),
                    line: s.name_line,
                    declaration: s.declaration_line,
                    params: s.parameter_names.as_deref(),
                    types: s.signature_types.as_deref(),
                    linkage: cpp.is_some_and(|c| c.c_linkage),
                    owners: cpp.map_or(&[], |c| c.owners.as_slice()),
                    definition: cpp.map_or("", |c| c.definition_name.as_str()),
                },
            )?;
            s.release_wire_fields();
        }
    }
    out.flush()?;
    let mut status = Ok(());
    let mut emit = |mut r: Relation| {
        if status.is_ok() {
            if r.record_type == "flow_end" {
                status = row(
                    &mut out,
                    serde_json::json!({"record_type":"flow_end","flow_file":r.flow_file}),
                );
                return;
            }
            r.record_type = if r.flow_file > 0 { "flow" } else { "relation" };
            status = row(&mut out, r);
        }
    };
    if syntax_only {
        crate::symbols::syntax_only(&inv, &mut emit);
    } else {
        crate::resolve_base_relations(&mut inv, &mut emit);
        if inv.full {
            // The provider only needs diagnostics after similarity.
            crate::similarity::resolve_owned(std::mem::take(&mut inv.files), &mut emit);
        }
    }
    status?;
    row(
        &mut out,
        serde_json::json!({"record_type":"done","failures":inv.failures,"warnings":inv.warnings}),
    )?;
    out.flush()
}
