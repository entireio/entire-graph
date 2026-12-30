//! Typed standalone output. Publish the same numeric topology as resident_index
//! without a second parser, pipe or copy of the entire rich stream.
use crate::model::Relation;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{self, BufWriter, Write},
    path::Path,
};

fn bad(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
#[derive(Default)]
struct Keys {
    bytes: Vec<u8>,
    offsets: Vec<u32>,
}
impl Keys {
    fn push(&mut self, id: &str) -> io::Result<u32> {
        if id.is_empty() {
            return Err(bad("empty node ID"));
        }
        if self.offsets.is_empty() {
            self.offsets.push(0);
        }
        let i = (self.offsets.len() - 1) as u32;
        self.bytes.extend_from_slice(id.as_bytes());
        self.offsets.push(
            self.bytes
                .len()
                .try_into()
                .map_err(|_| bad("node dictionary exceeds 4 GiB"))?,
        );
        Ok(i)
    }
    fn count(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }
    fn get(&self, i: usize) -> &[u8] {
        &self.bytes[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }
    fn clear(&mut self) {
        self.bytes.clear();
        self.offsets.clear();
    }
}
#[cfg(metal_gpu)]
mod metal {
    use super::*;
    use std::ffi::c_void;
    unsafe extern "C" {
        fn graph_nodes_create(bytes: *const u8, offsets: *const u32, n: u32) -> *mut c_void;
        fn graph_nodes_lookup(
            handle: *mut c_void,
            bytes: *const u8,
            offsets: *const u32,
            n: u32,
            out: *mut u32,
            edges: *const [u32; 4],
            m: u32,
        ) -> bool;
        fn graph_nodes_drop(handle: *mut c_void);
    }
    pub(super) struct Table(std::ptr::NonNull<c_void>);
    impl Table {
        pub(super) fn new(keys: &Keys) -> Option<Self> {
            if !crate::next::gpu::select(keys.count(), 16_384) {
                return None;
            }
            // SAFETY: offsets has n+1 entries bounding the live byte arena. The
            // constructor copies its inputs before returning an owned handle.
            std::ptr::NonNull::new(unsafe {
                graph_nodes_create(
                    keys.bytes.as_ptr(),
                    keys.offsets.as_ptr(),
                    keys.count() as u32,
                )
            })
            .map(Self)
        }
        pub(super) fn lookup(
            &mut self,
            keys: &Keys,
            output: &mut [u32],
            edges: &[[u32; 4]],
        ) -> bool {
            assert_eq!(keys.count(), output.len());
            // SAFETY: same arena invariant, a uniquely borrowed live handle and
            // exactly n writable words. The dispatch finishes before returning.
            unsafe {
                graph_nodes_lookup(
                    self.0.as_ptr(),
                    keys.bytes.as_ptr(),
                    keys.offsets.as_ptr(),
                    keys.count() as u32,
                    output.as_mut_ptr(),
                    edges.as_ptr(),
                    edges.len() as u32,
                )
            }
        }
    }
    #[cfg(live_metal)]
    pub(crate) fn serve(table: Option<Table>, n: u32, m: u32, path: &Path) -> io::Result<()> {
        unsafe extern "C" {
            fn graph_nodes_serve(
                handle: *mut c_void,
                n: u32,
                m: u32,
                path: *const std::ffi::c_char,
            ) -> bool;
        }
        let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
        let ptr = table
            .as_ref()
            .map_or(std::ptr::null_mut(), |t| t.0.as_ptr());
        // SAFETY: the live handle and fallback path outlive the blocking
        // session. Native code cannot retain either past its return.
        if unsafe { graph_nodes_serve(ptr, n, m, path.as_ptr()) } {
            Ok(())
        } else {
            Err(bad("resident session failed"))
        }
    }
    impl Drop for Table {
        fn drop(&mut self) {
            // SAFETY: the handle belongs only to this table.
            unsafe { graph_nodes_drop(self.0.as_ptr()) }
        }
    }
}

// Resolve ordinals in bounded groups. External IDs are assigned serially
// on first use and get their source offsets only at the end of the stream.
#[derive(Default)]
struct Dictionary {
    names: Keys,
    cpu: Option<HashMap<Box<[u8]>, u32>>,
    #[cfg(metal_gpu)]
    device: Option<metal::Table>,
    queries: Keys,
    slots: Vec<(usize, usize)>,
    results: Vec<u32>,
    gpu_hits: usize,
    #[cfg(metal_gpu)]
    submitted: usize,
    #[cfg(metal_gpu)]
    live: bool,
}
impl Dictionary {
    fn install(&mut self) -> io::Result<()> {
        #[cfg(metal_gpu)]
        {
            self.device = metal::Table::new(&self.names);
            if self.device.is_some() {
                return Ok(());
            }
        }
        self.cpu_table()
    }
    fn cpu_table(&mut self) -> io::Result<()> {
        let mut map = HashMap::with_capacity(self.names.count());
        for i in 0..self.names.count() {
            if map.insert(self.names.get(i).into(), i as u32).is_some() {
                return Err(bad("duplicate node ID"));
            }
        }
        self.cpu = Some(map);
        self.names = Keys::default();
        Ok(())
    }
    fn drain(&mut self, edges: &mut [[u32; 4]]) -> io::Result<()> {
        if self.slots.is_empty() {
            return Ok(());
        }
        self.results.resize(self.queries.count(), u32::MAX);
        #[cfg(metal_gpu)]
        if let Some(device) = &mut self.device {
            // If even one lookup fails, recover the complete batch on the CPU.
            let batch = if self.live {
                &edges[self.submitted..]
            } else {
                &[][..]
            };
            if device.lookup(&self.queries, &mut self.results, batch)
                && self
                    .results
                    .iter()
                    .all(|&v| (v as usize) < self.names.count())
            {
                self.submitted = edges.len();
                self.gpu_hits += self.results.len();
            } else {
                self.device = None;
                self.cpu_table()?;
            }
        }
        if let Some(map) = &self.cpu {
            for (i, v) in self.results.iter_mut().enumerate() {
                *v = *map
                    .get(self.queries.get(i))
                    .ok_or_else(|| bad("unresolved resident endpoint"))?;
            }
        }
        for ((i, side), v) in self.slots.drain(..).zip(&self.results) {
            edges[i][side] = *v;
        }
        self.queries.clear();
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Projection {
    dictionary: Dictionary,
    nodes: Vec<u64>,
    external: HashMap<Box<str>, u32>,
    kinds: HashMap<Box<str>, u32>,
    edges: Vec<[u32; 4]>,
    high: Vec<u32>,
}
#[derive(Default)]
pub(super) struct Session {
    #[cfg(live_metal)]
    table: Option<metal::Table>,
    #[cfg(live_metal)]
    shape: [u32; 2],
}
#[cfg(live_metal)]
impl Session {
    pub(super) fn serve(self, path: &Path) -> io::Result<()> {
        metal::serve(self.table, self.shape[0], self.shape[1], path)
    }
}
impl Projection {
    pub(super) fn new(live: bool) -> Self {
        #[cfg(not(metal_gpu))]
        let _ = live;
        Self {
            dictionary: Dictionary {
                #[cfg(metal_gpu)]
                live,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    #[cfg(live_metal)]
    pub(super) fn session(&mut self) -> Session {
        Session {
            table: self.dictionary.device.take(),
            shape: [self.nodes.len() as u32, self.edges.len() as u32],
        }
    }
    pub(super) fn node(&mut self, id: &str, position: u64) -> io::Result<()> {
        if self.nodes.len() >= 1 << 27 {
            return Err(bad("too many resident nodes"));
        }
        self.dictionary.names.push(id)?;
        self.nodes.push(position);
        Ok(())
    }
    pub(super) fn install(&mut self) -> io::Result<()> {
        self.dictionary.install()
    }
    pub(super) fn relation(&mut self, r: &Relation, position: u64) -> io::Result<()> {
        let row = self.edges.len();
        if row >= u32::MAX as usize / 4 {
            return Err(bad("too many resident edges"));
        }
        let mask = if let Some(m) = self.kinds.get(r.kind.as_str()) {
            *m
        } else {
            if r.kind.is_empty() || self.kinds.len() >= 32 {
                return Err(bad("unsupported resident relation kind"));
            }
            let m = 1u32 << self.kinds.len();
            self.kinds.insert(r.kind.as_str().into(), m);
            m
        };
        let mut edge = [0, 0, mask, position as u32];
        for (side, id) in [r.from_id.as_str(), r.to_id.as_str()]
            .into_iter()
            .enumerate()
        {
            if id.starts_with("external:") {
                edge[side] = if let Some(n) = self.external.get(id) {
                    *n
                } else {
                    let n = self.nodes.len() as u32;
                    if n >= 1 << 27 {
                        return Err(bad("too many resident nodes"));
                    }
                    self.external.insert(id.into(), n);
                    self.nodes.push(0);
                    n
                };
            } else if let Some(map) = &self.dictionary.cpu {
                edge[side] = *map
                    .get(id.as_bytes())
                    .ok_or_else(|| bad("unknown resident ID"))?;
            } else {
                edge[side] = self.dictionary.queries.push(id)? | (1 << 31);
                self.dictionary.slots.push((row, side));
            }
        }
        self.edges.push(edge);
        if position > u32::MAX as u64 {
            self.high.push((position >> 32) as u32);
        }
        if self.dictionary.slots.len() >= 65536 || self.dictionary.queries.bytes.len() >= 8 << 20 {
            self.dictionary.drain(&mut self.edges)?;
        }
        Ok(())
    }
    pub(super) fn complete(&mut self) -> io::Result<()> {
        self.dictionary.drain(&mut self.edges)?;
        if std::env::var_os("ENTIRE_GRAPH_GPU_TRACE").is_some() {
            eprintln!(
                "graph-ordinals gpu={} edges={} nodes={}",
                self.dictionary.gpu_hits,
                self.edges.len(),
                self.nodes.len()
            );
        }
        self.dictionary.names = Keys::default();
        self.dictionary.cpu = None;
        Ok(())
    }
    pub(super) fn external(&mut self, id: &str, position: u64) -> io::Result<()> {
        let n = self
            .external
            .remove(id)
            .ok_or_else(|| bad("unknown resident external"))?;
        self.nodes[n as usize] = position;
        Ok(())
    }
    pub(super) fn finish(self, bytes: u64, path: &Path) -> io::Result<()> {
        if !self.external.is_empty() || self.nodes.contains(&0) {
            return Err(bad("unpublished resident vertex"));
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let dest = options.open(path)?;
        let result = self.write(bytes, BufWriter::with_capacity(256 << 10, dest));
        if result.is_err() {
            let _ = std::fs::remove_file(path);
        }
        result
    }
    fn write(self, bytes: u64, mut out: BufWriter<File>) -> io::Result<()> {
        let mut word = |x: u32| out.write_all(&x.to_le_bytes());
        for v in [
            self.nodes.len() as u32,
            self.edges.len() as u32,
            bytes as u32,
            self.kinds.len() as u32,
        ] {
            word(v)?;
        }
        for &v in &self.nodes {
            word(v as u32)?;
        }
        for row in &self.edges {
            for &v in row {
                word(v)?;
            }
        }
        if bytes > u32::MAX as u64 {
            word((bytes >> 32) as u32)?;
            for &v in &self.nodes {
                word((v >> 32) as u32)?;
            }
            for _ in self.high.len()..self.edges.len() {
                word(0)?;
            }
            for v in self.high {
                word(v)?;
            }
        }
        out.flush()
    }
}
