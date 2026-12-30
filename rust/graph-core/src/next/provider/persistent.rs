//! Private, optional standalone cache. The last complete generation replaces
//! the preceding one atomically. A corrupt or missing frame is a cold miss.
//! Reuse the provider's facts and resolution dependency checks, without
//! interpreting a repository-controlled file as a cache directory.
use super::{Cached, Facts, PACK_LIMIT};
use crate::{
    incremental,
    model::{File, Inventory, Symbol},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

type Key = [u8; 32];
const MAX_FRAME: usize = 16 << 20;
pub(crate) struct Generation {
    dest: PathBuf,
    tmp: PathBuf,
    writer: BufWriter<fs::File>,
    keys: Vec<Key>,
    saved: HashSet<Key>,
    previous: Option<fs::File>,
    originals: HashMap<Key, (u64, usize, Key)>,
    left: usize,
}
impl Drop for Generation {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.tmp);
    }
}
fn cached(s: &Symbol) -> Cached {
    let cpp = s.cpp.as_deref();
    Cached {
        symbol: s.clone(),
        vue: s.vue.clone(),
        local: s.local,
        bodyless: s.bodyless,
        start: s.source_start_byte,
        end: s.source_end_byte,
        line: s.name_line,
        declaration: s.declaration_line,
        js_block: [s.js_block.start, s.js_block.end],
        js_object_owner: s.js_object_owner,
        params: s.parameter_names.clone(),
        types: s.signature_types.clone(),
        linkage: cpp.is_some_and(|v| v.c_linkage),
        owners: cpp.map(|v| v.owners.clone()),
        definition: cpp.map(|v| v.definition_name.clone()).unwrap_or_default(),
        test: s.test_marker,
    }
}
fn encode(f: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Facts::capture(f, MAX_FRAME)?;
    bytes.push(b'\n');
    for s in &f.symbols {
        if bytes.len() > MAX_FRAME {
            break;
        }
        serde_json::to_writer(&mut bytes, &cached(s))?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}
fn restore(f: &mut File, bytes: &[u8]) -> Option<()> {
    let mut rows = bytes.strip_suffix(b"\n")?.split(|&b| b == b'\n');
    let facts: Facts = serde_json::from_slice(rows.next()?).ok()?;
    if facts.version != 1 {
        return None;
    }
    let mut symbols = Vec::<Symbol>::new();
    for row in rows {
        let mut s = serde_json::from_slice::<Cached>(row).ok()?.restore();
        if s.file_path != f.path || s.language != f.language {
            return None;
        }
        if let Some(first) = symbols.first() {
            s.file_path = first.file_path.clone();
            s.language = first.language.clone();
        }
        symbols.push(s);
    }
    facts.install(f);
    f.symbols = symbols;
    f.cached = true;
    Some(())
}
fn digest(tag: u8, key: Key, data: &[u8]) -> Key {
    Sha256::new()
        .chain_update([tag])
        .chain_update(key)
        .chain_update(data)
        .finalize()
        .into()
}
impl Generation {
    pub(crate) fn open(dir: PathBuf, inv: &mut Inventory) -> io::Result<Self> {
        let mut seed = Sha256::new();
        let mut bin = BufReader::new(fs::File::open(std::env::current_exe()?)?);
        let mut buf = vec![0; 1 << 20];
        loop {
            let n = bin.read(&mut buf)?;
            if n == 0 {
                break;
            }
            seed.update(&buf[..n]);
        }
        seed.update(serde_json::to_vec(&(
            &inv.root,
            &inv.key,
            inv.full,
            std::env::var("ENTIRE_GRAPH_NEXT").ok(),
        ))?);
        let name = crate::model::digest_hex(&seed.clone().finalize());
        let keys: Vec<Key> = inv
            .files
            .iter()
            .map(|f| {
                let mut h = seed.clone();
                h.update(serde_json::to_vec(&(
                    &f.path,
                    &f.blob,
                    &f.language,
                    &f.import_extension,
                ))?);
                Ok::<_, io::Error>(h.finalize().into())
            })
            .collect::<io::Result<_>>()?;
        fs::create_dir_all(&dir)?;
        let dest = dir.join(format!("{name}.frames"));
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let writer = BufWriter::with_capacity(256 << 10, options.open(&tmp)?);
        let mut g = Self {
            previous: None,
            originals: HashMap::new(),
            dest,
            tmp,
            writer,
            keys,
            saved: HashSet::new(),
            left: PACK_LIMIT,
        };
        if let Ok(file) = fs::File::open(&g.dest) {
            let _ = g.load(inv, BufReader::with_capacity(256 << 10, &file));
            g.previous = Some(file);
        }
        Ok(g)
    }
    fn load(&mut self, inv: &mut Inventory, mut src: impl Read) -> io::Result<()> {
        let lookup: HashMap<_, _> = self
            .keys
            .iter()
            .copied()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        let mut remaining = PACK_LIMIT;
        let mut bytes = Vec::new();
        while remaining >= 69 {
            let mut header = [0; 69];
            src.read_exact(&mut header)?;
            let tag = header[0];
            let key = header[1..33].try_into().unwrap();
            let n = u32::from_le_bytes(header[33..37].try_into().unwrap()) as usize;
            if n > MAX_FRAME || n + 69 > remaining {
                break;
            }
            remaining -= n + 69;
            bytes.resize(n, 0);
            src.read_exact(&mut bytes)?;
            let Some(&i) = lookup.get(&key) else { continue };
            let f = &mut inv.files[i];
            if f.skip || digest(tag, key, &bytes) != header[37..] {
                continue;
            }
            match tag {
                1 if !f.cached => {
                    restore(f, &bytes);
                }
                2 if f.cached => {
                    f.resolution = incremental::decode(&bytes, f.content.len());
                    if f.resolution.is_some() {
                        self.originals.insert(
                            key,
                            (
                                (PACK_LIMIT - remaining - n) as u64,
                                n,
                                header[37..].try_into().unwrap(),
                            ),
                        );
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
    fn frame(&mut self, tag: u8, key: Key, data: &[u8]) -> io::Result<bool> {
        if data.len() > MAX_FRAME || data.len() + 69 > self.left {
            return Ok(false);
        }
        self.left -= data.len() + 69;
        self.writer.write_all(&[tag])?;
        self.writer.write_all(&key)?;
        self.writer.write_all(&(data.len() as u32).to_le_bytes())?;
        self.writer.write_all(&digest(tag, key, data))?;
        self.writer.write_all(data)?;
        Ok(true)
    }
    pub(crate) fn extracted(&mut self, inv: &mut Inventory) -> io::Result<incremental::Plan> {
        let rejected: HashSet<_> = inv
            .warnings
            .iter()
            .chain(&inv.failures)
            .map(|d| d.file_path.as_str())
            .collect();
        let mut opaque = Sha256::new();
        for (i, f) in inv.files.iter_mut().enumerate() {
            if f.skip || !incremental::supports_language(&f.language) {
                incremental::raw_input(&mut opaque, &f.path, &f.content);
                continue;
            }
            if self.left < PACK_LIMIT / 2 || rejected.contains(f.path.as_str()) {
                continue;
            }
            let key = self.keys[i];
            if let Ok(data) = encode(f) {
                if self.frame(1, key, &data)? {
                    self.saved.insert(key);
                }
            }
        }
        crate::symbols::registration_aliases(inv);
        Ok(incremental::prepare(inv, opaque))
    }
    // Replaying a pass consumes its rows. Reuse the validated frame from
    // the still-open old generation, never serialize the drained state.
    fn original(&mut self, key: Key) -> Option<Vec<u8>> {
        let (offset, len, expected) = self.originals.remove(&key)?;
        let file = self.previous.as_mut()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut data = vec![0; len];
        file.read_exact(&mut data).ok()?;
        (digest(2, key, &data) == expected).then_some(data)
    }
    pub(crate) fn publish(mut self, inv: &Inventory, failures: usize) -> io::Result<()> {
        let mut resolved = 0;
        if failures == inv.failures.len() {
            for (i, f) in inv.files.iter().enumerate() {
                let key = self.keys[i];
                if !self.saved.contains(&key) || self.left < 69 {
                    continue;
                }
                let Some(state) = f.resolution.as_deref().filter(|s| !s.overflowed()) else {
                    continue;
                };
                let payload = if state.reused {
                    self.original(key)
                } else {
                    serde_json::to_vec(state).ok()
                };
                if let Some(data) = payload {
                    if self.frame(2, key, &data)? {
                        resolved += 1;
                    }
                }
            }
        }
        self.writer.flush()?;
        fs::rename(&self.tmp, &self.dest)?;
        if std::env::var_os("ENTIRE_GRAPH_GPU_TRACE").is_some() {
            eprintln!(
                "graph-reuse declarations={} resolutions={} saved={} recorded={} bytes={}",
                inv.files.iter().filter(|f| f.cached).count(),
                inv.files.iter().filter(|f| incremental::reused(f)).count(),
                self.saved.len(),
                resolved,
                PACK_LIMIT - self.left
            );
        }
        Ok(())
    }
}
