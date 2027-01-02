//! Three-token shingles, 64 deterministic MinHash projections, then 16 LSH
//! bands. Processing keys in unsigned order matters when the pair budget hits.
use crate::{edges::resolver::masked, model::*};
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::LazyLock;
const FNV: u64 = 14695981039346656037;
fn hash(h: u64, b: u8) -> u64 {
    (h ^ b as u64).wrapping_mul(1099511628211)
}
static COEFFICIENTS: LazyLock<[(u64, u64); 64]> = LazyLock::new(|| {
    let mut state = 0x9e3779b97f4a7c15u64;
    let mut next = || {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let z = (state ^ (state >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    };
    std::array::from_fn(|_| (next() | 1, next()))
});
fn signature(block: &str) -> Option<[u64; 64]> {
    static TOKEN: LazyLock<crate::next::pattern::Regex> = LazyLock::new(|| {
        crate::next::pattern::Regex::new(r"[A-Za-z_][A-Za-z0-9_]*|[^ \t\r\n\x0cA-Za-z0-9_]")
    });
    let text = masked(block).to_lowercase();
    let mut shingles = HashSet::new();
    let mut last = [FNV; 2];
    for (i, t) in TOKEN.find_iter(&text).enumerate() {
        let add = |h| t.as_str().bytes().chain([0]).fold(h, hash);
        if i >= 2 {
            shingles.insert(add(last[0]));
        }
        last = [add(last[1]), add(FNV)];
    }
    if shingles.len() < 8 {
        return None;
    }
    let mut out = [u64::MAX; 64];
    for shingle in shingles {
        for (v, &(a, b)) in out.iter_mut().zip(COEFFICIENTS.iter()) {
            *v = (*v).min(a.wrapping_mul(shingle).wrapping_add(b));
        }
    }
    Some(out)
}
// A growing flat Vec can copy the entire table of 512-byte rows while
// source and symbol data are still live. Grow by 64 KiB at a time, keeping
// each band scan sequential and random access by ordinal constant-time.
const PAGE: usize = 128;
#[derive(Default)]
struct Signatures(Vec<Vec<[u64; 64]>>);
impl Signatures {
    fn push(&mut self, sig: [u64; 64]) {
        if let Some(page) = self.0.last_mut().filter(|page| page.len() < PAGE) {
            page.push(sig);
        } else {
            let mut page = Vec::with_capacity(PAGE);
            page.push(sig);
            self.0.push(page);
        }
    }

    fn get(&self, i: usize) -> &[u64; 64] {
        &self.0[i / PAGE][i % PAGE]
    }
}

pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let files = inv
        .files
        .iter()
        .filter(|f| !f.symbols.is_empty())
        .map(|f| (f, Cow::Borrowed(f.content.as_slice())))
        .collect();
    resolve_files(files, inv.workers, emit);
}

// The uncached standalone route still needs file metadata and symbol IDs
// for history, external endpoints and the summary. Only take the source.
pub(crate) fn resolve_consuming_sources(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
    let files = inv
        .files
        .iter_mut()
        .filter_map(|f| {
            let content = std::mem::take(&mut f.content);
            (!f.symbols.is_empty()).then_some((&*f, Cow::Owned(content)))
        })
        .collect();
    resolve_files(files, inv.workers, emit);
}

fn resolve_files<'a>(
    mut files: Vec<(&'a File, Cow<'a, [u8]>)>,
    workers: usize,
    emit: &mut dyn FnMut(Relation),
) {
    files.sort_unstable_by_key(|(f, _)| &f.path);
    let mut ids = Vec::new();
    let mut signatures = Signatures::default();
    // Drain one rendezvous per lane in stable path order. Each lane
    // releases the source before it waits for the collector.
    let workers = workers.min(8).min(files.len());
    if workers > 1 && files.len() >= 64 && files.iter().all(|(f, _)| f.resolution.is_none()) {
        let count = files.len();
        let mut stripes: Vec<_> = (0..workers)
            .map(|_| Vec::with_capacity(count.div_ceil(workers)))
            .collect();
        for (i, file) in files.into_iter().enumerate() {
            stripes[i % workers].push(file);
        }
        std::thread::scope(|scope| {
            let mut lanes = Vec::new();
            for stripe in stripes {
                let (send, recv) = std::sync::mpsc::sync_channel(0);
                lanes.push(recv);
                scope.spawn(move || {
                    for (f, content) in stripe {
                        let mut rows = Vec::new();
                        sketch(&content, &f.symbols, |s, sig| {
                            rows.push((s.id.as_str(), sig))
                        });
                        drop(content);
                        if send.send(rows).is_err() {
                            break;
                        }
                    }
                });
            }
            for i in 0..count {
                // A disconnected lane means its worker panicked. Drop the
                // receivers and let the scope propagate the original panic.
                let Ok(rows) = lanes[i % workers].recv() else {
                    return;
                };
                for (id, sig) in rows {
                    ids.push(Cow::Borrowed(id));
                    signatures.push(sig);
                }
            }
        });
        return emit_pairs(&ids, &signatures, emit);
    }
    for (f, content) in files {
        if let Some(state) = f.resolution.as_ref().filter(|s| !s.overflowed()) {
            // Restored sketches have already passed length validation. On
            // disk keep only IDs alive after consuming a file's signatures.
            if let Ok(entries) = state.sketches.read() {
                match entries {
                    Cow::Borrowed(items) => {
                        for (id, sig) in items {
                            if let Ok(row) = sig.as_slice().try_into() {
                                ids.push(Cow::Borrowed(id.as_str()));
                                signatures.push(row);
                            }
                        }
                    }
                    Cow::Owned(items) => {
                        for (id, sig) in items {
                            if let Ok(row) = sig.as_slice().try_into() {
                                ids.push(Cow::Owned(id));
                                signatures.push(row);
                            }
                        }
                    }
                }
                continue;
            }
        }
        sketch(&content, &f.symbols, |s, sig| {
            ids.push(Cow::Borrowed(s.id.as_str()));
            signatures.push(sig);
        });
    }
    emit_pairs(&ids, &signatures, emit);
}

pub(crate) fn capture_sketches(f: &File, state: &mut crate::incremental::Resolution) -> usize {
    let mut reserved = 0;
    sketch(&f.content, &f.symbols, |s, sig| {
        let size = s.id.len() + size_of_val(&sig) + 2 * size_of::<(String, Vec<u64>)>();
        if state.reserve(size) {
            reserved += size;
            state.sketches.items.push((s.id.clone(), sig.to_vec()));
        }
    });
    reserved
}

// A provider request can give up ownership after the other resolvers finish.
// Move just the eligible IDs into the sketch table and drop each file as we go.
pub(crate) fn resolve_owned(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut files = std::mem::take(&mut inv.files);
    files.retain(|f| !f.symbols.is_empty());
    files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    // Sketch independently, then assign ordinals in path and symbol order.
    // Pair selection and its global budget must not depend on the schedule.
    let mut ids = Vec::new();
    let mut signatures = Signatures::default();
    if files.is_empty() {
        return;
    }
    crate::map_files(
        inv.workers.min(files.len()),
        |send| files.into_iter().for_each(send),
        |f| {
            let mut out = Vec::new();
            sketch(&f.content, std::mem::take(&mut f.symbols), |s, sig| {
                out.push((s.id, sig))
            });
            out
        },
        |mut f, sketches| {
            // Only a worker panic marks a file with symbols as skipped here.
            if f.skip {
                inv.failures.append(&mut f.failures);
            }
            for (id, sig) in sketches {
                ids.push(id);
                signatures.push(sig);
            }
        },
    );
    emit_pairs(&ids, &signatures, emit);
}

fn sketch<S: std::borrow::Borrow<Symbol>>(
    content: &[u8],
    symbols: impl IntoIterator<Item = S>,
    mut add: impl FnMut(S, [u64; 64]),
) {
    let lines: Vec<_> = content
        .split(|&b| b == b'\n')
        .map(|l| l.len() + 1)
        .scan(0usize, |pos, n| {
            let i = *pos;
            *pos += n;
            Some(i)
        })
        .collect();
    for symbol in symbols {
        let s = symbol.borrow();
        if !matches!(s.kind.as_str(), "function" | "method") {
            continue;
        }
        let Some(&start) = lines.get(s.relation_start().wrapping_sub(1)) else {
            continue;
        };
        let end = lines.get(s.end_line).map_or(content.len(), |i| i - 1);
        let Some(block) = content.get(start..end) else {
            continue;
        };
        if let Some(sig) = signature(&String::from_utf8_lossy(block)) {
            add(symbol, sig);
        }
    }
}

fn candidates<T: Ord + std::hash::Hash>(
    count: usize,
    signatures: &Signatures,
    pack: impl Fn(usize, usize) -> T,
) -> Vec<T> {
    let mut pairs = HashSet::new();
    let mut buckets = Vec::with_capacity(count);
    'bands: for start in (0..64).step_by(4) {
        buckets.clear();
        for (i, sig) in signatures.0.iter().flatten().enumerate() {
            let key = sig[start..start + 4]
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .fold(FNV, hash);
            buckets.push((key, i));
        }
        buckets.sort_unstable();
        for group in buckets.chunk_by(|a, b| a.0 == b.0) {
            if group.len() > 64 {
                continue;
            }
            for (i, &(_, a)) in group.iter().enumerate() {
                for &(_, b) in &group[i + 1..] {
                    pairs.insert(pack(a, b));
                }
            }
            if pairs.len() >= 2_000_000 {
                break 'bands;
            }
        }
    }
    drop(buckets);
    let mut pairs: Vec<_> = pairs.into_iter().collect();
    pairs.sort_unstable();
    pairs
}

fn emit_pairs(ids: &[impl AsRef<str>], signatures: &Signatures, emit: &mut dyn FnMut(Relation)) {
    let mut score_pair = |a: usize, b: usize| {
        let equal = signatures
            .get(a)
            .iter()
            .zip(signatures.get(b))
            .filter(|(x, y)| x == y)
            .count();
        let score = equal as f64 / 64.;
        if score < 0.82 {
            return;
        }
        emit(Relation {
            from_id: ids[a].as_ref().min(ids[b].as_ref()).to_owned(),
            to_id: ids[a].as_ref().max(ids[b].as_ref()).to_owned(),
            kind: "SIMILAR_TO".into(),
            confidence: (score * 100.).round() / 100.,
            reason: "near-duplicate symbol body (MinHash estimate)".into(),
            relation_scope: "workspace".into(),
            resolution: "pattern".into(),
            target_kind: "symbol".into(),
            ..Default::default()
        });
    };
    // Sort packed ordinals in exactly the original (a, b) order. The wide
    // path preserves correctness if the ordinal space exceeds 32 bits.
    if u32::try_from(ids.len()).is_ok() {
        for key in candidates(ids.len(), signatures, |a, b| ((a as u64) << 32) | b as u64) {
            score_pair((key >> 32) as usize, key as u32 as usize);
        }
    } else {
        for (a, b) in candidates(ids.len(), signatures, |a, b| (a, b)) {
            score_pair(a, b);
        }
    }
}

#[test]
fn similarity_releases_sources_in_stable_page_order() {
    // Reverse the paths and put one endpoint across a signature page.
    // More than 64 copies of the filler body must not form a candidate.
    let mut inv = Inventory {
        workers: 3,
        files: (0..129)
            .rev()
            .map(|i| {
                let content = match i {
                    0 | 126 => "alpha beta gamma delta epsilon zeta eta theta iota kappa",
                    2 | 128 => "red blue green gold white orange pink brown black yellow",
                    _ => "a b c d e f g h i j k",
                };
                File {
                    path: format!("{i:03}"),
                    content: content.as_bytes().to_vec(),
                    symbols: vec![Symbol {
                        id: format!("id{i:03}"),
                        kind: "function".into(),
                        start_line: 1,
                        end_line: 1,
                        ..Default::default()
                    }],
                    ..Default::default()
                }
            })
            .collect(),
        ..Default::default()
    };
    inv.files.push(File {
        content: b"no symbols".to_vec(),
        ..Default::default()
    });
    let mut pairs = Vec::new();
    resolve_consuming_sources(&mut inv, &mut |r| {
        assert_eq!(r.confidence, 1.0);
        pairs.push((r.from_id, r.to_id));
    });
    assert_eq!(
        pairs,
        [
            ("id000".to_owned(), "id126".to_owned()),
            ("id002".to_owned(), "id128".to_owned())
        ]
    );
    assert!(inv.files.iter().all(|f| f.content.capacity() == 0));
    assert_eq!(inv.files[0].symbols[0].id, "id128");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shingles_are_case_insensitive_and_ignore_literals_and_comments() {
        assert_eq!(
            signature("return sum(a,b) + helper(c) + 'note';"),
            signature("return SUM(a,b) + helper(c) + 'X'; // noise")
        );
        assert!(signature("return x;").is_none());
    }
    #[test]
    fn orders_endpoints_and_skips_overfull_buckets() {
        let body = b"function a(v) { return combine(v, v) + helper(v); }";
        let mut inv = Inventory::default();
        for i in 0..65 {
            inv.files.push(File {
                path: format!("{i:02}"),
                content: body.to_vec(),
                symbols: vec![Symbol {
                    id: format!("s{}", 100 - i),
                    kind: "function".into(),
                    start_line: 1,
                    end_line: 1,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        let mut rows = vec![];
        resolve(&inv, &mut |r| rows.push(r));
        assert!(rows.is_empty());
        inv.files.truncate(2);
        resolve(&inv, &mut |r| rows.push(r));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].from_id < rows[0].to_id);
        assert_eq!(rows[0].confidence, 1.);

        // Owned input must emit the same pairs in the same order, including
        // with unsorted, empty and ineligible files in the stream.
        inv.files.push(File {
            path: "middle".into(),
            content: body.to_vec(),
            symbols: vec![
                Symbol {
                    id: "another".into(),
                    kind: "method".into(),
                    start_line: 1,
                    end_line: 1,
                    ..Default::default()
                },
                Symbol::default(),
            ],
            ..Default::default()
        });
        inv.files.push(File::default());
        inv.files.reverse();
        rows.clear();
        resolve(&inv, &mut |r| rows.push(r));
        let mut owned = Vec::new();
        inv.workers = 4;
        resolve_owned(&mut inv, &mut |r| owned.push(r));
        assert_eq!(rows.len(), 3);
        assert_eq!(
            serde_json::to_vec(&rows).unwrap(),
            serde_json::to_vec(&owned).unwrap()
        );
    }
}
