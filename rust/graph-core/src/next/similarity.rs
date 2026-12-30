//! Three-token shingles, 64 deterministic MinHash projections, then 16 LSH
//! bands. Processing keys in unsigned order matters when the pair budget hits.
use crate::{edges::resolver::masked, model::*};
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
pub(crate) fn resolve(inv: &Inventory, emit: &mut dyn FnMut(Relation)) {
    let mut files: Vec<_> = inv.files.iter().filter(|f| !f.symbols.is_empty()).collect();
    files.sort_unstable_by_key(|f| &f.path);
    let mut ids = Vec::new();
    let mut signatures = Vec::new();
    // The standalone snapshot still needs the inventory for history. Borrow
    // fresh bodies and drain one rendezvous per lane in stable path order.
    // This bounds temporary output by one file per worker, even with skew.
    let workers = inv.workers.min(8).min(files.len());
    if workers > 1 && files.len() >= 64 && files.iter().all(|f| f.resolution.is_none()) {
        std::thread::scope(|scope| {
            let mut lanes = Vec::new();
            for lane in 0..workers {
                let (send, recv) = std::sync::mpsc::sync_channel(0);
                lanes.push(recv);
                let stripe = files.iter().skip(lane).step_by(workers);
                scope.spawn(move || {
                    for f in stripe {
                        let mut rows = Vec::new();
                        sketch(&f.content, &f.symbols, |s, sig| {
                            rows.push((s.id.as_str(), sig))
                        });
                        if send.send(rows).is_err() {
                            break;
                        }
                    }
                });
            }
            for i in 0..files.len() {
                for (id, sig) in lanes[i % workers].recv().expect("sketch worker stopped") {
                    ids.push(std::borrow::Cow::Borrowed(id));
                    signatures.push(sig);
                }
            }
        });
        return emit_pairs(&ids, &signatures, emit);
    }
    for f in files {
        if let Some(state) = f.resolution.as_ref().filter(|s| !s.overflowed()) {
            // Restored sketches have already passed length validation. On
            // disk keep only IDs alive after consuming a file's signatures.
            if let Ok(entries) = state.sketches.read() {
                use std::borrow::Cow;
                match entries {
                    Cow::Borrowed(items) => {
                        for (id, sig) in items {
                            ids.push(Cow::Borrowed(id.as_str()));
                            signatures.push(<[u64; 64]>::try_from(sig.as_slice()).unwrap());
                        }
                    }
                    Cow::Owned(items) => {
                        for (id, sig) in items {
                            ids.push(Cow::Owned(id));
                            signatures.push(<[u64; 64]>::try_from(sig.as_slice()).unwrap());
                        }
                    }
                }
                continue;
            }
        }
        sketch(&f.content, &f.symbols, |s, sig| {
            ids.push(std::borrow::Cow::Borrowed(s.id.as_str()));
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
    let mut signatures = Vec::new();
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

fn emit_pairs(ids: &[impl AsRef<str>], signatures: &[[u64; 64]], emit: &mut dyn FnMut(Relation)) {
    let mut pairs = HashSet::new();
    let mut buckets = Vec::with_capacity(ids.len());
    'bands: for start in (0..64).step_by(4) {
        buckets.clear();
        for (i, sig) in signatures.iter().enumerate() {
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
                    pairs.insert((a, b));
                }
            }
            if pairs.len() >= 2_000_000 {
                break 'bands;
            }
        }
    }
    let mut pairs: Vec<_> = pairs.into_iter().collect();
    pairs.sort_unstable();
    for (a, b) in pairs {
        let equal = signatures[a]
            .iter()
            .zip(&signatures[b])
            .filter(|(x, y)| x == y)
            .count();
        let score = equal as f64 / 64.;
        if score < 0.82 {
            continue;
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
    }
}
