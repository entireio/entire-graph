//! Batched signature word lookup and declaration selection. The name table
//! retains workspace order within each spelling, including duplicate rows.
//! All ordinals are request-local. An absent plan or fragment means CPU.
use crate::model::{File, Symbol};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const MAX_ROWS: usize = 1 << 20;
const MAX_DICTIONARY: usize = 32 << 20;
const MAX_INPUT: usize = 16 << 20;
const MAX_HITS: usize = 1 << 24;
const CHUNK: usize = 1 << 18;
const INDEX: u32 = (1 << 28) - 1;
const SKIP: u32 = u32::MAX;

unsafe extern "C" {
    fn graph_bind_signatures(
        text: *const u8,
        bytes: u32,
        slots: *const [u32; 4],
        capacity: u32,
        types: *const [u32; 2],
        ntypes: u32,
        queries: *const [u32; 4],
        count: u32,
        answers: *mut [u32; 8],
    ) -> bool;
}

#[derive(Default)]
struct Scope<'a> {
    paths: HashMap<&'a str, u32>,
    directories: HashMap<&'a str, u32>,
    languages: HashMap<&'a str, u32>,
}

impl<'a> Scope<'a> {
    fn location(&mut self, path: &'a str, lang: &'a str) -> Option<[u32; 2]> {
        fn id<'a>(map: &mut HashMap<&'a str, u32>, key: &'a str) -> u32 {
            let next = map.len() as u32;
            *map.entry(key).or_insert(next)
        }
        let file = id(&mut self.paths, path);
        let language = id(&mut self.languages, lang);
        let dir = id(
            &mut self.directories,
            path.rsplit_once('/').map_or("", |v| v.0),
        );
        (language < 256 && file < 1 << 24).then_some([file | (language << 24), dir])
    }
}

fn hash(word: &str) -> usize {
    word.bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) as usize
}

// Instrument the point of consumption separately from submitted rows.
// In particular, TS scope facts can supersede a prepared lexical answer.
#[derive(Default)]
struct Trace {
    scans: AtomicUsize,
    bound: AtomicUsize,
    ambiguous: AtomicUsize,
}

impl Drop for Trace {
    fn drop(&mut self) {
        eprintln!(
            "graph-bind consumed_scans={} bound={} ambiguous={}",
            self.scans.load(Relaxed),
            self.bound.load(Relaxed),
            self.ambiguous.load(Relaxed)
        );
    }
}

pub(crate) struct Signatures<'a> {
    targets: Vec<&'a Symbol>,
    rows: Vec<Vec<[u32; 3]>>,
    answers: Vec<u32>,
    trace: Option<Trace>,
}

pub(crate) struct Hits<'p, 'a> {
    targets: &'p [&'a Symbol],
    ids: &'p [u32],
    trace: Option<&'p Trace>,
}

impl<'a> Hits<'_, 'a> {
    pub(crate) fn names(&self) -> impl Iterator<Item = &'a str> + '_ {
        if let Some(trace) = self.trace {
            trace.scans.fetch_add(1, Relaxed);
        }
        self.ids
            .iter()
            .map(|&i| self.targets[(i & INDEX) as usize - 1].name.as_str())
    }

    // Outer None defers mixed-language or unusually frequent words. Inner
    // None is a final ambiguity, which must not fall through to a weaker tier.
    pub(crate) fn choice(&self, name: &str) -> Option<Option<(&'a Symbol, &'static str)>> {
        for &id in self.ids {
            let target = self.targets[(id & INDEX) as usize - 1];
            if target.name == name {
                let rank = id >> 28;
                if let Some(trace) = self.trace {
                    if rank == 4 {
                        trace.ambiguous.fetch_add(1, Relaxed);
                    } else if rank != 0 {
                        trace.bound.fetch_add(1, Relaxed);
                    }
                }
                return match rank {
                    1 => Some(Some((target, "exact"))),
                    2 => Some(Some((target, "name_only"))),
                    3 => Some(Some((target, "package"))),
                    4 => Some(None),
                    _ => None,
                };
            }
        }
        None
    }
}

impl<'a> Signatures<'a> {
    pub(crate) fn hits(&self, file: usize, symbol: usize, part: usize) -> Option<Hits<'_, 'a>> {
        let range = *self.rows.get(file)?.get(symbol)?.get(part)?;
        if range == SKIP {
            return None;
        }
        let start = (range >> 4) as usize;
        let len = (range & 15) as usize;
        Some(Hits {
            targets: &self.targets,
            ids: &self.answers[start..start + len],
            trace: self.trace.as_ref(),
        })
    }

    pub(crate) fn new(
        files: &[&'a File],
        all: &HashMap<&'a str, Vec<&'a Symbol>>,
        eligible: impl Fn(&File) -> bool,
        is_type: fn(&Symbol) -> bool,
        parts: fn(&Symbol) -> (&str, &str),
    ) -> Option<Self> {
        Self::build(files, all, eligible, is_type, parts, 32768)
    }

    fn build(
        files: &[&'a File],
        all: &HashMap<&'a str, Vec<&'a Symbol>>,
        eligible: impl Fn(&File) -> bool,
        is_type: fn(&Symbol) -> bool,
        parts: fn(&Symbol) -> (&str, &str),
        threshold: usize,
    ) -> Option<Self> {
        if files.len() > MAX_ROWS || !super::enabled() {
            return None;
        }
        let include: Vec<_> = files.iter().map(|f| eligible(f)).collect();
        let symbols = files
            .iter()
            .zip(&include)
            .filter(|(_, ok)| **ok)
            .map(|(f, _)| f.symbols.len())
            .sum::<usize>();
        if symbols > MAX_ROWS * 8 || !super::select(symbols * 3, threshold) {
            return None;
        }
        let mut scope = Scope::default();
        let mut text = Vec::new();
        let mut types = Vec::new();
        let mut targets = Vec::new();
        let mut buckets = Vec::new();
        for (&name, choices) in all {
            if name.is_empty() || name.len() > 512 || !name.is_ascii() {
                continue;
            }
            let start = types.len();
            for &s in choices {
                if !is_type(s) {
                    continue;
                }
                if types.len() == MAX_ROWS || s.name != name {
                    return None;
                }
                types.push(scope.location(&s.file_path, &s.language)?);
                targets.push(s);
            }
            if types.len() == start {
                continue;
            }
            if text.len() + name.len() > MAX_DICTIONARY {
                return None;
            }
            buckets.push([
                text.len() as u32,
                name.len() as u32,
                start as u32,
                (types.len() - start) as u32,
            ]);
            text.extend_from_slice(name.as_bytes());
        }
        if buckets.is_empty() {
            return None;
        }
        let mut slots = vec![[0u32; 4]; (buckets.len() * 2).next_power_of_two()];
        for bucket in buckets {
            let h = hash(&targets[bucket[2] as usize].name);
            let slot = (0..64)
                .map(|probe| (h + probe) & (slots.len() - 1))
                .find(|&i| slots[i][3] == 0)?;
            slots[slot] = bucket;
        }
        let dictionary = text.len();
        let mut queries = Vec::new();
        let mut rows = Vec::with_capacity(files.len());
        let mut ranges = Vec::new();
        let mut answers = Vec::new();
        let mut accepted = 0;
        for (f, included) in files.iter().zip(include) {
            if !included {
                rows.push(Vec::new());
                continue;
            }
            let mut mapping = vec![[SKIP; 3]; f.symbols.len()];
            let ts = f.language == "TypeScript";
            let [file, dir] = scope.location(&f.path, &f.language)?;
            for (s, parts_out) in f.symbols.iter().zip(&mut mapping) {
                if !matches!(s.kind.as_str(), "function" | "method")
                    || s.signature.is_empty()
                    || s.language != f.language
                    || s.file_path != f.path
                {
                    continue;
                }
                // TS visits parsed sites and uses our answers only when the
                // spelling occurs in the signature. Never invent TS uses.
                let (params, ret) = if ts { ("", "") } else { parts(s) };
                for (slot, raw) in parts_out
                    .iter_mut()
                    .zip([s.signature.as_str(), params, ret])
                {
                    if raw.is_empty() || raw.len() > 512 || !raw.is_ascii() {
                        continue;
                    }
                    if queries.len() == CHUNK || text.len() + raw.len() > dictionary + MAX_INPUT {
                        accepted += dispatch(
                            &text,
                            &slots,
                            &types,
                            &queries,
                            &targets,
                            &mut ranges,
                            &mut answers,
                        )?;
                        queries.clear();
                        text.truncate(dictionary);
                    }
                    *slot = (ranges.len() + queries.len()) as u32;
                    queries.push([
                        text.len() as u32,
                        raw.len() as u32,
                        file,
                        dir | ((ts as u32) << 31),
                    ]);
                    text.extend_from_slice(raw.as_bytes());
                }
            }
            rows.push(mapping);
        }
        if !super::select(ranges.len() + queries.len(), threshold) {
            return None;
        }
        if !queries.is_empty() {
            accepted += dispatch(
                &text,
                &slots,
                &types,
                &queries,
                &targets,
                &mut ranges,
                &mut answers,
            )?;
        }
        for index in rows.iter_mut().flatten().flatten() {
            if *index != SKIP {
                *index = ranges[*index as usize];
            }
        }
        super::record_resolve(accepted);
        let trace = std::env::var_os("ENTIRE_GRAPH_GPU_TRACE").map(|_| Trace::default());
        if trace.is_some() {
            eprintln!(
                "graph-bind signature_parts={} accepted={accepted} candidates={} declarations={}",
                ranges.len(),
                answers.len(),
                types.len()
            );
        }
        Some(Self {
            targets,
            rows,
            answers,
            trace,
        })
    }
}

// Input chunks share the same declaration table and ordinal space. A failed
// command or malformed answer discards the entire unpublished plan.
fn dispatch(
    text: &[u8],
    slots: &[[u32; 4]],
    types: &[[u32; 2]],
    queries: &[[u32; 4]],
    targets: &[&Symbol],
    ranges: &mut Vec<u32>,
    answers: &mut Vec<u32>,
) -> Option<usize> {
    let mut output = vec![[0u32; 8]; queries.len()];
    // SAFETY: each input is a bounded, contiguous slice copied before
    // return. The kernel writes one fixed-size row for each query.
    if !unsafe {
        graph_bind_signatures(
            text.as_ptr(),
            text.len() as u32,
            slots.as_ptr(),
            slots.len() as u32,
            types.as_ptr(),
            types.len() as u32,
            queries.as_ptr(),
            queries.len() as u32,
            output.as_mut_ptr(),
        )
    } {
        return None;
    }
    let mut accepted = 0;
    for row in &mut output {
        if row[0] == SKIP {
            ranges.push(SKIP);
            continue;
        }
        let len = row.iter().position(|&id| id == 0).unwrap_or(row.len());
        if row[..len]
            .iter()
            .any(|&id| id >> 28 > 4 || id & INDEX == 0 || (id & INDEX) as usize > targets.len())
        {
            return None;
        }
        // Match the BTreeSet traversal of the CPU name scanner.
        row[..len].sort_unstable_by_key(|&id| targets[(id & INDEX) as usize - 1].name.as_str());
        // Store only the live ordinals. Four low bits hold a row's
        // length. A zero-length row is a definitive negative answer.
        if answers.len() + len > MAX_HITS {
            return None;
        }
        ranges.push(((answers.len() as u32) << 4) | (len as u32));
        answers.extend_from_slice(&row[..len]);
        accepted += 1;
    }
    Some(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(path: &str, lang: &str, name: &str) -> Symbol {
        Symbol {
            file_path: path.into(),
            name: name.into(),
            id: format!("{path}/{name}"),
            language: lang.into(),
            kind: "type".into(),
            ..Default::default()
        }
    }
    fn file(path: &str, lang: &str, signatures: &[&str]) -> File {
        File {
            path: path.into(),
            language: lang.into(),
            symbols: signatures
                .iter()
                .map(|signature| Symbol {
                    signature: (*signature).into(),
                    kind: "function".into(),
                    ..symbol(path, lang, "caller")
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn signature_scope_and_collision_parity() {
        if !super::super::enabled() {
            return;
        }
        let mut declarations = vec![
            symbol("pkg/x.go", "Go", "Exact"),
            symbol("pkg/x.go", "Go", "Exact"),
            symbol("other/y.go", "Go", "SameDir"),
            symbol("pkg/y.go", "Go", "SameDir"),
            symbol("other/y.go", "Go", "Unique"),
            symbol("pkg/y.go", "Go", "Ambiguous"),
            symbol("pkg/z.go", "Go", "Ambiguous"),
            symbol("pkg/z.ts", "TypeScript", "Mixed"),
            symbol("pkg/y.go", "Go", "Mixed"),
            symbol("pkg/x.ts", "TypeScript", "Both"),
            symbol("pkg/x.ts", "TypeScript", "Both"),
        ];
        // Ensure a colliding absent spelling cannot be resolved by hash alone.
        let collision = (0..10000)
            .map(|i| format!("N{i:04}"))
            .find(|s| hash(s) % 128 == hash("Exact") % 128)
            .unwrap();
        declarations.extend((0..9).map(|i| symbol("pkg/n.go", "Go", &format!("T{i}"))));
        declarations.extend((0..257).map(|_| symbol("pkg/n.go", "Go", "Frequent")));
        let mut all = HashMap::<_, Vec<_>>::new();
        for s in &declarations {
            all.entry(s.name.as_str()).or_default().push(s);
        }
        let go = file(
            "pkg/x.go",
            "Go",
            &[
                "Unique Exact SameDir Exact Mixed Ambiguous Frequent",
                &collision,
                "T0 T1 T2 T3 T4 T5 T6 T7",
                "T0 T1 T2 T3 T4 T5 T6 T7 T8",
                "T0 λ",
                "T0$T1 T0_T1 T0T1",
            ],
        );
        let ts = file("pkg/x.ts", "TypeScript", &["Both"]);
        let plan = Signatures::build(
            &[&go, &ts],
            &all,
            |_| true,
            |_| true,
            |_| ("Exact", "Unique"),
            1,
        )
        .expect("GPU bind");
        let hits = plan.hits(0, 0, 0).unwrap();
        assert_eq!(
            hits.names().collect::<Vec<_>>(),
            [
                "Ambiguous",
                "Exact",
                "Frequent",
                "Mixed",
                "SameDir",
                "Unique"
            ]
        );
        let (target, rule) = hits.choice("Exact").unwrap().unwrap();
        assert!(std::ptr::eq(target, &declarations[0]));
        assert_eq!(rule, "exact");
        assert_eq!(
            hits.choice("SameDir").unwrap().unwrap().0.file_path,
            "pkg/y.go"
        );
        assert_eq!(hits.choice("SameDir").unwrap().unwrap().1, "package");
        assert_eq!(hits.choice("Unique").unwrap().unwrap().1, "name_only");
        assert!(hits.choice("Ambiguous").unwrap().is_none());
        assert!(hits.choice("Mixed").is_none());
        assert!(hits.choice("Frequent").is_none());
        assert_eq!(plan.hits(0, 0, 1).unwrap().names().next(), Some("Exact"));
        assert_eq!(plan.hits(0, 0, 2).unwrap().names().next(), Some("Unique"));
        assert_eq!(plan.hits(0, 1, 0).unwrap().names().count(), 0);
        assert_eq!(plan.hits(0, 2, 0).unwrap().names().count(), 8);
        assert!(plan.hits(0, 3, 0).is_none());
        assert!(plan.hits(0, 4, 0).is_none());
        assert_eq!(plan.hits(0, 5, 0).unwrap().names().count(), 0);
        assert!(plan
            .hits(1, 0, 0)
            .unwrap()
            .choice("Both")
            .unwrap()
            .is_none());
    }
}
