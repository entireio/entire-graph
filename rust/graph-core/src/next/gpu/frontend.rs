//! Bounded, double-buffered tokenization, delimiter parsing and declaration
//! discovery. Only a complete language-specific projection can skip CPU work.
mod c;
pub(in crate::next) mod go;
mod header;
#[cfg(test)]
mod kernel_tests;
mod script;

use crate::model::{File, Parsed};
use std::ffi::c_void;
use std::ptr::NonNull;

const MAX_FILE: usize = 128 << 10;
const BATCH: usize = 2 << 20;
const FILES: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub(in crate::next) struct Token {
    pub start: u32,
    pub end: u32,
    pub kind: u32,
    pub mate: u32,
    pub tag: u32,
}
impl Token {
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start as usize..self.end as usize]
    }
}

#[repr(C)]
struct Source {
    bytes: *const u8,
    length: u32,
    language: u32,
}
type Row = [u32; 4];

unsafe extern "C" {
    fn graph_parser_new() -> *mut c_void;
    fn graph_parser_free(ctx: *mut c_void);
    fn graph_parser_submit(ctx: *mut c_void, inputs: *const Source, n: u32, bytes: u32) -> bool;
    fn graph_parser_finish(
        ctx: *mut c_void,
        results: *mut *const Row,
        tokens: *mut *const Row,
    ) -> bool;
}

struct Batch<'a> {
    ctx: NonNull<c_void>,
    submitted: &'a [Job],
}
impl Drop for Batch<'_> {
    fn drop(&mut self) {
        // SAFETY: uniquely owned. The destructor drains any pending command.
        unsafe { graph_parser_free(self.ctx.as_ptr()) }
    }
}
impl<'a> Batch<'a> {
    fn new() -> Option<Self> {
        // SAFETY: returns a new opaque owner or null.
        NonNull::new(unsafe { graph_parser_new() }).map(|ctx| Self {
            ctx,
            submitted: &[],
        })
    }
    fn submit(&mut self, files: &[File], jobs: &'a [Job], flags: u32) -> bool {
        if !self.submitted.is_empty()
            || jobs.len() > FILES
            || jobs.is_empty()
            || jobs
                .iter()
                .any(|j| j.len > MAX_FILE || files[j.i].content.len() != j.len)
        {
            return false;
        }
        let inputs: Vec<_> = jobs
            .iter()
            .map(|&Job { i, lang, .. }| {
                let bytes = &files[i].content;
                Source {
                    bytes: bytes.as_ptr(),
                    length: bytes.len() as u32,
                    language: lang | flags,
                }
            })
            .collect();
        let bytes = inputs.iter().map(|s| s.length).sum();
        // SAFETY: the encoder copies these slices before returning. Each
        // batch has at most FILES elements and BATCH total bytes.
        let sent = unsafe {
            graph_parser_submit(
                self.ctx.as_ptr(),
                inputs.as_ptr(),
                inputs.len() as u32,
                bytes,
            )
        };
        if sent {
            self.submitted = jobs;
        }
        sent
    }
    fn read(&mut self, mut visit: impl FnMut(Job, u32, &[Row])) -> bool {
        let jobs = std::mem::take(&mut self.submitted);
        if jobs.is_empty() {
            return true;
        }
        let (mut results, mut tokens) = (std::ptr::null(), std::ptr::null());
        // SAFETY: finish synchronizes the command and lends both arenas
        // until this owner is resubmitted or dropped. Expose only completed,
        // initialized token ranges. Declined files leave holes in the arena.
        if !unsafe { graph_parser_finish(self.ctx.as_ptr(), &mut results, &mut tokens) }
            || results.is_null()
            || tokens.is_null()
        {
            return false;
        }
        let mut offset = 0;
        for (k, &job) in jobs.iter().enumerate() {
            // SAFETY: one header is initialized for each submitted input.
            let [status, n, tags, _] = unsafe { *results.add(k) };
            if status == 0 && n as usize <= job.len && tags <= n {
                // SAFETY: lengths are identical to those in submit(). Each
                // file has one reserved slot per byte, with n live entries.
                let rows = unsafe { std::slice::from_raw_parts(tokens.add(offset), n as usize) };
                visit(job, tags, rows);
            }
            offset += job.len;
        }
        true
    }
}

#[derive(Clone, Copy)]
struct Job {
    i: usize,
    lang: u32,
    len: usize,
}

fn job(i: usize, file: &File) -> Option<Job> {
    let len = file.content.len();
    if file.cached || file.skip || len == 0 || len > MAX_FILE || !file.failures.is_empty() {
        return None;
    }
    let lang = match file.language.as_str() {
        "C" => 1,
        "C++" => 2,
        "Go" => 3,
        "JavaScript" => 4,
        "TypeScript" => 5,
        _ => return None,
    };
    Some(Job { i, lang, len })
}

fn decode(source: &str, rows: &[Row], expected: u32, out: &mut Vec<Token>) -> bool {
    out.clear();
    let mut last = 0;
    let mut tagged = 0;
    for (i, &[start, end, bits, mate]) in rows.iter().enumerate() {
        let kind = bits & 255;
        let tag = bits >> 8;
        if start < last
            || start >= end
            || !source.is_char_boundary(start as usize)
            || !source.is_char_boundary(end as usize)
            || !(1..=7).contains(&kind)
            || tag > 6
            || (mate != u32::MAX
                && (kind != 4
                    || mate == i as u32
                    || rows.get(mate as usize).map(|p| p[3]) != Some(i as u32)))
        {
            return false;
        }
        last = end;
        tagged += u32::from(tag != 0);
        out.push(Token {
            start,
            end,
            kind,
            mate,
            tag,
        });
    }
    tagged == expected
}

#[derive(Default)]
struct Stats {
    submitted: usize,
    parsed: usize,
    tokens: usize,
    tagged: usize,
    accepted: usize,
    entities: usize,
    bytes: usize,
}

pub(in crate::next) fn prepare(
    files: &mut [File],
    full: bool,
    mut publish: impl FnMut(usize, &mut File, Parsed),
) {
    if !super::enabled() || std::env::var_os("ENTIRE_GRAPH_NO_GPU_PARSER").is_some() {
        return;
    }
    let mut jobs: Vec<_> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| job(i, f).filter(|_| crate::next::selected(&f.language)))
        .collect();
    if !super::select(jobs.iter().map(|j| j.len).sum(), 4 << 20) {
        return;
    }
    // Group comparable inputs to limit idle lanes in the per-file lexer.
    jobs.sort_unstable_by_key(|j| (j.lang, j.len));
    let (Some(a), Some(b)) = (Batch::new(), Batch::new()) else {
        return;
    };
    let mut buffers = [a, b];
    let mut stats: [Stats; 5] = Default::default();
    let mut tokens = Vec::new();
    let t = std::time::Instant::now();
    let mut pos = 0;
    let mut slot = 0;
    let mut failed = false;
    while pos < jobs.len() || !buffers[slot ^ 1].submitted.is_empty() {
        let start = pos;
        let mut bytes = 0;
        while pos < jobs.len() && pos - start < FILES && bytes + jobs[pos].len <= BATCH {
            bytes += jobs[pos].len;
            pos += 1;
        }
        let batch = &jobs[start..pos];
        if !batch.is_empty() && !buffers[slot].submit(files, batch, 8 | (u32::from(full) << 4)) {
            failed = true;
            break;
        }
        for j in batch {
            stats[j.lang as usize - 1].submitted += 1;
        }
        slot ^= 1;
        if !buffers[slot].read(|j, count, rows| {
            let f = &mut files[j.i];
            let Ok(source) = std::str::from_utf8(&f.content) else {
                return;
            };
            if !decode(source, rows, count, &mut tokens) {
                return;
            }
            let s = &mut stats[j.lang as usize - 1];
            s.parsed += 1;
            s.tokens += rows.len();
            s.tagged += count as usize;
            crate::process_guarded(f, |f| {
                let mut go_facts = None;
                let parsed = match j.lang {
                    1 | 2 if full => header::parse(f, &tokens),
                    1 | 2 => c::parse(f, &tokens, false).map(|entities| Parsed {
                        entities,
                        ..Default::default()
                    }),
                    3 => go::parse(f, &tokens, full).map(|(parsed, facts)| {
                        go_facts = Some(facts);
                        parsed
                    }),
                    _ => script::parse(f, &tokens, full),
                };
                if let Some(parsed) = parsed {
                    s.entities += parsed.entities.len();
                    s.accepted += 1;
                    s.bytes += j.len;
                    publish(j.i, f, parsed);
                    if let Some(facts) = go_facts {
                        go::finish(f, full, facts);
                    }
                }
            });
        }) {
            failed = true;
            break;
        }
    }
    if std::env::var_os("ENTIRE_GRAPH_GPU_TRACE").is_some() {
        eprintln!("graph-stage frontend {:.6}", t.elapsed().as_secs_f64());
        for (lang, s) in stats
            .iter()
            .enumerate()
            .filter(|(_, s)| s.submitted != 0 || failed)
        {
            eprintln!(
                "graph-frontend lang={} submitted={} structural={} tokens={} candidates={} \
                 accepted={} entities={} accepted_bytes={} failed={failed}",
                lang + 1,
                s.submitted,
                s.parsed,
                s.tokens,
                s.tagged,
                s.accepted,
                s.entities,
                s.bytes
            );
        }
    }
}

#[cfg(test)]
fn test_tokens(file: &File) -> Option<Vec<Token>> {
    let files = std::slice::from_ref(file);
    let jobs = [job(0, file)?];
    let mut batch = Batch::new()?;
    assert!(batch.submit(files, &jobs, 0));
    let mut value = None;
    assert!(batch.read(|_, count, rows| {
        let mut tokens = Vec::new();
        assert!(decode(
            std::str::from_utf8(&file.content).unwrap(),
            rows,
            count,
            &mut tokens
        ));
        value = Some(tokens);
    }));
    value
}
