//! One ordered writer for a mixed request. The host consumes the provider's
//! existing compact relation format alongside ordinary NDJSON. A row is
//! committed as soon as its producer supplies it, including duplicate edges
//! and empty flow boundaries.
use crate::incremental;
use crate::model::{Diagnostic, File, Inventory, Relation, Symbol, VueDeclaration};
use serde::Serialize;
use std::io::{self, Write};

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

// Field order follows the v2 wire objects. Borrow all text and diagnostics:
// even the final frame can be written without building a second object tree.
#[derive(Serialize)]
#[serde(untagged)]
enum Frame<'a> {
    File {
        id: &'a str,
        language: &'a str,
        count: usize,
        vue_metadata: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        skipped: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        dialect: Option<std::borrow::Cow<'static, str>>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        reread: bool,
    },
    Unclassified {
        id: &'a str,
        unclassified: bool,
        count: usize,
    },
    FlowEnd {
        record_type: &'static str,
        flow_file: usize,
    },
    Resolution {
        record_type: &'static str,
        path: &'a str,
        resolution_data: Option<&'a incremental::Resolution>,
    },
    Done {
        record_type: &'static str,
        failures: &'a [Diagnostic],
        warnings: &'a [Diagnostic],
        resolution_stats: Option<&'a incremental::Summary>,
    },
}

pub(crate) fn row(out: &mut impl Write, value: impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &value)?;
    out.write_all(b"\n")
}

pub(crate) fn declarations(inv: &Inventory, out: &mut impl Write) -> io::Result<()> {
    for f in &inv.files {
        if f.language.is_empty() {
            row(
                out,
                Frame::Unclassified {
                    id: &f.id,
                    unclassified: true,
                    count: 0,
                },
            )?;
            continue;
        }
        row(
            out,
            Frame::File {
                id: &f.id,
                language: &f.language,
                count: f.symbols.len(),
                vue_metadata: true,
                skipped: f.skip,
                dialect: f.recorded_dialect(),
                reread: f.reread,
            },
        )?;
        declaration_rows(out, f)?;
    }
    out.flush()
}

pub(crate) fn declaration_rows(out: &mut impl Write, f: &File) -> io::Result<()> {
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

// The linker's callbacks cannot return an IO error. Latch the first
// failure, suppress every later row, and never emit a successful trailer
// after a failed write.
pub(crate) struct Records<W> {
    out: W,
    status: io::Result<()>,
    compact: bool,
}

impl<W: Write> Records<W> {
    pub(crate) fn new(out: W, compact: bool) -> Self {
        Self {
            out,
            status: Ok(()),
            compact,
        }
    }

    pub(crate) fn send(&mut self, value: impl Serialize) {
        if self.status.is_ok() {
            self.status = row(&mut self.out, value);
        }
    }

    pub(crate) fn relation(&mut self, mut r: Relation) {
        if self.status.is_err() {
            return;
        }
        if r.record_type == "flow_end" {
            self.send(Frame::FlowEnd {
                record_type: "flow_end",
                flow_file: r.flow_file,
            });
            return;
        }
        r.record_type = if r.flow_file > 0 { "flow" } else { "relation" };
        if self.compact && can_stream(&r) {
            self.status = payload(&mut self.out, &r).and_then(|_| self.out.write_all(b"\n"));
        } else {
            self.send(r);
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.status.is_err()
    }

    pub(crate) fn finish(
        mut self,
        inv: &Inventory,
        frames: Vec<(String, incremental::FactFrame)>,
        resolution_stats: Option<&incremental::Summary>,
    ) -> io::Result<()> {
        self.status?;
        for (path, frame) in frames {
            let data = frame.bytes()?;
            self.out
                .write_all(b"{\"record_type\":\"facts\",\"path\":")?;
            serde_json::to_writer(&mut self.out, &path)?;
            self.out.write_all(b",\"facts\":")?;
            self.out.write_all(&data)?;
            self.out.write_all(b"}\n")?;
        }
        if resolution_stats.is_some() {
            // Give local extraction data first claim on the host budget.
            // A validated hit keeps its host copy. Explicit null removes
            // any stale fragment when we cannot publish a replacement.
            for file in &inv.files {
                let data = file
                    .resolution
                    .as_deref()
                    .filter(|state| !file.skip && !state.overflowed());
                if data.is_some() && incremental::reused(file) {
                    continue;
                }
                row(
                    &mut self.out,
                    Frame::Resolution {
                        record_type: "resolution",
                        path: &file.path,
                        resolution_data: data,
                    },
                )?;
            }
        }
        row(
            &mut self.out,
            Frame::Done {
                record_type: "done",
                failures: &inv.failures,
                warnings: &inv.warnings,
                resolution_stats,
            },
        )?;
        self.out.flush()
    }
}

// Decide on fallback before publishing the first byte. The compact envelope
// has no provenance slot. Do not drop an explicit value or a text delimiter.
fn can_stream(r: &Relation) -> bool {
    fn safe(text: &str) -> bool {
        !text.as_bytes().iter().any(|&b| b == 0 || b == b'\n')
    }
    r.warning_codes.is_empty()
        && r.evidence_dropped == 0
        && r.evidence.len() <= 1
        && r.provenance.is_empty()
        && safe(&r.from_id)
        && safe(&r.to_id)
        && safe(&r.kind)
        && safe(&r.reason)
        && safe(&r.relation_scope)
        && safe(&r.resolution)
        && safe(&r.target_kind)
        && r.evidence
            .iter()
            .all(|e| safe(&e.kind) && safe(&e.file_path) && safe(&e.detail))
}

// The host reads these fields in order. NUL introduces each field,
// LF terminates the frame. Direct output goes straight into the request's
// bounded BufWriter, with no scratch allocation proportional to a field.
fn payload(out: &mut impl Write, r: &Relation) -> io::Result<()> {
    write!(
        out,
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
            out,
            "\0{}\0{}\0{}\0{}\0{}",
            e.kind, e.file_path, e.start_line, e.end_line, e.detail
        )?;
    }
    Ok(())
}
